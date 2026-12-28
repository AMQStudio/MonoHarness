//! Offline mock HTTP/SSE contract tests for [`GenAiModelProvider`] covering all
//! Pi AI interoperability mechanisms across OpenAI-chat, Messages-API, and
//! GenerateContent-API dialects.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use monoharness_core::{DoorDecision, ModelPurpose};
use monoharness_protocol::{
    ActorId, AttachmentHandle, Audience, EventId, ModalitySlot, ThoughtAct, Time, VisibleScope,
};
use monoharness_reason::attachments::{
    AttachmentAccessContext, InMemoryAttachmentStore, resolve_authorized_attachment,
};
use monoharness_reason::{
    ExtraHeaderValue, GenAiDialect, GenAiModelConfig, GenAiModelProvider, MessageRole,
    ModelMessage, ModelOutput, ModelProvider, ModelRequest, NativeToolDef, ProviderFailureClass,
    ReasoningEffort, ResponseSchemaMode, SecretString, TokenUsage, native_tool_name,
    native_tool_parameters,
};
use serde_json::{Value, json};

#[derive(Clone)]
struct MockReply {
    status: &'static str,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    chunk_delay_ms: u64,
    split_at: Option<usize>,
    drop_mid_stream: bool,
}

impl MockReply {
    fn json(status: &'static str, body: impl Into<String>) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: body.into().into_bytes(),
            chunk_delay_ms: 0,
            split_at: None,
            drop_mid_stream: false,
        }
    }

    fn sse(events: &[String]) -> Self {
        let mut raw = String::new();
        for ev in events {
            raw.push_str(ev);
            if !ev.ends_with("\n\n") {
                raw.push_str("\n\n");
            }
        }
        Self {
            status: "200 OK",
            headers: vec![("Content-Type".to_owned(), "text/event-stream".to_owned())],
            body: raw.into_bytes(),
            chunk_delay_ms: 0,
            split_at: None,
            drop_mid_stream: false,
        }
    }
}

#[derive(Debug)]
struct CapturedHttpReq {
    request_line: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl CapturedHttpReq {
    fn header(&self, name: &str) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| k == &lower)
            .map(|(_, v)| v.as_str())
    }
}

fn spawn_mock_server(replies: Vec<MockReply>) -> (String, Arc<Mutex<Vec<CapturedHttpReq>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let addr = listener.local_addr().expect("local addr");
    let queue = Arc::new(Mutex::new(VecDeque::from(replies)));
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_bg = Arc::clone(&captured);

    thread::spawn(move || {
        loop {
            let next_reply = {
                let mut q = queue.lock().expect("queue lock");
                q.pop_front()
            };
            let Some(reply) = next_reply else {
                break;
            };
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                continue;
            }
            let mut headers = Vec::new();
            let mut content_len = 0_usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if trimmed.is_empty() {
                    break;
                }
                if let Some((k, v)) = trimmed.split_once(':') {
                    let kl = k.trim().to_ascii_lowercase();
                    let val = v.trim().to_owned();
                    if kl == "content-length" {
                        content_len = val.parse().unwrap_or(0);
                    }
                    headers.push((kl, val));
                }
            }
            let mut body = vec![0_u8; content_len];
            if content_len > 0 {
                let _ = reader.read_exact(&mut body);
            }
            captured_bg
                .lock()
                .expect("captured lock")
                .push(CapturedHttpReq {
                    request_line: request_line.trim().to_owned(),
                    headers,
                    body: String::from_utf8_lossy(&body).into_owned(),
                });

            if reply.chunk_delay_ms > 0 && reply.split_at.is_none() {
                thread::sleep(Duration::from_millis(reply.chunk_delay_ms));
            }

            let mut head = format!("HTTP/1.1 {}\r\n", reply.status);
            for (k, v) in &reply.headers {
                head.push_str(&format!("{k}: {v}\r\n"));
            }
            if !reply.drop_mid_stream && reply.split_at.is_none() {
                head.push_str(&format!("Content-Length: {}\r\n", reply.body.len()));
            }
            head.push_str("Connection: close\r\n\r\n");
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.flush();

            if let Some(split) = reply.split_at {
                let split = split.min(reply.body.len());
                let _ = stream.write_all(&reply.body[..split]);
                let _ = stream.flush();
                if reply.chunk_delay_ms > 0 {
                    thread::sleep(Duration::from_millis(reply.chunk_delay_ms));
                }
                if !reply.drop_mid_stream {
                    let _ = stream.write_all(&reply.body[split..]);
                    let _ = stream.flush();
                }
            } else {
                let _ = stream.write_all(&reply.body);
                let _ = stream.flush();
            }
        }
    });

    (format!("http://{addr}"), captured)
}

fn test_native_tools() -> Vec<NativeToolDef> {
    vec![
        NativeToolDef {
            capability_id: "chat.speak".to_owned(),
            name: native_tool_name("chat.speak"),
            description: "Speak to user".to_owned(),
            parameters: native_tool_parameters(),
            places: vec!["web:chat".to_owned()],
            default_place: Some("web:chat".to_owned()),
        },
        NativeToolDef {
            capability_id: "workspace.run".to_owned(),
            name: native_tool_name("workspace.run"),
            description: "Run shell command".to_owned(),
            parameters: native_tool_parameters(),
            places: vec!["local:shell".to_owned()],
            default_place: Some("web:chat".to_owned()),
        },
    ]
}

fn reason_request(model: &str) -> ModelRequest {
    let mut req = ModelRequest::text(
        EventId::new(11),
        ModelPurpose::Reason,
        model,
        "You are helpful.",
        "Run ls please.",
    );
    req.native_tools = test_native_tools();
    req
}

/// A provider that misses a call of the model passes its markup on as words.
#[test]
fn a_call_written_as_text_runs_and_is_never_shown() {
    let markup = [
        "Sebentar.\n<｜DS",
        "ML｜ invoke name=\"workspace_run\">\n<｜DSML｜ parameter name=\"payload\" string=\"true\">",
        "{\"command\":\"ls\"}</｜DSML｜ parameter>\n</｜DSML｜ invoke>\n</｜DSML｜ calls>",
    ];
    let mut lines: Vec<String> = (markup.iter())
        .map(|text| json!({ "model": "m", "choices": [{ "delta": { "content": text } }] }))
        .map(|chunk| format!("data: {chunk}"))
        .collect();
    let end = json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }] });
    lines.extend([format!("data: {end}"), "data: [DONE]".to_owned()]);
    let (url, _) = spawn_mock_server(vec![MockReply::sse(&lines)]);
    let config = GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{url}/v1"),
        Some(SecretString::new("sk-oa")),
    );
    let provider = GenAiModelProvider::new(config).expect("provider");
    let mut shown = String::new();
    let answer = provider
        .invoke_streaming_with_activity(
            &reason_request("m"),
            &mut |words| shown.push_str(words),
            &mut |_| {},
            &mut |_| {},
        )
        .expect("an answer");
    assert_eq!(shown, "Sebentar.\n");
    let ModelOutput::ThoughtActs(acts) = answer.output else {
        panic!("expected acts");
    };
    let done: Vec<_> = (acts.acts.iter())
        .map(|act| match act {
            ThoughtAct::Act {
                capability_id,
                payload,
                ..
            } => (
                capability_id.as_str(),
                String::from_utf8_lossy(&payload.0).into_owned(),
            ),
            other => panic!("expected an act, got {other:?}"),
        })
        .collect();
    assert_eq!(done[0], ("chat.speak", "Sebentar.".to_owned()));
    assert_eq!(done[1].0, "workspace.run");
    let command: Value = serde_json::from_str(&done[1].1).expect("arguments");
    assert_eq!(command["command"], "ls");
}

#[test]
fn genai_streaming_tool_call_reconstruction_across_all_three_dialects() {
    // 1. OpenAI SSE: reasoning + preamble chunk + split tool_call delta + usage
    let oa_sse = MockReply::sse(&[
        format!(
            "data: {}",
            json!({"model":"gpt-4o","choices":[{"delta":{"role":"assistant","reasoning_content":"Checking directory"}}]})
        ),
        format!(
            "data: {}",
            json!({"choices":[{"delta":{"content":"Let me check."}}]})
        ),
        format!(
            "data: {}",
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_oa_1","type":"function","function":{"name":"workspace_run","arguments":"{\"payload\":"}}]}}]})
        ),
        format!(
            "data: {}",
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"{\\\"command\\\":\\\"ls\\\"}\",\"human_prompt\":\"May I list files?\"}"}}]}}]})
        ),
        format!(
            "data: {}",
            json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":12,"completion_tokens":8,"total_tokens":20}})
        ),
        "data: [DONE]".to_owned(),
    ]);
    let (oa_url, _) = spawn_mock_server(vec![oa_sse]);
    let mut oa_cfg = GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{oa_url}/v1"),
        Some(SecretString::new("sk-oa")),
    );
    oa_cfg.reasoning_effort = Some(ReasoningEffort::Medium);
    let oa = GenAiModelProvider::new(oa_cfg).expect("oa provider");
    let mut oa_text = String::new();
    let mut oa_reasoning = String::new();
    let mut oa_writes = Vec::new();
    let oa_res = oa
        .invoke_streaming_with_activity(
            &reason_request("gpt-4o"),
            &mut |d| oa_text.push_str(d),
            &mut |r| oa_reasoning.push_str(r),
            &mut |tool| oa_writes.extend(tool.map(ToOwned::to_owned)),
        )
        .expect("oa stream succeeds");
    assert_eq!(
        oa_writes,
        ["workspace_run"],
        "said once, when the call begins"
    );
    assert_eq!(oa_text, "Let me check.");
    assert_eq!(oa_reasoning, "Checking directory");
    let ModelOutput::ThoughtActs(oa_acts) = oa_res.output else {
        panic!("expected ThoughtActs");
    };
    assert_eq!(oa_acts.acts.len(), 2);
    match &oa_acts.acts[0] {
        ThoughtAct::Act { capability_id, .. } => assert_eq!(capability_id.as_str(), "chat.speak"),
        other => panic!("expected speak preamble, got {other:?}"),
    }
    match &oa_acts.acts[1] {
        ThoughtAct::Act {
            capability_id,
            places,
            payload,
            ..
        } => {
            assert_eq!(capability_id.as_str(), "workspace.run");
            assert_eq!(places[0].as_str(), "local:shell");
            let pv: Value = serde_json::from_slice(&payload.0).expect("json payload");
            assert_eq!(pv["command"], "ls");
            assert_eq!(pv["human_prompt"], "May I list files?");
        }
        other => panic!("expected workspace.run act, got {other:?}"),
    }

    // 2. Anthropic SSE: thinking + text + tool_use input_json_delta
    let ant_sse = MockReply::sse(&[
        format!(
            "event: message_start\ndata: {}",
            json!({"type":"message_start","message":{"model":"claude-sonnet-4-5","usage":{"input_tokens":15,"output_tokens":1}}})
        ),
        format!(
            "event: content_block_start\ndata: {}",
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}})
        ),
        format!(
            "event: content_block_delta\ndata: {}",
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Thinking first"}})
        ),
        format!(
            "event: content_block_stop\ndata: {}",
            json!({"type":"content_block_stop","index":0})
        ),
        format!(
            "event: content_block_start\ndata: {}",
            json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"workspace_run","input":{}}})
        ),
        format!(
            "event: content_block_delta\ndata: {}",
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"command\":\"pwd\"}"}})
        ),
        format!(
            "event: content_block_stop\ndata: {}",
            json!({"type":"content_block_stop","index":1})
        ),
        format!(
            "event: message_delta\ndata: {}",
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":9}})
        ),
        format!(
            "event: message_stop\ndata: {}",
            json!({"type":"message_stop"})
        ),
    ]);
    let (ant_url, _) = spawn_mock_server(vec![ant_sse]);
    let ant_cfg = GenAiModelConfig::new(
        GenAiDialect::MessagesApi,
        format!("{ant_url}/v1"),
        Some(SecretString::new("sk-ant")),
    );
    let ant = GenAiModelProvider::new(ant_cfg).expect("ant provider");
    assert_eq!(ant.provider_name(), "messages_api");
    let mut ant_reasoning = String::new();
    let ant_res = ant
        .invoke_streaming_with_reasoning(
            &reason_request("claude-sonnet-4-5"),
            &mut |_| {},
            &mut |r| ant_reasoning.push_str(r),
        )
        .expect("anthropic stream succeeds");
    assert_eq!(ant_reasoning, "Thinking first");
    let ModelOutput::ThoughtActs(ant_acts) = ant_res.output else {
        panic!("expected ThoughtActs");
    };
    assert_eq!(ant_acts.acts.len(), 1);
    match &ant_acts.acts[0] {
        ThoughtAct::Act {
            capability_id,
            payload,
            ..
        } => {
            assert_eq!(capability_id.as_str(), "workspace.run");
            let pv: Value = serde_json::from_slice(&payload.0).expect("json payload");
            assert_eq!(pv["command"], "pwd");
        }
        other => panic!("expected workspace.run act, got {other:?}"),
    }

    // 3. Gemini SSE: thought + thoughtSignature + functionCall + ClassificationVerdictStrict
    let gem_sse = MockReply::sse(&[format!(
        "data: {}",
        json!({
            "modelVersion": "gemini-2.5-flash",
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [
                        {"text": "Plan step", "thought": true},
                        {"text": "Checking now..."},
                        {"functionCall": {"name": "workspace_run", "args": {"command": "date"}}, "thoughtSignature": "gem-sig-xyz"}
                    ]
                },
                "finishReason": "STOP"
            }],
            "usageMetadata": {"promptTokenCount": 20, "candidatesTokenCount": 5, "thoughtsTokenCount": 4, "totalTokenCount": 29}
        })
    )]);
    let classify_ok = MockReply::json(
        "200 OK",
        json!({
            "modelVersion": "gemini-2.5-flash",
            "candidates": [{
                "content": {"role": "model", "parts": [{"text": r#"{"label":"Server Disk Check"}"#}]},
                "finishReason": "STOP"
            }],
            "usageMetadata": {"promptTokenCount": 5, "candidatesTokenCount": 3, "totalTokenCount": 8}
        })
        .to_string(),
    );
    let (gem_url, gem_seen) = spawn_mock_server(vec![gem_sse, classify_ok]);
    let gem_cfg = GenAiModelConfig::new(
        GenAiDialect::GenerateContentApi,
        format!("{gem_url}/v1beta"),
        Some(SecretString::new("k-gem")),
    );
    let gem = GenAiModelProvider::new(gem_cfg).expect("gem provider");
    assert_eq!(gem.provider_name(), "generate_content_api");
    let mut gem_text = String::new();
    let mut gem_reasoning = String::new();
    let gem_res = gem
        .invoke_streaming_with_reasoning(
            &reason_request("gemini-2.5-flash"),
            &mut |d| gem_text.push_str(d),
            &mut |r| gem_reasoning.push_str(r),
        )
        .expect("gemini native tool stream succeeds");
    assert_eq!(gem_text, "Checking now...");
    assert_eq!(gem_reasoning, "Plan step");
    assert!(!gem_text.contains("gem-sig-xyz"));
    assert!(!gem_res.raw_text.contains("gem-sig-xyz"));
    let ModelOutput::ThoughtActs(gem_acts) = gem_res.output else {
        panic!("expected ThoughtActs");
    };
    assert_eq!(gem_acts.acts.len(), 2);
    match &gem_acts.acts[1] {
        ThoughtAct::Act { capability_id, .. } => {
            assert_eq!(capability_id.as_str(), "workspace.run")
        }
        other => panic!("expected workspace.run, got {other:?}"),
    }

    // Verify ClassificationVerdictStrict on Gemini
    let classify_req = ModelRequest::text(
        EventId::new(12),
        ModelPurpose::Classify,
        "gemini-2.5-flash",
        "Title the conversation.",
        "User asked about disk space.",
    );
    assert_eq!(
        classify_req.response_schema,
        ResponseSchemaMode::ClassificationVerdictStrict
    );
    let classify_res = gem.invoke(&classify_req).expect("classify succeeds");
    match classify_res.output {
        ModelOutput::Verdict(v) => assert_eq!(v.label, "Server Disk Check"),
        other => panic!("expected Verdict, got {other:?}"),
    }
    let gem_reqs = gem_seen.lock().expect("seen");
    let classify_body: Value = serde_json::from_str(&gem_reqs[1].body).expect("json body");
    assert_eq!(
        classify_body["generationConfig"]["responseMimeType"],
        "application/json"
    );
    assert!(classify_body["generationConfig"]["responseJsonSchema"].is_object());

    // 4. Salvage fallback when a native-capable model vocalizes [ACT: ...] in text
    let salvage_json = MockReply::json(
        "200 OK",
        json!({
            "model": "gpt-4o",
            "choices": [{
                "message": {"content": "[ACT: chat.speak Halo!] [ACT: workspace.run {\"command\":\"uptime\"}]"},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 5, "completion_tokens": 5, "total_tokens": 10}
        })
        .to_string(),
    );
    let (sal_url, _) = spawn_mock_server(vec![salvage_json]);
    let sal_provider = GenAiModelProvider::new(GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{sal_url}/v1"),
        None,
    ))
    .expect("salvage provider");
    let sal_res = sal_provider
        .invoke(&reason_request("gpt-4o"))
        .expect("salvage succeeds");
    let ModelOutput::ThoughtActs(sal_acts) = sal_res.output else {
        panic!("expected ThoughtActs");
    };
    assert_eq!(sal_acts.acts.len(), 2);
    match &sal_acts.acts[1] {
        ThoughtAct::Act { capability_id, .. } => {
            assert_eq!(capability_id.as_str(), "workspace.run")
        }
        other => panic!("expected salvaged workspace.run, got {other:?}"),
    }
}

#[test]
fn genai_timeout_and_cancellation_enforces_request_deadline() {
    // 1. Slow response header triggers timeout cleanly.
    let mut slow_hdr = MockReply::json("200 OK", r#"{"choices":[]}"#);
    slow_hdr.chunk_delay_ms = 1_200;
    let (slow_url, _) = spawn_mock_server(vec![slow_hdr]);
    let mut cfg = GenAiModelConfig::new(GenAiDialect::OpenAiChat, format!("{slow_url}/v1"), None);
    cfg.stream_idle_timeout_ms = 150;
    let provider = GenAiModelProvider::new(cfg).expect("provider");
    let mut req = ModelRequest::text(
        EventId::new(20),
        ModelPurpose::Reason,
        "gpt-4o",
        "sys",
        "hi",
    );
    req.timeout_ms = 150;
    let err = provider
        .invoke_streaming(&req, &mut |_| {})
        .expect_err("header timeout must fail");
    assert_eq!(err.class, ProviderFailureClass::Timeout);

    // 2. Stalled mid-stream SSE chunk triggers stream_read_timeout / tokio timeout.
    let mut stalled_sse = MockReply::sse(&[
        format!(
            "data: {}",
            json!({"model":"gpt-4o","choices":[{"delta":{"content":"part1"}}]})
        ),
        "data: [DONE]".to_owned(),
    ]);
    stalled_sse.split_at = Some(40);
    stalled_sse.chunk_delay_ms = 1_200;
    let (stall_url, _) = spawn_mock_server(vec![stalled_sse]);
    let mut stall_cfg =
        GenAiModelConfig::new(GenAiDialect::OpenAiChat, format!("{stall_url}/v1"), None);
    stall_cfg.stream_idle_timeout_ms = 150;
    let stall_provider = GenAiModelProvider::new(stall_cfg).expect("provider");
    req.timeout_ms = 150;
    let stall_err = stall_provider
        .invoke_streaming(&req, &mut |_| {})
        .expect_err("read timeout must fail");
    assert_eq!(stall_err.class, ProviderFailureClass::Timeout);

    // 3. Safe invocation from INSIDE an active Tokio runtime (no nested block_on panic).
    let ok_sse = MockReply::sse(&[
        format!(
            "data: {}",
            json!({"model":"gpt-4o","choices":[{"delta":{"content":"{\"acts\":[]}"},"finish_reason":"stop"}]})
        ),
        "data: [DONE]".to_owned(),
    ]);
    let (rt_url, _) = spawn_mock_server(vec![ok_sse]);
    let rt_provider = GenAiModelProvider::new(GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{rt_url}/v1"),
        None,
    ))
    .expect("provider");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(async {
        let mut req_ok = ModelRequest::text(
            EventId::new(21),
            ModelPurpose::Reason,
            "gpt-4o",
            "sys",
            "hi",
        );
        req_ok.timeout_ms = 2_000;
        let mut streamed = String::new();
        let ok = rt_provider
            .invoke_streaming(&req_ok, &mut |d| streamed.push_str(d))
            .expect("calling invoke_streaming inside tokio runtime must not panic");
        assert_eq!(streamed, r#"{"acts":[]}"#);
        assert_eq!(ok.raw_text, r#"{"acts":[]}"#);
    });
}

#[test]
fn genai_error_normalization_and_retry_with_backoff() {
    let (url_401, seen_401) = spawn_mock_server(vec![MockReply::json(
        "401 Unauthorized",
        r#"{"error":"invalid sk-secret-999"}"#,
    )]);
    let mut cfg_401 = GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{url_401}/v1"),
        Some(SecretString::new("sk-secret-999")),
    );
    cfg_401.max_retries = 2;
    let p_401 = GenAiModelProvider::new(cfg_401).expect("p401");
    let req = ModelRequest::text(EventId::new(30), ModelPurpose::Reason, "m", "sys", "hi");
    let err_401 = p_401.invoke(&req).expect_err("401");
    assert_eq!(err_401.class, ProviderFailureClass::Authentication);
    assert_eq!(err_401.status_code, Some(401));
    assert!(!err_401.detail.contains("sk-secret-999"));
    assert_eq!(seen_401.lock().expect("seen").len(), 1);

    let mut reply_429 = MockReply::json("429 Too Many Requests", r#"{"error":"slow down"}"#);
    reply_429
        .headers
        .push(("Retry-After".to_owned(), "0".to_owned()));
    let reply_503 = MockReply::json("503 Service Unavailable", r#"{"error":"busy"}"#);
    let reply_ok = MockReply::json(
        "200 OK",
        r#"{"model":"m","choices":[{"message":{"content":"{\"acts\":[]}"},"finish_reason":"stop"}]}"#,
    );
    let (url_retry, seen_retry) = spawn_mock_server(vec![reply_429, reply_503, reply_ok]);
    let mut cfg_retry =
        GenAiModelConfig::new(GenAiDialect::OpenAiChat, format!("{url_retry}/v1"), None);
    cfg_retry.max_retries = 3;
    let p_retry = GenAiModelProvider::new(cfg_retry).expect("p_retry");
    let ok = p_retry.invoke(&req).expect("429+503 recover on 3rd try");
    assert_eq!(ok.raw_text, r#"{"acts":[]}"#);
    assert_eq!(seen_retry.lock().expect("seen").len(), 3);
    assert_eq!(p_retry.retries_total(), 2);
    assert_eq!(p_retry.rate_limit_hits(), 1);

    let (url_504, _) = spawn_mock_server(vec![MockReply::json(
        "504 Gateway Timeout",
        r#"{"error":"gateway timeout"}"#,
    )]);
    let p_504 = GenAiModelProvider::new(GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{url_504}/v1"),
        None,
    ))
    .expect("p504");
    let err_504 = p_504.invoke(&req).expect_err("504");
    assert_eq!(err_504.class, ProviderFailureClass::Timeout);
    assert_eq!(err_504.status_code, Some(504));

    let (url_bad, _) = spawn_mock_server(vec![MockReply::json("200 OK", "not-json{")]);
    let p_bad = GenAiModelProvider::new(GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{url_bad}/v1"),
        None,
    ))
    .expect("p_bad");
    let err_bad = p_bad.invoke(&req).expect_err("malformed json");
    assert_eq!(err_bad.class, ProviderFailureClass::InvalidOutput);
}

#[test]
fn genai_usage_accounting_maps_input_output_cached_and_reasoning_tokens() {
    let oa_sse = MockReply::sse(&[
        format!(
            "data: {}",
            json!({"model":"o3","choices":[{"delta":{"content":"{\"acts\":[]}"},"finish_reason":"stop"}]})
        ),
        format!(
            "data: {}",
            json!({
                "choices":[],
                "usage":{
                    "prompt_tokens":100,
                    "prompt_tokens_details":{"cached_tokens":40},
                    "completion_tokens":30,
                    "completion_tokens_details":{"reasoning_tokens":18},
                    "total_tokens":130
                }
            })
        ),
        "data: [DONE]".to_owned(),
    ]);
    let (oa_url, _) = spawn_mock_server(vec![oa_sse]);
    let oa = GenAiModelProvider::new(GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{oa_url}/v1"),
        None,
    ))
    .expect("oa");
    let req = ModelRequest::text(EventId::new(40), ModelPurpose::Reason, "o3", "sys", "hi");
    let oa_res = oa.invoke_streaming(&req, &mut |_| {}).expect("oa usage");
    assert_eq!(
        oa_res.record.usage,
        Some(TokenUsage {
            input_tokens: 100,
            output_tokens: 30,
            cached_tokens: Some(40),
            reasoning_tokens: Some(18),
            total_tokens: 130,
        })
    );

    let ant_sse = MockReply::sse(&[
        format!(
            "event: message_start\ndata: {}",
            json!({
                "type":"message_start",
                "message":{
                    "model":"claude-sonnet-4-5",
                    "usage":{"input_tokens":50,"cache_read_input_tokens":25,"cache_creation_input_tokens":10,"output_tokens":1}
                }
            })
        ),
        format!(
            "event: content_block_delta\ndata: {}",
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"{\"acts\":[]}"}})
        ),
        format!(
            "event: message_delta\ndata: {}",
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":12}})
        ),
        format!(
            "event: message_stop\ndata: {}",
            json!({"type":"message_stop"})
        ),
    ]);
    let (ant_url, _) = spawn_mock_server(vec![ant_sse]);
    let ant = GenAiModelProvider::new(GenAiModelConfig::new(
        GenAiDialect::MessagesApi,
        format!("{ant_url}/v1"),
        Some(SecretString::new("k-ant")),
    ))
    .expect("ant");
    let ant_res = ant.invoke_streaming(&req, &mut |_| {}).expect("ant usage");
    let u = ant_res.record.usage.expect("usage present");
    assert_eq!(u.input_tokens, 85);
    assert_eq!(u.output_tokens, 12);
    assert_eq!(u.cached_tokens, Some(25));
    assert_eq!(u.total_tokens, 97);

    let gem_sse = MockReply::sse(&[format!(
        "data: {}",
        json!({
            "modelVersion":"gemini-2.5-flash",
            "candidates":[{"content":{"role":"model","parts":[{"text":"{\"acts\":[]}"}]},"finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":60,"cachedContentTokenCount":30,"candidatesTokenCount":10,"thoughtsTokenCount":5,"totalTokenCount":75}
        })
    )]);
    let (gem_url, _) = spawn_mock_server(vec![gem_sse]);
    let gem = GenAiModelProvider::new(GenAiModelConfig::new(
        GenAiDialect::GenerateContentApi,
        format!("{gem_url}/v1beta"),
        Some(SecretString::new("k-gem")),
    ))
    .expect("gem");
    let gem_res = gem.invoke_streaming(&req, &mut |_| {}).expect("gem usage");
    assert_eq!(
        gem_res.record.usage,
        Some(TokenUsage {
            input_tokens: 60,
            output_tokens: 15,
            cached_tokens: Some(30),
            reasoning_tokens: Some(5),
            total_tokens: 75,
        })
    );
}

#[test]
fn genai_partial_stream_failure_recovery_resets_draft_cleanly() {
    let pre_text_err = MockReply::json("503 Service Unavailable", r#"{"error":"temporary"}"#);
    let recovery_sse = MockReply::sse(&[
        format!(
            "data: {}",
            json!({"model":"gpt-4o","choices":[{"delta":{"content":"{\"acts\":[]}"},"finish_reason":"stop"}]})
        ),
        "data: [DONE]".to_owned(),
    ]);
    let (rec_url, _) = spawn_mock_server(vec![pre_text_err, recovery_sse]);
    let mut rec_cfg =
        GenAiModelConfig::new(GenAiDialect::OpenAiChat, format!("{rec_url}/v1"), None);
    rec_cfg.max_retries = 1;
    let rec_provider = GenAiModelProvider::new(rec_cfg).expect("rec provider");
    let req = ModelRequest::text(
        EventId::new(50),
        ModelPurpose::Reason,
        "gpt-4o",
        "sys",
        "hi",
    );
    let mut rec_seen = String::new();
    let rec_ok = rec_provider
        .invoke_streaming(&req, &mut |d| rec_seen.push_str(d))
        .expect("pre-text error retries cleanly");
    assert_eq!(rec_seen, r#"{"acts":[]}"#);
    assert_eq!(rec_ok.raw_text, r#"{"acts":[]}"#);

    let mid_drop_sse = MockReply::sse(&[
        format!(
            "data: {}",
            json!({"model":"gpt-4o","choices":[{"delta":{"content":"{\"acts\":[{\"act\":\"act\""}}]})
        ),
        format!(
            "data: {}",
            json!({"error":{"message":"stream aborted","type":"server_error"}})
        ),
        "data: [DONE]".to_owned(),
    ]);
    let (mid_url, mid_seen) = spawn_mock_server(vec![mid_drop_sse]);
    let mut mid_cfg =
        GenAiModelConfig::new(GenAiDialect::OpenAiChat, format!("{mid_url}/v1"), None);
    mid_cfg.max_retries = 2;
    let mid_provider = GenAiModelProvider::new(mid_cfg).expect("mid provider");
    let mid_err = mid_provider
        .invoke_streaming(&req, &mut |_| {})
        .expect_err("mid-stream error after emitted text must fail");
    assert_eq!(mid_err.class, ProviderFailureClass::Server);
    assert_eq!(
        mid_seen.lock().expect("seen").len(),
        1,
        "must not retry after partial text was emitted"
    );

    let eof_no_end = MockReply {
        status: "200 OK",
        headers: vec![("Content-Type".to_owned(), "text/event-stream".to_owned())],
        body: format!(
            "data: {}\n\n",
            json!({"model":"gpt-4o","choices":[{"delta":{"content":"{\"acts\":["}}]})
        )
        .into_bytes(),
        chunk_delay_ms: 0,
        split_at: None,
        drop_mid_stream: true,
    };
    let (eof_url, _) = spawn_mock_server(vec![eof_no_end]);
    let eof_provider = GenAiModelProvider::new(GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{eof_url}/v1"),
        None,
    ))
    .expect("eof provider");
    let eof_err = eof_provider
        .invoke_streaming(&req, &mut |_| {})
        .expect_err("EOF without End must fail");
    assert_eq!(eof_err.class, ProviderFailureClass::Server);
}

#[test]
fn genai_multimodal_extra_headers_and_openrouter_reasoning() {
    let mut blob_store = InMemoryAttachmentStore::new();
    blob_store.insert("att_img", b"\x89PNG\r\n\x1a\nFAKEPNG".to_vec());
    let handle = AttachmentHandle {
        handle_id: "att_img".to_owned(),
        modality_slot: ModalitySlot::Image,
        byte_len: 15,
        expires_at_ms: Time::from_millis(60_000),
        embed_model_ver: monoharness_reason::EMBEDDING_GEMMA_2_VER.to_owned(),
        filename: Some("shot.png".to_owned()),
    };
    let owner = ActorId::new("per_owner");
    let soul = ActorId::new("soul");
    let scope = VisibleScope::new(Audience::new([owner.clone(), soul.clone()]), None);
    let resolved = resolve_authorized_attachment(
        &handle,
        AttachmentAccessContext {
            visible_scope: &scope,
            door_decision: &DoorDecision::Allow,
            item_place: None,
            item_audience: &Audience::new([owner, soul]),
            item_event_id: Some(EventId::new(1)),
            now: Time::from_millis(10_000),
        },
        &blob_store,
        Some("image/png"),
    )
    .expect("attachment resolves");

    let ok_reply = MockReply::json(
        "200 OK",
        r#"{"model":"anthropic/claude-sonnet-4","choices":[{"message":{"content":"{\"acts\":[]}"},"finish_reason":"stop"}]}"#,
    );
    let (or_url, or_seen) = spawn_mock_server(vec![ok_reply]);
    let mut cfg = GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{or_url}/api/v1"),
        Some(SecretString::new("sk-or-test")),
    );
    cfg.send_reasoning_body = true;
    cfg.extra_headers = vec![
        ("X-Conv-Id".to_owned(), ExtraHeaderValue::ConversationId),
        (
            "X-Static".to_owned(),
            ExtraHeaderValue::Literal(SecretString::new("static-secret")),
        ),
    ];
    let provider = GenAiModelProvider::new(cfg).expect("openrouter provider");
    let req = ModelRequest {
        request_id: EventId::new(60),
        purpose: ModelPurpose::Reason,
        model: "anthropic/claude-sonnet-4".to_owned(),
        messages: vec![
            ModelMessage::text(MessageRole::System, "sys"),
            ModelMessage::with_attachments(MessageRole::User, "Describe this", vec![resolved]),
        ],
        response_schema: ResponseSchemaMode::ThoughtBatchStrict,
        parse_options: monoharness_reason::ParseOptions::default(),
        timeout_ms: 5_000,
        max_output_tokens: Some(2048),
        temperature: Some(0.25),
        reasoning_effort: Some(ReasoningEffort::High),
        conversation_id: Some("conv-42".to_owned()),
        extra_headers: vec![("X-Req-Hdr".to_owned(), "req-val".to_owned())],
        native_tools: Vec::new(),
        on_demand_tools: Vec::new(),
    };
    let res = provider.invoke(&req).expect("openrouter multimodal ok");
    assert_eq!(res.raw_text, r#"{"acts":[]}"#);

    let captured = or_seen.lock().expect("seen");
    assert_eq!(captured.len(), 1);
    assert!(
        captured[0]
            .request_line
            .starts_with("POST /api/v1/chat/completions"),
        "{}",
        captured[0].request_line
    );
    assert_eq!(
        captured[0].header("authorization"),
        Some("Bearer sk-or-test")
    );
    assert_eq!(captured[0].header("x-conv-id"), Some("conv-42"));
    assert_eq!(captured[0].header("x-static"), Some("static-secret"));
    assert_eq!(captured[0].header("x-req-hdr"), Some("req-val"));

    let body: Value = serde_json::from_str(&captured[0].body).expect("json body");
    assert_eq!(body["store"], json!(false));
    // One reasoning-effort wire shape only: nested `reasoning.effort` for OpenRouter.
    assert!(body.get("reasoning_effort").is_none(), "{body}");
    assert_eq!(body["reasoning"]["effort"], json!("high"));
    assert_eq!(body["max_completion_tokens"], json!(2048));
    assert!((body["temperature"].as_f64().unwrap() - 0.25).abs() < 1e-4);
    let user_content = body["messages"][1]["content"]
        .as_array()
        .expect("multipart");
    assert_eq!(user_content[0]["type"], "text");
    assert_eq!(user_content[1]["type"], "image_url");
    assert!(
        user_content[1]["image_url"]["url"]
            .as_str()
            .expect("data url")
            .starts_with("data:image/png;base64,")
    );
}

#[test]
fn genai_openrouter_reasoning_omits_small_output_limit() {
    let ok_reply = MockReply::json(
        "200 OK",
        r#"{"model":"deepseek/deepseek-v4.1-flash-1214","choices":[{"message":{"content":"{\"acts\":[]}"},"finish_reason":"stop"}]}"#,
    );
    let (url, seen) = spawn_mock_server(vec![ok_reply]);
    let mut cfg = GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{url}/api/v1"),
        Some(SecretString::new("sk-or-test")),
    );
    cfg.send_reasoning_body = true;
    cfg.omit_output_limit_for_reasoning = true;
    let provider = GenAiModelProvider::new(cfg).expect("openrouter provider");
    let req = ModelRequest {
        request_id: EventId::new(61),
        purpose: ModelPurpose::Reason,
        model: "deepseek/deepseek-v4.1-flash-1214".to_owned(),
        messages: vec![
            ModelMessage::text(MessageRole::System, "sys"),
            ModelMessage::text(MessageRole::User, "hi"),
        ],
        response_schema: ResponseSchemaMode::ThoughtBatchStrict,
        parse_options: monoharness_reason::ParseOptions::default(),
        timeout_ms: 5_000,
        max_output_tokens: Some(16_384),
        temperature: None,
        reasoning_effort: Some(ReasoningEffort::Max),
        conversation_id: None,
        extra_headers: Vec::new(),
        native_tools: Vec::new(),
        on_demand_tools: Vec::new(),
    };
    provider.invoke(&req).expect("reasoning call ok");
    let captured = seen.lock().expect("seen");
    let body: Value = serde_json::from_str(&captured[0].body).expect("json body");
    assert!(
        body.get("max_tokens").is_none(),
        "must not send small max_tokens: {body}"
    );
    assert!(
        body.get("max_completion_tokens").is_none(),
        "must omit the output limit so the provider default applies: {body}"
    );
    assert!(body.get("reasoning_effort").is_none(), "{body}");
    assert_eq!(body["reasoning"]["effort"], json!("max"));
}

#[test]
fn genai_openrouter_reasoning_off_keeps_output_limit() {
    let ok_reply = MockReply::json(
        "200 OK",
        r#"{"model":"deepseek/deepseek-v4.1-flash-1214","choices":[{"message":{"content":"{\"acts\":[]}"},"finish_reason":"stop"}]}"#,
    );
    let (url, seen) = spawn_mock_server(vec![ok_reply]);
    let mut cfg = GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{url}/api/v1"),
        Some(SecretString::new("sk-or-test")),
    );
    cfg.send_reasoning_body = true;
    cfg.omit_output_limit_for_reasoning = true;
    let provider = GenAiModelProvider::new(cfg).expect("openrouter provider");
    let mut req = ModelRequest {
        request_id: EventId::new(62),
        purpose: ModelPurpose::Classify,
        model: "deepseek/deepseek-v4.1-flash-1214".to_owned(),
        messages: vec![
            ModelMessage::text(MessageRole::System, "sys"),
            ModelMessage::text(MessageRole::User, "hi"),
        ],
        response_schema: ResponseSchemaMode::ClassificationVerdictStrict,
        parse_options: monoharness_reason::ParseOptions::default(),
        timeout_ms: 5_000,
        max_output_tokens: Some(2_048),
        temperature: None,
        reasoning_effort: Some(ReasoningEffort::Off),
        conversation_id: None,
        extra_headers: Vec::new(),
        native_tools: Vec::new(),
        on_demand_tools: Vec::new(),
    };
    req.max_output_tokens = Some(2_048);
    let _ = provider.invoke(&req);
    let captured = seen.lock().expect("seen");
    let body: Value = serde_json::from_str(&captured[0].body).expect("json body");
    assert_eq!(body["max_completion_tokens"], json!(2048));
    assert_eq!(body["reasoning"]["effort"], json!("none"));
}

#[test]
fn genai_truncation_retries_once_with_higher_limit_and_reports_finish_reason() {
    let truncated = MockReply::json(
        "200 OK",
        r#"{"model":"gpt-test","choices":[{"message":{"content":""},"finish_reason":"length"}],"usage":{"prompt_tokens":10,"completion_tokens":16384,"total_tokens":16394,"completion_tokens_details":{"reasoning_tokens":16384}}}"#,
    );
    let ok_reply = MockReply::json(
        "200 OK",
        r#"{"model":"gpt-test","choices":[{"message":{"content":"{\"acts\":[]}"},"finish_reason":"stop"}]}"#,
    );
    let (url, seen) = spawn_mock_server(vec![truncated, ok_reply]);
    let provider = GenAiModelProvider::new(GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{url}/api/v1"),
        Some(SecretString::new("sk-test")),
    ))
    .expect("provider");
    let req = ModelRequest {
        request_id: EventId::new(63),
        purpose: ModelPurpose::Reason,
        model: "gpt-test".to_owned(),
        messages: vec![
            ModelMessage::text(MessageRole::System, "sys"),
            ModelMessage::text(MessageRole::User, "hi"),
        ],
        response_schema: ResponseSchemaMode::ThoughtBatchStrict,
        parse_options: monoharness_reason::ParseOptions::default(),
        timeout_ms: 5_000,
        max_output_tokens: Some(16_384),
        temperature: None,
        reasoning_effort: Some(ReasoningEffort::High),
        conversation_id: None,
        extra_headers: Vec::new(),
        native_tools: Vec::new(),
        on_demand_tools: Vec::new(),
    };
    provider.invoke(&req).expect("escalated retry succeeds");
    let captured = seen.lock().expect("seen");
    assert_eq!(captured.len(), 2, "exactly one escalation retry");
    let first: Value = serde_json::from_str(&captured[0].body).expect("json");
    let second: Value = serde_json::from_str(&captured[1].body).expect("json");
    assert_eq!(first["max_completion_tokens"], json!(16_384));
    assert_eq!(second["max_completion_tokens"], json!(65_536));
}

#[test]
fn genai_truncation_error_includes_finish_reason_and_reasoning_tokens() {
    let truncated = MockReply::json(
        "200 OK",
        r#"{"model":"deepseek/deepseek-v4.1-flash-1214","choices":[{"message":{"content":""},"finish_reason":"length"}],"usage":{"prompt_tokens":10,"completion_tokens":16384,"total_tokens":16394,"completion_tokens_details":{"reasoning_tokens":16384}}}"#,
    );
    let (url, seen) = spawn_mock_server(vec![truncated]);
    let mut cfg = GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{url}/api/v1"),
        Some(SecretString::new("sk-or-test")),
    );
    cfg.send_reasoning_body = true;
    cfg.omit_output_limit_for_reasoning = true;
    let provider = GenAiModelProvider::new(cfg).expect("provider");
    let req = ModelRequest {
        request_id: EventId::new(64),
        purpose: ModelPurpose::Reason,
        model: "deepseek/deepseek-v4.1-flash-1214".to_owned(),
        messages: vec![
            ModelMessage::text(MessageRole::System, "sys"),
            ModelMessage::text(MessageRole::User, "hi"),
        ],
        response_schema: ResponseSchemaMode::ThoughtBatchStrict,
        parse_options: monoharness_reason::ParseOptions::default(),
        timeout_ms: 5_000,
        max_output_tokens: Some(16_384),
        temperature: None,
        reasoning_effort: Some(ReasoningEffort::Max),
        conversation_id: None,
        extra_headers: Vec::new(),
        native_tools: Vec::new(),
        on_demand_tools: Vec::new(),
    };
    let err = provider.invoke(&req).expect_err("truncation fails");
    assert_eq!(err.class, ProviderFailureClass::InvalidOutput);
    assert!(
        err.detail.contains("finish_reason=length"),
        "{}",
        err.detail
    );
    assert!(
        err.detail.contains("reasoning_tokens=16384"),
        "{}",
        err.detail
    );
    assert!(err.detail.contains("provider default"), "{}", err.detail);
    let captured = seen.lock().expect("seen");
    assert_eq!(
        captured.len(),
        1,
        "no futile retry when limit already omitted"
    );
}

fn workspace_write_tool_def() -> NativeToolDef {
    NativeToolDef {
        capability_id: "workspace.write".to_owned(),
        name: "workspace_write".to_owned(),
        description: "Write a file".to_owned(),
        parameters: native_tool_parameters(),
        places: vec!["saas:workspace".to_owned()],
        default_place: Some("saas:workspace".to_owned()),
    }
}

fn tool_call_sse(arguments: &str, finish_reason: &str, reasoning_tokens: u64) -> MockReply {
    MockReply::sse(&[
        format!(
            "data: {}",
            json!({
                "model": "deepseek/deepseek-v4.1-flash-1214",
                "choices": [{
                    "delta": {
                        "tool_calls": [{
                            "index": 0,
                            "id": "call_1",
                            "type": "function",
                            "function": { "name": "workspace_write", "arguments": arguments }
                        }]
                    }
                }]
            })
        ),
        format!(
            "data: {}",
            json!({
                "choices": [{ "delta": {}, "finish_reason": finish_reason }],
                "usage": {
                    "prompt_tokens": 10,
                    "completion_tokens": 16384,
                    "total_tokens": 16394,
                    "completion_tokens_details": { "reasoning_tokens": reasoning_tokens }
                }
            })
        ),
        "data: [DONE]".to_owned(),
    ])
}

fn native_tool_request(request_id: u64) -> ModelRequest {
    ModelRequest {
        request_id: EventId::new(request_id),
        purpose: ModelPurpose::Reason,
        model: "deepseek/deepseek-v4.1-flash-1214".to_owned(),
        messages: vec![
            ModelMessage::text(MessageRole::System, "sys"),
            ModelMessage::text(MessageRole::User, "hi"),
        ],
        response_schema: ResponseSchemaMode::ThoughtBatchStrict,
        parse_options: monoharness_reason::ParseOptions::default(),
        timeout_ms: 5_000,
        max_output_tokens: Some(16_384),
        temperature: None,
        reasoning_effort: Some(ReasoningEffort::Max),
        conversation_id: None,
        extra_headers: Vec::new(),
        native_tools: vec![workspace_write_tool_def()],
        on_demand_tools: Vec::new(),
    }
}

const TRUNCATED_TOOL_ARGS: &str = r#"{"payload":"{\"path\":\"a.html\",\"text\":\"<h1>x"#;

fn valid_tool_args() -> String {
    json!({
        "payload": json!({"path": "a.html", "text": "<h1>x</h1>"}).to_string()
    })
    .to_string()
}

#[test]
fn genai_truncated_tool_call_escalates_and_succeeds() {
    let (url, seen) = spawn_mock_server(vec![
        tool_call_sse(TRUNCATED_TOOL_ARGS, "length", 16_384),
        tool_call_sse(&valid_tool_args(), "tool_calls", 0),
    ]);
    let mut cfg = GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{url}/api/v1"),
        Some(SecretString::new("sk-test")),
    );
    cfg.send_reasoning_body = true;
    let provider = GenAiModelProvider::new(cfg).expect("provider");
    let ok = provider
        .invoke_streaming(&native_tool_request(71), &mut |_| {})
        .expect("truncated tool call retried and succeeded");
    let ModelOutput::ThoughtActs(parsed) = ok.output else {
        panic!("expected ThoughtActs");
    };
    assert!(parsed.acts.iter().any(|act| matches!(
        act,
        ThoughtAct::Act { capability_id, .. } if capability_id.as_str() == "workspace.write"
    )));
    let captured = seen.lock().expect("seen");
    assert_eq!(captured.len(), 2, "exactly one escalation retry");
    let first: Value = serde_json::from_str(&captured[0].body).expect("json");
    let second: Value = serde_json::from_str(&captured[1].body).expect("json");
    assert_eq!(first["max_completion_tokens"], json!(16_384));
    assert_eq!(second["max_completion_tokens"], json!(65_536));
}

#[test]
fn genai_truncated_tool_call_with_omitted_limit_fails_invalid_output() {
    let (url, seen) = spawn_mock_server(vec![tool_call_sse(TRUNCATED_TOOL_ARGS, "length", 16_384)]);
    let mut cfg = GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{url}/api/v1"),
        Some(SecretString::new("sk-or-test")),
    );
    cfg.send_reasoning_body = true;
    cfg.omit_output_limit_for_reasoning = true;
    let provider = GenAiModelProvider::new(cfg).expect("provider");
    let err = provider
        .invoke_streaming(&native_tool_request(72), &mut |_| {})
        .expect_err("truncated tool call must not dispatch");
    assert_eq!(err.class, ProviderFailureClass::InvalidOutput);
    assert!(
        err.detail.contains("truncated while emitting tool calls"),
        "{}",
        err.detail
    );
    assert!(
        err.detail.contains("finish_reason=length"),
        "{}",
        err.detail
    );
    assert!(
        err.detail.contains("reasoning_tokens=16384"),
        "{}",
        err.detail
    );
    let captured = seen.lock().expect("seen");
    assert_eq!(
        captured.len(),
        1,
        "no futile retry when limit already omitted"
    );
    let body: Value = serde_json::from_str(&captured[0].body).expect("json");
    assert!(body.get("max_tokens").is_none(), "{body}");
    assert!(body.get("max_completion_tokens").is_none(), "{body}");
}

#[test]
fn genai_invalid_tool_arguments_fail_invalid_output() {
    let (url, seen) = spawn_mock_server(vec![tool_call_sse(TRUNCATED_TOOL_ARGS, "tool_calls", 0)]);
    let mut cfg = GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{url}/api/v1"),
        Some(SecretString::new("sk-or-test")),
    );
    cfg.send_reasoning_body = true;
    cfg.omit_output_limit_for_reasoning = true;
    let provider = GenAiModelProvider::new(cfg).expect("provider");
    let err = provider
        .invoke_streaming(&native_tool_request(73), &mut |_| {})
        .expect_err("invalid tool arguments must not dispatch");
    assert_eq!(err.class, ProviderFailureClass::InvalidOutput);
    assert!(
        err.detail
            .contains("invalid or truncated arguments for tool 'workspace_write'"),
        "{}",
        err.detail
    );
    let captured = seen.lock().expect("seen");
    assert_eq!(captured.len(), 1);
}

/// A free server sends an empty answer or half a call now and then. One of them must not end a task.
#[test]
fn an_answer_with_nothing_in_it_is_asked_for_again() {
    let choice = json!({ "delta": { "content": "" }, "finish_reason": "stop" });
    let empty = MockReply::sse(&[format!("data: {}", json!({ "choices": [choice] }))]);
    let good = r#"{"path":"a.txt","text":"hi"}"#;
    for slip in [empty, tool_call_sse(TRUNCATED_TOOL_ARGS, "tool_calls", 0)] {
        let (url, seen) = spawn_mock_server(vec![slip, tool_call_sse(good, "tool_calls", 0)]);
        let mut cfg = GenAiModelConfig::new(
            GenAiDialect::OpenAiChat,
            format!("{url}/api/v1"),
            Some(SecretString::new("sk-or-test")),
        );
        cfg.max_retries = 1;
        let provider = GenAiModelProvider::new(cfg).expect("provider");
        provider
            .invoke_streaming(&native_tool_request(73), &mut |_| {})
            .expect("the second answer counts");
        assert_eq!(seen.lock().expect("seen").len(), 2);
    }
}

fn plain_classify_request(effort: ReasoningEffort) -> ModelRequest {
    ModelRequest {
        request_id: EventId::new(70),
        purpose: ModelPurpose::Classify,
        model: "m".to_owned(),
        messages: vec![ModelMessage::text(MessageRole::User, "classify")],
        response_schema: ResponseSchemaMode::ClassificationVerdictStrict,
        parse_options: monoharness_reason::ParseOptions::default(),
        timeout_ms: 5_000,
        max_output_tokens: Some(256),
        temperature: None,
        reasoning_effort: Some(effort),
        conversation_id: None,
        extra_headers: Vec::new(),
        native_tools: Vec::new(),
        on_demand_tools: Vec::new(),
    }
}

#[test]
fn genai_omit_response_format_sends_flat_effort_and_prompt_schema() {
    let ok = MockReply::json(
        "200 OK",
        r#"{"model":"m","choices":[{"message":{"content":"{\"label\":\"x\"}"},"finish_reason":"stop"}]}"#,
    );
    let (url, seen) = spawn_mock_server(vec![ok]);
    let mut cfg = GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{url}/v1"),
        Some(SecretString::new("k")),
    );
    cfg.omit_response_format = true;
    let provider = GenAiModelProvider::new(cfg).expect("provider");
    let _ = provider.invoke(&plain_classify_request(ReasoningEffort::Medium));
    let captured = seen.lock().expect("seen");
    let body: Value = serde_json::from_str(&captured[0].body).expect("json");
    assert!(body.get("response_format").is_none(), "{body}");
    assert!(body.get("reasoning").is_none(), "{body}");
    assert_eq!(body["reasoning_effort"], json!("medium"));
    assert!(body.to_string().contains("[OUTPUT_SCHEMA]"), "{body}");
}

#[test]
fn genai_x_should_retry_false_blocks_retry_on_503() {
    let mut reply = MockReply::json("503 Service Unavailable", r#"{"error":"busy"}"#);
    reply
        .headers
        .push(("X-Should-Retry".to_owned(), "false".to_owned()));
    let (url, seen) = spawn_mock_server(vec![reply.clone(), reply]);
    let cfg = GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{url}/v1"),
        Some(SecretString::new("k")),
    );
    let provider = GenAiModelProvider::new(cfg).expect("provider");
    let res = provider.invoke(&plain_classify_request(ReasoningEffort::Medium));
    assert!(res.is_err());
    assert_eq!(seen.lock().expect("seen").len(), 1, "must not retry");
}

fn ok_reply() -> MockReply {
    MockReply::json(
        "200 OK",
        r#"{"model":"m","choices":[{"message":{"content":"{\"label\":\"x\"}"},"finish_reason":"stop"}]}"#,
    )
}

#[test]
fn bad_request_never_drops_tools() {
    let reject = MockReply::json(
        "400 Bad Request",
        r#"{"error":{"message":"unsupported field: reasoning"}}"#,
    );
    let (url, seen) = spawn_mock_server(vec![reject.clone(), reject, ok_reply()]);
    let mut cfg = GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{url}/v1"),
        Some(SecretString::new("k")),
    );
    cfg.max_retries = 3;
    cfg.send_reasoning_body = true;
    let provider = GenAiModelProvider::new(cfg).expect("provider");
    let mut req = reason_request("m");
    req.reasoning_effort = Some(ReasoningEffort::High);
    req.response_schema = ResponseSchemaMode::ThoughtBatchStrict;
    let err = provider.invoke(&req).expect_err("400 is final");
    assert_eq!(err.class, ProviderFailureClass::InvalidRequest);
    assert_eq!(err.status_code, Some(400));
    assert!(err.detail.contains("openai_compatible"), "{}", err.detail);
    assert!(err.detail.contains("'reasoning'"), "{}", err.detail);
    assert!(err.detail.contains("registry"), "{}", err.detail);

    let captured = seen.lock().expect("seen");
    assert_eq!(captured.len(), 1, "no payload-rewriting retry");
    let body: Value = serde_json::from_str(&captured[0].body).expect("json");
    assert!(
        body["tools"].as_array().is_some_and(|t| !t.is_empty()),
        "{body}"
    );
    assert_eq!(body["reasoning"]["effort"], json!("high"), "{body}");
}

#[test]
fn should_retry_header_honored() {
    let mut busy = MockReply::json("503 Service Unavailable", r#"{"error":"busy"}"#);
    busy.headers
        .push(("X-Should-Retry".to_owned(), "false".to_owned()));
    busy.headers
        .push(("Retry-After".to_owned(), "120".to_owned()));
    let cfg = |url: &str, honor: bool| {
        let mut cfg = GenAiModelConfig::new(
            GenAiDialect::OpenAiChat,
            format!("{url}/v1"),
            Some(SecretString::new("k")),
        );
        cfg.max_retries = 2;
        cfg.honor_x_should_retry = honor;
        cfg.honor_retry_after = honor;
        cfg
    };

    // Honored: X-Should-Retry false stops retrying on this route.
    let (url, seen) = spawn_mock_server(vec![busy.clone(), ok_reply()]);
    let provider = GenAiModelProvider::new(cfg(&url, true)).expect("provider");
    assert!(
        provider
            .invoke(&plain_classify_request(ReasoningEffort::Low))
            .is_err()
    );
    assert_eq!(seen.lock().expect("seen").len(), 1);

    // Not honored: both headers are ignored, so the transient 503 is retried and succeeds.
    let (url, seen) = spawn_mock_server(vec![busy, ok_reply()]);
    let provider = GenAiModelProvider::new(cfg(&url, false)).expect("provider");
    provider
        .invoke(&plain_classify_request(ReasoningEffort::Low))
        .expect("retried after transient 503");
    assert_eq!(seen.lock().expect("seen").len(), 2);

    // X-Should-Retry true forces a retry on a status that is not transient by default.
    let mut conflict = MockReply::json("409 Conflict", r#"{"error":"try again"}"#);
    conflict
        .headers
        .push(("X-Should-Retry".to_owned(), "true".to_owned()));
    conflict
        .headers
        .push(("Retry-After".to_owned(), "0".to_owned()));
    let (url, seen) = spawn_mock_server(vec![conflict, ok_reply()]);
    let provider = GenAiModelProvider::new(cfg(&url, true)).expect("provider");
    provider
        .invoke(&plain_classify_request(ReasoningEffort::Low))
        .expect("forced retry");
    assert_eq!(seen.lock().expect("seen").len(), 2);
}

#[test]
fn resolver_maps_alias_to_target() {
    use monoharness_reason::model::registry::{Registry, RegistryHandle, route_model_name};
    let (url_a, seen_a) = spawn_mock_server(vec![ok_reply()]);
    let (url_b, seen_b) = spawn_mock_server(vec![ok_reply()]);
    let toml = format!(
        r#"
        [providers.alpha]
        dialect = "openai_chat"
        base_url = "{url_a}/v1"
        api_key_env = "ALPHA_KEY"
        nested_reasoning = false
        response_format = false
        named_tool_choice = false
        parallel_tool_calls = false
        retry = {{ max_retries = 0, backoff_base_ms = 1, honor_x_should_retry = true, honor_retry_after = true }}
        [providers.beta]
        dialect = "openai_chat"
        base_url = "{url_b}/v1"
        api_key_env = "BETA_KEY"
        nested_reasoning = true
        response_format = true
        named_tool_choice = true
        parallel_tool_calls = false
        retry = {{ max_retries = 0, backoff_base_ms = 1, honor_x_should_retry = true, honor_retry_after = true }}
        [models."my-alias"]
        routes = [
          {{ provider = "alpha", model = "up-alpha" }},
          {{ provider = "beta", model = "up/beta" }},
        ]
        "#
    );
    let handle = Arc::new(RegistryHandle::new(
        Registry::parse(&toml).expect("registry"),
    ));
    let keys: monoharness_reason::KeyLookup =
        Arc::new(|_, env| Some(SecretString::new(format!("secret-of-{env}"))));
    let provider = GenAiModelProvider::with_registry(
        GenAiModelConfig::new(GenAiDialect::OpenAiChat, "", None),
        handle,
        keys,
    )
    .expect("provider");

    for (idx, seen, upstream, key, nested) in [
        (0, &seen_a, "up-alpha", "ALPHA_KEY", false),
        (1, &seen_b, "up/beta", "BETA_KEY", true),
    ] {
        let mut req = plain_classify_request(ReasoningEffort::Medium);
        req.model = route_model_name("my-alias", idx);
        provider.invoke(&req).expect("route call");
        let captured = seen.lock().expect("seen");
        let hit = &captured[0];
        assert_eq!(
            hit.header("authorization"),
            Some(format!("Bearer secret-of-{key}").as_str())
        );
        let body: Value = serde_json::from_str(&hit.body).expect("json");
        assert_eq!(body["model"], json!(upstream), "{body}");
        assert_eq!(body.get("reasoning").is_some(), nested, "{body}");
        assert_eq!(body.get("response_format").is_some(), idx == 1, "{body}");
    }

    let mut retired_req = plain_classify_request(ReasoningEffort::Low);
    retired_req.model = "ghost".to_owned();
    let err = provider.invoke(&retired_req).expect_err("unknown alias");
    assert_eq!(err.class, ProviderFailureClass::InvalidRequest);
    assert!(err.detail.contains("unknown_alias"), "{}", err.detail);
}

fn effort_request(model: &str, effort: ReasoningEffort) -> ModelRequest {
    let mut req = ModelRequest::text(EventId::new(80), ModelPurpose::Reason, model, "sys", "hi");
    req.reasoning_effort = Some(effort);
    req
}

/// Request body the fake server saw for one non-streaming call.
fn body_for_effort(model: &str, effort: ReasoningEffort) -> Value {
    let (url, seen) = spawn_mock_server(vec![ok_reply()]);
    let provider = GenAiModelProvider::new(GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{url}/v1"),
        Some(SecretString::new("k")),
    ))
    .expect("provider");
    let _ = provider.invoke(&effort_request(model, effort));
    let captured = seen.lock().expect("seen");
    serde_json::from_str(&captured[0].body).expect("json body")
}

#[test]
fn reasoning_params_match_provider() {
    let model = "deepseek-v4.1-flash-1214";
    for (effort, wire) in [
        (ReasoningEffort::Minimal, "low"),
        (ReasoningEffort::Low, "low"),
        (ReasoningEffort::Medium, "high"),
        (ReasoningEffort::High, "high"),
        (ReasoningEffort::XHigh, "high"),
        (ReasoningEffort::Max, "max"),
    ] {
        let body = body_for_effort(model, effort);
        assert_eq!(body["reasoning_effort"], json!(wire), "{effort}: {body}");
        assert_eq!(body["thinking"], json!({"type": "enabled"}), "{body}");
    }
    // Off must really disable thinking, not just send a low effort.
    let off = body_for_effort(model, ReasoningEffort::Off);
    assert_eq!(off["reasoning_effort"], json!("none"), "{off}");
    assert_eq!(off["thinking"], json!({"type": "disabled"}), "{off}");

    // Other families keep the generic wire value and get no `thinking` field.
    let other = body_for_effort("gpt-4o", ReasoningEffort::Medium);
    assert_eq!(other["reasoning_effort"], json!("medium"), "{other}");
    assert!(other.get("thinking").is_none(), "{other}");
}

#[test]
fn long_reasoning_not_cancelled() {
    // The provider stays quiet far longer than the configured idle window; with no time
    // limit the call must wait and finish instead of being cut.
    let mut slow = MockReply::sse(&[
        format!(
            "data: {}",
            json!({"model":"m","choices":[{"delta":{"content":"{\"acts\":[]}"},"finish_reason":"stop"}]})
        ),
        "data: [DONE]".to_owned(),
    ]);
    slow.split_at = Some(30);
    slow.chunk_delay_ms = 1_200;
    let (url, _) = spawn_mock_server(vec![slow]);
    let mut cfg = GenAiModelConfig::new(GenAiDialect::OpenAiChat, format!("{url}/v1"), None);
    cfg.default_timeout_ms = monoharness_reason::NO_TIME_LIMIT_MS;
    cfg.stream_idle_timeout_ms = 150;
    let provider = GenAiModelProvider::new(cfg).expect("provider");
    let mut req = effort_request("m", ReasoningEffort::Off);
    req.timeout_ms = monoharness_reason::NO_TIME_LIMIT_MS;
    let ok = provider
        .invoke_streaming(&req, &mut |_| {})
        .expect("a quiet stream is not cancelled");
    assert_eq!(ok.raw_text, r#"{"acts":[]}"#);
}

#[test]
fn a_call_later_in_a_turn_without_a_time_limit_is_answered() {
    let reply = MockReply::sse(&[
        format!(
            "data: {}",
            json!({"model":"m","choices":[{"delta":{"content":"{\"acts\":[]}"},"finish_reason":"stop"}]})
        ),
        "data: [DONE]".to_owned(),
    ]);
    let (url, _) = spawn_mock_server(vec![reply]);
    let mut cfg = GenAiModelConfig::new(GenAiDialect::OpenAiChat, format!("{url}/v1"), None);
    cfg.default_timeout_ms = monoharness_reason::NO_TIME_LIMIT_MS;
    let provider = GenAiModelProvider::new(cfg).expect("provider");
    let mut req = effort_request("m", ReasoningEffort::Off);
    // What is left of "no limit" once the turn has run for a moment.
    req.timeout_ms = monoharness_reason::NO_TIME_LIMIT_MS - 100;
    let ok = provider
        .invoke_streaming(&req, &mut |_| {})
        .expect("the remaining time is a valid budget");
    assert_eq!(ok.raw_text, r#"{"acts":[]}"#);
}

#[test]
fn transport_drop_retried() {
    // First connection is dropped before any event; the retry flag drives a second try.
    let dropped = MockReply {
        status: "200 OK",
        headers: vec![("Content-Type".to_owned(), "text/event-stream".to_owned())],
        body: Vec::new(),
        chunk_delay_ms: 0,
        split_at: None,
        drop_mid_stream: true,
    };
    let recovered = MockReply::sse(&[
        format!(
            "data: {}",
            json!({"model":"m","choices":[{"delta":{"content":"{\"acts\":[]}"},"finish_reason":"stop"}]})
        ),
        "data: [DONE]".to_owned(),
    ]);
    let (url, seen) = spawn_mock_server(vec![dropped, recovered]);
    let mut cfg = GenAiModelConfig::new(GenAiDialect::OpenAiChat, format!("{url}/v1"), None);
    cfg.max_retries = 1;
    let provider = GenAiModelProvider::new(cfg).expect("provider");
    let ok = provider
        .invoke_streaming(&effort_request("m", ReasoningEffort::Off), &mut |_| {})
        .expect("transport drop is retried");
    assert_eq!(ok.raw_text, r#"{"acts":[]}"#);
    assert_eq!(seen.lock().expect("seen").len(), 2);
}

#[test]
fn silent_provider_times_out_under_unlimited_model_timeout() {
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    let stop = Arc::new(AtomicBool::new(false));
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let url = format!("http://{addr}/v1");
    let stop_srv = Arc::clone(&stop);
    let srv = std::thread::spawn(move || {
        // Hold two connections (streaming + non-streaming) silently without sending a single byte.
        let mut held = Vec::new();
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept");
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(200)));
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            held.push(stream);
        }
        while !stop_srv.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    });

    let mut cfg = GenAiModelConfig::new(GenAiDialect::OpenAiChat, url, None);
    cfg.default_timeout_ms = monoharness_reason::NO_TIME_LIMIT_MS;
    cfg.silent_stream_ms = 200;
    cfg.max_retries = 2;
    let provider = GenAiModelProvider::new(cfg).expect("provider");
    let mut req = effort_request("m", ReasoningEffort::Off);
    req.timeout_ms = monoharness_reason::NO_TIME_LIMIT_MS;

    // Streaming call: zero bytes received times out cleanly after ~200ms (no 30d hang, no retries).
    let t0 = Instant::now();
    let stream_err = provider
        .invoke_streaming(&req, &mut |_| {})
        .expect_err("silent stream must time out");
    let stream_elapsed = t0.elapsed();
    assert_eq!(stream_err.class, ProviderFailureClass::Timeout);
    assert!(
        stream_err.detail.contains("idle timeout"),
        "detail: {}",
        stream_err.detail
    );
    assert!(
        stream_elapsed < std::time::Duration::from_secs(2),
        "took too long: {stream_elapsed:?}"
    );

    // Non-streaming call (used by Telegram/WhatsApp): also times out cleanly under NO_TIME_LIMIT_MS.
    let t1 = Instant::now();
    let block_err = provider
        .invoke(&req)
        .expect_err("silent blocking call must time out");
    let block_elapsed = t1.elapsed();
    assert_eq!(block_err.class, ProviderFailureClass::Timeout);
    assert!(
        block_err.detail.contains("idle timeout"),
        "detail: {}",
        block_err.detail
    );
    assert!(
        block_elapsed < std::time::Duration::from_secs(2),
        "took too long: {block_elapsed:?}"
    );
    assert_eq!(
        provider.retries_total(),
        0,
        "full silence timeout must not retry the same silent endpoint"
    );

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
}
