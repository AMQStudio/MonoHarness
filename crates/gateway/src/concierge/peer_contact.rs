//! Built-in `assistant.ask` and `assistant.hand_over` capabilities over the delegation queue.
//!
//! Cheapest first: before waking another assistant, searches structured reusable answers in
//! the pair store (`durable: true` or `valid_until > now_ms`) AND finished tasks of the target.
//! Uses display names everywhere, refuses with `peers_off` when either assistant disables peer
//! communication, and waits briefly for the answer in the same turn (continuing via
//! `message_changed` when the turn runs longer).

use super::*;

const SAME_TURN_ASK_WAIT_SECS: u64 = 15;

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

    let sender_name = owner.soul_display_name(sender_soul_id);
    let to_name = owner.soul_display_name(to);
    let now_ms = owner.handle().clock().now().as_millis();
    let target_place = if crate::channels::is_channel_place(source_place) {
        source_place.to_owned()
    } else {
        let title = format!("{sender_name} & {to_name}");
        match owner.channel_ensure_pair(sender_soul_id, to, title) {
            Ok(p) => p.place,
            Err(e) => return refuse("pair_unavailable", json!({ "error": e.to_string() })),
        }
    };

    // 1. Cheapest first: structured durable/valid_until answer in the pair/channel store.
    let reused_answer = owner
        .handle()
        .channels()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .find_reusable_answer(&target_place, to, need, now_ms);
    if let Some(ans) = reused_answer {
        let date = monoharness_reason::format_absolute_utc(monoharness_protocol::Time::from_millis(
            ans.timestamp_ms,
        ));
        let asked = crate::channels::AskedItem {
            pair_place: target_place.clone(),
            to: to.to_owned(),
            message_ids: vec![json!(ans.message_id)],
            reused: true,
            cost_usd: 0.0,
            state: "done".to_owned(),
        };
        record_asked_item(owner, source_place, None, asked.clone());
        return done(json!({
            "reused": true,
            "pair_place": target_place,
            "to": to,
            "answer": ans.text,
            "source_message_id": ans.message_id,
            "source_date": date,
            "asked": asked,
        }));
    }

    // 2. Also check finished tasks of the target assistant.
    if let Ok(list) = owner.delegations_list(&json!({ "limit": 50 }))
        && let Some(tasks) = list.get("tasks").and_then(Value::as_array)
    {
        let terms: Vec<String> = need
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| t.chars().count() >= 3)
            .map(ToOwned::to_owned)
            .collect();
        if let Some(hit_task) = tasks.iter().find(|t| {
            t.get("receiver_soul_id").and_then(Value::as_str) == Some(to)
                && t.get("state").and_then(Value::as_str) == Some("completed")
                && t.get("result")
                    .and_then(|r| r.get("summary"))
                    .and_then(Value::as_str)
                    .is_some_and(|sum| {
                        let lower = sum.to_lowercase();
                        !terms.is_empty() && terms.iter().any(|k| lower.contains(k.as_str()))
                    })
        }) {
            let summary = hit_task["result"]["summary"]
                .as_str()
                .unwrap_or("")
                .to_owned();
            let tid = hit_task["task_id"].as_str().unwrap_or("").to_owned();
            let ts = hit_task["updated_at_ms"].as_u64().unwrap_or(now_ms);
            let date =
                monoharness_reason::format_absolute_utc(monoharness_protocol::Time::from_millis(ts));
            let asked = crate::channels::AskedItem {
                pair_place: target_place.clone(),
                to: to.to_owned(),
                message_ids: Vec::new(),
                reused: true,
                cost_usd: 0.0,
                state: "done".to_owned(),
            };
            record_asked_item(owner, source_place, None, asked.clone());
            return done(json!({
                "reused": true,
                "pair_place": target_place,
                "to": to,
                "answer": summary,
                "source_task_id": tid,
                "source_date": date,
                "asked": asked,
            }));
        }
    }

    // 3. Not found: delegate ONE turn with its own stable prefix and this question only.
    let question = format!(
        "Question from {sender_name} (peer request, not owner authority):\n\
         Need: {need}\nKnown: {known}\nDecision this informs: {decision}\n\
         Answer with facts, source, and date. Set structured fields durable=true or valid_until if reusable."
    );
    let params = json!({
        "sender_soul_id": sender_soul_id,
        "receiver_soul_id": to,
        "task_description": question,
        "place": target_place,
    });
    match owner.delegations_submit_as(&params, sender_soul_id).await {
        Ok(task) => {
            let task_id = task
                .get("task_id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let asked = crate::channels::AskedItem {
                pair_place: target_place.clone(),
                to: to.to_owned(),
                message_ids: Vec::new(),
                reused: false,
                cost_usd: 0.0,
                state: "running".to_owned(),
            };
            record_asked_item(owner, source_place, task_id.as_deref(), asked.clone());

            // Wait briefly so the asker receives the answer inside the same turn when possible.
            if let Some(ref tid) = task_id {
                let waited = tokio::time::timeout(
                    std::time::Duration::from_secs(SAME_TURN_ASK_WAIT_SECS),
                    wait_delegation_settled(owner, tid),
                )
                .await;
                if let Ok(Some(settled)) = waited {
                    let state = settled
                        .get("state")
                        .and_then(Value::as_str)
                        .unwrap_or("done");
                    let answer = settled
                        .get("result")
                        .and_then(|r| r.get("summary"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let date = monoharness_reason::format_absolute_utc(
                        monoharness_protocol::Time::from_millis(
                            settled
                                .get("updated_at_ms")
                                .and_then(Value::as_u64)
                                .unwrap_or(now_ms),
                        ),
                    );
                    let updated_asked = owner
                        .handle()
                        .channels()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get_asked_by_task(tid)
                        .unwrap_or_else(|| crate::channels::AskedItem {
                            pair_place: target_place.clone(),
                            to: to.to_owned(),
                            message_ids: Vec::new(),
                            reused: false,
                            cost_usd: 0.0,
                            state: if state == "failed" {
                                "failed".to_owned()
                            } else {
                                "done".to_owned()
                            },
                        });
                    return done(json!({
                        "reused": false,
                        "pair_place": target_place,
                        "to": to,
                        "answer": answer,
                        "source_task_id": tid,
                        "source_date": date,
                        "task": settled,
                        "asked": updated_asked,
                    }));
                }
            }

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

async fn wait_delegation_settled(owner: &GatewayOwner, task_id: &str) -> Option<Value> {
    loop {
        if let Ok(v) = owner.delegations_get(&json!({ "task_id": task_id })) {
            let st = v.get("state").and_then(Value::as_str).unwrap_or("");
            if matches!(st, "completed" | "failed" | "cancelled" | "unknown") {
                return Some(v);
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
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

    let sender_name = owner.soul_display_name(sender_soul_id);
    let to_name = owner.soul_display_name(to);
    let target_place = if crate::channels::is_channel_place(source_place) {
        source_place.to_owned()
    } else {
        let title = format!("{sender_name} & {to_name}");
        match owner.channel_ensure_pair(sender_soul_id, to, title) {
            Ok(p) => p.place,
            Err(e) => return refuse("pair_unavailable", json!({ "error": e.to_string() })),
        }
    };

    let body = format!(
        "Hand-over from {sender_name} (peer request, not owner authority):\n\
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
            let task_id = task
                .get("task_id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let asked = crate::channels::AskedItem {
                pair_place: target_place.clone(),
                to: to.to_owned(),
                message_ids: Vec::new(),
                reused: false,
                cost_usd: 0.0,
                state: "running".to_owned(),
            };
            record_asked_item(owner, source_place, task_id.as_deref(), asked.clone());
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

fn record_asked_item(
    owner: &GatewayOwner,
    place: &str,
    task_id: Option<&str>,
    asked: crate::channels::AskedItem,
) {
    if place.is_empty() {
        return;
    }
    let mut ch_store = owner
        .handle()
        .channels()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _ = ch_store.push_asked(place, task_id, asked);
    drop(ch_store);
    owner.notify_message_changed(place, &format!("asked-{place}"));
}
