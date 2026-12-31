//! Single approval persistence and resolution path for every assistant and caller.

use super::*;

pub(super) fn persist_door_approval_events(
    core: &mut SoulCore,
    doors: &mut dyn DoorController,
    ctx: &mut OwnerTaskContext,
) {
    let events = doors.take_pending_approval_events();
    for ev in events {
        let held_prompt =
            serde_json::from_slice::<monoharness_valve::ApprovalLogRecord>(ev.payload.as_bytes())
                .ok()
                .and_then(|rec| match rec {
                    monoharness_valve::ApprovalLogRecord::Held {
                        pending, action, ..
                    } => {
                        let target_path = action.as_ref().and_then(|a| {
                            serde_json::from_slice::<serde_json::Value>(a.payload.as_bytes())
                                .ok()
                                .and_then(|v| {
                                    v.get("path")
                                        .or_else(|| v.get("from"))
                                        .and_then(serde_json::Value::as_str)
                                        .map(ToOwned::to_owned)
                                })
                        });
                        // Asked in the chat of the turn that wants it, when the owner alone reads
                        // there. Everywhere else the request waits in the app.
                        let owner = crate::governance::owner_actor_from_cfg(Some(
                            ctx.base_config.policy_sections(),
                        ));
                        let turn = core.turn_of_action(&pending.action_id)?;
                        if (turn.audience.members.iter())
                            .any(|a| *a != owner && *a != core.state().soul_actor_id)
                        {
                            return None;
                        }
                        let summary = pending
                            .reason
                            .as_deref()
                            .map(str::trim)
                            .filter(|r| {
                                !r.is_empty()
                                    && *r
                                        != monoharness_valve::ValveReasonTag::PendingApproval
                                            .as_str()
                                    && *r
                                        != monoharness_valve::ValveReasonTag::TaintBlocked.as_str()
                            })
                            .map(str::to_owned)
                            .unwrap_or_else(|| {
                                format!(
                                    "Approve {} ({})",
                                    pending.capability_id.as_str(),
                                    pending.action_id.as_str()
                                )
                            });
                        let req = crate::waist2::ApprovalPromptRequest {
                            action_id: pending.action_id.clone(),
                            h_act: pending.h_act.clone(),
                            state_epoch: pending.state_epoch,
                            capability_id: pending.capability_id.clone(),
                            target_places: pending.places.clone(),
                            summary,
                            warning: None,
                            expires_at_ms: pending.expires_at_ms,
                        };
                        Some((turn.place, turn.audience, req, target_path))
                    }
                    _ => None,
                });

        if let Err(err) = core.store_mut().append(ev) {
            ctx.diagnostics.log(
                ctx.clock.now(),
                LogLevel::Error,
                "gateway.approval",
                &format!("failed to persist approval event: {err}"),
            );
            continue;
        }
        let latest_seq = core
            .store()
            .last_seq()
            .unwrap_or(core.state().last_seq)
            .as_u64();
        publish_soul_seq(
            &ctx.event_seqs,
            &ctx.souls_changed,
            core.state().soul_actor_id.as_str(),
            latest_seq,
        );

        if let Some((prompt_place, audience, mut req, target_path)) = held_prompt {
            let soul_id_str = core.state().soul_actor_id.as_str().to_owned();
            index_insert(
                &mut ctx.action_owners,
                req.action_id.clone(),
                &soul_id_str,
                Some(req.h_act.as_str().to_owned()),
            );
            let router = ctx.router.clone();
            let diagnostics = ctx.diagnostics.clone();
            let clock = Arc::clone(&ctx.clock);
            let preflight_target: Option<(String, String)> = {
                use crate::sync_util::UnpoisonedRwLockExt;
                let sup_handle = ctx.model_exec.plugin_supervisor_handle();
                let sup_guard = sup_handle.read_unpoisoned("plugin supervisor lock");
                let builtins = sup_guard
                    .as_ref()
                    .map(crate::supervisor::PluginSupervisor::builtins)
                    .unwrap_or_default();
                let merged =
                    crate::plugins::merge_builtin_plugins(&builtins, ctx.plugin_configs.clone()).0;
                crate::plugins::find_changes_provider(&merged, &builtins).and_then(|(pid, c)| {
                    let body_id = sup_guard
                        .as_ref()
                        .and_then(|s| s.info(&pid))
                        .and_then(|i| i.body_id)
                        .unwrap_or(pid);
                    c.preflight.map(|cap| (body_id, cap))
                })
            };
            tokio::spawn(async move {
                if let (Some((body_id, cap)), Some(path)) = (preflight_target, target_path)
                    && let Ok(Some(receipt)) = router
                        .invoke_internal_on_body(
                            &body_id,
                            &cap,
                            serde_json::json!({ "path": path }),
                            audience.clone(),
                            Some(&soul_id_str),
                        )
                        .await
                    && let Some(detail) = receipt.detail.as_deref()
                    && let Ok(val) = serde_json::from_str::<serde_json::Value>(detail)
                    && val.get("restorable") == Some(&serde_json::Value::Bool(false))
                    && let Some(reason) = val.get("reason").and_then(serde_json::Value::as_str)
                {
                    router.record_approval_warning(&req.action_id, reason.to_owned());
                    req.warning = Some(reason.to_owned());
                }
                if let Err(err) = router
                    .dispatch_approval_prompt(Some(&soul_id_str), &prompt_place, audience, &req)
                    .await
                {
                    diagnostics.log(
                        clock.now(),
                        LogLevel::Warn,
                        "gateway.approval",
                        &format!(
                            "failed to dispatch approval.prompt for {}: {err}",
                            req.action_id
                        ),
                    );
                }
            });
        }
    }
}

/// Gives the turn the refusal it waited for, so that it goes on without the action.
fn end_wait(
    soul: &mut Soul,
    ctx: &mut OwnerTaskContext,
    coord: &mut WakeCoordinator,
    refusal: monoharness_protocol::Receipt,
    now: Time,
) {
    ctx.stats.enter_step();
    let step_res = soul
        .core
        .step(Input::Receipt(refusal), now, &mut *soul.doors);
    ctx.stats.exit_step();
    persist_door_approval_events(&mut soul.core, &mut *soul.doors, ctx);
    if let Ok(effects) = step_res {
        dispatch_step_effects(soul, ctx, coord, effects, None, now);
    }
}

fn no_longer_possible(
    action: &monoharness_protocol::Action,
    reason: &str,
    now: Time,
) -> monoharness_protocol::Receipt {
    crate::seams::refusal(
        &action.action_id,
        &action.capability_id,
        "no_longer_possible",
        format!(
            "The owner allowed it, but it was not done: {reason}. Say so, and do it again once it is possible."
        ),
        action.h_act.clone(),
        now,
    )
}

/// Ends the wait for every question of `soul` that ran out, and returns when the next one does.
pub(super) fn settle_expired(
    soul: &mut Soul,
    ctx: &mut OwnerTaskContext,
    coord: &mut WakeCoordinator,
    now: Time,
) -> Option<Time> {
    let mut next = None;
    for (action_id, until) in soul.doors.approval_deadlines() {
        if !soul.core.state().pending_approvals.contains_key(&action_id) {
            continue;
        }
        if until >= now {
            next = Some(next.map_or(until, |earlier: Time| earlier.min(until)));
        } else if let Some(refusal) = soul.doors.give_up_waiting(&action_id, now) {
            end_wait(soul, ctx, coord, refusal, now);
        }
    }
    next
}

/// Single approval resolution path for every assistant and every caller (web, chat body, CLI,
/// out of band).
pub(super) fn handle_resolve_approval(
    souls: &mut std::collections::BTreeMap<String, Soul>,
    ctx: &mut OwnerTaskContext,
    wake_by_soul: &mut std::collections::BTreeMap<String, WakeCoordinator>,
    params: ApprovalResolveParams,
    from_in_band_body: Option<BodyId>,
    reply: oneshot::Sender<Result<ApprovalResolveResult, Waist2Error>>,
    soul_id: &str,
) -> bool {
    if let Err(reason) =
        revalidate_soul_bundle(souls, &ctx.soul_data_root, soul_id, &ctx.soul_supervisors)
    {
        let _ = reply.send(Err(Waist2Error::invalid_receipt_transition(reason)));
        return false;
    }
    let Some(soul) = souls.get_mut(soul_id) else {
        let _ = reply.send(Err(Waist2Error::invalid_receipt_transition(
            "approval soul bundle unavailable",
        )));
        return false;
    };
    let now = ctx.clock.now();
    let valve_limit = ctx
        .base_config
        .model
        .daily_token_budget
        .into_iter()
        .chain(soul.budget.snapshot(now).1)
        .min();
    let used = super::dispatch::valve_budget_used(&ctx.budget, &soul.budget, valve_limit, now);
    let (soul_caps, _) = soul_capability_view(ctx, soul_id);
    soul.doors
        .sync_runtime_state(soul.core.state().last_seq, now, used, &soul_caps);
    soul.doors.sync_state_epoch(soul.core.state().epoch);
    super::sync_peer_loop_state(soul.core.state(), &mut *soul.doors);
    soul.core
        .set_model_context_window(ctx.model_exec.live_model().context_window_for_soul(
            soul.core.state().soul_actor_id.as_str(),
            ModelPurpose::Reason,
        ));

    let res: Result<ApprovalResolveResult, Waist2Error> = 'resolve: {
        if let Some(bad_body) = from_in_band_body {
            soul.doors.record_in_band_rejection_audit(
                &params,
                &format!(
                    "approval/resolve rejected from untrusted or in-band body '{}'",
                    bad_body.as_str()
                ),
            );
            persist_door_approval_events(&mut soul.core, &mut *soul.doors, ctx);
            break 'resolve Err(Waist2Error::invalid_receipt_transition(
                "approval/resolve rejected from untrusted or in-band chat body",
            ));
        }
        let Some(resolve_res) = soul.doors.resolve_approval(&params) else {
            break 'resolve Err(Waist2Error {
                code: -32601,
                message: "approval/resolve capability is not wired in this Gateway".to_owned(),
                data: None,
            });
        };
        // Record-first: persist resolution / rejection audit events before any dispatch.
        persist_door_approval_events(&mut soul.core, &mut *soul.doors, ctx);
        match resolve_res {
            Err(werr) => Err(werr),
            Ok(ok_res) => {
                if params.approved {
                    if let Some(mut action) = soul.doors.take_approved_action(&params.action_id) {
                        let door_dec = soul.doors.action(&mut action);
                        persist_door_approval_events(&mut soul.core, &mut *soul.doors, ctx);
                        match door_dec {
                            DoorDecision::Allow | DoorDecision::Strip { .. } => {
                                super::dispatch::send_action(soul, ctx, action);
                                Ok(ok_res)
                            }
                            // What was allowed is no longer possible, for example because its app
                            // was disconnected meanwhile. The assistant waits for an outcome.
                            DoorDecision::Refuse { reason, .. }
                            | DoorDecision::Hold { reason, .. } => {
                                let coord = wake_by_soul.entry(soul_id.to_owned()).or_default();
                                let refusal = no_longer_possible(&action, &reason, now);
                                end_wait(soul, ctx, coord, refusal, now);
                                Ok(ok_res)
                            }
                        }
                    } else {
                        Ok(ok_res)
                    }
                } else {
                    if let Some(receipt) = soul.doors.take_pending_denial_receipt(&params.action_id)
                    {
                        let coord = wake_by_soul.entry(soul_id.to_owned()).or_default();
                        end_wait(soul, ctx, coord, receipt, now);
                    }
                    Ok(ok_res)
                }
            }
        }
    };

    if res.is_ok() {
        index_remove_soul(&mut ctx.action_owners, &params.action_id, soul_id);
    }
    trace_await("control-resolve-reply", params.action_id.as_str());
    let _ = reply.send(res);
    false
}
