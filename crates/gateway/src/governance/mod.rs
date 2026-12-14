//! Governance and observability backend shared by the CLI (`approvals`, `link`, `inspector`,
//! `log`, `replay`, `export-learning`) and the owner's admin methods behind the TUI panels
//! (`/approvals`, `/people`, `/policy`, `/activity`, `/events`, `/status`).
//!
//! Every function here is pure over event slices or the identity log; the admin handlers in
//! this module only read the event log through the owner task and call them. Nothing here
//! writes the live event log: approvals resolve through `approvals.resolve` (the valve path),
//! replay and export run on an in-memory copy.

pub mod activity;
pub mod approvals;
pub mod events;
pub mod export;
pub mod inspector;
pub mod jobs;
pub mod links;

use serde_json::{Value, json};

use crate::owner::{AdminError, ERR_METHOD_NOT_FOUND, GatewayOwner};

pub use activity::{
    ActivityRow, Outcome, activity_rows, activity_rows_with_router, is_adapter_place,
};
pub use approvals::{
    PendingApprovalEntry, build_valve_config, build_valve_snapshot, canonical_h_act_details,
    extract_human_prompt, owner_actor_from_cfg, pending_approvals, pending_approvals_with_router,
    pending_approvals_with_router_for_soul, plugin_for_place, resolve_place_plugin,
};
pub use events::{
    EventFilter, EventRow, ExplainDecision, ReplaySummary, TraceIndex, event_summary,
    explain_decision, filter_events, inspector_trace_events, parse_event_kind, replay_events,
    replay_events_with_seed, trace_events,
};
pub use export::{ExportLearning, JobCtl, build_mem_store, export_learning};
pub use inspector::{CedarRule, PolicyReport, extract_cedar_rule_summaries, policy_report};
pub use jobs::Jobs;

/// Methods served by [`governance_call`] (for docs and tests).
pub const GOVERNANCE_METHODS: &[&str] = &[
    "approvals.list",
    "people.list",
    "people.recent",
    "links.initiate",
    "links.verify",
    "links.unlink",
    "policy.get",
    "events.query",
    "events.explain",
    "events.trace",
    "activity.list",
    "lab.replay",
    "lab.export_learning",
    "lab.job",
    "lab.cancel",
    "memory.inventory",
    "memory.forget",
    "promises.list",
    "policy.inspect",
    "rbac.get",
];

fn p_str<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str)
}

fn p_u64(params: &Value, key: &str) -> Option<u64> {
    params.get(key).and_then(Value::as_u64)
}

fn req_str<'a>(params: &'a Value, key: &str) -> Result<&'a str, AdminError> {
    p_str(params, key)
        .ok_or_else(|| AdminError::invalid_params(format!("missing string param '{key}'")))
}

fn to_json<T: serde::Serialize>(v: &T) -> Result<Value, AdminError> {
    serde_json::to_value(v).map_err(|e| AdminError::server(format!("failed to encode result: {e}")))
}

/// Link changes are owner-only: a request naming an `actor` other than the owner is refused.
/// (The admin socket is owner-only by mode 0600 and `SO_PEERCRED`; an in-process client is the
/// owner. `actor` lets a caller that relays someone else's request be refused explicitly.)
fn require_owner(owner: &GatewayOwner, params: &Value) -> Result<(), AdminError> {
    match p_str(params, "actor") {
        Some(a) if a != owner.owner_actor().as_str() => Err(AdminError::server(format!(
            "only the owner can change links (caller '{a}' is not the owner)"
        ))),
        _ => Ok(()),
    }
}

/// Runs `f` against the running gateway's live [`crate::identity::IdentityResolver`] seam when
/// wired, falling back to opening a standalone resolver from disk only when absent.
fn with_resolver<T>(
    owner: &GatewayOwner,
    cfg: &crate::config::GatewayConfig,
    f: impl FnOnce(&crate::identity::IdentityResolver) -> Result<T, AdminError>,
) -> Result<T, AdminError> {
    if let Some(live) = owner
        .handle()
        .seams()
        .identity
        .as_deref()
        .and_then(crate::seams::IdentitySeam::as_resolver)
    {
        return f(live);
    }
    let fallback = links::open_resolver(cfg, owner.data_dir()).map_err(AdminError::server)?;
    f(&fallback)
}

/// Actor ids linked to `person_actor` (transitive closure over active
/// identity links, undirected), including the person actor itself.
fn linked_actor_ids(
    owner: &GatewayOwner,
    cfg: &crate::config::GatewayConfig,
    person_actor: &monoharness_protocol::ActorId,
) -> Result<Vec<monoharness_protocol::ActorId>, AdminError> {
    with_resolver(owner, cfg, |resolver| {
        let mut set = std::collections::BTreeSet::new();
        set.insert(person_actor.clone());
        let links = resolver.active_links();
        loop {
            let mut grew = false;
            for l in &links {
                if set.contains(&l.from_actor) && set.insert(l.to_actor.clone()) {
                    grew = true;
                }
                if set.contains(&l.to_actor) && set.insert(l.from_actor.clone()) {
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        Ok(set.into_iter().collect())
    })
}

/// Resolves a memory-reset scope to (actor ids, required confirmation).
/// Scope resolution is server-side only; clients never supply actor lists.
async fn resolve_memory_scope(
    owner: &GatewayOwner,
    scope: &str,
    person_actor_id: Option<&str>,
) -> Result<(Vec<monoharness_protocol::ActorId>, String), AdminError> {
    let cfg = owner.config_snapshot();
    match scope {
        "all" => {
            let actors = owner
                .handle()
                .list_store_actors()
                .await
                .map_err(|e| AdminError::server(e.to_string()))?;
            Ok((actors, "RESET".to_owned()))
        }
        "yours" => {
            let me = owner.owner_actor().clone();
            // Unconfigured default installs have no [[person]] for the web/CLI
            // owner (`per_owner`); their own actor id is the ad-hoc scope.
            let actor = cfg
                .persons
                .iter()
                .find(|p| p.actor_id == me)
                .map(|p| p.actor_id.clone())
                .unwrap_or(me);
            Ok((
                linked_actor_ids(owner, &cfg, &actor)?,
                "YOUR DATA".to_owned(),
            ))
        }
        "person" => {
            let pid =
                person_actor_id.ok_or_else(|| AdminError::invalid_params("missing person_id"))?;
            if pid.trim().is_empty() {
                return Err(AdminError::invalid_params("missing person_id"));
            }
            // Configured persons keep the name confirmation. Unconfigured /
            // ad-hoc actors (e.g. the synthetic web owner `per_owner`, or a
            // person_id recorded offline before any [[person]] existed) are
            // valid forget targets too — the actor id itself is the
            // confirmation, matching the offline CLI path. Server-side scope
            // resolution still expands identity links; clients never supply
            // actor lists.
            let (actor, confirmation) =
                match cfg.persons.iter().find(|p| p.actor_id.as_str() == pid) {
                    Some(person) => {
                        let confirmation = person
                            .name
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| pid.to_owned());
                        (person.actor_id.clone(), confirmation)
                    }
                    None => (monoharness_protocol::ActorId::new(pid), pid.to_owned()),
                };
            Ok((linked_actor_ids(owner, &cfg, &actor)?, confirmation))
        }
        other => Err(AdminError::invalid_params(format!(
            "unknown memory scope '{other}'"
        ))),
    }
}

/// Dispatches one governance method. Unknown names answer method-not-found.
pub async fn governance_call(
    owner: &GatewayOwner,
    method: &str,
    params: &Value,
) -> Result<Value, AdminError> {
    match method {
        "approvals.list" => {
            let sid = soul_param(owner, params)?;
            let entries = match sid {
                None => owner.approvals_pending().await?,
                Some(sid) => owner.approvals_pending_for_soul(sid).await?,
            };
            Ok(json!({ "approvals": to_json(&entries)? }))
        }
        "people.list" => {
            let cfg = soul_config(owner, params)?;
            let mut list = with_resolver(owner, &cfg, |resolver| {
                Ok(links::link_list_json(&cfg, resolver))
            })?;
            let roles = |actor: &str| -> Vec<String> {
                cfg.rbac
                    .as_ref()
                    .and_then(|r| {
                        r.actor_roles
                            .get(&monoharness_protocol::ActorId::new(actor))
                            .cloned()
                    })
                    .unwrap_or_default()
            };
            if let Some(persons) = list["configured_persons"].as_array_mut() {
                for p in persons {
                    let r = roles(p["actor_id"].as_str().unwrap_or_default());
                    p["roles"] = json!(r);
                }
            }
            list["fallback_role"] = json!(cfg.rbac.as_ref().and_then(|r| r.fallback_role.clone()));
            Ok(list)
        }
        "people.recent" => {
            // Senders seen in the event log that are not registered persons: the picker of
            // the people editor. `body_id` is the adapter that owns the place they wrote in.
            let cfg = soul_config(owner, params)?;
            let events = read_events(owner, params).await?;
            let registered: std::collections::BTreeSet<&str> = cfg
                .persons
                .iter()
                .map(|p| p.actor_id.as_str())
                .chain([owner.owner_actor().as_str(), "soul"])
                .collect();
            let registered_accounts: std::collections::BTreeSet<(&str, &str)> = cfg
                .persons
                .iter()
                .flat_map(|p| {
                    p.accounts
                        .iter()
                        .map(|a| (a.body_id.as_str(), a.account_id.as_str()))
                })
                .collect();
            let identity_seam = owner.handle().seams().identity.as_ref();
            let mut seen: std::collections::BTreeMap<(String, String), (String, u64, u64)> =
                std::collections::BTreeMap::new();
            for ev in events
                .iter()
                .filter(|e| e.kind == monoharness_core::EventKind::Percept)
            {
                let actor = ev.actor.as_str();
                if registered.contains(actor) {
                    continue;
                }
                let (body_str, account_str) = if let Some((alias_body, raw_account)) =
                    identity_seam.and_then(|id| id.lookup_guest_alias(&ev.actor))
                {
                    (alias_body.as_str().to_owned(), raw_account)
                } else {
                    let Some(body) = owner.handle().router().body_of_place(&ev.place) else {
                        continue;
                    };
                    (body.as_str().to_owned(), actor.to_owned())
                };
                if registered_accounts.contains(&(body_str.as_str(), account_str.as_str())) {
                    continue;
                }
                let entry = seen
                    .entry((body_str, account_str))
                    .or_insert_with(|| (ev.place.as_str().to_owned(), 0, 0));
                entry.0 = ev.place.as_str().to_owned();
                entry.1 += 1;
                entry.2 = ev.timestamp_ms.as_millis();
            }
            let mut rows: Vec<_> = seen.into_iter().collect();
            rows.sort_by_key(|(_, (_, _, last))| std::cmp::Reverse(*last));
            let recent: Vec<Value> = rows
                .into_iter()
                .take(20)
                .map(|((body, account), (place, count, last))| {
                    json!({ "body_id": body, "account_id": account, "place": place,
                            "count": count, "last_ms": last })
                })
                .collect();
            Ok(json!({ "recent": recent }))
        }
        "links.initiate" => {
            require_owner(owner, params)?;
            let cfg = owner.config_snapshot();
            with_resolver(owner, &cfg, |resolver| {
                links::link_initiate_json(
                    resolver,
                    (
                        req_str(params, "primary_body")?,
                        req_str(params, "primary_account")?,
                    ),
                    (
                        req_str(params, "secondary_body")?,
                        req_str(params, "secondary_account")?,
                    ),
                    params
                        .get("emit_nonces")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                    owner.handle().clock().now(),
                )
                .map_err(AdminError::server)
            })
        }
        "links.verify" => {
            require_owner(owner, params)?;
            let cfg = owner.config_snapshot();
            with_resolver(owner, &cfg, |resolver| {
                links::link_verify_json(
                    resolver,
                    req_str(params, "challenge")?,
                    req_str(params, "nonce1")?,
                    req_str(params, "nonce2")?,
                    params
                        .get("owner_confirmed")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    owner.handle().clock().now(),
                )
                .map_err(AdminError::server)
            })
        }
        "links.unlink" => {
            require_owner(owner, params)?;
            let cfg = owner.config_snapshot();
            with_resolver(owner, &cfg, |resolver| {
                links::link_unlink_json(
                    resolver,
                    req_str(params, "body")?,
                    req_str(params, "account")?,
                    p_str(params, "reason").unwrap_or("unlinked from the TUI"),
                    owner.handle().clock().now(),
                )
                .map_err(AdminError::server)
            })
        }
        "policy.get" | "policy.inspect" => {
            let cfg = soul_config(owner, params)?;
            let report = tokio::task::spawn_blocking(move || policy_report(&cfg))
                .await
                .map_err(|e| AdminError::server(format!("policy task failed: {e}")))?
                .map_err(AdminError::server)?;
            to_json(&report)
        }
        "rbac.get" => {
            let cfg = soul_config(owner, params)?;
            Ok(json!({
                "soul_id": p_str(params, "soul_id").unwrap_or(crate::souls::DEFAULT_SOUL_ID),
                "enabled": cfg.rbac.is_some(),
                "rbac": to_json(&cfg.rbac)?,
            }))
        }
        "events.query" => {
            let events = read_events(owner, params).await?;
            events_query(&events, params)
        }
        "events.explain" => {
            let events = read_events(owner, params).await?;
            let id = p_u64(params, "id")
                .ok_or_else(|| AdminError::invalid_params("missing integer param 'id'"))?;
            let e = explain_decision(&events, id).map_err(AdminError::server)?;
            let mut v = to_json(&e)?;
            v["lines"] = json!(e.text_lines());
            Ok(v)
        }
        "events.trace" => {
            let events = read_events(owner, params).await?;
            let rows = trace_events(&events, req_str(params, "trace")?);
            Ok(json!({ "events": to_json(&rows)? }))
        }
        "activity.list" => {
            let events = read_events(owner, params).await?;
            let b2p = owner.body_to_plugin_map();
            Ok(activity_list_with_router(
                &events,
                params,
                Some(owner.handle().router()),
                &b2p,
            ))
        }
        "lab.replay" | "lab.export_learning" | "lab.job" | "lab.cancel" => {
            jobs::lab_call(owner, method, params).await
        }
        "memory.inventory" => {
            let scope = p_str(params, "scope").unwrap_or("yours");
            let (actors, _) =
                resolve_memory_scope(owner, scope, p_str(params, "person_id")).await?;
            let events = if scope == "all" {
                owner.handle().memory_inventory(None).await
            } else {
                owner.handle().memory_inventory(Some(actors.clone())).await
            }
            .map_err(|e| AdminError::server(e.to_string()))?;
            Ok(json!({ "ok": true, "scope": scope, "actors": actors.len(), "events": events }))
        }
        "promises.list" => {
            require_owner(owner, params)?;
            let sid = soul_param(owner, params)?;
            let items = match sid {
                None => owner.handle().promises_list().await,
                Some(sid) => owner.handle().promises_list_for_soul(Some(sid)).await,
            }
            .map_err(|e| AdminError::server(e.to_string()))?;
            Ok(json!({ "promises": items }))
        }
        "memory.forget" => {
            let scope = p_str(params, "scope").unwrap_or("yours");
            let confirmation = p_str(params, "confirmation").unwrap_or_default();
            let (actors, expected) =
                resolve_memory_scope(owner, scope, p_str(params, "person_id")).await?;
            if confirmation != expected {
                return Err(AdminError::invalid_params(
                    "confirmation does not match this scope",
                ));
            }
            let report = owner
                .handle()
                .hard_forget(actors.clone(), format!("memory_reset:{scope}"))
                .await
                .map_err(|e| AdminError::server(e.to_string()))?;
            let mut attachments_wiped = false;
            if let Some(att) = &owner.handle().seams().attachments {
                let mut guard = att.lock().expect("attachment seam mutex poisoned");
                attachments_wiped = guard
                    .cascade_hard_forget(&report.erased_event_ids, &actors)
                    .is_ok();
            }
            Ok(json!({
                "ok": true,
                "scope": scope,
                "actors": actors.len(),
                "erased_events": report.erased_event_ids.len(),
                "epoch": report.epoch,
                "byte_scan_clean": report.byte_scan_clean,
                "attachments_wiped": attachments_wiped,
            }))
        }
        other => Err(AdminError::new(
            ERR_METHOD_NOT_FOUND,
            format!("method not found: {other}"),
        )),
    }
}

/// Validated non-default `soul_id` param (`None` for absent or the default soul). Unknown or
/// tombstoned souls refuse with [`crate::souls::ERR_SOUL_NOT_FOUND`].
fn soul_param<'a>(owner: &GatewayOwner, params: &'a Value) -> Result<Option<&'a str>, AdminError> {
    match p_str(params, "soul_id") {
        None | Some(crate::souls::DEFAULT_SOUL_ID) => Ok(None),
        Some(sid) => {
            owner.require_soul_known(Some(sid))?;
            Ok(Some(sid))
        }
    }
}

/// Soul-effective gateway config: the live config for the default soul, else the config with
/// the soul's registry overrides (`valve`, `rbac`, `soul.*`, `model`) applied.
fn soul_config(
    owner: &GatewayOwner,
    params: &Value,
) -> Result<crate::config::GatewayConfig, AdminError> {
    match soul_param(owner, params)? {
        None => Ok(owner.config_snapshot()),
        Some(sid) => owner.soul_effective_config(sid),
    }
}

pub(crate) async fn read_events(
    owner: &GatewayOwner,
    params: &Value,
) -> Result<Vec<monoharness_core::EventRecord>, AdminError> {
    match soul_param(owner, params)? {
        None => owner.handle().read_events().await,
        Some(sid) => owner.handle().read_events_for_soul(Some(sid)).await,
    }
    .map_err(|e| AdminError::server(e.to_string()))
}

/// `events.query`: `{events:[EventRow], next_cursor, matching}` newest first. Params: `place`,
/// `source`, `kind`, `since`, `until` (epoch ms), `trace`, `cursor` (return events with a
/// smaller `seq`), `limit` (default 200, max 1000).
pub fn events_query(
    events: &[monoharness_core::EventRecord],
    params: &Value,
) -> Result<Value, AdminError> {
    let kind = match p_str(params, "kind") {
        Some(k) => Some(
            parse_event_kind(k)
                .ok_or_else(|| AdminError::invalid_params(format!("unknown event kind '{k}'")))?,
        ),
        None => None,
    };
    let filter = EventFilter {
        place: p_str(params, "place").map(str::to_owned),
        source: p_str(params, "source").map(str::to_owned),
        kind,
        since_ms: p_u64(params, "since"),
        until_ms: p_u64(params, "until"),
    };
    let trace_ids: Option<std::collections::BTreeSet<u64>> = p_str(params, "trace")
        .filter(|t| !t.trim().is_empty())
        .map(|t| trace_events(events, t).into_iter().map(|r| r.id).collect());
    let limit =
        usize::try_from(p_u64(params, "limit").unwrap_or(200).clamp(1, 1000)).unwrap_or(200);
    let cursor = p_u64(params, "cursor");
    let matching: Vec<&monoharness_core::EventRecord> = events
        .iter()
        .rev()
        .filter(|ev| filter.matches(ev))
        .filter(|ev| {
            trace_ids
                .as_ref()
                .is_none_or(|ids| ids.contains(&ev.id.as_u64()))
        })
        .collect();
    let total = matching.len();
    let page: Vec<&monoharness_core::EventRecord> = matching
        .into_iter()
        .filter(|ev| cursor.is_none_or(|c| ev.seq.as_u64() < c))
        .take(limit + 1)
        .collect();
    let has_more = page.len() > limit;
    let page: Vec<EventRow> = page
        .into_iter()
        .take(limit)
        .map(EventRow::from_event)
        .collect();
    let next_cursor = if has_more {
        page.last().map(|r| r.seq)
    } else {
        None
    };
    Ok(json!({ "events": page, "next_cursor": next_cursor, "matching": total }))
}

/// `activity.list`: `{rows:[ActivityRow], total}` oldest first (the newest `limit`), filtered by
/// `plugin`, `place` and `outcome`.
#[must_use]
pub fn activity_list(events: &[monoharness_core::EventRecord], params: &Value) -> Value {
    activity_list_with_router(events, params, None, &std::collections::BTreeMap::new())
}

/// `activity.list` resolved with a live [`crate::waist2::BodyRouter`] and `body_to_plugin` map.
#[must_use]
pub fn activity_list_with_router(
    events: &[monoharness_core::EventRecord],
    params: &Value,
    router: Option<&crate::waist2::BodyRouter>,
    body_to_plugin: &std::collections::BTreeMap<String, String>,
) -> Value {
    let plugin = p_str(params, "plugin");
    let place = p_str(params, "place");
    let outcome = p_str(params, "outcome");
    let limit =
        usize::try_from(p_u64(params, "limit").unwrap_or(500).clamp(1, 5000)).unwrap_or(500);
    let rows: Vec<ActivityRow> = activity_rows_with_router(events, router, body_to_plugin)
        .into_iter()
        .filter(|r| plugin.is_none_or(|p| r.plugin == p))
        .filter(|r| place.is_none_or(|p| r.place == p))
        .filter(|r| outcome.is_none_or(|o| r.outcome.as_str() == o))
        .collect();
    let total = rows.len();
    let skip = total.saturating_sub(limit);
    let rows: Vec<ActivityRow> = rows.into_iter().skip(skip).collect();
    json!({ "rows": rows, "total": total })
}
