//! `harness.change` and `harness.state`: assistant proposal cards and live registry inspection.
//!
//! Security invariants enforced here:
//! - Only a trusted, owner-originated `Person` turn may invoke `harness.change` (never web text,
//!   files, peers, guests, or schedules).
//! - The harness always reads `from` from live state and never trusts a model-supplied `from`.
//! - No approval mode lets an assistant apply its own `Normal`, `Risky`, or secret-bearing card.
//! - Multi-change cards apply all-or-nothing (rolling back on error and marking `state = "failed"`).
//! - Plaintext secrets are never stored in proposal rows, `channels.json`, logs, prompts, or events.

use super::*;
use crate::action_registry::{
    ActionRisk, PendingChange, action_registry, apply_changes_atomic, find_action,
    read_action_value,
};
use crate::channels::ProposalItem;
use crate::waist2::ActionProvenance;
use monoharness_protocol::Taint;

fn is_owner_trusted(owner: &GatewayOwner, prov: Option<&ActionProvenance>) -> Result<(), String> {
    let Some(p) = prov else {
        return Err("harness.change requires verified owner turn provenance".to_owned());
    };
    if p.taint != Taint::Trusted {
        return Err(
            "harness.change refused: turn contains untrusted input (web, file, peer, or guest)"
                .to_owned(),
        );
    }
    if !p.from_person_turn {
        return Err(
            "harness.change refused: only a person's direct message may start a change proposal"
                .to_owned(),
        );
    }
    let cfg = owner.config_snapshot();
    let owner_actors: Vec<&str> = cfg
        .persons
        .iter()
        .filter(|person| person.is_owner)
        .map(|person| person.actor_id.as_str())
        .collect();
    let origin = p.origin_actor.as_str();
    let ok = if owner_actors.is_empty() {
        origin == "owner" || origin == "per_owner"
    } else {
        owner_actors.contains(&origin) || origin == "owner"
    };
    if !ok {
        return Err(format!(
            "harness.change refused: actor '{origin}' is not the owner"
        ));
    }
    Ok(())
}

pub(super) fn handle_harness_state(owner: &GatewayOwner, payload: &[u8]) -> ConciergeOutcome {
    let args = match parse_concierge_args(payload) {
        Ok(m) => m,
        Err(r) => return r,
    };
    let area_filter = args
        .get("area")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut entries_out = Vec::new();
    for entry in action_registry() {
        if let Some(area) = area_filter
            && entry.area != area
        {
            continue;
        }
        let current = if entry.area == "config"
            || entry.id.starts_with("appearance.")
            || entry.id == "notifications.update"
        {
            read_action_value(owner, &entry.id, &json!({})).unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        entries_out.push(json!({
            "id": entry.id,
            "title": entry.title,
            "title_id": entry.title_id,
            "area": entry.area,
            "risk": entry.risk,
            "consequence": entry.consequence,
            "input_schema": entry.input_schema,
            "secret_required": entry.secret_field.is_some(),
            "current": current,
        }));
    }
    done(json!({
        "ok": true,
        "area": area_filter,
        "actions": entries_out,
    }))
}

pub(super) async fn handle_harness_change(
    owner: &GatewayOwner,
    payload: &[u8],
    prov: Option<&ActionProvenance>,
) -> ConciergeOutcome {
    if let Err(msg) = is_owner_trusted(owner, prov) {
        return refuse(
            "OWNER_TRUSTED_ONLY",
            json!({ "code": "OWNER_TRUSTED_ONLY", "message": msg }),
        );
    }
    let args = match parse_concierge_args(payload) {
        Ok(m) => m,
        Err(r) => return r,
    };
    let Some(raw_changes) = args.get("changes").and_then(Value::as_array) else {
        return invalid_params("harness.change requires non-empty array 'changes'");
    };
    if raw_changes.is_empty() {
        return invalid_params("harness.change requires at least one change");
    }
    let why = args
        .get("why")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Requested configuration change");

    let mut pending: Vec<PendingChange> = Vec::with_capacity(raw_changes.len());
    let mut rows: Vec<Value> = Vec::with_capacity(raw_changes.len());
    let mut max_risk = ActionRisk::Light;
    let mut consequences: Vec<String> = Vec::new();
    let mut secret_spec: Option<Value> = None;

    for raw in raw_changes {
        let Some(action_id) = raw.get("id").and_then(Value::as_str).map(str::trim) else {
            return invalid_params("each change requires string 'id'");
        };
        let Some(entry) = find_action(action_id) else {
            return refuse(
                "UNKNOWN_ACTION",
                json!({
                    "code": "UNKNOWN_ACTION",
                    "id": action_id,
                    "message": format!("unknown harness action '{action_id}'"),
                }),
            );
        };
        let input = raw.get("input").cloned().unwrap_or_else(|| json!({}));
        // Always strip any model-supplied secret or `from` value.
        let mut clean_input = input.as_object().cloned().unwrap_or_default();
        clean_input.remove("from");
        clean_input.remove("secret");
        clean_input.remove("api_key");
        let clean_input_val = Value::Object(clean_input);

        let from = match read_action_value(owner, action_id, &clean_input_val) {
            Ok(v) => v,
            Err(err) => {
                return refuse(
                    "READ_FAILED",
                    json!({ "code": "READ_FAILED", "id": action_id, "message": err }),
                );
            }
        };
        let to = clean_input_val
            .get("value")
            .cloned()
            .unwrap_or_else(|| clean_input_val.clone());

        if entry.risk > max_risk {
            max_risk = entry.risk;
        }
        if let Some(c) = entry.consequence {
            consequences.push(c);
        }
        if let Some(sf) = entry.secret_field {
            secret_spec = Some(json!({ "name": sf.name, "hint": sf.hint }));
        }
        rows.push(json!({
            "name": entry.title,
            "id": action_id,
            "from": from,
            "to": if entry.id == "provider.secret" { json!("***") } else { to.clone() },
        }));
        pending.push(PendingChange {
            id: action_id.to_owned(),
            input: clean_input_val,
            from,
            to,
        });
    }

    let now_ms = owner.handle().clock().now().as_millis();
    let hash =
        monoharness_core::blake3::hash(format!("{now_ms}-{why}-{}", pending.len()).as_bytes());
    let proposal_id = format!(
        "prop-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        hash[0], hash[1], hash[2], hash[3], hash[4], hash[5]
    );
    let place = prov
        .map(|p| p.place.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("web:{}", crate::souls::DEFAULT_SOUL_ID));
    let soul_id = prov
        .map(|p| p.soul_id.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| crate::souls::DEFAULT_SOUL_ID.to_owned());
    let title = if pending.len() == 1 {
        find_action(&pending[0].id).map_or_else(|| why.to_owned(), |e| e.title)
    } else {
        why.to_owned()
    };
    let consequence = (!consequences.is_empty()).then(|| consequences.join(" "));

    let (state, undo_records, error) = if max_risk == ActionRisk::Light && secret_spec.is_none() {
        match Box::pin(apply_changes_atomic(owner, &pending, None)).await {
            Ok(undos) => ("applied".to_owned(), undos, None),
            Err(err) => ("failed".to_owned(), Vec::new(), Some(err.to_string())),
        }
    } else {
        ("open".to_owned(), Vec::new(), None)
    };

    let item = ProposalItem {
        proposal_id: proposal_id.clone(),
        place: place.clone(),
        soul_id,
        title,
        risk: max_risk,
        consequence,
        rows,
        secret: secret_spec,
        state,
        pending_changes: pending,
        undo_records,
        error,
        turn_id: prov.and_then(|p| p.turn_id.clone()),
        at_ms: owner.handle().clock().now().as_millis(),
    };
    let stored = match owner
        .handle()
        .channels()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .put_proposal(item)
    {
        Ok(p) => p,
        Err(e) => return failed("PROPOSAL_SAVE_FAILED", e.to_string()),
    };
    owner.notify_message_changed(&place, &format!("prop-{proposal_id}"));
    done(json!({
        "ok": stored.state != "failed",
        "proposal": {
            "proposal_id": stored.proposal_id,
            "title": stored.title,
            "risk": stored.risk,
            "consequence": stored.consequence,
            "rows": stored.rows,
            "secret": stored.secret,
            "state": stored.state,
            "error": stored.error,
        }
    }))
}
