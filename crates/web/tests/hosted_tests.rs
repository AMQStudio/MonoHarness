//! Phase 2 hosted-mode contract/security tests: Ed25519 service-token
//! auth (16-gate acceptance), tenant-policy hot reload + high-water
//! mark, auth-state native response, standalone non-regression.
//! TEST-ONLY keys below are throwaway fixtures, never production material.

mod common;

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::StatusCode;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use monoharness_gateway::{GatewayConfig, parse_config_str};
use serde::Serialize;
use serde_json::{Value, json};
use tempfile::TempDir;

use common::{Env, boot_on_dir, call_with_headers as call, ollama_config, serve_fake};

const CHAT_REPLY: &str = r#"{"model":"m","choices":[{"message":{"content":"{\"acts\":[{\"act\":\"act\",\"capability_id\":\"chat.speak\",\"places\":[\"cli:terminal\"],\"people\":[],\"motivation\":4,\"confidence_0_20\":10,\"used_ids\":[],\"payload\":\"hello from web\"}]"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}"#;

// Throwaway test keypairs (generated for this suite only).
const K1_PRIV: &str = "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIONmCVC+AT1avkZ/2ts7DAiJb2rutm4CSXw4emDqJtVG\n-----END PRIVATE KEY-----\n";
const K1_PUB: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAaFrSi+8tlIUM+oDL0ryBTQXCkaFlsanAB11iR+wfO9M=\n-----END PUBLIC KEY-----\n";
const K2_PRIV: &str = "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIMZQhS1qvBh4V24luGSm1BMioXXfRD/OWu+uenGKD3um\n-----END PRIVATE KEY-----\n";
const K2_PUB: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAlqNxQcCg2IfKHqPw+i8z92mDHFBB5Jl7CYKU5sQIabA=\n-----END PUBLIC KEY-----\n";

const TENANT: &str = "tenant_001";
const AUDIENCE: &str = "runtime-instance-1";
const ISSUER: &str = "monosaas-control";

#[derive(Serialize)]
struct Claims {
    sub: String,
    aud: String,
    iss: String,
    tenant_id: String,
    scope: String,
    jti: String,
    iat: u64,
    exp: u64,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_secs()
}

fn base_claims() -> Claims {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let now = now_secs();
    Claims {
        sub: "user:7".to_string(),
        aud: AUDIENCE.to_string(),
        iss: ISSUER.to_string(),
        tenant_id: TENANT.to_string(),
        scope: "sessions:read turn:submit config:write providers:read workspace:read workspace:write sessions:write souls:write approvals:act".to_string(),
        jti: format!("jti-{}", SEQ.fetch_add(1, Ordering::SeqCst)),
        iat: now,
        exp: now + 60,
    }
}

fn mint(kid: &str, priv_pem: &str, mutate: impl Fn(&mut Claims)) -> String {
    let mut claims = base_claims();
    mutate(&mut claims);
    let mut header = Header::new(Algorithm::EdDSA);
    header.kid = Some(kid.to_string());
    encode(
        &header,
        &claims,
        &EncodingKey::from_ed_pem(priv_pem.as_bytes()).expect("test key"),
    )
    .expect("mint token")
}

fn trust_json(keys: &[(&str, &str)]) -> Value {
    json!({
        "mode": "hosted",
        "tenant_id": TENANT,
        "issuer": ISSUER,
        "audience": AUDIENCE,
        "keys": keys.iter().map(|(kid, pem)| json!({"kid": kid, "public_key_pem": pem})).collect::<Vec<_>>(),
    })
}

fn policy_json(version: u64, allowed: &[&str]) -> Value {
    json!({
        "schema_version": 1,
        "policy_version": version,
        "tenant_id": TENANT,
        "issued_at": "2026-12-16T12:00:00Z",
        "models": {
            "allowed": allowed,
            "default": allowed.first().copied().unwrap_or(""),
            "byok_allowed": false,
        },
    })
}

fn write_atomic(dir: &Path, name: &str, value: &Value) {
    let tmp = dir.join(format!("{name}.tmp-test"));
    std::fs::write(&tmp, serde_json::to_string(value).expect("json")).expect("write tmp");
    std::fs::rename(&tmp, dir.join(name)).expect("atomic rename");
}

async fn boot_hosted(policy: Option<Value>, keys: &[(&str, &str)]) -> Env {
    let base = serve_fake(CHAT_REPLY);
    let text = ollama_config(&base, "");
    let dir = tempfile::Builder::new()
        .prefix("web-hosted-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("tempdir under target");
    std::fs::write(dir.path().join("monoharness.toml"), &text).unwrap();
    std::fs::write(
        dir.path().join("hosted_auth.json"),
        serde_json::to_string(&trust_json(keys)).unwrap(),
    )
    .unwrap();
    if let Some(p) = &policy {
        std::fs::write(
            dir.path().join("tenant_policy.json"),
            serde_json::to_string(p).unwrap(),
        )
        .unwrap();
    }
    let cfg: GatewayConfig = parse_config_str(&text, Path::new("monoharness.toml"), Path::new("."))
        .expect("parse config");
    let (rt, state, app) = boot_on_dir(dir.path(), cfg, 4173, None).await;
    let cookie = format!("mono_session={}", state.auth.session_id());
    let csrf = state.auth.csrf_token().to_owned();
    Env {
        rt,
        state,
        app,
        dir,
        cookie,
        csrf,
    }
}

fn bearer_req(
    method: &str,
    uri: &str,
    body: Option<&Value>,
    token: Option<&str>,
) -> axum::http::Request<Body> {
    let mut b = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "127.0.0.1:4173");
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    if let Some(v) = body {
        b = b.header("content-type", "application/json");
        b.body(Body::from(v.to_string()))
    } else {
        b.body(Body::empty())
    }
    .expect("request")
}

async fn call_json(env: &Env, req: axum::http::Request<Body>) -> (StatusCode, Value) {
    let (status, _headers, text) = call(&env.app, req).await;
    let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, value)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn valid_token_accepted_and_status_handshake() {
    let env = boot_hosted(Some(policy_json(1, &["alpha"])), &[("k1", K1_PUB)]).await;
    let token = mint("k1", K1_PRIV, |_| {});
    let (status, body) =
        call_json(&env, bearer_req("GET", "/api/status", None, Some(&token))).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["auth_mode"], "hosted");
    assert_eq!(body["tenant_id"], TENANT);
    assert_eq!(body["api_version"], 1);
    assert_eq!(body["capabilities"]["artifact_ownership"], true);
    assert_eq!(body["policy_state"], "ok");
    assert_eq!(body["policy_active_version"], 1);
    assert_eq!(body["csrf_token"], "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn expired_and_excessive_ttl_tokens_rejected() {
    let env = boot_hosted(Some(policy_json(1, &["alpha"])), &[("k1", K1_PUB)]).await;
    let now = now_secs();
    let expired = mint("k1", K1_PRIV, |c| {
        c.iat = now - 70;
        c.exp = now - 10;
    });
    let (status, body) =
        call_json(&env, bearer_req("GET", "/api/status", None, Some(&expired))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], "token_expired");

    let long_lived = mint("k1", K1_PRIV, |c| {
        c.exp = c.iat + 3600;
    });
    let (status, body) = call_json(
        &env,
        bearer_req("GET", "/api/status", None, Some(&long_lived)),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], "token_ttl_exceeded");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn audience_issuer_tenant_kid_signature_and_algorithm_rejected() {
    let env = boot_hosted(Some(policy_json(1, &["alpha"])), &[("k1", K1_PUB)]).await;
    let cases: Vec<(String, &str, StatusCode)> = vec![
        (
            mint("k1", K1_PRIV, |c| c.aud = "runtime-instance-2".into()),
            "token_bad_aud",
            StatusCode::UNAUTHORIZED,
        ),
        (
            mint("k1", K1_PRIV, |c| c.iss = "evil-issuer".into()),
            "token_bad_iss",
            StatusCode::UNAUTHORIZED,
        ),
        (
            mint("k1", K1_PRIV, |c| c.tenant_id = "tenant_002".into()),
            "tenant_mismatch",
            StatusCode::FORBIDDEN,
        ),
        (
            mint("unknown-kid", K1_PRIV, |_| {}),
            "token_bad_kid",
            StatusCode::UNAUTHORIZED,
        ),
        (
            mint("k1", K2_PRIV, |_| {}),
            "token_invalid_signature",
            StatusCode::UNAUTHORIZED,
        ),
    ];
    for (token, code, expected_status) in cases {
        let (status, body) =
            call_json(&env, bearer_req("GET", "/api/status", None, Some(&token))).await;
        assert_eq!(status, expected_status, "{code}: {body}");
        assert_eq!(body["error"], code, "body: {body}");
    }
    // Algorithm substitution: HS256 signed with the public PEM as HMAC secret.
    let claims = base_claims();
    let mut header = Header::new(Algorithm::HS256);
    header.kid = Some("k1".to_string());
    let hs_token = encode(
        &header,
        &claims,
        &EncodingKey::from_secret(K1_PUB.as_bytes()),
    )
    .expect("mint hs256");
    let (status, body) = call_json(
        &env,
        bearer_req("GET", "/api/status", None, Some(&hs_token)),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], "token_bad_algorithm", "body: {body}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn insufficient_scope_and_cookie_fallback_rejected() {
    let env = boot_hosted(Some(policy_json(1, &["alpha"])), &[("k1", K1_PUB)]).await;
    let read_only = mint("k1", K1_PRIV, |c| c.scope = "sessions:read".to_string());
    let (status, body) = call_json(
        &env,
        bearer_req(
            "POST",
            "/api/sessions/web%3Amono/chat",
            Some(&json!({"text": "hi"})),
            Some(&read_only),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(body["error"], "scope_insufficient");

    // Valid browser session cookie+CSRF but no bearer: hosted rejects.
    let req = axum::http::Request::builder()
        .method("GET")
        .uri("/api/souls")
        .header("host", "127.0.0.1:4173")
        .header("cookie", &env.cookie)
        .header("x-mono-csrf", &env.csrf)
        .body(Body::empty())
        .expect("request");
    let (status, body) = call_json(&env, req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    assert_eq!(body["error"], "unauthorized");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn key_rotation_window_accepts_old_and_new_kid() {
    let env = boot_hosted(
        Some(policy_json(1, &["alpha"])),
        &[("k1", K1_PUB), ("k2", K2_PUB)],
    )
    .await;
    for (kid, priv_pem) in [("k1", K1_PRIV), ("k2", K2_PRIV)] {
        let token = mint(kid, priv_pem, |_| {});
        let (status, body) =
            call_json(&env, bearer_req("GET", "/api/status", None, Some(&token))).await;
        assert_eq!(status, StatusCode::OK, "{kid}: {body}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn auth_state_native_and_browser_auth_endpoints_closed_in_hosted() {
    let env = boot_hosted(Some(policy_json(1, &["alpha"])), &[("k1", K1_PUB)]).await;
    let token = mint("k1", K1_PRIV, |_| {});
    let (status, body) = call_json(
        &env,
        bearer_req("GET", "/api/auth/state", None, Some(&token)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["authenticated"], true);
    assert_eq!(body["username"], "user:7");
    assert_eq!(body["managed"], true);

    let (status, body) = call_json(&env, bearer_req("GET", "/api/auth/state", None, None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["authenticated"], false);

    let login_body = json!({"username": "someone", "password": "whatever"});
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/api/auth/login")
        .header("host", "127.0.0.1:4173")
        .header("content-type", "application/json")
        .body(Body::from(login_body.to_string()))
        .expect("request");
    let (status, body) = call_json(&env, req).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(body["code"], "hosted_mode");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn policy_enforcement_hot_reload_and_high_water_mark() {
    let env = boot_hosted(Some(policy_json(1, &["alpha"])), &[("k1", K1_PUB)]).await;
    let dir: &Path = env.dir.path();

    let patch = |model: &str| json!({"model": {"provider": "ollama", "model": model}});
    let token = mint("k1", K1_PRIV, |_| {});

    let (status, body) = call_json(
        &env,
        bearer_req("PATCH", "/api/config", Some(&patch("beta")), Some(&token)),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "body: {body}");
    assert_eq!(body["code"], "policy_model_not_entitled");

    let (status, body) = call_json(
        &env,
        bearer_req("PATCH", "/api/config", Some(&patch("alpha")), Some(&token)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");

    // Hot reload to v2: beta becomes entitled, alpha no longer is.
    write_atomic(dir, "tenant_policy.json", &policy_json(2, &["beta"]));
    poll_status(&env, "policy_active_version", &json!(2)).await;

    let (status, body) = call_json(
        &env,
        bearer_req("PATCH", "/api/config", Some(&patch("beta")), Some(&token)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let (status, body) = call_json(
        &env,
        bearer_req("PATCH", "/api/config", Some(&patch("alpha")), Some(&token)),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "body: {body}");

    // Rollback attempt to v1: refused, state goes degraded, v2 stays active.
    write_atomic(dir, "tenant_policy.json", &policy_json(1, &["alpha"]));
    poll_status(&env, "policy_state", &json!("degraded")).await;
    let token2 = mint("k1", K1_PRIV, |_| {});
    let (status, _) = call_json(&env, bearer_req("GET", "/api/status", None, Some(&token2))).await;
    assert_eq!(status, StatusCode::OK);

    // Same version, different content: also refused.
    write_atomic(dir, "tenant_policy.json", &policy_json(2, &["gamma"]));
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let token3 = mint("k1", K1_PRIV, |_| {});
    let (status, body) =
        call_json(&env, bearer_req("GET", "/api/status", None, Some(&token3))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["policy_active_version"], 2);
    assert_eq!(body["policy_state"], "degraded");
    let hwm: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("tenant_policy.highwater.json")).expect("hwm file"),
    )
    .expect("hwm json");
    assert_eq!(hwm["policy_version"], 2);
}

async fn poll_status(env: &Env, field: &str, expected: &Value) {
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        let token = mint("k1", K1_PRIV, |_| {});
        let (status, body) =
            call_json(env, bearer_req("GET", "/api/status", None, Some(&token))).await;
        if status == StatusCode::OK && &body[field] == expected {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "status field {field} never became {expected}; last body: {body}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn missing_policy_denies_model_writes_by_default() {
    let env = boot_hosted(None, &[("k1", K1_PUB)]).await;
    let token = mint("k1", K1_PRIV, |_| {});
    let (status, body) =
        call_json(&env, bearer_req("GET", "/api/status", None, Some(&token))).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["policy_state"], "missing");

    let patch = json!({"model": {"provider": "ollama", "model": "alpha"}});
    let (status, body) = call_json(
        &env,
        bearer_req("PATCH", "/api/config", Some(&patch), Some(&token)),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "body: {body}");
    assert_eq!(body["code"], "policy_missing");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn providers_list_filtered_to_entitlement() {
    let env = boot_hosted(Some(policy_json(1, &["alpha"])), &[("k1", K1_PUB)]).await;
    let token = mint("k1", K1_PRIV, |c| c.scope = "providers:read".to_string());
    let (status, body) = call_json(
        &env,
        bearer_req("GET", "/api/providers", None, Some(&token)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let ids: Vec<String> = body["providers"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .flat_map(|row| {
            row["models"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .filter_map(|m| m["id"].as_str().map(ToOwned::to_owned))
                .collect::<Vec<_>>()
        })
        .collect();
    assert!(
        ids.iter().all(|id| id == "alpha"),
        "non-entitled models leaked: {ids:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn error_responses_never_echo_token_material() {
    let env = boot_hosted(Some(policy_json(1, &["alpha"])), &[("k1", K1_PUB)]).await;
    let now = now_secs();
    let expired = mint("k1", K1_PRIV, |c| {
        c.iat = now - 70;
        c.exp = now - 10;
    });
    let sig = expired.rsplit('.').next().unwrap_or("").to_string();
    let (status, body) =
        call_json(&env, bearer_req("GET", "/api/status", None, Some(&expired))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let rendered = body.to_string();
    assert!(
        !rendered.contains(&expired),
        "token echoed in error: {rendered}"
    );
    assert!(
        !rendered.contains(&sig),
        "signature echoed in error: {rendered}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn standalone_mode_unaffected_and_no_boot_csrf_leak() {
    let base = serve_fake(CHAT_REPLY);
    let env = common::boot_from_toml(ollama_config(&base, ""), "web-hosted-sa-", None).await;
    let (_rt, _state, _app) = (&env.rt, &env.state, &env.app);
    let dir_ref: &TempDir = &env.dir;
    let _ = dir_ref;
    // Authenticated standalone status: own session csrf, standalone mode.
    let req = axum::http::Request::builder()
        .method("GET")
        .uri("/api/status")
        .header("host", "127.0.0.1:4173")
        .header("cookie", &env.cookie)
        .body(Body::empty())
        .expect("request");
    let (status, body) = call_json(&env, req).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["auth_mode"], "standalone");
    assert_eq!(body["csrf_token"], env.csrf);
    // Unauthenticated caller never reaches status handler (401 at middleware)
    // and therefore never receives any csrf_token.
    let req = axum::http::Request::builder()
        .method("GET")
        .uri("/api/status")
        .header("host", "127.0.0.1:4173")
        .body(Body::empty())
        .expect("request");
    let (status, body) = call_json(&env, req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    assert_ne!(body["csrf_token"], env.csrf);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn feedback_ab_recorded_and_telemetry_emitted() {
    let env = boot_hosted(Some(policy_json(1, &["alpha"])), &[("k1", K1_PUB)]).await;
    let token = mint("k1", K1_PRIV, |c| c.scope = "sessions:write".to_string());

    // Invalid choice rejected.
    let bad = json!({"choice": "maybe", "turn_id": "t1"});
    let (status, body) = call_json(
        &env,
        bearer_req("POST", "/api/turns/feedback", Some(&bad), Some(&token)),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert_eq!(body["error"], "invalid_choice");

    // Valid A preference persisted with subject from token.
    let good = json!({"choice": "a", "turn_id": "t1", "message_id": "m1", "model": "alpha", "comment": "jelas"});
    let (status, body) = call_json(
        &env,
        bearer_req("POST", "/api/turns/feedback", Some(&good), Some(&token)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["choice"], "a");

    // Synonym normalization: "down" -> "b".
    let down = json!({"preference": "down", "turn_id": "t1"});
    let (status, body) = call_json(
        &env,
        bearer_req("POST", "/api/turns/feedback", Some(&down), Some(&token)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["choice"], "b");

    // Feedback without a token is rejected by hosted middleware.
    let (status, _) = call_json(
        &env,
        bearer_req("POST", "/api/turns/feedback", Some(&good), None),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let feedback_file = std::fs::read_to_string(env.dir.path().join("web_feedback.jsonl"))
        .expect("feedback file exists");
    let lines: Vec<Value> = feedback_file
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("feedback line json"))
        .collect();
    assert_eq!(lines.len(), 2, "feedback lines: {feedback_file}");
    assert_eq!(lines[0]["choice"], "a");
    assert_eq!(lines[0]["subject"], "user:7");
    assert_eq!(lines[0]["turn_id"], "t1");
    assert_eq!(lines[1]["choice"], "b");

    // Telemetry captured the whole story without token material.
    let telemetry = std::fs::read_to_string(env.dir.path().join("web_telemetry.jsonl"))
        .expect("telemetry file exists");
    assert!(
        telemetry.contains("\"event\":\"feedback_recorded\""),
        "telemetry: {telemetry}"
    );
    assert!(
        telemetry.contains("\"event\":\"auth_rejected\""),
        "telemetry: {telemetry}"
    );
    assert!(
        telemetry.contains("\"event\":\"policy_accepted\""),
        "telemetry: {telemetry}"
    );
    assert!(
        !telemetry.contains("eyJ"),
        "token material leaked to telemetry: {telemetry}"
    );
}
