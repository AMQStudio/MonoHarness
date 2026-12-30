//! Pending approvals: the single implementation behind `monoharness approvals list` and the
//! admin method `approvals.list` (the TUI `/approvals` panel). Pending holds are rebuilt by
//! replaying the event log into an [`ApprovalManager`], exactly as the CLI always did.

use std::collections::BTreeMap;

use monoharness_core::{EventDetail, EventRecord};
use monoharness_protocol::{
    Action, ActionCanonicalInput, ActorId, Audience, HAct, OpaquePayload, OriginActor, PlaceId,
    Taint,
};
use monoharness_reason::HUMAN_PROMPT_PAYLOAD_KEY;
use monoharness_valve::{ValveConfig, ValveMode, canonical_json_bytes, compute_h_act};
use serde::{Deserialize, Serialize};

use crate::config::PolicySections;
use crate::waist2::BodyRouter;

/// One pending approval as listed by the CLI and by `approvals.list`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingApprovalEntry {
    pub action_id: String,
    pub capability_id: String,
    pub places: Vec<String>,
    pub audience: Vec<String>,
    pub taint: String,
    pub state_epoch: u64,
    pub h_act: String,
    pub canonical_input: ActionCanonicalInput,
    pub canonical_payload_utf8: String,
    pub canonical_preimage_hex: String,
    pub reason_code: Option<String>,
    pub timestamp_ms: u64,
    pub expires_at_ms: u64,
    /// Actor that requested the held action (additive, panel only).
    #[serde(default)]
    pub requester: String,
    /// `tui` for local terminal places, otherwise the adapter plugin id derived from the place
    /// (additive, panel only).
    #[serde(default)]
    pub origin: String,
    /// Soul that owns the held action (`soul` for the default soul).
    #[serde(default)]
    pub soul_id: String,
    /// Human display name of that soul (e.g. `Mono`), resolved from the soul registry.
    #[serde(default)]
    pub soul_name: String,
    /// Agent-written natural-language permission question carried in the action payload,
    /// when the agent supplied one; `None` for payloads without one.
    #[serde(default)]
    pub human_prompt: Option<String>,
}

/// Extracts the agent-written `human_prompt` from a JSON-object action payload, when present
/// and non-blank. Non-JSON payloads yield `None`.
#[must_use]
pub fn extract_human_prompt(payload: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(payload).ok()?;
    let prompt = value.get(HUMAN_PROMPT_PAYLOAD_KEY)?.as_str()?.trim();
    if prompt.is_empty() {
        None
    } else {
        Some(prompt.to_owned())
    }
}

fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// Computes canonical `H_act` and canonical preimage representation for an [`Action`] at `state_epoch`.
#[must_use]
pub fn canonical_h_act_details(
    action: &Action,
    state_epoch: u64,
) -> (HAct, ActionCanonicalInput, Vec<u8>) {
    let h_act = compute_h_act(action, state_epoch);
    let canonical_payload = canonical_json_bytes(action.payload.as_bytes());
    let input = ActionCanonicalInput {
        capability_id: action.capability_id.clone(),
        actor: action.origin_actor.actor_id().clone(),
        places: action.places.clone(),
        state_epoch,
        payload: canonical_payload,
    };
    let preimage = input.canonical_preimage();
    (h_act, input, preimage)
}

fn taint_label(taint: Taint) -> &'static str {
    match taint {
        Taint::Trusted => "trusted",
        Taint::Untrusted => "untrusted",
    }
}

/// Plugin id (or `tui`) a place belongs to, from the place id prefix when no live router
/// or event-log place ownership is available.
#[must_use]
pub fn plugin_for_place(place: &str) -> String {
    match place.split(':').next().unwrap_or(place) {
        "cli" | "tui" | "lab" => "tui".to_owned(),
        other => other.to_owned(),
    }
}

/// Extracts `place -> body_id` ownership recorded in [`EventDetail::BodyCapabilities`] events.
pub(crate) fn extract_event_place_owners(events: &[EventRecord]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for ev in events {
        if let Some(EventDetail::BodyCapabilities {
            body_id,
            capabilities,
            ..
        }) = &ev.detail
        {
            for cap in capabilities {
                for place in &cap.places {
                    map.insert(place.as_str().to_owned(), body_id.as_str().to_owned());
                }
            }
        }
    }
    map
}

/// Resolves the plugin/body identifier owning `place` via `BodyRouter` place ownership first,
/// then historical `BodyCapabilities` event ownership, then `plugin_for_place` fallback.
#[must_use]
pub fn resolve_place_plugin(
    place: &str,
    router: Option<&BodyRouter>,
    body_to_plugin: &BTreeMap<String, String>,
    event_place_to_body: Option<&BTreeMap<String, String>>,
) -> String {
    if matches!(
        place.split(':').next().unwrap_or(place),
        "cli" | "tui" | "lab"
    ) {
        return "tui".to_owned();
    }
    if let Some(body_id) = router.and_then(|r| r.body_of_place(&PlaceId::new(place))) {
        return body_to_plugin
            .get(body_id.as_str())
            .cloned()
            .unwrap_or_else(|| body_id.as_str().to_owned());
    }
    if let Some(body_id) = event_place_to_body.and_then(|m| m.get(place)) {
        return body_to_plugin
            .get(body_id)
            .cloned()
            .unwrap_or_else(|| body_id.clone());
    }
    plugin_for_place(place)
}

/// Valve configuration the CLI, TUI, and admin methods derive from the gateway config.
#[must_use]
pub fn build_valve_config(cfg: PolicySections<'_>) -> ValveConfig {
    ValveConfig {
        mode: match cfg.valve.mode.as_str() {
            "partial" => ValveMode::Partial,
            "off" => ValveMode::Off,
            _ => ValveMode::Enforcing,
        },
        cedar_enabled: cfg.valve.cedar_abac,
        line2_enabled: cfg.valve.line2_scope,
        taint_blocking_enabled: cfg.valve.taint_blocking,
        pending_approval_enabled: cfg.valve.pending_approval,
        budget_guard_enabled: cfg.valve.budget_guard,
        chain_brake_enabled: cfg.valve.chain_brake,
        quiet_hours_enabled: cfg.valve.quiet_hours,
        quiet_window: cfg.valve.quiet_window(),
        proactive_cap_enabled: cfg.valve.proactive_cap,
        max_chain_wakes: cfg.valve.max_chain_wakes,
        daily_token_budget: cfg.daily_token_budget,
        rbac: cfg.rbac.clone(),
        answer_everyone: cfg.valve.answer_everyone,
        never_answer: cfg.valve.never_answer.clone(),
        always_answer: cfg.valve.answered(),
        owner_takeover_minutes: cfg.valve.owner_takeover_minutes,
        ..ValveConfig::default()
    }
}

/// Builds the initial [`monoharness_valve::ValveSnapshot`] for `cfg`, seeding the owner actor,
/// all configured `[[person]]` actors, and their `recipient_timezones` from `cfg.soul.timezone`.
#[must_use]
pub fn build_valve_snapshot(
    cfg: PolicySections<'_>,
    owner_actor: &ActorId,
    now: monoharness_protocol::Time,
) -> monoharness_valve::ValveSnapshot {
    let mut snapshot = monoharness_valve::ValveSnapshot {
        owner_actor_id: Some(owner_actor.clone()),
        t_now: now,
        ..monoharness_valve::ValveSnapshot::default()
    };
    crate::seams::put_people(&mut snapshot, cfg.persons, &cfg.soul.timezone);
    snapshot
}

/// The owner actor named by `[[person]] is_owner`, or `per_owner`.
#[must_use]
pub fn owner_actor_from_cfg(cfg: Option<PolicySections<'_>>) -> ActorId {
    cfg.and_then(|c| c.persons.iter().find(|p| p.is_owner))
        .map(|p| p.actor_id.clone())
        .unwrap_or_else(|| ActorId::new("per_owner"))
}

/// Resolves the boot-time owner actor and normalizes `cfg.persons` if an existing `hot.db`
/// already stores owner web chats under `per_owner` while the config names a different owner id
/// (for example after an older tool wrote `actor_id = "owner"`).
#[must_use]
pub fn resolve_boot_owner_actor(
    cfg: &mut crate::config::GatewayConfig,
    store_dir: &std::path::Path,
) -> ActorId {
    let default_owner = ActorId::new("per_owner");
    let cfg_owner = owner_actor_from_cfg(Some(cfg.policy_sections()));
    if cfg_owner == default_owner {
        return cfg_owner;
    }
    let db_path = store_dir.join("hot.db");
    let has_per_owner = db_path.exists()
        && rusqlite::Connection::open_with_flags(
            &db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .ok()
        .is_some_and(|conn| {
            conn.query_row(
                "SELECT 1 FROM events WHERE kind_name = 'percept' AND actor = 'per_owner' AND place LIKE 'web:%' LIMIT 1",
                [],
                |_| Ok(()),
            )
            .is_ok()
        });
    if has_per_owner {
        let _ = crate::owner::normalize_owner_row_to_runtime(&default_owner, cfg);
        return default_owner;
    }
    cfg_owner
}

/// Replays `events` and lists every pending approval.
#[must_use]
pub fn pending_approvals(
    events: &[EventRecord],
    owner_actor: &ActorId,
    valve_cfg: &ValveConfig,
    mac_key: [u8; 32],
) -> Vec<PendingApprovalEntry> {
    pending_approvals_with_router(
        events,
        owner_actor,
        valve_cfg,
        mac_key,
        None,
        &BTreeMap::new(),
    )
}

/// Replays `events` and lists every pending approval, resolving `origin` via `router` and
/// `body_to_plugin` when available. Entries are attributed to the default soul.
#[must_use]
pub fn pending_approvals_with_router(
    events: &[EventRecord],
    owner_actor: &ActorId,
    valve_cfg: &ValveConfig,
    mac_key: [u8; 32],
    router: Option<&BodyRouter>,
    body_to_plugin: &BTreeMap<String, String>,
) -> Vec<PendingApprovalEntry> {
    pending_approvals_with_router_for_soul(
        events,
        owner_actor,
        valve_cfg,
        mac_key,
        router,
        body_to_plugin,
        crate::souls::DEFAULT_SOUL_ID,
        // Owner paths resolve the display name; this only serves direct (CLI) callers.
        crate::config::DEFAULT_SOUL_NAME,
    )
}

/// Like [`pending_approvals_with_router`], attributing every entry to `soul_id` and resolving
/// its display name to `soul_name` (falling back to `soul_id` when blank).
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn pending_approvals_with_router_for_soul(
    events: &[EventRecord],
    owner_actor: &ActorId,
    valve_cfg: &ValveConfig,
    mac_key: [u8; 32],
    router: Option<&BodyRouter>,
    body_to_plugin: &BTreeMap<String, String>,
    soul_id: &str,
    soul_name: &str,
) -> Vec<PendingApprovalEntry> {
    let soul_name = if soul_name.trim().is_empty() {
        soul_id
    } else {
        soul_name
    };
    let (replayed_epoch, projected) = monoharness_valve::project_pending_approvals_from_events(
        events,
        Some(owner_actor),
        valve_cfg,
        &mac_key,
    );
    let event_place_to_body = extract_event_place_owners(events);

    let mut entries = Vec::new();
    for (aid, proj) in projected {
        let pending = proj.pending;
        let action = proj.action.unwrap_or_else(|| Action {
            protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
            action_id: pending.action_id.clone(),
            capability_id: pending.capability_id.clone(),
            places: pending.places.clone(),
            audience: Audience::new([owner_actor.clone()]),
            origin_actor: OriginActor::new(owner_actor.clone()),
            taint: proj.taint,
            payload: OpaquePayload::default(),
            correlation_id: None,
            expected_effect: None,
            h_act: Some(pending.h_act.clone()),
            timestamp_ms: pending.requested_at_ms,
        });
        let epoch = pending.state_epoch.max(replayed_epoch);
        let (_computed_h, canonical_input, preimage) = canonical_h_act_details(&action, epoch);
        let taint = proj.taint;
        let audience: Vec<String> = action
            .audience
            .members
            .iter()
            .map(|m| m.as_str().to_owned())
            .collect();
        let places: Vec<String> = pending
            .places
            .iter()
            .map(|p| p.as_str().to_owned())
            .collect();
        let origin = places.first().map_or_else(
            || "tui".to_owned(),
            |p| resolve_place_plugin(p, router, body_to_plugin, Some(&event_place_to_body)),
        );
        entries.push(PendingApprovalEntry {
            action_id: aid.as_str().to_owned(),
            capability_id: pending.capability_id.as_str().to_owned(),
            places,
            audience,
            taint: taint_label(taint).to_owned(),
            state_epoch: epoch,
            h_act: pending.h_act.as_str().to_owned(),
            canonical_payload_utf8: String::from_utf8_lossy(&canonical_input.payload).into_owned(),
            canonical_input,
            canonical_preimage_hex: to_hex(&preimage),
            reason_code: pending.reason.clone(),
            timestamp_ms: pending.requested_at_ms.as_millis(),
            expires_at_ms: pending.expires_at_ms.as_millis(),
            requester: action.origin_actor.actor_id().as_str().to_owned(),
            origin,
            soul_id: soul_id.to_owned(),
            soul_name: soul_name.to_owned(),
            human_prompt: extract_human_prompt(action.payload.as_bytes()),
        });
    }
    entries
}
