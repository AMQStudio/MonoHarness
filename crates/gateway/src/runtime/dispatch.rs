//! Step effect dispatch, model invocation, usage persistence, and fallback notices.

use super::*;

/// Data of `event` when it is the turn marker `expected`.
pub(super) fn turn_marker(event: &EventRecord, expected: &str) -> Option<serde_json::Value> {
    match &event.detail {
        Some(monoharness_core::EventDetail::Verdict { label, .. }) if label == expected => {
            serde_json::from_slice(event.payload.as_bytes()).ok()
        }
        _ => None,
    }
}

/// The error that a turn names when it gives up in this step: one masked, short line.
pub(super) fn last_error_of_failed_turn(
    core: &SoulCore,
    ctx: &OwnerTaskContext,
    new_events: &[EventRecord],
) -> Option<String> {
    let marker = new_events
        .iter()
        .find_map(|event| turn_marker(event, "turn.failed"))?;
    let id = EventId::new(marker["last_receipt"].as_u64()?);
    let receipt = core.store().get(id).ok()??;
    let text = String::from_utf8_lossy(receipt.payload.as_bytes());
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let line = ctx.diagnostics.redact(&line);
    (!line.is_empty()).then(|| line.chars().take(200).collect())
}

/// Whether a turn ended because the app of its chat was not connected when the answer was ready.
pub(super) fn app_was_away(event: &EventRecord, new_events: &[EventRecord]) -> bool {
    turn_marker(event, "turn.failed").is_some_and(|data| {
        let reason = data["reason"].as_str().unwrap_or_default();
        let not_sent = |text: &str| text.contains(crate::waist2::NOT_SENT);
        (reason.starts_with("repeated_refusal") && not_sent(reason))
            || (reason == "final_delivery_failed"
                && new_events.iter().any(|receipt| {
                    matches!(
                        &receipt.detail,
                        Some(monoharness_core::EventDetail::Receipt {
                            action_id,
                            delivered_units,
                            ..
                        }) if data["action_id"] == action_id.as_str()
                            && delivered_units.unwrap_or(0) == 0
                    ) && not_sent(&String::from_utf8_lossy(receipt.payload.as_bytes()))
                }))
    })
}

/// The app went away while the answer was on its way, after its question counted as answered:
/// that question waits again. The messages that came before it in the same turn are part of the
/// conversation, with the answers they got.
pub(super) fn owe_what_was_not_sent(
    core: &SoulCore,
    ctx: &mut OwnerTaskContext,
    new_events: &[EventRecord],
    now: Time,
) {
    let soul_id = core.state().soul_actor_id.as_str();
    for event in new_events.iter().filter(|ev| app_was_away(ev, new_events)) {
        let asked = turn_marker(event, "turn.failed")
            .and_then(|data| {
                core.newest_message_of_turn(data["turn_id"].as_str()?)
                    .ok()?
            })
            .filter(|asked| asked.kind == EventKind::Percept)
            .map(|asked| monoharness_core::recorded_percept(&asked));
        if let Some(asked) = asked.filter(super::asks_for_an_answer)
            && ctx
                .router
                .is_external_chat_place(Some(soul_id), &asked.place)
        {
            ctx.owed.heard(soul_id, &asked, now);
        }
    }
}

/// Whether `ev` reports daily token budget exhaustion (`TurnFailure` or `turn.failed` marker).
pub(super) fn is_budget_exhausted_event(ev: &EventRecord) -> bool {
    match (&ev.kind, &ev.detail) {
        (EventKind::Failure, Some(monoharness_core::EventDetail::Failure { detail, .. })) => {
            detail.to_ascii_lowercase().contains("budget")
        }
        (EventKind::Verdict, _) => turn_marker(ev, "turn.failed").is_some_and(|data| {
            matches!(
                data["reason"].as_str(),
                Some("budget_exhausted" | "daily_token_budget_exhausted")
            )
        }),
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BudgetScope {
    App,
    Assistant,
}

/// Picks whichever daily token cap is tighter: exhausted first, otherwise smaller headroom.
pub(super) fn effective_budget(
    app: &DailyBudgetTracker,
    own: &DailyBudgetTracker,
    now: Time,
) -> (u64, Option<u64>, BudgetScope) {
    let (app_used, app_limit) = app.snapshot(now);
    let (own_used, own_limit) = own.snapshot(now);
    match (app_limit, own_limit) {
        (None, None) => (app_used, None, BudgetScope::App),
        (Some(_), None) => (app_used, app_limit, BudgetScope::App),
        (None, Some(_)) => (own_used, own_limit, BudgetScope::Assistant),
        (Some(al), Some(ol)) => {
            let app_out = app_used >= al;
            let own_out = own_used >= ol;
            if own_out && !app_out {
                (own_used, Some(ol), BudgetScope::Assistant)
            } else if app_out {
                (app_used, Some(al), BudgetScope::App)
            } else if ol.saturating_sub(own_used) < al.saturating_sub(app_used) {
                (own_used, Some(ol), BudgetScope::Assistant)
            } else {
                (app_used, Some(al), BudgetScope::App)
            }
        }
    }
}

/// Maps `(app, own)` onto Valve's single `daily_tokens_used` input so Valve blocks iff either
/// the whole-app cap or the assistant's own cap is reached.
pub(super) fn valve_budget_used(
    app: &DailyBudgetTracker,
    own: &DailyBudgetTracker,
    valve_limit: Option<u64>,
    now: Time,
) -> u64 {
    let (eff_used, eff_limit, _) = effective_budget(app, own, now);
    let Some(vl) = valve_limit else {
        return eff_used;
    };
    if eff_limit.is_some_and(|l| eff_used >= l) {
        vl.max(eff_used)
    } else {
        eff_used.min(vl.saturating_sub(1))
    }
}

fn post_owner_budget_notice(
    soul: &mut Soul,
    ctx: &OwnerTaskContext,
    owner_actor: &ActorId,
    text: String,
    now: Time,
) {
    let soul_id = soul.core.state().soul_actor_id.as_str().to_owned();
    let place = format!("web:{soul_id}");
    let item = SeedSessionMessage {
        role: "assistant".to_owned(),
        text,
        timestamp_ms: now.as_millis(),
        untrusted: false,
        source: None,
    };
    let res = super::memory_admin::seed_session_messages_on_core(
        &mut soul.core,
        &soul_id,
        &place,
        owner_actor,
        &[item],
    );
    if let Ok(written) = res
        && written > 0
    {
        let seq = soul.core.state().last_seq.as_u64();
        super::publish_soul_seq(&ctx.event_seqs, &ctx.souls_changed, &soul_id, seq);
    }
}

/// Seeds a once-per-`(utc_day, limit)` notice into `web:{default_soul}` when the whole-app
/// daily token cap crosses 80% or 100%.
pub(super) fn seed_app_budget_threshold_notice(
    soul: &mut Soul,
    ctx: &OwnerTaskContext,
    owner_actor: &ActorId,
    now: Time,
) {
    let Some(threshold) = ctx.budget.take_threshold_notice(now) else {
        return;
    };
    let tz = ctx.base_config.soul.timezone.as_str();
    let (_, reset_local) = crate::notices::format_budget_reset(now.as_millis(), tz);
    let text = match threshold {
        crate::provider::BudgetThreshold::Warning80 { used, limit } => {
            crate::notices::render_budget_warning(&soul.language, used, limit, &reset_local)
        }
        crate::provider::BudgetThreshold::Exhausted { used, limit } => {
            crate::notices::render_budget_exhausted_owner(&soul.language, used, limit, &reset_local)
        }
    };
    post_owner_budget_notice(soul, ctx, owner_actor, text, now);
}

fn assistant_display_name(ctx: &OwnerTaskContext, soul_id: &str) -> String {
    if ctx.soul_data_root.as_os_str().is_empty() {
        return soul_id.to_owned();
    }
    crate::souls::SoulRegistry::load_readonly(&ctx.soul_data_root)
        .soul_record(soul_id)
        .map(|rec| rec.display_name)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| soul_id.to_owned())
}

/// Seeds a once-per-`(utc_day, limit)` notice into `web:{soul_id}` when that assistant's own
/// `limits.daily_token_budget` crosses 80% or 100%.
pub(super) fn seed_budget_threshold_notice(
    soul: &mut Soul,
    ctx: &OwnerTaskContext,
    owner_actor: &ActorId,
    now: Time,
) {
    let Some(threshold) = soul.budget.take_threshold_notice(now) else {
        return;
    };
    let soul_id = soul.core.state().soul_actor_id.as_str().to_owned();
    let assistant = assistant_display_name(ctx, &soul_id);
    let tz = ctx.base_config.soul.timezone.as_str();
    let (_, reset_local) = crate::notices::format_budget_reset(now.as_millis(), tz);
    let text = match threshold {
        crate::provider::BudgetThreshold::Warning80 { used, limit } => {
            crate::notices::render_assistant_budget_warning(
                &soul.language,
                &assistant,
                used,
                limit,
                &reset_local,
            )
        }
        crate::provider::BudgetThreshold::Exhausted { used, limit } => {
            crate::notices::render_assistant_budget_exhausted_owner(
                &soul.language,
                &assistant,
                used,
                limit,
                &reset_local,
            )
        }
    };
    post_owner_budget_notice(soul, ctx, owner_actor, text, now);
}

/// Handles budget exhaustion on an external chat place without leaking internal token budget
/// details to guests. Returns `Some(text)` when a notice should be sent to `ev.place`.
fn budget_fallback_text(
    ctx: &mut OwnerTaskContext,
    (soul_id, soul_language): (&str, &str),
    owner_actor: Option<&ActorId>,
    budget: &DailyBudgetTracker,
    place: &PlaceId,
    target_actor: &ActorId,
    now: Time,
) -> Option<String> {
    if owner_actor.is_some_and(|oa| oa == target_actor) {
        let (used, limit, scope) = effective_budget(&ctx.budget, budget, now);
        let (_, reset_local) =
            crate::notices::format_budget_reset(now.as_millis(), &ctx.base_config.soul.timezone);
        return Some(match scope {
            BudgetScope::App => crate::notices::render_budget_exhausted_owner(
                soul_language,
                used,
                limit.unwrap_or(used),
                &reset_local,
            ),
            BudgetScope::Assistant => {
                let assistant = assistant_display_name(ctx, soul_id);
                crate::notices::render_assistant_budget_exhausted_owner(
                    soul_language,
                    &assistant,
                    used,
                    limit.unwrap_or(used),
                    &reset_local,
                )
            }
        });
    }
    let reset_ms = crate::notices::next_utc_midnight_ms(now.as_millis());
    match ctx.owed.hold_for_budget(soul_id, place, reset_ms) {
        super::owed::Failed::StillWaiting => None,
        super::owed::Failed::ComesLater | super::owed::Failed::GivenUp => Some(
            crate::notices::render_notice(
                soul_language,
                crate::notices::GatewayNoticeKind::AnswersLater,
            )
            .to_owned(),
        ),
    }
}

/// Delivers concise, rate-limited user-visible fallback notices on external messaging channels
/// when a guest DM is refused at the inbound door, a model/turn `Failure` occurs, or a Core/Valve
/// door refuses `chat.speak` without any reply being dispatched in that turn.
#[allow(clippy::too_many_arguments)]
pub(super) fn maybe_send_user_visible_fallbacks(
    ctx: &mut OwnerTaskContext,
    (soul_id, soul_language): (&str, &str),
    owner_actor: Option<&ActorId>,
    budget: &DailyBudgetTracker,
    last_error: Option<&str>,
    is_digest_turn: bool,
    new_events: &[EventRecord],
    effects: &[Effect],
    now: Time,
) {
    use monoharness_core::{DoorKind, EventDetail, EventKind};
    use monoharness_protocol::ReceiptOutcome;

    if new_events.is_empty() {
        return;
    }

    let dispatched_speak = effects.iter().any(|e| {
        matches!(
            e,
            Effect::Dispatch(a) if a.capability_id.as_str() == "chat.speak"
        )
    });
    // The turn goes on with a message that came during the failed call.
    let asks_again = effects.iter().any(|e| matches!(e, Effect::Model { .. }));
    let mut notified_places: std::collections::BTreeSet<monoharness_protocol::PlaceId> =
        std::collections::BTreeSet::new();

    for ev in new_events {
        if app_was_away(ev, new_events) {
            // Nothing can be said there now. The answer comes once the app is back.
            ctx.owed.app_was_away(soul_id, &ev.place, now);
            continue;
        }
        if !ctx.router.is_external_chat_place(Some(soul_id), &ev.place) {
            continue;
        }
        let target_actor = ev
            .audience
            .members
            .iter()
            .find(|a| a.as_str() != "soul" && a.as_str() != "core" && a.as_str() != soul_id)
            .cloned()
            .unwrap_or_else(|| ev.origin_actor.actor_id().clone());

        match (&ev.kind, &ev.detail) {
            (
                EventKind::DoorVerdict,
                Some(EventDetail::DoorVerdict {
                    door: DoorKind::Inbound,
                    verdict,
                    ..
                }),
            ) if (verdict == "refuse: unknown_audience"
                || verdict == "refuse: agent_not_permitted")
                && !ev.place.as_str().contains(":group:") =>
            {
                // Non-owner messages through a link are silently ignored with no reply sent.
                let _ = (&mut ctx.guest_notice_cooldown, soul_language);
            }
            (EventKind::Failure, Some(EventDetail::Failure { detail, .. }))
                if !dispatched_speak
                    && !asks_again
                    && !is_digest_turn
                    && detail != crate::provider::CANCELLED_BY_OWNER
                    && notified_places.insert(ev.place.clone()) =>
            {
                use super::owed::Failed;
                let text = if detail.to_ascii_lowercase().contains("budget") {
                    let Some(t) = budget_fallback_text(
                        ctx,
                        (soul_id, soul_language),
                        owner_actor,
                        budget,
                        &ev.place,
                        &target_actor,
                        now,
                    ) else {
                        continue;
                    };
                    t
                } else {
                    let kind = match ctx.owed.failed(soul_id, &ev.place, now) {
                        Failed::ComesLater => crate::notices::GatewayNoticeKind::AnswersLater,
                        Failed::StillWaiting => continue,
                        Failed::GivenUp => crate::notices::GatewayNoticeKind::ModelFailure,
                    };
                    crate::notices::render_notice(soul_language, kind).to_owned()
                };
                ctx.router
                    .spawn_direct_reply(Some(soul_id), ev.place.clone(), target_actor, text);
            }
            (
                EventKind::Receipt,
                Some(EventDetail::Receipt {
                    capability_id,
                    outcome: ReceiptOutcome::Refused,
                    ..
                }),
            ) if !dispatched_speak
                && ev.actor.as_str() == "core"
                && capability_id.as_str() == "chat.speak"
                && notified_places.insert(ev.place.clone()) =>
            {
                ctx.router.spawn_direct_reply(
                    Some(soul_id),
                    ev.place.clone(),
                    target_actor,
                    crate::notices::render_notice(
                        soul_language,
                        crate::notices::GatewayNoticeKind::DeliveryFailure,
                    )
                    .to_owned(),
                );
            }
            (EventKind::Verdict, _)
                if !dispatched_speak
                    && turn_marker(ev, "turn.failed").is_some_and(|data| {
                        let reason = data["reason"].as_str().unwrap_or_default();
                        reason == "no_progress"
                            || reason.starts_with("repeated_refusal")
                            || reason == "budget_exhausted"
                            || reason == "daily_token_budget_exhausted"
                    })
                    && notified_places.insert(ev.place.clone()) =>
            {
                let is_budget = turn_marker(ev, "turn.failed").is_some_and(|data| {
                    matches!(
                        data["reason"].as_str(),
                        Some("budget_exhausted" | "daily_token_budget_exhausted")
                    )
                });
                let text = if is_budget {
                    let Some(t) = budget_fallback_text(
                        ctx,
                        (soul_id, soul_language),
                        owner_actor,
                        budget,
                        &ev.place,
                        &target_actor,
                        now,
                    ) else {
                        continue;
                    };
                    t
                } else {
                    crate::notices::render_gave_up(soul_language, last_error)
                };
                ctx.router
                    .spawn_direct_reply(Some(soul_id), ev.place.clone(), target_actor, text);
            }
            _ => {}
        }
    }
}

pub(super) fn seed_budget_from_events(
    budget: &DailyBudgetTracker,
    events: &[EventRecord],
    now: Time,
) {
    let today = now.as_millis() / 86_400_000;
    let tasks: std::collections::BTreeMap<u64, ActionId> = events
        .iter()
        .filter_map(|ev| Some((ev.id.as_u64(), ev.place.task()?)))
        .collect();
    for ev in events {
        if ev.kind != EventKind::ModelCall {
            continue;
        }
        let Ok(rec) = serde_json::from_slice::<PersistedModelUsage>(ev.payload.as_bytes()) else {
            continue;
        };
        // Cancelled calls never entered the live tracker; failed calls without tokens did not either.
        if rec.timestamp_ms / 86_400_000 != today
            || rec.outcome == "cancelled"
            || (rec.outcome == "failed" && rec.total_tokens == 0)
        {
            continue;
        }
        let purpose = purpose_from_name(&rec.purpose).unwrap_or(ModelPurpose::Reason);
        let usage = TokenUsage {
            input_tokens: rec.input_tokens,
            output_tokens: rec.output_tokens,
            cached_tokens: rec.cached_tokens,
            reasoning_tokens: rec.reasoning_tokens,
            total_tokens: rec.total_tokens,
        };
        let _ = budget.record_call(
            Time::from_millis(rec.timestamp_ms),
            purpose,
            &UsedRoute {
                provider: rec.provider,
                alias: rec.model,
                upstream_model: rec.upstream_model,
            },
            Some(usage),
        );
        if let Some(task) = tasks.get(&rec.request_id) {
            budget.charge_task(Time::from_millis(rec.timestamp_ms), task, rec.total_tokens);
        }
    }
}

/// Seeds the whole-app tracker and every assistant's own tracker once at startup from all
/// assistant event logs on disk (including tombstoned directories so deleted assistants' usage
/// today does not vanish on restart).
pub(super) fn seed_app_and_soul_budgets(
    app: &DailyBudgetTracker,
    soul_budgets: &SoulBudgets,
    default_events: &[EventRecord],
    data_root: &std::path::Path,
    now: Time,
) -> DailyBudgetTracker {
    let reg = (!data_root.as_os_str().is_empty())
        .then(|| crate::souls::SoulRegistry::load_readonly(data_root));
    let own_limit = |sid: &str| {
        reg.as_ref()
            .and_then(|r| r.soul_record(sid))
            .filter(|rec| rec.state != "tombstoned")
            .and_then(|rec| super::soul::soul_own_daily_token_budget(&rec))
    };
    let default_id = crate::souls::DEFAULT_SOUL_ID;
    let default_budget = {
        let mut guard = soul_budgets.lock_unpoisoned("soul budgets lock");
        guard
            .entry(default_id.to_owned())
            .or_insert_with(|| DailyBudgetTracker::new(now, None))
            .clone()
    };
    default_budget.set_limit(own_limit(default_id));
    seed_budget_from_events(&default_budget, default_events, now);
    seed_budget_from_events(app, default_events, now);

    let souls_dir = data_root.join("souls");
    if !data_root.as_os_str().is_empty()
        && let Ok(entries) = std::fs::read_dir(&souls_dir)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(sid) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
                continue;
            };
            if sid.is_empty() || sid == default_id {
                continue;
            }
            let Ok(store) =
                monoharness_store::SegmentedStore::open(monoharness_store::StoreConfig::new(path))
            else {
                continue;
            };
            let events = store.read_in_order(None, usize::MAX).unwrap_or_default();
            seed_budget_from_events(app, &events, now);
            let sb = {
                let mut guard = soul_budgets.lock_unpoisoned("soul budgets lock");
                guard
                    .entry(sid.clone())
                    .or_insert_with(|| DailyBudgetTracker::new(now, None))
                    .clone()
            };
            sb.set_limit(own_limit(&sid));
            seed_budget_from_events(&sb, &events, now);
        }
    }
    default_budget
}

pub(super) fn persist_model_usage(
    core: &mut SoulCore,
    ctx: &OwnerTaskContext,
    usage: PersistedModelUsage,
) {
    let Ok(bytes) = serde_json::to_vec(&usage) else {
        return;
    };
    let soul = core.state().soul_actor_id.as_str().to_owned();
    let request = core.store().get(EventId::new(usage.request_id));
    if let Some(task) = request.ok().flatten().and_then(|event| event.place.task()) {
        let budget = {
            let budgets = ctx.soul_budgets.lock_unpoisoned("soul budgets lock");
            budgets.get(&soul).cloned()
        };
        let at = Time::from_millis(usage.timestamp_ms);
        let app_used_up = ctx.budget.charge_task(at, &task, usage.total_tokens);
        let own_used_up = budget.is_some_and(|b| b.charge_task(at, &task, usage.total_tokens));
        if (app_used_up || own_used_up)
            && let Err(err) =
                ctx.ingress
                    .try_submit_for_soul(Some(soul), Input::AskForReport { task }, None)
        {
            ctx.diagnostics.log(
                ctx.clock.now(),
                LogLevel::Warn,
                "gateway.budget",
                &format!("could not ask a task for its report: {err}"),
            );
        }
    }
    let rec = EventRecord::new_root(
        EventKind::ModelCall,
        Time::from_millis(usage.timestamp_ms),
        ActorId::new("gateway"),
        PlaceId::new("gateway:model"),
        Audience::new([core.state().soul_actor_id.clone()]),
        OriginActor::new(core.state().soul_actor_id.clone()),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(bytes),
        Vec::new(),
        None,
    );
    if let Err(err) = core.store_mut().append(rec) {
        ctx.diagnostics.log(
            ctx.clock.now(),
            LogLevel::Error,
            "gateway.budget",
            &format!("failed to persist model usage event: {err}"),
        );
    }
}

pub(super) fn persist_usage_to_bundles(
    souls: &mut std::collections::BTreeMap<String, Soul>,
    ctx: &OwnerTaskContext,
    usage: PersistedModelUsage,
) {
    let sid = usage
        .soul_id
        .clone()
        .unwrap_or_else(|| crate::souls::DEFAULT_SOUL_ID.to_owned());
    let now = ctx.clock.now();
    match souls.get_mut(&sid) {
        Some(soul) => {
            persist_model_usage(&mut soul.core, ctx, usage);
            if let Some(owner_actor) = soul.doors.owner() {
                seed_budget_threshold_notice(soul, ctx, &owner_actor, now);
            }
        }
        None => {
            ctx.diagnostics.log(
                now,
                LogLevel::Warn,
                "gateway.budget",
                &format!("discarding model usage for unknown soul {sid}"),
            );
        }
    }
    if let Some(default_soul) = souls.get_mut(crate::souls::DEFAULT_SOUL_ID)
        && let Some(owner_actor) = default_soul.doors.owner()
    {
        seed_app_budget_threshold_notice(default_soul, ctx, &owner_actor, now);
    }
}

pub(super) fn drain_pending_usage(
    souls: &mut std::collections::BTreeMap<String, Soul>,
    ctx: &mut OwnerTaskContext,
) {
    while let Ok(usage) = ctx.usage_rx.try_recv() {
        persist_usage_to_bundles(souls, ctx, usage);
    }
}

pub(super) fn checkpoint_all_bundle_wals(souls: &mut std::collections::BTreeMap<String, Soul>) {
    for soul in souls.values_mut() {
        let _ = soul.core.store_mut().checkpoint_wal();
    }
}

const RECENT_OTHER_MS: u64 = 5 * 60 * 1_000;

/// Returns whether an answer to `root` in a group should quote `root` by default:
/// - somebody else wrote after `root`,
/// - the assistant itself wrote (`chat.speak` or `from_me`) after `root`, or
/// - somebody else (not a reaction) wrote within 5 minutes before `root`.
fn should_default_group_reply_to(
    tail: &[monoharness_core::EventRecord],
    root: &monoharness_core::EventRecord,
    soul_id: &str,
    current_action_id: &monoharness_protocol::ActionId,
) -> bool {
    let root_ms = root.timestamp_ms.as_millis();
    tail.iter().any(|ev| {
        if ev.kind == EventKind::Action {
            return ev.seq > root.seq
                && matches!(
                    &ev.detail,
                    Some(monoharness_core::EventDetail::Action {
                        action_id,
                        capability_id,
                        ..
                    }) if capability_id.as_str() == "chat.speak" && action_id != current_action_id
                );
        }
        if ev.kind != EventKind::Percept {
            return false;
        }
        let parsed = serde_json::from_slice::<serde_json::Value>(ev.payload.as_bytes()).ok();
        let is_from_me = parsed.as_ref().is_some_and(|v| v["from_me"] == true);
        let is_reaction = parsed.as_ref().is_some_and(|v| v["type"] == "reaction");
        if ev.seq > root.seq {
            (ev.actor != root.actor && ev.actor.as_str() != soul_id) || is_from_me
        } else if ev.seq < root.seq {
            ev.actor != root.actor
                && ev.actor.as_str() != soul_id
                && !is_from_me
                && !is_reaction
                && root_ms.saturating_sub(ev.timestamp_ms.as_millis()) <= RECENT_OTHER_MS
        } else {
            false
        }
    })
}

/// Quotes the message a group turn answers when others wrote nearby, or the assistant spoke since,
/// and the model omitted `reply_to_message_id`. Leaves explicit model choices, 1:1 chats, and
/// non-quoting apps alone.
fn maybe_default_group_reply_to(
    action: &mut monoharness_protocol::Action,
    soul: &Soul,
    soul_id: &str,
    turn_root: monoharness_protocol::EventId,
    turn_place: &monoharness_protocol::PlaceId,
    kind: crate::waist2::ReplyToKind,
) {
    let Ok(Some(root)) = soul.core.store().get(turn_root) else {
        return;
    };
    let Ok(root_json) = serde_json::from_slice::<serde_json::Value>(root.payload.as_bytes()) else {
        return;
    };
    if !matches!(root_json["chat_kind"].as_str(), Some("group" | "channel")) {
        return;
    }
    let Some(msg_id) = root_json["message_id"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| root_json["message_id"].as_i64().map(|n| n.to_string()))
    else {
        return;
    };
    let tail = soul
        .core
        .store()
        .read_place_tail(
            turn_place,
            &[EventKind::Percept, EventKind::Action],
            None,
            64,
        )
        .unwrap_or_default();
    if !should_default_group_reply_to(&tail, &root, soul_id, &action.action_id) {
        return;
    }
    let quote_val = match kind {
        crate::waist2::ReplyToKind::String => serde_json::Value::String(msg_id),
        crate::waist2::ReplyToKind::Integer => match msg_id.parse::<i64>() {
            Ok(n) => serde_json::json!(n),
            Err(_) => return,
        },
    };
    let raw = String::from_utf8_lossy(action.payload.as_bytes());
    let updated = apply_default_reply_to(&raw, quote_val);
    if let Some(bytes) = updated {
        action.payload = monoharness_protocol::OpaquePayload::from_bytes(bytes);
    }
}

pub(super) fn apply_default_reply_to(raw: &str, quote_val: serde_json::Value) -> Option<Vec<u8>> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{')
        && let Ok(mut obj) = serde_json::from_str::<serde_json::Value>(trimmed)
        && obj.get("text").is_some_and(serde_json::Value::is_string)
    {
        let already_set = match obj.get("reply_to_message_id") {
            Some(serde_json::Value::String(s)) => !s.trim().is_empty(),
            Some(serde_json::Value::Null) | None => false,
            Some(_) => true,
        };
        if already_set {
            return None;
        }
        obj["reply_to_message_id"] = quote_val;
        return serde_json::to_vec(&obj).ok();
    }
    if trimmed.is_empty() {
        return None;
    }
    serde_json::to_vec(&serde_json::json!({
        "text": raw,
        "reply_to_message_id": quote_val,
    }))
    .ok()
}

/// Gives `action` to the body that runs it, with the turn it belongs to and who started that turn.
pub(super) fn send_action(
    soul: &Soul,
    ctx: &mut OwnerTaskContext,
    mut action: monoharness_protocol::Action,
) {
    let soul_id = soul.core.state().soul_actor_id.as_str().to_owned();
    let turn = soul.core.turn_of_action(&action.action_id);
    if action.capability_id.as_str() == "chat.speak"
        && let Some(turn) = &turn
        && action.places.first() == Some(&turn.place)
        && let Some(kind) = ctx.router.reply_to_kind(Some(&soul_id), &turn.place)
    {
        maybe_default_group_reply_to(&mut action, soul, &soul_id, turn.root, &turn.place, kind);
    }
    if action.capability_id.as_str() == "chat.speak"
        && let (Some(turn), Some(place)) = (&turn, action.places.first())
        && turn.place != *place
    {
        let key = (soul_id.clone(), action.action_id.clone());
        ctx.written_elsewhere.insert(key, action.clone());
    }
    if crate::concierge::needs_provenance(action.capability_id.as_str()) {
        let origin = action.origin_actor.actor_id();
        // A schedule also writes in the owner's name.
        let is_scheduled = |root| {
            let root = soul.core.store().get(root).ok().flatten();
            root.is_some_and(|root| {
                let text = String::from_utf8_lossy(root.payload.as_bytes());
                crate::concierge::fired_schedule(&text).is_some()
            })
        };
        let from_person = turn.as_ref().is_some_and(|t| {
            t.cause == monoharness_core::TurnCause::Person && !is_scheduled(t.root)
        });
        ctx.router.record_action_provenance(
            action.action_id.clone(),
            crate::waist2::ActionProvenance {
                taint: action.taint,
                origin_actor: origin.clone(),
                soul_id: soul_id.clone(),
                place: turn
                    .as_ref()
                    .map(|t| t.place.as_str().to_owned())
                    .unwrap_or_default(),
                turn_id: turn.as_ref().map(|t| t.id.clone()),
                from_person_turn: from_person && !soul.core.state().is_automated_actor(origin),
                is_handed_for_owner: turn.as_ref().is_some_and(|turn| {
                    turn.is_trusted && crate::channels::is_pair_place(turn.place.as_str())
                }),
            },
        );
    }
    let asked = action.origin_actor.actor_id();
    let is_somebody_else = !matches!(asked.as_str(), "core" | "soul") && asked.as_str() != soul_id;
    let on_behalf = (soul.doors.shown_by(&action)).or_else(|| {
        let person = if !is_somebody_else {
            None
        } else if !soul.core.state().is_automated_actor(asked) {
            Some(asked.clone())
        } else {
            // Another assistant that passes on what the owner wants works with the owner's files.
            let is_for_owner = turn.as_ref().is_some_and(|turn| turn.is_trusted);
            is_for_owner.then(|| soul.doors.owner()).flatten()
        };
        person.map(|person| crate::waist2::OnBehalf {
            person,
            holder: None,
        })
    });
    let origin_place = turn.as_ref().map(|t| t.place.as_str().to_owned());
    ctx.router.spawn_dispatch_action_in_place(
        action,
        Some(soul_id),
        turn.map(|t| t.id),
        origin_place,
        on_behalf,
    );
}

pub(super) fn dispatch_step_effects(
    soul: &mut Soul,
    ctx: &mut OwnerTaskContext,
    wake_coord: &mut WakeCoordinator,
    effects: Vec<Effect>,
    finished_wake: Option<EventId>,
    now: Time,
) {
    let finished_key = finished_wake.and_then(|req_id| {
        let key = wake_coord.request_to_key.remove(&req_id)?;
        Some((req_id, key))
    });

    for effect in effects {
        match effect {
            Effect::Model { purpose, plan } => {
                if purpose != ModelPurpose::Reason {
                    spawn_model_effect(&soul.core, ctx, purpose, plan);
                    continue;
                }
                let Some(key) = wake_key_for_plan(&plan) else {
                    spawn_model_effect(&soul.core, ctx, purpose, plan);
                    continue;
                };
                let should_debounce = ctx.burst_debounce_ms > 0
                    && ctx.router.is_external_chat_place(
                        Some(soul.core.state().soul_actor_id.as_str()),
                        &key.0,
                    )
                    && is_percept_trigger(&soul.core, &plan);
                let slot = wake_coord.slots.entry(key.clone()).or_default();
                let is_chain_continuation =
                    finished_key.as_ref().is_some_and(|(fin_id, fin_key)| {
                        fin_key == &key && slot.active_request_id == Some(*fin_id)
                    });
                if is_chain_continuation {
                    slot.active_request_id = plan.trigger_event_id;
                    if let Some(rid) = plan.trigger_event_id {
                        wake_coord.request_to_key.insert(rid, key);
                    }
                    spawn_model_effect(&soul.core, ctx, purpose, plan);
                } else if slot.active_request_id.is_some() {
                    // One call at a time for a (place, audience).
                    slot.waiting.push_back(plan);
                } else if should_debounce {
                    slot.waiting.push_back(plan);
                    slot.slide_debounce(ctx.burst_debounce_ms, ctx.burst_max_wait_ms, now);
                } else if slot.waiting.is_empty() {
                    slot.active_request_id = plan.trigger_event_id;
                    if let Some(rid) = plan.trigger_event_id {
                        wake_coord.request_to_key.insert(rid, key);
                    }
                    spawn_model_effect(&soul.core, ctx, purpose, plan);
                } else {
                    slot.waiting.push_back(plan);
                    wake_coord.send_next(soul, ctx, &key, now);
                }
            }
            Effect::Dispatch(action) => {
                // Drop any assistant reply that raced with the owner taking over the chat, and
                // settle it with a refusal receipt so no turn stays open and catch-up can answer.
                if action.capability_id.as_str() == "chat.speak"
                    && action.places.iter().any(|p| {
                        crate::concierge::chats::is_connected_app(p.as_str())
                            && soul.doors.takeover_for(p, now).is_some()
                    })
                {
                    let refusal = crate::seams::refusal(
                        &action.action_id,
                        &action.capability_id,
                        "owner_is_talking",
                        "owner holds this conversation".to_owned(),
                        action.h_act.clone(),
                        now,
                    );
                    let origin_soul = soul.core.state().soul_actor_id.as_str().to_owned();
                    if let Err(err) = ctx.ingress.try_submit_for_soul(
                        Some(origin_soul),
                        Input::Receipt(refusal),
                        None,
                    ) {
                        ctx.diagnostics.log(
                            now,
                            LogLevel::Warn,
                            "gateway.takeover",
                            &format!("failed to settle dropped reply {}: {err}", action.action_id),
                        );
                    }
                    ctx.diagnostics.log(
                        now,
                        LogLevel::Info,
                        "gateway.takeover",
                        &format!(
                            "dropped in-flight reply {} while owner holds chat",
                            action.action_id
                        ),
                    );
                    continue;
                }
                index_insert(
                    &mut ctx.action_owners,
                    action.action_id.clone(),
                    soul.core.state().soul_actor_id.as_str(),
                    action.h_act.as_ref().map(|h| h.as_str().to_owned()),
                );
                send_action(soul, ctx, action);
            }
            Effect::Cancel { action_id } => {
                soul.doors.withdraw_approval(&action_id);
                ctx.router.spawn_cancel_action(action_id);
            }
            Effect::AskOutcome(actions) => {
                let origin_soul = soul.core.state().soul_actor_id.as_str().to_owned();
                ctx.router.spawn_ask_outcome(actions, origin_soul);
            }
        }
    }

    if let Some((fin_id, key)) = finished_key
        && let Some(slot) = wake_coord.slots.get_mut(&key)
        && slot.active_request_id == Some(fin_id)
    {
        slot.active_request_id = None;
        wake_coord.send_next(soul, ctx, &key, now);
    }
}

/// Brings a plan up to date that had to wait. `false` when it must not be sent: its turn has
/// ended, or the context door refuses it now, which ends the turn.
pub(super) fn refresh_waiting_plan(
    soul: &mut Soul,
    ctx: &mut OwnerTaskContext,
    plan: &mut ContextPlan,
    now: Time,
) -> bool {
    let item_audiences = match soul.core.refresh_waiting_plan(plan, now) {
        Ok(Some(audiences)) => audiences,
        Ok(None) => return false,
        Err(_) => return true,
    };
    soul.doors.observe_item_audiences(&item_audiences);
    let door_decision = soul.doors.context(plan);
    plan.refresh_static_prefix_digest();
    match door_decision {
        DoorDecision::Allow => true,
        DoorDecision::Strip { removed_ids, .. } => {
            plan.items.retain(|id| !removed_ids.contains(id));
            for section in [
                &mut plan.sections.recalled,
                &mut plan.sections.transcript,
                &mut plan.sections.coalesced_triggers,
            ] {
                section.retain(|s| s.event_id.is_none_or(|id| !removed_ids.contains(&id)));
            }
            plan.refresh_static_prefix_digest();
            true
        }
        DoorDecision::Hold { .. } | DoorDecision::Refuse { .. } => {
            let soul_id = soul.core.state().soul_actor_id.as_str().to_owned();
            fail_request(ctx, &soul_id, plan, "context refused");
            false
        }
    }
}

/// Tells the core that the model is not asked for `plan`.
pub(super) fn fail_request(
    ctx: &OwnerTaskContext,
    soul_id: &str,
    plan: &ContextPlan,
    reason: &str,
) {
    let failure = Input::ModelFailure {
        request_id: plan.trigger_event_id.unwrap_or(EventId::new(0)),
        reason: reason.to_owned(),
    };
    if let Err(err) = ctx
        .ingress
        .try_submit_for_soul(Some(soul_id.to_owned()), failure, None)
    {
        ctx.diagnostics.log(
            ctx.clock.now(),
            LogLevel::Error,
            "gateway.model",
            &format!("failed to enqueue soul model failure into ingress: {err}"),
        );
    }
}

pub(super) fn derive_wake_hint<S: Store>(
    core: &Core<S>,
    input: &Input,
) -> monoharness_valve::WakeDispatchHint {
    use monoharness_core::TurnCause;
    let state = core.state();
    // What assistants say to each other in a channel or a pair has limits of its own.
    let limits_itself = |place: &PlaceId| crate::channels::is_group_place(place.as_str());
    let automated_turns = |place: &PlaceId| {
        let turns = state.consecutive_automated_turns_by_place.get(place);
        turns.copied().unwrap_or(0)
    };
    match input {
        Input::Percept(percept) => {
            let is_automated =
                state.is_automated_actor(&percept.actor) && !limits_itself(&percept.place);
            let chain_wakes = if is_automated {
                automated_turns(&percept.place)
            } else {
                0
            };
            monoharness_valve::WakeDispatchHint {
                is_proactive_notification: is_automated,
                is_single_shot_promise: false,
                is_recurrence_monitor: false,
                chain_wakes,
            }
        }
        Input::ModelResult { request_id, .. }
        | Input::ClassifyResult { request_id, .. }
        | Input::ModelFailure { request_id, .. } => {
            match core.turn_cause_and_place_for_request(*request_id) {
                Some((TurnCause::Proactive, _)) => monoharness_valve::WakeDispatchHint {
                    is_proactive_notification: true,
                    is_single_shot_promise: false,
                    is_recurrence_monitor: true,
                    chain_wakes: 0,
                },
                Some((TurnCause::AutomatedPeer, place)) if limits_itself(&place) => {
                    monoharness_valve::WakeDispatchHint::default()
                }
                Some((TurnCause::AutomatedPeer, place)) => monoharness_valve::WakeDispatchHint {
                    is_proactive_notification: true,
                    is_single_shot_promise: false,
                    is_recurrence_monitor: false,
                    chain_wakes: automated_turns(&place),
                },
                Some((TurnCause::Requested, _)) => monoharness_valve::WakeDispatchHint {
                    is_proactive_notification: false,
                    is_single_shot_promise: true,
                    is_recurrence_monitor: false,
                    chain_wakes: 0,
                },
                Some((TurnCause::Digest | TurnCause::Person, _)) | None => {
                    monoharness_valve::WakeDispatchHint::default()
                }
            }
        }
        Input::Receipt(_)
        | Input::CancelAction { .. }
        | Input::CancelTurn { .. }
        | Input::AskForReport { .. }
        | Input::RecordTurnView { .. }
        | Input::ResumeTurns { .. }
        | Input::Tick
        | Input::Identity(_)
        | Input::BodyState(_)
        | Input::ActorFacts(_) => monoharness_valve::WakeDispatchHint::default(),
    }
}

pub(super) fn spawn_model_effect(
    core: &SoulCore,
    ctx: &OwnerTaskContext,
    purpose: ModelPurpose,
    plan: ContextPlan,
) {
    let soul_id = core.state().soul_actor_id.clone();
    let prepared =
        ctx.model_exec
            .prepare_request_for_soul(soul_id.as_str(), purpose, &plan, core.store());
    let Some(mut req) = prepared else {
        fail_request(ctx, soul_id.as_str(), &plan, "soul model route unavailable");
        return;
    };
    // Only Reason calls inherit the configured reasoning effort; side calls
    // (classify/consolidate) use the lowest level the route offers (omitted when unknown).
    req.reasoning_effort = if purpose == ModelPurpose::Reason {
        ctx.model_exec.configured_reasoning_effort()
    } else {
        ctx.model_exec
            .live_model()
            .lowest_side_call_effort_for_soul(soul_id.as_str(), purpose)
    };
    let exec = ctx.model_exec.clone();
    let result_soul_id = core.state().soul_actor_id.clone();
    let plan_place = plan.place.clone();
    let ingress = ctx.ingress.clone();
    let diagnostics = ctx.diagnostics.clone();
    let clock = Arc::clone(&ctx.clock);
    tokio::spawn(async move {
        // `None`: the owner cancelled; the cancel path already submitted the failure.
        let input_opt = exec
            .execute_prepared_cancellable_for_soul(req, result_soul_id.as_str(), plan_place)
            .await;
        if let Some(input) = input_opt
            && let Err(err) =
                ingress.try_submit_for_soul(Some(result_soul_id.as_str().to_owned()), input, None)
        {
            diagnostics.log(
                clock.now(),
                LogLevel::Error,
                "gateway.model",
                &format!("failed to enqueue model result into ingress: {err}"),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev_percept(
        seq: u64,
        actor: &str,
        ts_ms: u64,
        payload: serde_json::Value,
    ) -> monoharness_core::EventRecord {
        monoharness_core::EventRecord {
            seq: monoharness_core::LogSeq::new(seq),
            id: monoharness_protocol::EventId::new(seq),
            kind: EventKind::Percept,
            actor: monoharness_protocol::ActorId::new(actor),
            place: monoharness_protocol::PlaceId::new("wa:group:1"),
            audience: monoharness_protocol::Audience::new([monoharness_protocol::ActorId::new(
                actor,
            )]),
            timestamp_ms: Time::from_millis(ts_ms),
            taint: monoharness_protocol::Taint::Untrusted,
            payload: monoharness_protocol::OpaquePayload::from_bytes(
                payload.to_string().as_bytes(),
            ),
            detail: None,
            format_version: 1,
            origin_actor: monoharness_protocol::OriginActor::new(
                monoharness_protocol::ActorId::new(actor),
            ),
            caused_by: Vec::new(),
            numeric_features: monoharness_core::NumericFeatures::default(),
            attachments: Vec::new(),
        }
    }

    fn ev_speak(seq: u64, action_id: &str, ts_ms: u64) -> monoharness_core::EventRecord {
        monoharness_core::EventRecord {
            seq: monoharness_core::LogSeq::new(seq),
            id: monoharness_protocol::EventId::new(seq),
            kind: EventKind::Action,
            actor: monoharness_protocol::ActorId::new("soul"),
            place: monoharness_protocol::PlaceId::new("wa:group:1"),
            audience: monoharness_protocol::Audience::new([monoharness_protocol::ActorId::new(
                "soul",
            )]),
            timestamp_ms: Time::from_millis(ts_ms),
            taint: monoharness_protocol::Taint::Trusted,
            payload: monoharness_protocol::OpaquePayload::from_bytes(b"reply"),
            detail: Some(monoharness_core::EventDetail::Action {
                action_id: monoharness_protocol::ActionId::new(action_id),
                capability_id: monoharness_protocol::CapabilityId::new("chat.speak"),
                h_act: None,
                correlation_id: None,
            }),
            format_version: 1,
            origin_actor: monoharness_protocol::OriginActor::new(
                monoharness_protocol::ActorId::new("soul"),
            ),
            caused_by: Vec::new(),
            numeric_features: monoharness_core::NumericFeatures::default(),
            attachments: Vec::new(),
        }
    }

    #[test]
    fn group_reply_quotes_when_other_wrote_within_5m_or_assistant_spoke_since() {
        let cur = monoharness_protocol::ActionId::new("act-cur");
        let base = 1_000_000_u64;
        let root_b = ev_percept(
            10,
            "per_b",
            base,
            serde_json::json!({ "chat_kind": "group", "message_id": "B", "text": "book" }),
        );
        // Other wrote 1s before B (two people asking at once) -> quote B.
        let a_recent = ev_percept(
            9,
            "per_a",
            base - 1_000,
            serde_json::json!({ "chat_kind": "group", "message_id": "A", "text": "book" }),
        );
        assert!(should_default_group_reply_to(
            &[a_recent, root_b.clone()],
            &root_b,
            "soul",
            &cur
        ));

        // Other wrote 6m before B -> no quote.
        let a_old = ev_percept(
            9,
            "per_a",
            base - RECENT_OTHER_MS - 60_000,
            serde_json::json!({ "chat_kind": "group", "message_id": "A", "text": "hi" }),
        );
        assert!(!should_default_group_reply_to(
            &[a_old, root_b.clone()],
            &root_b,
            "soul",
            &cur
        ));

        // Assistant spoke AFTER B (excluding current action) -> quote B.
        let other_speak = ev_speak(11, "act-other", base + 500);
        assert!(should_default_group_reply_to(
            &[root_b.clone(), other_speak],
            &root_b,
            "soul",
            &cur
        ));

        // Current turn's own chat.speak action does not trigger self-quoting.
        let own_speak = ev_speak(11, "act-cur", base + 500);
        assert!(!should_default_group_reply_to(
            &[root_b.clone(), own_speak],
            &root_b,
            "soul",
            &cur
        ));

        // Single person talking to assistant (even after assistant replied earlier) -> no quote.
        let prev_same = ev_percept(
            7,
            "per_b",
            base - 10_000,
            serde_json::json!({ "chat_kind": "group", "message_id": "B0", "text": "hi" }),
        );
        let prev_speak = ev_speak(8, "act-prev", base - 5_000);
        assert!(!should_default_group_reply_to(
            &[prev_same, prev_speak, root_b.clone()],
            &root_b,
            "soul",
            &cur
        ));

        // Reaction from someone else before B does not trigger quoting.
        let react = ev_percept(
            9,
            "per_a",
            base - 1_000,
            serde_json::json!({ "chat_kind": "group", "type": "reaction", "text": "👍" }),
        );
        assert!(!should_default_group_reply_to(
            &[react, root_b.clone()],
            &root_b,
            "soul",
            &cur
        ));

        // from_me percept after B triggers quoting.
        let from_me_after = ev_percept(
            11,
            "owner",
            base + 500,
            serde_json::json!({ "chat_kind": "group", "from_me": true, "text": "ok" }),
        );
        assert!(should_default_group_reply_to(
            &[root_b.clone(), from_me_after],
            &root_b,
            "soul",
            &cur
        ));
    }
}
