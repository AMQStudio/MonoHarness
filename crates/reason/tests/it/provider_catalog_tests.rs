//! Anthropic and Gemini dialect and error-classification tests against a local fake server.

use monoharness_core::ModelPurpose;
use monoharness_protocol::EventId;
use monoharness_reason::{
    GROUP_WEIGH_HEADER, GROUP_WEIGH_HEADER_VALUE, GenAiDialect, GenAiModelConfig,
    GenAiModelProvider, GenerateContentModelConfig, GenerateContentModelProvider, GroupQuestion,
    GroupRole, MessagesModelConfig, MessagesModelProvider, ModelProvider, ModelRequest,
    ProviderFailureClass, SecretString, anyof_response_schema, build_group_request,
    strict_thought_batch_schema,
};
use serde_json::{Value, json};

use crate::fake_http::{FakeServer, Reply};

const ACTS_JSON: &str = r#"{\"acts\":[]}"#;

fn request() -> ModelRequest {
    ModelRequest::text(
        EventId::new(1),
        ModelPurpose::Reason,
        "test-model",
        "be brief",
        "hello",
    )
}

fn openai_ok() -> Reply {
    Reply::json(
        200,
        &format!(
            r#"{{"model":"m","choices":[{{"message":{{"content":"{ACTS_JSON}"}},"finish_reason":"stop"}}],"usage":{{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}}}}"#
        ),
    )
}

fn anthropic_ok() -> Reply {
    Reply::json(
        200,
        &format!(
            r#"{{"id":"msg_1","type":"message","role":"assistant","model":"claude-x","content":[{{"type":"text","text":"{ACTS_JSON}"}}],"stop_reason":"end_turn","usage":{{"input_tokens":7,"output_tokens":3}}}}"#
        ),
    )
}

fn anthropic_provider(srv: &FakeServer, key: &str) -> MessagesModelProvider {
    let mut cfg = MessagesModelConfig::new(
        format!("{}/v1/messages", srv.url()),
        Some(SecretString::new(key)),
    );
    cfg.key_header = "x-api-key".to_owned();
    cfg.extra_headers = vec![("anthropic-version".to_owned(), "2023-06-01".to_owned())];
    MessagesModelProvider::new(cfg).expect("provider")
}

#[test]
fn anthropic_request_shape_and_headers() {
    let srv = FakeServer::start(|_| anthropic_ok());
    let provider = anthropic_provider(&srv, "sk-ant-test");
    provider.invoke(&request()).expect("invoke");
    let got = srv.captured();
    assert_eq!(got.len(), 1);
    let c = &got[0];
    assert_eq!((c.method.as_str(), c.path()), ("POST", "/v1/messages"));
    assert_eq!(c.header("x-api-key"), Some("sk-ant-test"));
    assert_eq!(c.header("anthropic-version"), Some("2023-06-01"));
    assert_eq!(c.header("authorization"), None);
    assert_eq!(c.header(GROUP_WEIGH_HEADER), None);
    let body: Value = serde_json::from_str(&c.body).unwrap();
    assert_eq!(body["system"], "be brief");
    assert!(body["max_tokens"].as_u64().unwrap() > 0);
    assert_eq!(body["model"], "test-model");
    let msgs = body["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["role"], "user");
    assert_eq!(msgs[0]["content"][0]["text"], "hello");
}

#[test]
fn anthropic_and_openai_share_decode_and_usage_mapping() {
    let a_srv = FakeServer::start(|_| anthropic_ok());
    let o_srv = FakeServer::start(|_| openai_ok());
    let a = anthropic_provider(&a_srv, "k")
        .invoke(&request())
        .expect("anthropic");
    let o = GenAiModelProvider::new(GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{}/v1/chat/completions", o_srv.url()),
        None,
    ))
    .unwrap()
    .invoke(&request())
    .expect("openai");
    assert_eq!(a.output, o.output);
    assert_eq!(a.raw_text, o.raw_text);
    let (au, ou) = (a.record.usage.unwrap(), o.record.usage.unwrap());
    assert_eq!(
        (au.input_tokens, au.output_tokens, au.total_tokens),
        (ou.input_tokens, ou.output_tokens, ou.total_tokens)
    );
    assert_eq!(au.input_tokens, 7);
}

#[test]
fn anthropic_error_does_not_leak_key() {
    let srv = FakeServer::start(|_| Reply::json(401, r#"{"error":"bad key sk-ant-leaky"}"#));
    let err = anthropic_provider(&srv, "sk-ant-leaky")
        .invoke(&request())
        .expect_err("401");
    assert_eq!(err.class, ProviderFailureClass::Authentication);
    assert!(!err.detail.contains("sk-ant-leaky"), "{}", err.detail);
}

/// Records the behaviour of the existing OpenAI path before any change (task 2.3).
#[test]
fn openai_error_classification_records_current_behaviour() {
    for (status, class) in [
        (401, ProviderFailureClass::Authentication),
        (403, ProviderFailureClass::Authentication),
        (429, ProviderFailureClass::RateLimit),
        (500, ProviderFailureClass::Server),
        (503, ProviderFailureClass::Server),
        (504, ProviderFailureClass::Timeout),
    ] {
        let srv = FakeServer::start(move |_| Reply::json(status, r#"{"error":"nope"}"#));
        let p = GenAiModelProvider::new(GenAiModelConfig::new(
            GenAiDialect::OpenAiChat,
            format!("{}/v1/chat/completions", srv.url()),
            None,
        ))
        .unwrap();
        let err = p.invoke(&request()).expect_err("failure");
        assert_eq!(err.class, class, "status {status}");
        assert_eq!(err.status_code, Some(status));
        assert!(
            err.detail.contains("nope"),
            "provider text kept: {}",
            err.detail
        );
    }
}

#[test]
fn rate_limit_429_is_classified_for_both_dialects() {
    let mk = || {
        FakeServer::start(|_| {
            let mut r = Reply::json(429, r#"{"error":{"message":"slow down"}}"#);
            r.headers.push(("Retry-After".to_owned(), "7".to_owned()));
            r
        })
    };
    let srv = mk();
    let a = anthropic_provider(&srv, "k")
        .invoke(&request())
        .expect_err("429");
    assert_eq!(a.class, ProviderFailureClass::RateLimit);
    assert_eq!(a.status_code, Some(429));
    assert!(a.detail.contains("slow down"));

    let srv = mk();
    let o = GenAiModelProvider::new(GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{}/v1/chat/completions", srv.url()),
        None,
    ))
    .unwrap()
    .invoke(&request())
    .expect_err("429");
    assert_eq!(o.class, ProviderFailureClass::RateLimit);
    assert!(o.detail.contains("slow down"));
}

#[test]
fn timeout_is_classified_for_both_dialects() {
    let slow = || {
        FakeServer::start(|_| {
            let mut r = anthropic_ok();
            r.delay_ms = 1_500;
            r
        })
    };
    let mut req = request();
    req.timeout_ms = 200;
    let srv = slow();
    let a = anthropic_provider(&srv, "k")
        .invoke(&req)
        .expect_err("timeout");
    assert_eq!(a.class, ProviderFailureClass::Timeout);
    let srv = slow();
    let o = GenAiModelProvider::new(GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        format!("{}/v1/chat/completions", srv.url()),
        None,
    ))
    .unwrap()
    .invoke(&req)
    .expect_err("timeout");
    assert_eq!(o.class, ProviderFailureClass::Timeout);
}

fn gemini_ok(thoughts: bool) -> Reply {
    let parts = if thoughts {
        json!([
            { "text": "internal thought", "thought": true },
            { "text": "{\"acts\":[]}" }
        ])
    } else {
        json!([{ "text": "{\"acts\":[]}" }])
    };
    let usage = if thoughts {
        json!({
            "promptTokenCount": 10,
            "candidatesTokenCount": 4,
            "thoughtsTokenCount": 3,
            "cachedContentTokenCount": 2,
            "totalTokenCount": 17
        })
    } else {
        json!({
            "promptTokenCount": 7,
            "candidatesTokenCount": 3,
            "totalTokenCount": 10
        })
    };
    Reply::json(
        200,
        &json!({
            "candidates": [{
                "content": { "role": "model", "parts": parts },
                "finishReason": "STOP"
            }],
            "usageMetadata": usage,
            "modelVersion": "gemini-2.5-flash"
        })
        .to_string(),
    )
}

fn gemini_provider(srv: &FakeServer, key: &str) -> GenerateContentModelProvider {
    let cfg = GenerateContentModelConfig::new(
        format!("{}/v1beta", srv.url()),
        Some(SecretString::new(key)),
    );
    GenerateContentModelProvider::new(cfg).expect("gemini provider")
}

#[test]
fn gemini_request_shape_headers_and_schema() {
    let srv = FakeServer::start(|_| gemini_ok(false));
    let provider = gemini_provider(&srv, "gem-secret");
    let mut req = request();
    req.model = "models/gemini-2.5-flash".to_owned();
    let ok = provider.invoke(&req).expect("invoke");
    assert_eq!(ok.record.model, "gemini-2.5-flash");

    let got = srv.captured();
    assert_eq!(got.len(), 1);
    let c = &got[0];
    assert_eq!(c.method.as_str(), "POST");
    assert_eq!(c.target, "/v1beta/models/gemini-2.5-flash:generateContent");
    assert_eq!(c.header("x-goog-api-key"), Some("gem-secret"));
    assert_eq!(c.header("authorization"), None);
    assert_eq!(c.header(GROUP_WEIGH_HEADER), None);

    let body: Value = serde_json::from_str(&c.body).unwrap();
    assert!(body.get("store").is_none(), "must not send store");
    assert_eq!(body["system_instruction"]["parts"][0]["text"], "be brief");
    assert_eq!(body["contents"][0]["role"], "user");
    assert_eq!(body["contents"][0]["parts"][0]["text"], "hello");

    let gc = &body["generationConfig"];
    assert!(gc["maxOutputTokens"].as_u64().unwrap() > 0);
    assert!(gc.get("thinkingConfig").is_none());
    assert_eq!(gc["responseMimeType"], "application/json");
    let schema_str = gc["responseJsonSchema"].to_string();
    assert!(!schema_str.contains("\"$schema\""), "{schema_str}");
    assert!(!schema_str.contains("\"oneOf\""), "{schema_str}");
    assert!(schema_str.contains("\"anyOf\""), "{schema_str}");

    let raw_schema_str = strict_thought_batch_schema().to_string();
    assert!(raw_schema_str.contains("\"$schema\""));
    assert!(raw_schema_str.contains("\"oneOf\""));
    assert_eq!(
        anyof_response_schema(strict_thought_batch_schema()),
        gc["responseJsonSchema"]
    );
}

#[test]
fn gemini_skips_thought_parts_and_maps_usage_metadata() {
    let srv = FakeServer::start(|_| gemini_ok(true));
    let res = gemini_provider(&srv, "k").invoke(&request()).expect("ok");
    assert_eq!(res.raw_text, r#"{"acts":[]}"#);
    let u = res.record.usage.expect("usage");
    assert_eq!(u.input_tokens, 10);
    assert_eq!(u.output_tokens, 7);
    assert_eq!(u.reasoning_tokens, Some(3));
    assert_eq!(u.cached_tokens, Some(2));
    assert_eq!(u.total_tokens, 17);
}

#[test]
fn gemini_errors_classify_status_and_scrub_secrets() {
    for (status, class, body) in [
        (
            401,
            ProviderFailureClass::Authentication,
            r#"{"error":{"message":"bad gem-secret-123"}}"#,
        ),
        (
            403,
            ProviderFailureClass::Authentication,
            r#"[{"error":{"message":"forbidden gem-secret-123"}}]"#,
        ),
        (
            429,
            ProviderFailureClass::RateLimit,
            r#"[{"error":{"message":"rate limited gem-secret-123"}}]"#,
        ),
        (
            500,
            ProviderFailureClass::Server,
            r#"{"error":{"message":"internal gem-secret-123"}}"#,
        ),
        (
            503,
            ProviderFailureClass::Server,
            r#"[{"error":{"message":"unavailable"}}]"#,
        ),
    ] {
        let srv = FakeServer::start(move |_| Reply::json(status, body));
        let err = gemini_provider(&srv, "gem-secret-123")
            .invoke(&request())
            .expect_err("failure");
        assert_eq!(err.class, class, "status {status}");
        assert_eq!(err.status_code, Some(status));
        assert!(!err.detail.contains("gem-secret-123"), "{}", err.detail);
    }
}

#[test]
fn group_weigh_header_is_sent_across_all_http_dialects_only_for_weigh_requests() {
    let weigh = build_group_request(
        "test-model",
        &GroupQuestion {
            assistant: "Mono",
            group: "Shop",
            role: GroupRole::Host,
            instructions: "Answer shop questions.",
            recent: &[],
            new: &[(0, "Rina".to_owned(), "open today?".to_owned())],
            lessons: &[],
        },
    );
    let plain = request();

    let a_srv = FakeServer::start(|_| anthropic_ok());
    let a = anthropic_provider(&a_srv, "sk-ant-test");
    a.invoke(&weigh).expect("anthropic weigh");
    a.invoke(&plain).expect("anthropic plain");
    let a_cap = a_srv.captured();
    assert_eq!(
        a_cap[0].header(GROUP_WEIGH_HEADER),
        Some(GROUP_WEIGH_HEADER_VALUE)
    );
    assert_eq!(a_cap[1].header(GROUP_WEIGH_HEADER), None);

    let g_srv = FakeServer::start(|_| gemini_ok(false));
    let g = gemini_provider(&g_srv, "gem-secret");
    g.invoke(&weigh).expect("gemini weigh");
    g.invoke(&plain).expect("gemini plain");
    let g_cap = g_srv.captured();
    assert_eq!(
        g_cap[0].header(GROUP_WEIGH_HEADER),
        Some(GROUP_WEIGH_HEADER_VALUE)
    );
    assert_eq!(g_cap[1].header(GROUP_WEIGH_HEADER), None);

    let o_srv = FakeServer::start(|_| openai_ok());
    let o_cfg = GenAiModelConfig::new(
        GenAiDialect::OpenAiChat,
        o_srv.url(),
        Some(SecretString::new("sk-oai-test")),
    );
    let o = GenAiModelProvider::new(o_cfg).expect("openai provider");
    o.invoke(&weigh).expect("openai weigh");
    o.invoke(&plain).expect("openai plain");
    let o_cap = o_srv.captured();
    assert_eq!(
        o_cap[0].header(GROUP_WEIGH_HEADER),
        Some(GROUP_WEIGH_HEADER_VALUE)
    );
    assert_eq!(o_cap[1].header(GROUP_WEIGH_HEADER), None);
}
