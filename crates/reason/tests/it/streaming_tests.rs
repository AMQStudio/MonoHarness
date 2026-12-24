//! Streaming variants of the two HTTP dialects against a local fake server: the streamed call
//! returns what the blocking call returns (same text, same usage) and only asks for SSE when
//! the caller passes a sink.

use monoharness_core::ModelPurpose;
use monoharness_protocol::EventId;
use monoharness_reason::{
    GenAiDialect, GenAiModelConfig, GenAiModelProvider, GenerateContentModelConfig,
    GenerateContentModelProvider, MessagesModelConfig, MessagesModelProvider, ModelProvider,
    ModelRequest,
};
use serde_json::{Value, json};

use crate::fake_http::{FakeServer, Reply};

const OUTPUT: &str = r#"{"protocol_version":{"major":1,"minor":0},"acts":[]}"#;

fn request() -> ModelRequest {
    ModelRequest::text(
        EventId::new(7),
        ModelPurpose::Reason,
        "test-model",
        "sys",
        "hello",
    )
}

fn sse(events: &[String]) -> Reply {
    let mut body = String::new();
    for e in events {
        body.push_str("data: ");
        body.push_str(e);
        body.push_str("\n\n");
    }
    let mut r = Reply::json(200, &body);
    r.headers
        .push(("Content-Type".to_owned(), "text/event-stream".to_owned()));
    r
}

fn chat_events() -> Vec<String> {
    let (a, b) = OUTPUT.split_at(OUTPUT.len() / 2);
    vec![
        json!({"model":"m","choices":[{"delta":{"role":"assistant","content":a}}]}).to_string(),
        json!({"choices":[{"delta":{"content":b},"finish_reason":"stop"}]}).to_string(),
        json!({"choices":[],"usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}})
            .to_string(),
        "[DONE]".to_owned(),
    ]
}

fn messages_events() -> Vec<String> {
    let (a, b) = OUTPUT.split_at(OUTPUT.len() / 2);
    vec![
        json!({"type":"message_start","message":{"model":"m","usage":{"input_tokens":7,"output_tokens":1}}}).to_string(),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":a}}).to_string(),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":b}}).to_string(),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}).to_string(),
        json!({"type":"message_stop"}).to_string(),
    ]
}

fn chat_server() -> FakeServer {
    FakeServer::start(|req| {
        let body: Value = serde_json::from_str(&req.body).unwrap_or(Value::Null);
        if body.get("stream") == Some(&json!(true)) {
            sse(&chat_events())
        } else {
            Reply::json(
                200,
                &json!({"model":"m","choices":[{"message":{"content":OUTPUT},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}})
                .to_string(),
            )
        }
    })
}

fn messages_server() -> FakeServer {
    FakeServer::start(|req| {
        let body: Value = serde_json::from_str(&req.body).unwrap_or(Value::Null);
        if body.get("stream") == Some(&json!(true)) {
            sse(&messages_events())
        } else {
            Reply::json(
                200,
                &json!({"model":"m","content":[{"type":"text","text":OUTPUT}],"stop_reason":"end_turn",
                    "usage":{"input_tokens":7,"output_tokens":3}})
                .to_string(),
            )
        }
    })
}

#[test]
fn openai_chat_streamed_call_equals_blocking_call() {
    let srv = chat_server();
    let provider = GenAiModelProvider::new(GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{}/v1/chat/completions", srv.url()),
        None,
    ))
    .expect("provider");
    let blocking = provider.invoke(&request()).expect("blocking");
    let mut seen = String::new();
    let streamed = provider
        .invoke_streaming(&request(), &mut |t| seen.push_str(t))
        .expect("streamed");

    assert_eq!(seen, OUTPUT, "deltas concatenate to the model output");
    assert_eq!(streamed.raw_text, blocking.raw_text);
    assert_eq!(streamed.output, blocking.output);
    assert_eq!(
        streamed.record.usage, blocking.record.usage,
        "usage recorded as before"
    );
    assert_eq!(streamed.record.usage.expect("usage").total_tokens, 10);

    let reqs = srv.captured();
    assert_eq!(reqs.len(), 2);
    let b0: Value = serde_json::from_str(&reqs[0].body).unwrap();
    let b1: Value = serde_json::from_str(&reqs[1].body).unwrap();
    assert_ne!(
        b0.get("stream"),
        Some(&json!(true)),
        "blocking request is not a streaming request"
    );
    assert_eq!(b1["stream"], json!(true));
    assert_eq!(b1["stream_options"]["include_usage"], json!(true));
}

#[test]
fn messages_streamed_call_equals_blocking_call() {
    let srv = messages_server();
    let provider = MessagesModelProvider::new(MessagesModelConfig::new(
        format!("{}/v1/messages", srv.url()),
        None,
    ))
    .expect("provider");
    let blocking = provider.invoke(&request()).expect("blocking");
    let mut seen = String::new();
    let streamed = provider
        .invoke_streaming(&request(), &mut |t| seen.push_str(t))
        .expect("streamed");

    assert_eq!(seen, OUTPUT);
    assert_eq!(streamed.raw_text, blocking.raw_text);
    assert_eq!(streamed.output, blocking.output);
    assert_eq!(streamed.record.usage, blocking.record.usage);
    let reqs = srv.captured();
    let b0: Value = serde_json::from_str(&reqs[0].body).unwrap();
    let b1: Value = serde_json::from_str(&reqs[1].body).unwrap();
    assert!(b0.get("stream").is_none());
    assert_eq!(b1["stream"], json!(true));
}

#[test]
fn default_invoke_streaming_falls_back_to_blocking() {
    use monoharness_reason::{ScriptedModelProvider, ScriptedReply};
    let p = ScriptedModelProvider::from_replies([ScriptedReply::text(OUTPUT)]);
    let mut n = 0usize;
    let out = p
        .invoke_streaming(&request(), &mut |_| n += 1)
        .expect("call");
    assert_eq!(out.raw_text, OUTPUT);
    assert!(n > 0, "the scripted provider streams its text in chunks");
    assert_eq!(p.streamed_calls(), 1);
}

#[test]
fn a_server_that_ignores_stream_true_is_asked_once() {
    fn provider(srv: &FakeServer) -> GenAiModelProvider {
        GenAiModelProvider::new(GenAiModelConfig::new(
            GenAiDialect::OpenAiChat,
            format!("{}/v1/chat/completions", srv.url()),
            None,
        ))
        .expect("provider")
    }
    // The fake always answers a blocking JSON body, whatever the request asked for.
    fn plain_server(filler: usize) -> FakeServer {
        FakeServer::start(move |_| {
            Reply::json(
                200,
                &json!({"model":"m","filler":"x".repeat(filler),
                    "choices":[{"message":{"content":OUTPUT},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}})
                .to_string(),
            )
        })
    }
    let srv = plain_server(0);
    let blocking = provider(&srv).invoke(&request()).expect("blocking");
    let streaming = provider(&srv);
    let mut seen = String::new();
    let out = streaming
        .invoke_streaming(&request(), &mut |t| seen.push_str(t))
        .expect("call");
    assert_eq!(out.raw_text, OUTPUT);
    assert_eq!(out.output, blocking.output);
    assert_eq!(out.record.usage, blocking.record.usage);
    assert!(seen.is_empty(), "no deltas without an event stream");
    assert_eq!(srv.captured().len(), 2, "one request per call");

    // An answer too long to be kept is asked for again, but only the first time.
    let srv = plain_server(8_192);
    let streaming = provider(&srv);
    for requests in [2, 3] {
        let out = streaming
            .invoke_streaming(&request(), &mut |_| {})
            .expect("call");
        assert_eq!(out.raw_text, OUTPUT);
        assert_eq!(srv.captured().len(), requests);
    }
}

fn gemini_events() -> Vec<String> {
    let (a, b) = OUTPUT.split_at(OUTPUT.len() / 2);
    vec![
        json!({
            "modelVersion": "gemini-2.5-flash",
            "candidates": [{
                "content": { "role": "model", "parts": [{ "text": "thinking...", "thought": true }, { "text": a }] }
            }]
        })
        .to_string(),
        json!({
            "candidates": [{
                "content": { "role": "model", "parts": [{ "text": b }] },
                "finishReason": "STOP"
            }],
            "usageMetadata": {
                "promptTokenCount": 7,
                "candidatesTokenCount": 3,
                "totalTokenCount": 10
            }
        })
        .to_string(),
    ]
}

#[test]
fn gemini_streamed_call_equals_blocking_call() {
    let srv = FakeServer::start(|req| {
        if req.target.contains(":streamGenerateContent") {
            assert!(req.target.contains("alt=sse"));
            sse(&gemini_events())
        } else {
            Reply::json(
                200,
                &json!({
                    "modelVersion": "gemini-2.5-flash",
                    "candidates": [{
                        "content": { "role": "model", "parts": [{ "text": OUTPUT }] },
                        "finishReason": "STOP"
                    }],
                    "usageMetadata": {
                        "promptTokenCount": 7,
                        "candidatesTokenCount": 3,
                        "totalTokenCount": 10
                    }
                })
                .to_string(),
            )
        }
    });
    let provider = GenerateContentModelProvider::new(GenerateContentModelConfig::new(
        format!("{}/v1beta", srv.url()),
        None,
    ))
    .expect("provider");
    let blocking = provider.invoke(&request()).expect("blocking");
    let mut seen = String::new();
    let streamed = provider
        .invoke_streaming(&request(), &mut |t| seen.push_str(t))
        .expect("streamed");

    assert_eq!(seen, OUTPUT);
    assert_eq!(streamed.raw_text, blocking.raw_text);
    assert_eq!(streamed.output, blocking.output);
    assert_eq!(streamed.record.usage, blocking.record.usage);
    let reqs = srv.captured();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].target, "/v1beta/models/test-model:generateContent");
    assert_eq!(
        reqs[1].target,
        "/v1beta/models/test-model:streamGenerateContent?alt=sse"
    );
}

/// A provider can keep a connection alive for hours without ever answering.
#[test]
fn a_stream_of_only_signs_of_life_is_asked_again() {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for answers in [false, true] {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0_u8; 65_536]).unwrap();
            let head =
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            stream.write_all(head.as_bytes()).unwrap();
            if answers {
                for event in chat_events() {
                    stream
                        .write_all(format!("data: {event}\n\n").as_bytes())
                        .unwrap();
                }
            } else {
                while stream.write_all(b": ping\n\n").is_ok() {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
        }
    });
    let mut config = GenAiModelConfig::new(GenAiDialect::OpenAiChat, url, None);
    config.silent_stream_ms = 60;
    config.max_retries = 1;
    let provider = GenAiModelProvider::new(config).unwrap();
    let mut text = String::new();
    provider
        .invoke_streaming(&request(), &mut |delta| text.push_str(delta))
        .expect("the second try answers");
    assert_eq!(text, OUTPUT);
    server.join().unwrap();
}
