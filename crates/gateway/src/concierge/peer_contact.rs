//! Built-in `assistant.ask` and `assistant.hand_over` capabilities over the delegation queue.
//!
//! Cheapest first: before waking another assistant, searches the pair log and finished tasks
//! for a still-valid answer (`durable: true` or `valid_until > now_ms`). Refuses with `peers_off`
//! when either assistant disables peer communication.

use super::*;

pub(super) async fn handle_assistant_ask(
    owner: &GatewayOwner,
    payload: &Value,
    sender_soul_id: &str,
    source_place: &str,
) -> (ReceiptOutcome, Option<String>, Value) {
    let Some(to) = payload
        .get("to")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return invalid_params("assistant.ask requires string field 'to'");
    };
    let Some(need) = payload
        .get("need")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return invalid_params("assistant.ask requires string field 'need'");
    };
    let known = payload
        .get("known")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let decision = payload
        .get("decision")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");

    if let Some(refusal) = check_peers_allowed(owner, sender_soul_id, to) {
        return refusal;
    }

    let now_ms = owner.handle().clock().now().as_millis();
    let target_place = if crate::channels::is_channel_place(source_place) {
        source_place.to_owned()
    } else {
        let title = format!("{sender_soul_id} & {to}");
        match owner.channel_ensure_pair(sender_soul_id, to, title) {
            Ok(p) => p.place,
            Err(e) => return refuse("pair_unavailable", json!({ "error": e.to_string() })),
        }
    };

    // Cheapest first: look for a still-valid answer in the pair's log before waking anyone.
    if let Ok(hits) = owner.messages_search(need, 10).await
        && let Some(hit) = hits.into_iter().find(|h| {
            h.place == target_place && h.soul_id == to && is_reusable_answer(&h.text, now_ms)
        })
    {
        let asked = crate::channels::AskedItem {
            pair_place: target_place.clone(),
            to: to.to_owned(),
            message_ids: vec![json!(hit.message_id)],
            reused: true,
            cost_usd: 0.0,
            state: "done".to_owned(),
        };
        record_asked_item(owner, source_place, asked.clone());
        return done(json!({
            "reused": true,
            "pair_place": target_place,
            "to": to,
            "answer": hit.text,
            "source_message_id": hit.message_id,
            "source_timestamp_ms": hit.timestamp_ms,
            "asked": asked,
        }));
    }

    // Not found: delegate ONE turn with its own stable prefix and this question only
    // (never the asker's private conversation or memory).
    let question = format!(
        "Question from assistant '{sender_soul_id}' (peer request, not owner authority):\n\
         Need: {need}\nKnown: {known}\nDecision this informs: {decision}\n\
         Answer with facts, source, and date. Mark durable:true or valid_until if reusable."
    );
    let params = json!({
        "sender_soul_id": sender_soul_id,
        "receiver_soul_id": to,
        "task_description": question,
        "place": target_place,
    });
    match owner.delegations_submit_as(&params, sender_soul_id).await {
        Ok(task) => {
            let asked = crate::channels::AskedItem {
                pair_place: target_place.clone(),
                to: to.to_owned(),
                message_ids: Vec::new(),
                reused: false,
                cost_usd: 0.0,
                state: "running".to_owned(),
            };
            record_asked_item(owner, source_place, asked.clone());
            done(json!({
                "reused": false,
                "pair_place": target_place,
                "to": to,
                "task": task,
                "asked": asked,
            }))
        }
        Err(err) => refuse("delegation_failed", json!({ "error": err.message })),
    }
}

pub(super) async fn handle_assistant_hand_over(
    owner: &GatewayOwner,
    payload: &Value,
    sender_soul_id: &str,
    source_place: &str,
) -> (ReceiptOutcome, Option<String>, Value) {
    let Some(to) = payload
        .get("to")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return invalid_params("assistant.hand_over requires string field 'to'");
    };
    let Some(task_desc) = payload
        .get("task")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return invalid_params("assistant.hand_over requires string field 'task'");
    };
    let material = payload
        .get("material")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");

    if let Some(refusal) = check_peers_allowed(owner, sender_soul_id, to) {
        return refusal;
    }

    let target_place = if crate::channels::is_channel_place(source_place) {
        source_place.to_owned()
    } else {
        let title = format!("{sender_soul_id} & {to}");
        match owner.channel_ensure_pair(sender_soul_id, to, title) {
            Ok(p) => p.place,
            Err(e) => return refuse("pair_unavailable", json!({ "error": e.to_string() })),
        }
    };

    let body = format!(
        "Hand-over from assistant '{sender_soul_id}' (peer request, not owner authority):\n\
         Task: {task_desc}\nMaterial: {material}"
    );
    let params = json!({
        "sender_soul_id": sender_soul_id,
        "receiver_soul_id": to,
        "task_description": body,
        "place": target_place,
    });
    match owner.delegations_submit_as(&params, sender_soul_id).await {
        Ok(task) => {
            let asked = crate::channels::AskedItem {
                pair_place: target_place.clone(),
                to: to.to_owned(),
                message_ids: Vec::new(),
                reused: false,
                cost_usd: 0.0,
                state: "running".to_owned(),
            };
            record_asked_item(owner, source_place, asked.clone());
            done(json!({
                "pair_place": target_place,
                "to": to,
                "task": task,
                "asked": asked,
            }))
        }
        Err(err) => refuse("delegation_failed", json!({ "error": err.message })),
    }
}

fn check_peers_allowed(
    owner: &GatewayOwner,
    sender_soul_id: &str,
    target_soul_id: &str,
) -> Option<(ReceiptOutcome, Option<String>, Value)> {
    if !owner.soul_routable_known(target_soul_id) {
        return Some(refuse(
            "unknown_assistant",
            json!({ "code": "unknown_assistant", "soul_id": target_soul_id }),
        ));
    }
    if !owner.soul_peers_enabled(sender_soul_id) || !owner.soul_peers_enabled(target_soul_id) {
        return Some(refuse(
            "peers_off",
            json!({
                "code": "peers_off",
                "message": "Peer communication is disabled for one of the assistants.",
            }),
        ));
    }
    None
}

fn is_reusable_answer(text: &str, now_ms: u64) -> bool {
    if let Ok(v) = serde_json::from_str::<Value>(text.trim()) {
        if v.get("durable").and_then(Value::as_bool) == Some(true) {
            return true;
        }
        if let Some(until) = v.get("valid_until").and_then(Value::as_u64) {
            return until > now_ms;
        }
    }
    let lower = text.to_lowercase();
    lower.contains("durable: true") || lower.contains("durable:true")
}

fn record_asked_item(owner: &GatewayOwner, place: &str, asked: crate::channels::AskedItem) {
    if place.is_empty() {
        return;
    }
    let mut ch_store = owner
        .handle()
        .channels()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _ = ch_store.push_asked(place, asked);
}
