//! `harness.change` and `harness.state`: assistant proposal cards and live registry inspection.
//!
//! Security invariants enforced here:
//! - Only a turn that the owner started with a message may invoke `harness.change` (never peers,
//!   guests, or schedules). When the turn read something from outside (a web page, a file), nothing
//!   applies by itself: every change waits on the card.
//! - The harness always reads `from` from live state and never trusts a model-supplied `from`.
//! - No approval mode lets an assistant apply its own `Normal`, `Risky`, or secret-bearing card.
//! - Multi-change cards apply all-or-nothing (rolling back on error and marking `state = "failed"`).
//! - Plaintext secrets are never stored in proposal rows, `channels.json`, logs, prompts, or events.

use super::*;
use crate::action_registry::{
    ActionRisk, PendingChange, action_registry, apply_changes_atomic, cannot_apply, find_action,
    read_action_value,
};
use crate::channels::ProposalItem;
use crate::waist2::ActionProvenance;
use monoharness_protocol::Taint;

pub(super) fn is_owner_trusted(
    owner: &GatewayOwner,
    capability: &str,
    prov: Option<&ActionProvenance>,
) -> Result<(), String> {
    let Some(p) = prov else {
        return Err(format!(
            "{capability} requires verified owner turn provenance"
        ));
    };
    if !p.from_person_turn {
        return Err(format!(
            "{capability} refused: only a direct message of a person may start it"
        ));
    }
    let cfg = owner.config_snapshot();
    let owner_actors: Vec<&str> = cfg
        .persons
        .iter()
        .filter(|person| person.is_owner)
        .map(|person| person.actor_id.as_str())
        .collect();
    let origin = p.origin_actor.as_str();
    let ok = origin == owner.owner_actor().as_str()
        || if owner_actors.is_empty() {
            origin == "owner" || origin == "per_owner"
        } else {
            owner_actors.contains(&origin)
        };
    if !ok {
        return Err(format!(
            "{capability} refused: actor '{origin}' is not the owner"
        ));
    }
    Ok(())
}

/// Whether what the assistant finds in its own chats goes to the owner, or to the assistant that
/// works for the owner on this.
pub(super) fn may_look_in_chats(
    owner: &GatewayOwner,
    capability: &str,
    prov: Option<&ActionProvenance>,
) -> Result<(), String> {
    if prov.is_some_and(|p| p.is_handed_for_owner) {
        return Ok(());
    }
    is_owner_trusted(owner, capability, prov)
}

/// Finds messages in the chats of the assistant that asks. Only for the owner: another person in a
/// channel must not learn what was said elsewhere.
pub(super) async fn handle_memory_search(
    owner: &GatewayOwner,
    payload: &[u8],
    prov: Option<&ActionProvenance>,
) -> ConciergeOutcome {
    let args = match parse_concierge_args(payload) {
        Ok(m) => m,
        Err(r) => return r,
    };
    let Some(words) = words_to_find(&args) else {
        return invalid_params("memory.search requires 'words'");
    };
    if let Err(why) = may_look_in_chats(owner, super::CAP_MEMORY_SEARCH, prov) {
        return refuse("FORBIDDEN", json!({ "code": "FORBIDDEN", "message": why }));
    }
    let asker = prov.map_or(crate::souls::DEFAULT_SOUL_ID, |p| p.soul_id.as_str());
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(10);
    let limit = usize::try_from(limit).unwrap_or(10).clamp(1, 20);
    let found = owner
        .handle()
        .search_messages(&words, owner.owner_actor().clone(), Some(asker), limit)
        .await;
    match found {
        Ok(hits) if hits.is_empty() => done(json!({
            "messages": [],
            "next": "Nothing in your own chats with these words. Chats of connected apps are searched with chats.read and words; else try one other word.",
        })),
        Ok(hits) => done(json!({
            "messages": hits.iter().map(|hit| json!({
                "chat": name_of_target(owner, &hit.place),
                "from": if hit.soul_id == "person" { "person".to_owned() } else { owner.soul_display_name(&hit.soul_id) },
                "at": owner.when(asker, hit.timestamp_ms),
                "text": hit.text,
            })).collect::<Vec<_>>(),
        })),
        Err(e) => refuse(
            "SEARCH_FAILED",
            json!({ "code": "SEARCH_FAILED", "message": e.to_string() }),
        ),
    }
}

pub(super) async fn handle_harness_state(owner: &GatewayOwner, payload: &[u8]) -> ConciergeOutcome {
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
            read_action_value(owner, &entry.id, &json!({})).ok()
        } else {
            None
        };
        let mut line = json!({ "id": entry.id, "does": entry.title, "input": entry.input_schema });
        if let Some(current) = current.filter(|c| !c.is_null()) {
            line["current"] = current;
        }
        entries_out.push(line);
    }
    let mut now = serde_json::Map::new();
    if area_filter.is_none_or(|a| matches!(a, "assistants" | "channels" | "appearance")) {
        let assistants = assistants_now(owner);
        let active = assistants.as_array().map_or(0, Vec::len);
        now.insert("assistants".to_owned(), assistants);
        now.insert(
            "assistant_limits".to_owned(),
            json!({
                "active": active,
                "max_assistants": crate::souls::MAX_SOULS_PER_TENANT,
                "max_created_per_hour": crate::souls::CREATE_RATE_PER_HOUR,
            }),
        );
        let channels: Vec<Value> = owner
            .channels_list()
            .into_iter()
            .filter(|c| !c.pair)
            .map(|c| json!({ "id": c.id, "title": c.title, "members": c.members, "main": c.main, "level": c.level }))
            .collect();
        now.insert("channels".to_owned(), json!(channels));
    }
    if area_filter.is_none_or(|a| a == "plugins") {
        now.insert("plugins".to_owned(), json!(owner.plugins_to_have().await));
    }
    done(json!({
        "ok": true,
        "now": now,
        "recent_changes": recent_changes(owner),
        "actions": entries_out,
    }))
}

/// What was changed lately, the newest first, in the clock time of the owner.
fn recent_changes(owner: &GatewayOwner) -> Value {
    const SHOWN: usize = 15;
    let zone = owner.time_zone_of(crate::souls::DEFAULT_SOUL_ID);
    let at = |ms| {
        monoharness_reason::format_when(monoharness_protocol::Time::from_millis(ms), Some(&zone))
    };
    let changes = owner.recent_changes(SHOWN);
    let told = changes.iter().rev().map(|change| {
        let mut line = json!({
            "at": at(change.at_ms),
            "by": change.by.as_deref().map_or_else(
                || "the owner".to_owned(),
                |id| owner.soul_display_name(id),
            ),
            "did": change.did,
            "thing": change.thing,
        });
        for (key, text) in [("name", &change.name), ("about", &change.about)] {
            if !text.is_empty() {
                line[key] = json!(text);
            }
        }
        line
    });
    told.collect()
}

/// Splits an input into the name of what it changes and the new value. A change of the whole
/// thing, such as a deletion, has no value.
fn split_target(owner: &GatewayOwner, input: &Value) -> (Option<String>, Option<Value>) {
    let mut rest = input.as_object().cloned().unwrap_or_default();
    let mut of = None;
    for key in ["soul_id", "id", "plugin_id", "provider_id", "schedule_id"] {
        if let Some(target) = rest.remove(key).as_ref().and_then(Value::as_str) {
            of = of.or_else(|| Some(name_of_target(owner, target)));
        }
    }
    let to = match rest.len() {
        0 => None,
        1 => rest.into_iter().next().map(|(_, v)| v),
        _ => Some(Value::Object(rest)),
    };
    (of, to)
}

/// The part of the present value that a change is about.
fn only_changed(from: &Value, to: &Value) -> Value {
    match (from, to) {
        (Value::Object(from), Value::Object(to)) => Value::Object(
            from.iter()
                .filter(|(key, _)| to.contains_key(*key))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        ),
        _ => from.clone(),
    }
}

fn name_of_target(owner: &GatewayOwner, id: &str) -> String {
    let channel = owner.channel_get(id).or_else(|| owner.channel_by_place(id));
    match channel {
        Some(channel) => channel.title,
        None => group_allowed_something(owner, id).unwrap_or_else(|| owner.soul_display_name(id)),
    }
}

/// The name of the group `place` of a connected app that the owner allowed something.
fn group_allowed_something(owner: &GatewayOwner, place: &str) -> Option<String> {
    let (_, persons) = owner.rbac_and_persons();
    let is_it = |person: &&crate::config::PersonMappingConfig| {
        (person.accounts.iter())
            .any(|a| a.body_id.as_str() == crate::config::GROUP && a.account_id == place)
    };
    persons.iter().find(is_it)?.name.clone()
}

/// Assistants, channels and groups by the names that the person knows.
fn with_names(owner: &GatewayOwner, value: &Value) -> Value {
    match value {
        Value::String(id) => json!(name_of_target(owner, id)),
        Value::Array(all) => all.iter().map(|v| with_names(owner, v)).collect(),
        Value::Object(all) => Value::Object(
            all.iter()
                .map(|(key, v)| (key.clone(), with_names(owner, v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Name, look and settings of every assistant, as `harness.change` takes them.
fn assistants_now(owner: &GatewayOwner) -> Value {
    let list = owner.souls_list().unwrap_or_default();
    let of = |s: &Value| {
        json!({
            "soul_id": s["soul_id"],
            "name": s["display_name"],
            "bio": s["bio"],
            "look": s["look"],
            "model": s["config"]["model"]["model"],
            "peers": s["peers"],
            "daily_limit": s["daily_limit"],
            "answers_in": owner.plugins_held_by(s["soul_id"].as_str().unwrap_or_default()),
        })
    };
    list["souls"]
        .as_array()
        .map(|all| all.iter().map(of).collect())
        .unwrap_or_default()
}

/// Says who answers in the connected apps when the instructions of an assistant that holds none of
/// them change: these instructions have no effect there.
fn who_answers(owner: &GatewayOwner, changes: &[PendingChange]) -> Option<String> {
    let main = crate::souls::DEFAULT_SOUL_ID;
    let changed = (changes.iter())
        .find(|change| matches!(change.id.as_str(), "soul.create" | "soul.character"))?;
    let soul = changed.input["soul_id"].as_str().unwrap_or_default();
    let held = owner.plugins_held_by(main);
    if soul == main || held.is_empty() || !owner.plugins_held_by(soul).is_empty() {
        return None;
    }
    Some(format!(
        "In {} it is still {} who answers, by its own instructions, not this assistant. If this assistant shall answer there, propose plugin.move next.",
        held.join(", "),
        owner.soul_display_name(main),
    ))
}

/// What people and groups may ask stands beside the instructions. When one of the two changes,
/// the other may still say something old.
fn rights_beside(owner: &GatewayOwner, changes: &[PendingChange]) -> Option<Value> {
    if !changes.iter().any(|change| change.id == "soul.character") {
        return None;
    }
    let is_changed = |name: &str| {
        (changes.iter()).any(|change| {
            change.id == "people.allow" && change.input["name"].as_str() == Some(name)
        })
    };
    let config = owner.config_snapshot();
    let still: Vec<Value> = (config.persons.iter())
        .filter(|person| !person.name.as_deref().is_some_and(is_changed))
        .filter_map(|person| Some((&person.name, person.limits.as_ref()?)))
        .filter(|(_, limits)| !limits.may.is_empty())
        .map(|(name, limits)| json!({ "name": name, "may": limits.may }))
        .collect();
    (!still.is_empty()).then(|| {
        json!({
            "what": "These hold beside the instructions. Where one says something that is no longer so, change it now with people.allow, and let it name subjects only.",
            "rights": still,
        })
    })
}

pub(super) async fn handle_harness_change(
    owner: &GatewayOwner,
    payload: &[u8],
    prov: Option<&ActionProvenance>,
) -> ConciergeOutcome {
    if let Err(msg) = is_owner_trusted(owner, super::CAP_HARNESS_CHANGE, prov) {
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
    let mut pending: Vec<PendingChange> = Vec::with_capacity(raw_changes.len());
    let mut rows: Vec<Value> = Vec::with_capacity(raw_changes.len());
    let mut max_risk = ActionRisk::Light;
    let mut only_takes_away = true;
    let mut consequences: Vec<String> = Vec::new();
    let mut secret_spec: Option<Value> = None;

    for (at, raw) in raw_changes.iter().enumerate() {
        let Some(action_id) = raw.get("id").and_then(Value::as_str).map(str::trim) else {
            return invalid_params("each change requires string 'id'");
        };
        let Some(mut entry) = find_action(action_id) else {
            return refuse(
                "UNKNOWN_ACTION",
                json!({
                    "code": "UNKNOWN_ACTION",
                    "id": action_id,
                    "message": format!("unknown harness action '{action_id}'"),
                }),
            );
        };
        let input = raw.get("input").cloned().unwrap_or_else(|| {
            // Small models put the fields of the input beside the id.
            let mut beside = raw.as_object().cloned().unwrap_or_default();
            beside.remove("id");
            Value::Object(beside)
        });
        // Always strip any model-supplied secret or `from` value.
        let mut clean_input = input.as_object().cloned().unwrap_or_default();
        clean_input.remove("from");
        clean_input.remove("secret");
        clean_input.remove("api_key");
        let mut clean_input = Value::Object(clean_input);
        // Only the assistant can put a change right, so it hears of it before the owner sees a card.
        let place = format!("changes[{at}].input");
        if let Err(message) = crate::arguments::fit_value(&entry.schema(), &mut clean_input, &place)
        {
            return refuse(
                "INVALID_CHANGE",
                json!({ "code": "INVALID_CHANGE", "id": action_id, "message": message }),
            );
        }
        let mut clean_input = clean_input.as_object().cloned().unwrap_or_default();
        // What the owner shows somebody is a thing of the assistant that proposes it, whichever
        // assistant answers there.
        if let Some(sees) = clean_input.get_mut("sees").and_then(Value::as_array_mut) {
            let holder = prov.map_or(crate::souls::DEFAULT_SOUL_ID, |p| p.soul_id.as_str());
            for share in sees.iter_mut().filter_map(Value::as_object_mut) {
                share.insert("of".to_owned(), json!(holder));
            }
        }
        let mut clean_input_val = Value::Object(clean_input);

        let mut group_id = None;
        if let Some(group) = clean_input_val["group"].as_str().filter(|g| !g.is_empty()) {
            match super::chats::group_named(owner, group).await {
                Ok(id) => group_id = Some(id),
                Err(message) => {
                    return refuse(
                        "GROUP_UNKNOWN",
                        json!({ "code": "GROUP_UNKNOWN", "id": action_id, "message": message }),
                    );
                }
            }
        }

        let cannot = match action_id.strip_prefix("config.") {
            Some(key) => super::config_set::not_valid(key, &clean_input_val["value"]),
            None => cannot_apply(owner, action_id, &clean_input_val).await,
        };
        if let Some(why) = cannot {
            return refuse(
                "INVALID_CHANGE",
                json!({ "code": "INVALID_CHANGE", "id": action_id, "message": why }),
            );
        }

        let mut about_draft = None;
        if action_id == "plugin.publish" {
            let id = clean_input_val["plugin_id"].as_str().unwrap_or_default();
            let card = match super::plugin_write::card_of_draft(owner, id).await {
                Ok(card) => card,
                Err(why) => {
                    return refuse(
                        "INVALID_CHANGE",
                        json!({ "code": "INVALID_CHANGE", "id": action_id, "message": why }),
                    );
                }
            };
            entry.consequence = Some(card.powers);
            entry.consequence_id = Some(card.powers_id);
            entry.secret_field = card.key;
            if super::plugin_write::current_version(owner, id).is_some() {
                entry.title = "Update an app".to_owned();
                entry.title_id = "Perbarui aplikasi".to_owned();
            }
            about_draft = Some((card.mark, card.about));
        }
        let from = match read_action_value(owner, action_id, &clean_input_val) {
            Ok(v) => v,
            Err(err) => {
                return refuse(
                    "READ_FAILED",
                    json!({ "code": "READ_FAILED", "id": action_id, "message": err }),
                );
            }
        };
        if action_id == "soul.character"
            && let Some(soul) = clean_input_val["soul_id"].as_str()
            && let Some(old) = from.as_str()
            && let Some(new) = clean_input_val["instructions"].as_str()
            && let Some(refused) = super::chats::taught_elsewhere(owner, prov, soul, old, new).await
        {
            return refused;
        }
        let (of, to) = split_target(owner, &clean_input_val);
        // The card shows the name; what is applied is the group that has it now.
        if let Some(id) = group_id {
            clean_input_val["group"] = json!(id);
        }
        // A card that changes nothing makes people wonder what they missed.
        let is_so = to.as_ref().is_some_and(|to| only_changed(&from, to) == *to);
        if is_so && entry.secret_field.is_none() {
            continue;
        }

        let takes_away = takes_rights_away(action_id, &input);
        only_takes_away &= takes_away;
        if !takes_away && entry.risk > max_risk {
            max_risk = entry.risk;
        }
        if let Some(c) = entry.consequence {
            consequences.push(c);
        }
        if let Some(sf) = entry.secret_field {
            secret_spec = Some(json!({ "name": sf.name, "hint": sf.hint }));
        }
        let mut row = json!({
            "name": entry.title,
            "name_id": entry.title_id,
            "consequence_id": entry.consequence_id,
            "id": action_id,
            "of": of,
        });
        if entry.id == "provider.secret" {
            row["to"] = json!("***");
        } else if let Some(to) = &to {
            row["from"] = with_names(owner, &only_changed(&from, to));
            row["to"] = with_names(owner, to);
        }
        if let Some((mark, about)) = about_draft {
            row["to"] = json!(about);
            clean_input_val["draft"] = json!(mark);
        }
        rows.push(row);
        pending.push(PendingChange {
            id: action_id.to_owned(),
            input: clean_input_val,
            from,
            to: to.unwrap_or(Value::Null),
        });
    }

    if pending.is_empty() {
        return done(json!({
            "ok": true,
            "already_so": true,
            "next": "It is like that already, so nothing changes and there is no card. Do not mention one.",
        }));
    }

    let now_ms = owner.handle().clock().now().as_millis();
    let hash = monoharness_core::blake3::hash(format!("{now_ms}-{rows:?}").as_bytes());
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
    let mut names: Vec<String> = rows
        .iter()
        .filter_map(|row| row["name"].as_str().map(ToOwned::to_owned))
        .collect();
    names.dedup();
    let title = names.join(", ");
    let consequence = (!consequences.is_empty()).then(|| consequences.join(" "));

    let read_from_outside = prov.is_none_or(|p| p.taint != Taint::Trusted);
    if read_from_outside && !only_takes_away {
        max_risk = max_risk.max(ActionRisk::Normal);
    }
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
    let saved = {
        let channels = owner.handle().channels();
        let mut channels = channels.lock().unwrap_or_else(|e| e.into_inner());
        channels.put_proposal(item).and_then(|stored| {
            let replaced = match stored.state.as_str() {
                "failed" => Vec::new(),
                _ => channels.close_replaced(&stored)?,
            };
            Ok((stored, replaced))
        })
    };
    let (stored, replaced) = match saved {
        Ok(saved) => saved,
        Err(e) => return failed("PROPOSAL_SAVE_FAILED", e.to_string()),
    };
    for id in replaced.iter().chain([&proposal_id]) {
        owner.notify_message_changed(&place, &format!("prop-{id}"));
    }
    let who_answers = who_answers(owner, &stored.pending_changes);
    let rights = rights_beside(owner, &stored.pending_changes);
    let older = (!replaced.is_empty()).then_some(
        "This one takes the place of the older card for the same thing, which can no longer be pressed: never ask for it.",
    );
    done(json!({
        "ok": stored.state != "failed",
        "next": "The person sees this as a card below your answer, never above it. Say in one short sentence that it is done or, when its state is open, that it takes effect once they press Apply on it (Indonesian: Terapkan), in their language and by name. Only they can press it: never offer to do it. Do not repeat the card, ids or internal values.",
        "older_card": older,
        "who_answers": who_answers,
        "still_holds": rights,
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

/// To take somebody's rights away harms nobody, and cannot wait until a button is pressed.
fn takes_rights_away(action_id: &str, input: &Value) -> bool {
    action_id == "people.allow"
        && input["may"]
            .as_str()
            .is_none_or(|may| may.trim().is_empty())
        && input["sees"].as_array().is_none_or(Vec::is_empty)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_right_that_is_taken_away_needs_no_button() {
        let of = |input: Value| takes_rights_away("people.allow", &input);
        assert!(of(json!({ "name": "Sari", "may": "" })));
        assert!(of(json!({ "name": "Sari", "may": null, "sees": [] })));
        assert!(!of(json!({ "name": "Sari", "may": "see the cash" })));
        assert!(!of(
            json!({ "name": "Sari", "sees": [{ "tool": "files.read" }] })
        ));
        assert!(!takes_rights_away(
            "soul.character",
            &json!({ "instructions": "" })
        ));
    }
}
