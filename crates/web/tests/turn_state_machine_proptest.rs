//! Property-based state-machine tests (`proptest`) for `monoharness-web` turn
//! lifecycle, atomic trace persistence, reload/restart recovery, and soul isolation.
//!
//! Enforces:
//! - `INV-TURN-01`: No duplicate assistant messages/deltas on re-attach, merge, or reload.
//! - `INV-TURN-02`: Failed turns always persist a terminal error trace/card (never ghosted).
//! - `INV-SOUL-01`: Zero cross-soul active turn or trace leakage across souls & places.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::http::StatusCode;
use monoharness_reason::{ProviderFailureClass, ScriptedModelProvider, ScriptedReply};
use monoharness_web::turn_registry::{
    ActiveTurnRegistry, MAX_TRACES_PER_PLACE, TurnEvent, TurnToolCall,
};
use proptest::prelude::*;
use serde_json::{Value, json};

use common::{boot_from_toml, call_with_headers, json_req, ollama_config};

const SOULS: [&str; 3] = ["soul", "coding", "finance"];

fn place_for(soul_idx: usize, slot: usize) -> String {
    let soul = SOULS[soul_idx % SOULS.len()];
    if slot.is_multiple_of(2) {
        format!("web:{soul}")
    } else {
        format!("web:{soul}:s{}", (slot / 2) % 3 + 1)
    }
}

#[derive(Debug, Clone)]
enum Op {
    StartTurn {
        soul_idx: usize,
        place_slot: usize,
        prompt: String,
    },
    PublishDelta {
        soul_idx: usize,
        place_slot: usize,
        chunk: String,
    },
    PublishReasoning {
        soul_idx: usize,
        place_slot: usize,
        chunk: String,
    },
    PublishToolCall {
        soul_idx: usize,
        place_slot: usize,
        tool_idx: u8,
        is_error: bool,
    },
    FinishOk {
        soul_idx: usize,
        place_slot: usize,
    },
    FinishError {
        soul_idx: usize,
        place_slot: usize,
        with_payload: bool,
        code: String,
    },
    ReloadTraces {
        place_slot: usize,
        soul_idx: usize,
    },
    SwitchSoul {
        soul_idx: usize,
    },
    RestartRegistry,
}

fn arb_token() -> impl Strategy<Value = String> {
    prop::string::string_regex("[a-z0-9_ ]{1,16}").expect("valid regex")
}

fn arb_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => (0usize..3, 0usize..6, arb_token()).prop_map(|(soul_idx, place_slot, prompt)| Op::StartTurn {
            soul_idx,
            place_slot,
            prompt,
        }),
        4 => (0usize..3, 0usize..6, arb_token()).prop_map(|(soul_idx, place_slot, chunk)| Op::PublishDelta {
            soul_idx,
            place_slot,
            chunk,
        }),
        3 => (0usize..3, 0usize..6, arb_token()).prop_map(|(soul_idx, place_slot, chunk)| Op::PublishReasoning {
            soul_idx,
            place_slot,
            chunk,
        }),
        2 => (0usize..3, 0usize..6, 0u8..8, any::<bool>()).prop_map(|(soul_idx, place_slot, tool_idx, is_error)| Op::PublishToolCall {
            soul_idx,
            place_slot,
            tool_idx,
            is_error,
        }),
        3 => (0usize..3, 0usize..6).prop_map(|(soul_idx, place_slot)| Op::FinishOk {
            soul_idx,
            place_slot,
        }),
        3 => (0usize..3, 0usize..6, any::<bool>(), prop_oneof![Just("provider_timeout"), Just("upstream_502"), Just("cancelled")])
            .prop_map(|(soul_idx, place_slot, with_payload, code)| Op::FinishError {
                soul_idx,
                place_slot,
                with_payload,
                code: code.to_owned(),
            }),
        2 => (0usize..3, 0usize..6).prop_map(|(soul_idx, place_slot)| Op::ReloadTraces {
            soul_idx,
            place_slot,
        }),
        2 => (0usize..3).prop_map(|soul_idx| Op::SwitchSoul { soul_idx }),
        1 => Just(Op::RestartRegistry),
    ]
}

#[derive(Debug, Clone)]
struct ActiveModel {
    turn_id: String,
    soul_id: String,
    user_text: String,
    reasoning: String,
    draft_text: String,
    tool_ids: BTreeSet<String>,
}

#[derive(Debug, Clone)]
struct FinishedModel {
    turn_id: String,
    soul_id: String,
    user_text: String,
    assistant_text: String,
    reasoning: String,
    failed: bool,
    error_code: Option<String>,
    tool_count: usize,
}

fn assert_reattach_no_duplicate_assistant(
    reg: &ActiveTurnRegistry,
    active: &ActiveModel,
    expected_done_ok: Option<bool>,
) {
    let (replay, live_rx) = reg
        .reattach(&active.turn_id)
        .expect("turn must be reattachable");
    assert_eq!(
        live_rx.is_some(),
        expected_done_ok.is_none(),
        "live receiver presence must match running status"
    );

    let deltas: Vec<&str> = replay
        .iter()
        .filter_map(|ev| match ev {
            TurnEvent::Delta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    // INV-TURN-01: at most 1 consolidated Delta snapshot on reattach, never duplicated.
    assert!(
        deltas.len() <= 1,
        "reattach emitted {} Delta events instead of <=1: {:?}",
        deltas.len(),
        deltas
    );
    if active.draft_text.is_empty() {
        assert!(deltas.is_empty());
    } else {
        assert_eq!(deltas, vec![active.draft_text.as_str()]);
    }

    let thinkings: Vec<&str> = replay
        .iter()
        .filter_map(|ev| match ev {
            TurnEvent::Thinking { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(thinkings.len() <= 1);
    if !active.reasoning.is_empty() {
        assert_eq!(thinkings, vec![active.reasoning.as_str()]);
    }

    if let Some(ok) = expected_done_ok {
        assert!(matches!(replay.last(), Some(TurnEvent::Done { ok: d }) if *d == ok));
    }
}

fn assert_place_traces_match(
    reg: &ActiveTurnRegistry,
    place: &str,
    expected: &[FinishedModel],
    all_expected_by_place: &BTreeMap<String, Vec<FinishedModel>>,
) {
    let traces = reg.traces_for_place(place);
    let expected_slice = if expected.len() > MAX_TRACES_PER_PLACE {
        &expected[expected.len() - MAX_TRACES_PER_PLACE..]
    } else {
        expected
    };
    assert_eq!(
        traces.len(),
        expected_slice.len(),
        "trace count mismatch for {place}"
    );

    let mut seen_turn_ids = BTreeSet::new();
    for (actual, exp) in traces.iter().zip(expected_slice.iter()) {
        // INV-TURN-01: no duplicate turn trace in persisted ring buffer.
        assert!(
            seen_turn_ids.insert(actual.turn_id.clone()),
            "duplicate turn_id {} in {place}",
            actual.turn_id
        );
        assert_eq!(actual.turn_id, exp.turn_id);
        assert_eq!(actual.user_text, exp.user_text);
        assert_eq!(actual.assistant_text, exp.assistant_text);
        assert_eq!(actual.reasoning, exp.reasoning);
        assert_eq!(actual.tool_calls.len(), exp.tool_count);
        if exp.failed {
            // INV-TURN-02: failed turns always persist an error + error_code (never ghosted).
            assert!(
                actual.error.as_ref().is_some_and(|e| !e.trim().is_empty()),
                "failed turn {} missing persisted error text",
                actual.turn_id
            );
            assert_eq!(actual.error_code, exp.error_code);
        } else {
            assert!(actual.error.is_none());
        }
    }

    // INV-SOUL-01: zero cross-soul trace leakage across places belonging to different souls.
    let expected_soul = place
        .strip_prefix("web:")
        .and_then(|rest| rest.split(':').next())
        .unwrap_or("soul");
    for (other_place, other_list) in all_expected_by_place {
        if other_place == place {
            continue;
        }
        for other_exp in other_list {
            if other_exp.soul_id != expected_soul {
                assert!(
                    !seen_turn_ids.contains(&other_exp.turn_id),
                    "cross-soul trace leak: {} from soul {} appeared in {}",
                    other_exp.turn_id,
                    other_exp.soul_id,
                    place
                );
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn proptest_turn_state_machine_invariants(ops in prop::collection::vec(arb_op(), 1..48)) {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut reg = ActiveTurnRegistry::with_data_dir(dir.path());
        let mut active_by_key: BTreeMap<(String, String), ActiveModel> = BTreeMap::new();
        let mut finished_by_place: BTreeMap<String, Vec<FinishedModel>> = BTreeMap::new();
        let mut clock_ms: u64 = 10_000;

        for op in ops {
            clock_ms += 25;
            match op {
                Op::StartTurn { soul_idx, place_slot, prompt } => {
                    let soul = SOULS[soul_idx % SOULS.len()].to_owned();
                    let place = place_for(soul_idx, place_slot);
                    let (turn_id, _rx) = reg.start_turn_with_prompt(
                        soul.clone(),
                        place.clone(),
                        clock_ms,
                        None,
                        prompt.clone(),
                    );
                    assert!(reg.is_running(&soul, &place));
                    let model = ActiveModel {
                        turn_id: turn_id.clone(),
                        soul_id: soul.clone(),
                        user_text: prompt,
                        reasoning: String::new(),
                        draft_text: String::new(),
                        tool_ids: BTreeSet::new(),
                    };
                    assert_reattach_no_duplicate_assistant(&reg, &model, None);
                    active_by_key.insert((soul, place), model);
                }
                Op::PublishDelta { soul_idx, place_slot, chunk } => {
                    let soul = SOULS[soul_idx % SOULS.len()].to_owned();
                    let place = place_for(soul_idx, place_slot);
                    if let Some(model) = active_by_key.get_mut(&(soul, place)) {
                        reg.publish(&model.turn_id, TurnEvent::Delta { text: chunk.clone() }, clock_ms);
                        model.draft_text.push_str(&chunk);
                        assert_reattach_no_duplicate_assistant(&reg, model, None);
                    }
                }
                Op::PublishReasoning { soul_idx, place_slot, chunk } => {
                    let soul = SOULS[soul_idx % SOULS.len()].to_owned();
                    let place = place_for(soul_idx, place_slot);
                    if let Some(model) = active_by_key.get_mut(&(soul, place)) {
                        reg.publish(&model.turn_id, TurnEvent::Thinking { text: chunk.clone() }, clock_ms);
                        model.reasoning.push_str(&chunk);
                        assert_reattach_no_duplicate_assistant(&reg, model, None);
                    }
                }
                Op::PublishToolCall { soul_idx, place_slot, tool_idx, is_error } => {
                    let soul = SOULS[soul_idx % SOULS.len()].to_owned();
                    let place = place_for(soul_idx, place_slot);
                    if let Some(model) = active_by_key.get_mut(&(soul, place)) {
                        let tc_id = format!("tc-{tool_idx}");
                        reg.record_tool_call(
                            &model.turn_id,
                            TurnToolCall {
                                id: tc_id.clone(),
                                name: format!("tool.{tool_idx}"),
                                args: Some(json!({ "idx": tool_idx })),
                                result: None,
                                is_error: false,
                                status: Some("running".to_owned()),
                                ..TurnToolCall::default()
                            },
                        );
                        let outcome = if is_error { "failed" } else { "ok" };
                        reg.update_tool_receipt(&model.turn_id, Some(&tc_id), outcome, Some(json!({ "ok": !is_error })));
                        model.tool_ids.insert(tc_id);
                    }
                }
                Op::FinishOk { soul_idx, place_slot } => {
                    let soul = SOULS[soul_idx % SOULS.len()].to_owned();
                    let place = place_for(soul_idx, place_slot);
                    if let Some(model) = active_by_key.remove(&(soul.clone(), place.clone())) {
                        reg.publish(&model.turn_id, TurnEvent::Done { ok: true }, clock_ms);
                        assert!(!reg.is_running(&soul, &place));
                        assert_reattach_no_duplicate_assistant(&reg, &model, Some(true));
                        finished_by_place.entry(place.clone()).or_default().push(FinishedModel {
                            turn_id: model.turn_id,
                            soul_id: model.soul_id,
                            user_text: model.user_text,
                            assistant_text: model.draft_text,
                            reasoning: model.reasoning,
                            failed: false,
                            error_code: None,
                            tool_count: model.tool_ids.len(),
                        });
                        if let Some(exp) = finished_by_place.get(&place) {
                            assert_place_traces_match(&reg, &place, exp, &finished_by_place);
                        }
                    }
                }
                Op::FinishError { soul_idx, place_slot, with_payload, code } => {
                    let soul = SOULS[soul_idx % SOULS.len()].to_owned();
                    let place = place_for(soul_idx, place_slot);
                    if let Some(model) = active_by_key.remove(&(soul.clone(), place.clone())) {
                        let expected_code = if with_payload {
                            reg.publish(
                                &model.turn_id,
                                TurnEvent::Error {
                                    payload: json!({
                                        "type": "error",
                                        "code": code,
                                        "user_message": format!("Error: {code}"),
                                    }),
                                },
                                clock_ms,
                            );
                            code
                        } else {
                            "turn_failed".to_owned()
                        };
                        reg.publish(&model.turn_id, TurnEvent::Done { ok: false }, clock_ms);
                        assert!(!reg.is_running(&soul, &place));
                        assert_reattach_no_duplicate_assistant(&reg, &model, Some(false));
                        finished_by_place.entry(place.clone()).or_default().push(FinishedModel {
                            turn_id: model.turn_id,
                            soul_id: model.soul_id,
                            user_text: model.user_text,
                            assistant_text: model.draft_text,
                            reasoning: model.reasoning,
                            failed: true,
                            error_code: Some(expected_code),
                            tool_count: model.tool_ids.len(),
                        });
                        if let Some(exp) = finished_by_place.get(&place) {
                            assert_place_traces_match(&reg, &place, exp, &finished_by_place);
                        }
                    }
                }
                Op::ReloadTraces { soul_idx, place_slot } => {
                    let place = place_for(soul_idx, place_slot);
                    let reloaded = ActiveTurnRegistry::with_data_dir(dir.path());
                    let exp = finished_by_place.get(&place).map_or(&[][..], Vec::as_slice);
                    assert_place_traces_match(&reloaded, &place, exp, &finished_by_place);
                }
                Op::SwitchSoul { soul_idx } => {
                    let target_soul = SOULS[soul_idx % SOULS.len()];
                    let snapshots = reg.list_active();
                    for snap in &snapshots {
                        if snap.soul_id == target_soul {
                            assert!(
                                snap.place == format!("web:{target_soul}")
                                    || snap.place.starts_with(&format!("web:{target_soul}:")),
                                "INV-SOUL-01 violated: active snapshot place {} leaked into soul {}",
                                snap.place,
                                target_soul
                            );
                        } else {
                            assert_ne!(
                                snap.place,
                                format!("web:{target_soul}"),
                                "INV-SOUL-01 violated: soul {} place owned by {}",
                                snap.place,
                                snap.soul_id
                            );
                        }
                    }
                }
                Op::RestartRegistry => {
                    drop(reg);
                    reg = ActiveTurnRegistry::with_data_dir(dir.path());
                    // Running turns are cleared on process restart, while persisted traces survive 100%.
                    active_by_key.clear();
                    assert!(reg.list_active().is_empty());
                    for (place, exp) in &finished_by_place {
                        assert_place_traces_match(&reg, place, exp, &finished_by_place);
                    }
                }
            }
        }

        // Final full-place consistency sweep after sequence completes.
        for (place, exp) in &finished_by_place {
            assert_place_traces_match(&reg, place, exp, &finished_by_place);
        }
    }
}

/// End-to-end HTTP `POST /api/sessions/{place}/chat` + `GET /api/sessions/{place}/messages`
/// check across `AppState` reload verifying:
/// - `INV-TURN-01` (exactly one assistant reply per user turn, no duplicate assistant messages)
/// - `INV-TURN-02` (failed turns persist a terminal error card across reload, never ghosted)
/// - `INV-SOUL-01` (cross-soul messages never leak across souls on reload)
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn http_messages_merge_enforces_no_duplicates_no_ghosting_and_soul_isolation() {
    let soul_place = "web:soul:p1";
    let coding_place = "web:coding:p1";
    let soul_speak = json!({
        "acts": [{
            "act": "act",
            "capability_id": "chat.speak",
            "places": [soul_place],
            "people": [],
            "payload": "Single reply",
            "motivation": 4,
            "confidence_0_20": 10,
            "used_ids": []
        }]
    })
    .to_string();
    let coding_speak = json!({
        "acts": [{
            "act": "act",
            "capability_id": "chat.speak",
            "places": [coding_place],
            "people": [],
            "payload": "Coding reply",
            "motivation": 4,
            "confidence_0_20": 10,
            "used_ids": []
        }]
    })
    .to_string();
    let provider = Arc::new(ScriptedModelProvider::from_replies([
        ScriptedReply::text(soul_speak),
        ScriptedReply::failure(ProviderFailureClass::Timeout, "simulated idle timeout"),
        ScriptedReply::text(coding_speak),
    ]));
    let env = boot_from_toml(
        ollama_config("http://127.0.0.1:9", ""),
        "proptest-http-merge-",
        Some(provider),
    )
    .await;

    // Create secondary `coding` soul via HTTP API.
    let (status, _, create_body) = call_with_headers(
        &env.app,
        json_req(
            "POST",
            "/api/souls",
            &json!({ "name": "Coding" }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{create_body}");
    let created_soul: Value = serde_json::from_str(&create_body).expect("soul json");
    let coding_id = created_soul["soul_id"].as_str().expect("coding soul_id");
    let coding_real_place = format!("web:{coding_id}:p1");

    // 1) Successful turn on `soul_place`.
    let (status, _, sse_ok) = call_with_headers(
        &env.app,
        json_req(
            "POST",
            &format!("/api/sessions/{soul_place}/chat"),
            &json!({ "text": "Hello Mono" }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sse_ok}");

    // 2) Failed turn on `soul_place` (must synthesize persisted error card on reload).
    let (status, _, sse_err) = call_with_headers(
        &env.app,
        json_req(
            "POST",
            &format!("/api/sessions/{soul_place}/chat"),
            &json!({ "text": "Fail this turn" }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sse_err}");
    assert!(sse_err.contains("provider_timeout"), "{sse_err}");

    // 3) Separate turn on `coding_real_place` (must never leak into `soul_place`).
    let (status, _, sse_coding) = call_with_headers(
        &env.app,
        json_req(
            "POST",
            &format!("/api/sessions/{coding_real_place}/chat"),
            &json!({ "text": "Coding secret prompt" }),
            &env,
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sse_coding}");

    // Rebuild AppState on the same data_dir to simulate a full process/page reload.
    let reloaded_state = monoharness_web::AppState::new(
        Arc::clone(&env.state.owner),
        Arc::clone(&env.state.auth),
        env.dir.path().to_path_buf(),
        None,
    );
    let reloaded_app = monoharness_web::build_app(reloaded_state);

    // Query `soul_place` over HTTP.
    let (status, _, body) = call_with_headers(
        &reloaded_app,
        json_req(
            "GET",
            &format!("/api/sessions/{soul_place}/messages"),
            &json!({}),
            &env,
            false,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let parsed: Value = serde_json::from_str(&body).expect("messages json");
    let msgs = parsed["messages"].as_array().expect("messages array");

    let user_count = msgs.iter().filter(|m| m["role"] == "user").count();
    let assistant_count = msgs.iter().filter(|m| m["role"] == "assistant").count();
    assert_eq!(user_count, 2, "expected 2 user messages, got: {msgs:?}");
    assert_eq!(
        assistant_count, 2,
        "INV-TURN-01/02 violated: expected exactly 2 assistant entries (1 reply + 1 error), got: {msgs:?}"
    );
    assert_eq!(msgs[0]["text"], "Hello Mono");
    assert_eq!(msgs[1]["text"], "Single reply");
    assert_eq!(msgs[2]["text"], "Fail this turn");
    assert_eq!(msgs[3]["error_code"], "provider_timeout");
    assert!(
        msgs[3]["error"]
            .as_str()
            .is_some_and(|e| !e.trim().is_empty()),
        "INV-TURN-02 violated: missing error message on failed turn: {:?}",
        msgs[3]
    );
    assert!(
        !body.contains("Coding secret prompt") && !body.contains("Coding reply"),
        "INV-SOUL-01 violated: coding messages leaked into soul_place"
    );
}
