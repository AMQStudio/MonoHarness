//! End-to-end long-work proof through the real gateway: 60 tool steps, a joined user message
//! at step 20, a 429 summary failure followed by a real summary, and a restart at step 40.
//! Verifies the final prompt keeps BOTH user messages word for word plus the summary.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use monoharness_core::{CoreConfig, Input, NoopDoors};
use monoharness_gateway::{GatewayRuntime, SystemClock};
use monoharness_protocol::{
    ActorId, Audience, CapabilityFlags, CapabilityKind, OpaquePayload, Percept, PlaceId, Time,
};
use monoharness_reason::ProviderSecrets;
use serde_json::json;

use crate::guest_tests::spawn_mock_body_with_caps;
use crate::registry_admin_tests::serve_with;
use crate::tool_disclosure_tests::{PLACE, calls, capability, speak};

const FIRST_REQ: &str = "FIRST REQUEST: build all modules and write CHANGES.md";
const JOINED_MSG: &str = "SECOND INSTRUCTION: also include a module index";
const SUMMARY_TEXT: &str = "## Goal\nBuild modules and write CHANGES.md\n## Decisions\nKeep both requests\n## Facts (with event ids)\n- step results recorded\n## Files and artifacts\n- CHANGES.md\n## Open work\n- finish remaining steps";

fn small_window_registry(base_url: &str) -> String {
    format!(
        r#"
[providers.mock]
dialect = "openai_chat"
base_url = "{base_url}/v1"
keyless = true
nested_reasoning = false
response_format = false
named_tool_choice = false
parallel_tool_calls = true
retry = {{ max_retries = 1, backoff_base_ms = 1, honor_x_should_retry = false, honor_retry_after = false }}

[models.small]
context_window = 6000
routes = [{{ provider = "mock", model = "small-1" }}]
"#
    )
}

fn chat_ok(content: &str, prompt_tokens: u64) -> String {
    json!({
        "id": "chatcmpl-test",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": content },
            "finish_reason": "stop"
        }],
        "usage": { "prompt_tokens": prompt_tokens, "completion_tokens": 20, "total_tokens": prompt_tokens + 20 }
    })
    .to_string()
}

fn tool_ok(name: &str, args: &serde_json::Value, prompt_tokens: u64) -> String {
    json!({
        "id": "chatcmpl-tool",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": name, "arguments": args.to_string() }
                }]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": { "prompt_tokens": prompt_tokens, "completion_tokens": 30, "total_tokens": prompt_tokens + 30 }
    })
    .to_string()
}

fn make_percept(text: &str, ms: u64) -> Percept {
    let mut p = Percept::minimal(
        ActorId::new("per_owner"),
        PlaceId::new(PLACE),
        Audience::new([ActorId::new("per_owner"), ActorId::new("soul")]),
        Time::from_millis(ms),
        OpaquePayload::from_bytes(text.as_bytes()),
    );
    p.addressees = vec![ActorId::new("soul")];
    p
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn long_work_60_steps_joined_message_429_summary_and_restart_keeps_both_messages() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store_dir = dir.path().join("store");
    let cfg_path = dir.path().join("monoharness.toml");
    let reg_path = dir.path().join("models.toml");

    let step = Arc::new(AtomicUsize::new(0));
    let summary_calls = Arc::new(AtomicUsize::new(0));
    let summary_429s = Arc::new(AtomicUsize::new(0));
    let summary_ok = Arc::new(AtomicUsize::new(0));
    let failed_once = Arc::new(AtomicBool::new(false));
    let last_prompt = Arc::new(Mutex::new(String::new()));
    let hit_20 = Arc::new(Mutex::new(None::<std::sync::mpsc::Sender<()>>));
    let (joined_tx, joined_rx) = std::sync::mpsc::channel::<()>();
    let joined_rx = Arc::new(Mutex::new(joined_rx));
    let (hit_40_tx, hit_40_rx) = std::sync::mpsc::channel::<()>();
    let hit_40_tx = Arc::new(Mutex::new(Some(hit_40_tx)));
    let (hit_20_tx, hit_20_rx) = std::sync::mpsc::channel::<()>();
    *hit_20.lock().unwrap() = Some(hit_20_tx);

    let step_srv = Arc::clone(&step);
    let sum_calls_srv = Arc::clone(&summary_calls);
    let sum_429_srv = Arc::clone(&summary_429s);
    let sum_ok_srv = Arc::clone(&summary_ok);
    let failed_once_srv = Arc::clone(&failed_once);
    let last_prompt_srv = Arc::clone(&last_prompt);
    let hit_20_srv = Arc::clone(&hit_20);
    let joined_rx_srv = Arc::clone(&joined_rx);
    let hit_40_tx_srv = Arc::clone(&hit_40_tx);

    let (base, _seen) = serve_with(move |line, body| {
        if !line.contains("/chat/completions") {
            return (404, "{}");
        }
        let is_summary = body.contains("Summarize the older part of this conversation");
        if is_summary {
            sum_calls_srv.fetch_add(1, Ordering::SeqCst);
            // First summary request (including its retry) returns 429; later ones succeed.
            if !failed_once_srv.load(Ordering::SeqCst) {
                let n = sum_429_srv.fetch_add(1, Ordering::SeqCst);
                if n >= 1 {
                    failed_once_srv.store(true, Ordering::SeqCst);
                }
                let s = json!({"error": {"message": "rate limited", "type": "rate_limit_error"}})
                    .to_string();
                return (429, Box::leak(s.into_boxed_str()));
            }
            sum_ok_srv.fetch_add(1, Ordering::SeqCst);
            return (200, Box::leak(chat_ok(SUMMARY_TEXT, 300).into_boxed_str()));
        }

        let n = step_srv.fetch_add(1, Ordering::SeqCst);
        *last_prompt_srv.lock().unwrap() = body.to_owned();
        if n == 20 {
            if let Some(tx) = hit_20_srv.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let _ = joined_rx_srv
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(10));
        }
        if n == 40
            && let Some(tx) = hit_40_tx_srv.lock().unwrap().take()
        {
            let _ = tx.send(());
        }
        let fake_prompt_tokens = 2_000 + (n as u64).min(20) * 200;
        if n < 60 {
            let pad = format!("step-{n:02} {}", "x".repeat(160));
            let s = tool_ok("work_step", &json!({"payload": pad}), fake_prompt_tokens);
            (200, Box::leak(s.into_boxed_str()))
        } else {
            let _ = calls;
            let s = chat_ok("all 60 steps finished", fake_prompt_tokens);
            (200, Box::leak(s.into_boxed_str()))
        }
    });

    std::fs::write(&reg_path, small_window_registry(&base)).expect("models.toml");
    let cfg_text = format!(
        "version = 1\n[runtime]\nburst_debounce_ms = 0\nmodel_max_retries = 1\n[registry]\npath = \"{}\"\n[model]\nalias = \"small\"\n",
        reg_path.display()
    );
    std::fs::write(&cfg_path, cfg_text).expect("monoharness.toml");
    let secrets = ProviderSecrets::default();
    let cfg = monoharness_gateway::load_config_file(&cfg_path, &dir.path().join("secrets.toml"))
        .expect("config");

    let work_cap = capability(
        "work.step",
        CapabilityFlags {
            kind: Some(CapabilityKind::Read),
            pin_static_core: true,
            ..CapabilityFlags::default()
        },
    );

    // Boot 1: steps 0..40, joined message at step 20, 429 summary failure then real summary.
    let rt1 = GatewayRuntime::start_segmented(
        cfg.clone(),
        &secrets,
        store_dir.clone(),
        CoreConfig::default(),
        NoopDoors,
        crate::fixtures::runtime_options(&secrets, Arc::new(SystemClock::new()), None),
    )
    .await
    .expect("boot 1");
    let (_b1, ctrl1, _exec1) = spawn_mock_body_with_caps(
        &rt1.handle(),
        "body-work",
        &[PLACE],
        vec![speak(), work_cap.clone()],
    );
    let _tx1 = ctrl1.wait_connected().await;
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;

    rt1.handle()
        .submit_and_wait(Input::Percept(Box::new(make_percept(FIRST_REQ, 1_000_000))))
        .await
        .expect("first percept");

    let _ = tokio::task::spawn_blocking(move || {
        hit_20_rx.recv_timeout(std::time::Duration::from_secs(30))
    })
    .await;
    rt1.handle()
        .submit_and_wait(Input::Percept(Box::new(make_percept(
            JOINED_MSG, 1_000_500,
        ))))
        .await
        .expect("joined percept");
    let _ = joined_tx.send(());

    let _ = tokio::task::spawn_blocking(move || {
        hit_40_rx.recv_timeout(std::time::Duration::from_secs(30))
    })
    .await;
    rt1.shutdown().await;

    // Boot 2: restart at step 40 and continue through step 60.
    let rt2 = GatewayRuntime::start_segmented(
        cfg,
        &secrets,
        store_dir,
        CoreConfig::default(),
        NoopDoors,
        crate::fixtures::runtime_options(&secrets, Arc::new(SystemClock::new()), None),
    )
    .await
    .expect("boot 2");
    let (_b2, ctrl2, _exec2) = spawn_mock_body_with_caps(
        &rt2.handle(),
        "body-work",
        &[PLACE],
        vec![speak(), work_cap],
    );
    let _tx2 = ctrl2.wait_connected().await;
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    rt2.handle()
        .submit_and_wait(Input::ResumeTurns {
            approved: Vec::new(),
        })
        .await
        .expect("resume turns");

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(45);
    loop {
        if step.load(Ordering::SeqCst) >= 61 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for step 60 (reached {})",
            step.load(Ordering::SeqCst)
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let task_probe = rt2
        .handle()
        .place_tail_for_soul(
            None,
            PlaceId::new("task:nonexistent"),
            &[monoharness_core::EventKind::Percept],
            None,
            1,
        )
        .await
        .expect("indexed task lookup");
    assert!(task_probe.is_empty());
    rt2.shutdown().await;

    assert!(
        summary_429s.load(Ordering::SeqCst) >= 1,
        "expected at least one 429 summary failure (summary_calls={}, summary_ok={}, steps={})",
        summary_calls.load(Ordering::SeqCst),
        summary_ok.load(Ordering::SeqCst),
        step.load(Ordering::SeqCst)
    );
    assert!(
        summary_ok.load(Ordering::SeqCst) >= 1,
        "expected at least one successful summary after the 429"
    );
    let final_prompt = last_prompt.lock().unwrap().clone();
    assert!(
        final_prompt.contains(FIRST_REQ),
        "final prompt must still contain first request verbatim"
    );
    assert!(
        final_prompt.contains(JOINED_MSG),
        "final prompt must still contain joined message verbatim"
    );
    assert!(
        final_prompt.contains("[TRANSCRIPT_SUMMARY]"),
        "final prompt must contain a real summary (len={}, summary_calls={}, summary_429s={}, summary_ok={}, has_summary_text={}, has_truncated={}, summary_pos={:?}, notes_pos={:?}, tail={:?})",
        final_prompt.len(),
        summary_calls.load(Ordering::SeqCst),
        summary_429s.load(Ordering::SeqCst),
        summary_ok.load(Ordering::SeqCst),
        final_prompt.contains("Build modules and write CHANGES.md"),
        final_prompt.contains("transcript_truncated:"),
        final_prompt.find("SUMMARY"),
        final_prompt.find("[NOTES]"),
        &final_prompt[final_prompt.len().saturating_sub(500)..]
    );
    assert!(
        !final_prompt.contains("transcript_truncated:"),
        "final prompt must not be cut-only once a real summary succeeded"
    );
}
