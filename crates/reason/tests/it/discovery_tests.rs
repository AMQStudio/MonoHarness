//! Discovery (`/models`) and per-family effort normalization tests.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use monoharness_reason::model::registry::{ProviderDef, Registry};
use monoharness_reason::{DiscoveryCache, normalize_efforts, parse_models_response};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::RwLock;

async fn spawn_fake_models_server(
    status: u16,
    body: &'static str,
) -> (String, Arc<AtomicUsize>, Arc<RwLock<Option<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let last_auth = Arc::new(RwLock::new(None));
    let hits_bg = Arc::clone(&hits);
    let auth_bg = Arc::clone(&last_auth);
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            hits_bg.fetch_add(1, Ordering::SeqCst);
            let auth_bg = Arc::clone(&auth_bg);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                for line in req.lines() {
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("authorization")
                    {
                        *auth_bg.write().await = Some(v.trim().to_owned());
                    }
                }
                let reason = if status == 200 { "OK" } else { "Not Found" };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}/v1"), hits, last_auth)
}

fn provider(id: &str, base_url: &str, dialect: &str) -> ProviderDef {
    let toml = format!(
        r#"schema = 1
[providers.{id}]
dialect = "{dialect}"
base_url = "{base_url}"
keyless = true
nested_reasoning = false
response_format = false
named_tool_choice = false
parallel_tool_calls = false
retry = {{ max_retries = 0, backoff_base_ms = 1, honor_x_should_retry = false, honor_retry_after = false }}
"#
    );
    let registry = Registry::parse(&toml).expect("registry");
    registry.provider(id).expect("provider").clone()
}

#[tokio::test]
async fn a_listing_is_read_again_after_a_while_and_survives_a_failure() {
    let (base_url, hits, _) = spawn_fake_models_server(200, r#"{"data":[{"id":"m"}]}"#).await;
    let cache = DiscoveryCache::new();
    assert!(
        cache
            .get_or_fetch(&provider("p", &base_url, "openai_chat"), None)
            .await
            .contains_key("m")
    );
    let gone = provider("p", "http://127.0.0.1:1/v1", "openai_chat");
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(601)).await;
    tokio::time::resume();
    // The provider cannot be reached now: what it listed before still counts.
    assert!(cache.get_or_fetch(&gone, None).await.contains_key("m"));
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(31)).await;
    tokio::time::resume();
    cache
        .get_or_fetch(&provider("p", &base_url, "openai_chat"), None)
        .await;
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn accounts_of_the_other_dialects_list_their_models_too() {
    let (messages, _, _) = spawn_fake_models_server(200, r#"{"data":[{"id":"claude-x","max_tokens":64000,"capabilities":{
        "effort":{"supported":true,"low":{"supported":true},"medium":{"supported":true},"high":{"supported":true},"xhigh":null,"max":{"supported":false}},
        "thinking":{"supported":true,"types":{"disabled":{"supported":true}}}}}]}"#).await;
    let (generate, _, _) = spawn_fake_models_server(200, r#"{"models":[
        {"name":"models/gemini-x","outputTokenLimit":65536,"thinking":true,"supportedGenerationMethods":["generateContent"]},
        {"name":"models/embed-x","supportedGenerationMethods":["embedContent"]}]}"#).await;
    let cache = DiscoveryCache::new();
    let a = cache
        .get_or_fetch(&provider("a", &messages, "messages_api"), None)
        .await;
    assert_eq!(
        a["claude-x"].efforts.as_deref(),
        Some(&["off", "low", "medium", "high"].map(str::to_owned)[..])
    );
    assert_eq!(
        (
            a["claude-x"].supports_reasoning,
            a["claude-x"].max_output_tokens
        ),
        (Some(true), Some(64_000))
    );
    let g = cache
        .get_or_fetch(&provider("g", &generate, "generate_content_api"), None)
        .await;
    assert_eq!(g.keys().collect::<Vec<_>>(), ["gemini-x"]);
    assert_eq!(
        (
            g["gemini-x"].supports_reasoning,
            g["gemini-x"].max_output_tokens
        ),
        (Some(true), Some(65_536))
    );
}

#[test]
fn a_listing_says_how_much_fits_and_what_it_costs() {
    let models = parse_models_response(
        r#"{"data":[
        {"id":"text","context_window":1048576,"pricing":{"input_per_1m_usd":"0.5","cached_input_per_1m_usd":"0.05","output_per_1m_usd":"2"}},
        {"id":"token","context_length":128000,"pricing":{"prompt":"0.000001","completion":"0.000003"}},
        {"id":"odd","pricing":{"prompt":"-1","completion":"-1"}}]}"#,
    );
    let text = models["text"].price.expect("price");
    assert_eq!(models["text"].context_window, Some(1_048_576));
    assert!((text.cost(1_000_000, 800_000, 100_000) - 0.34).abs() < 1e-9);
    let token = models["token"].price.expect("price");
    assert_eq!(models["token"].context_window, Some(128_000));
    assert!((token.cost(1_000_000, 500_000, 1_000_000) - 4.0).abs() < 1e-9);
    assert_eq!(models["odd"].price, None);
}

#[tokio::test]
async fn discovery_reads_efforts() {
    const BODY: &str = r#"{
        "object": "list",
        "data": [
            {
                "id": "deepseek-reasoner",
                "reasoning_efforts": ["none", "low", "high", "max"],
                "capabilities": { "reasoning": true }
            },
            {
                "id": "openai/o3-mini",
                "supported_parameters": ["max_tokens", "reasoning", "tools"]
            },
            {
                "id": "openai/gpt-4o",
                "supported_parameters": ["max_tokens", "tools"]
            },
            {
                "id": "plain-model"
            }
        ]
    }"#;

    let (base_url, hits, last_auth) = spawn_fake_models_server(200, BODY).await;
    let cache = DiscoveryCache::new();

    let first = cache
        .get_or_fetch(
            &provider("demo", &base_url, "openai_chat"),
            Some("sk-test-token"),
        )
        .await;
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        last_auth.read().await.as_deref(),
        Some("Bearer sk-test-token")
    );

    let ds = first.get("deepseek-reasoner").expect("deepseek-reasoner");
    assert_eq!(
        ds.efforts.as_deref(),
        Some(&["none", "low", "high", "max"].map(str::to_owned)[..])
    );
    assert_eq!(ds.supports_reasoning, Some(true));

    let or_reasoning = first.get("openai/o3-mini").expect("openai/o3-mini");
    assert_eq!(
        or_reasoning.efforts.as_deref(),
        Some(&["off", "low", "medium", "high"].map(str::to_owned)[..])
    );
    assert_eq!(or_reasoning.supports_reasoning, Some(true));

    let or_plain = first.get("openai/gpt-4o").expect("openai/gpt-4o");
    assert_eq!(or_plain.efforts, None);
    assert_eq!(or_plain.supports_reasoning, Some(false));

    let plain = first.get("plain-model").expect("plain-model");
    assert_eq!(plain.efforts, None);
    assert_eq!(plain.supports_reasoning, None);

    // Cached: second call does not hit HTTP again.
    let second = cache
        .get_or_fetch(
            &provider("demo", &base_url, "openai_chat"),
            Some("sk-test-token"),
        )
        .await;
    assert_eq!(second, first);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // Cleared on reload: next call re-fetches.
    cache.clear().await;
    let third = cache
        .get_or_fetch(
            &provider("demo", &base_url, "openai_chat"),
            Some("sk-test-token"),
        )
        .await;
    assert_eq!(third, first);
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn discovery_unknown_shape_falls_back_to_empty() {
    let (base_url, hits, _) =
        spawn_fake_models_server(200, r#"{"choices":[{"message":{"content":"hi"}}]}"#).await;
    let cache = DiscoveryCache::new();
    let res = cache
        .get_or_fetch(&provider("weird", &base_url, "openai_chat"), None)
        .await;
    assert!(res.is_empty());
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // It is not asked again at once.
    let res2 = cache
        .get_or_fetch(&provider("weird", &base_url, "openai_chat"), None)
        .await;
    assert!(res2.is_empty());
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn discovery_reads_output_limits_and_caches_sync_lookup() {
    const BODY: &str = r#"{
        "object": "list",
        "data": [
            {
                "id": "model-default-and-max",
                "default_max_output_tokens": 12000,
                "max_output_tokens": 32768
            },
            {
                "id": "model-clamped",
                "default_max_output_tokens": 99999,
                "max_output_tokens": 16384
            },
            {
                "id": "model-openrouter",
                "top_provider": { "max_completion_tokens": 8192 }
            },
            {
                "id": "model-invalid-zero",
                "default_max_output_tokens": 0,
                "max_output_tokens": -5
            }
        ]
    }"#;

    let (base_url, _, _) = spawn_fake_models_server(200, BODY).await;
    let cache = DiscoveryCache::new();
    assert!(cache.get_cached("p", "model-default-and-max").is_none());

    let _ = cache
        .get_or_fetch(&provider("p", &base_url, "openai_chat"), None)
        .await;

    let both = cache
        .get_cached("p", "model-default-and-max")
        .expect("cached");
    assert_eq!(both.default_max_output_tokens, Some(12_000));
    assert_eq!(both.max_output_tokens, Some(32_768));
    assert_eq!(both.effective_max_output_tokens(), Some(12_000));

    let clamped = cache.get_cached("p", "model-clamped").expect("cached");
    assert_eq!(clamped.effective_max_output_tokens(), Some(16_384));

    let or_model = cache.get_cached("p", "model-openrouter").expect("cached");
    assert_eq!(or_model.default_max_output_tokens, None);
    assert_eq!(or_model.max_output_tokens, Some(8_192));
    assert_eq!(or_model.effective_max_output_tokens(), Some(8_192));

    let invalid = cache.get_cached("p", "model-invalid-zero").expect("cached");
    assert_eq!(invalid.effective_max_output_tokens(), None);
}

#[test]
fn normalize_efforts_per_family_table() {
    let s = |vals: &[&str]| vals.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
    let cases = [
        (
            "deepseek-reasoner",
            None,
            Some(s(&["off", "low", "high", "max"])),
        ),
        (
            "deepseek/deepseek-r1",
            Some(s(&[
                "off", "minimal", "low", "medium", "high", "xhigh", "max",
            ])),
            Some(s(&["off", "low", "high", "max"])),
        ),
        (
            "deepseek-chat",
            Some(s(&["off", "low", "medium", "high"])),
            Some(s(&["off", "low", "high"])),
        ),
        (
            "o3-mini",
            Some(s(&["low", "medium", "high"])),
            Some(s(&["low", "medium", "high"])),
        ),
        (
            "gpt-5",
            Some(s(&["none", "minimal", "low", "medium", "high"])),
            Some(s(&["off", "minimal", "low", "medium", "high"])),
        ),
        ("o3-mini", None, None),
        ("acme/unknown-1", None, None),
        (
            "acme/unknown-1",
            Some(s(&["none", "low", "extra high", "max"])),
            Some(s(&["off", "low", "xhigh", "max"])),
        ),
    ];

    for (model, raw, expected) in &cases {
        assert_eq!(
            normalize_efforts(model, raw.as_deref()),
            *expected,
            "model={model} raw={raw:?}"
        );
    }
}
