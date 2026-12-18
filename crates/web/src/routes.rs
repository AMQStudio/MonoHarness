//! REST + SSE API handlers backing `/api/*`, plus the auth middleware.
//! Every handler talks to `Arc<GatewayOwner>` directly; no secret material
//! from `secrets.toml` is ever echoed (provider endpoints are write-only).

use std::collections::{BTreeMap, VecDeque};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Router, extract::Request};
use futures_util::StreamExt;
use monoharness_gateway::interactions::{InteractionKind, InteractionSession, InteractionState};
use monoharness_gateway::{
    AdminError, AssistantScope, ERR_CAPABILITY_UNAVAILABLE, GatewayOwner,
    MAX_UPLOAD_ATTACHMENT_BYTES, PreviewEvent, SoulMemoryStats, sha256_hex,
    upload_modality_slot_for_mime,
};
use monoharness_protocol::{
    BlobPutParams, MAX_INLINE_ATTACHMENT_BYTES, ModalitySlot, OpaquePayload, Receipt,
    ReceiptOutcome, Waist2Headers,
};
use serde_json::{Value, json};

use crate::AppState;
use crate::artifacts::derive_session_title;
use crate::auth::{
    AuthError, CSRF_HEADER, ct_eq, is_allowed_origin, is_loopback_host, session_cookie,
};
use crate::sse::{
    decode_payload_value, detail_field, event_audience, event_caused_by, event_id_value,
    event_kind, event_place, messages_from_events, sse_event, value_text,
};
use crate::turn_fold::{
    Activity, ActivityKind, CostSource, InlineInfo, JobState, NoticeLevel, Part, PartBody,
    PartStatus, QuestionState, SpeechRole, ToolState, TurnEnvelope, TurnErrorInfo, TurnEv,
    TurnStatus, TurnView,
};
use crate::turn_registry::{ActiveTurnRegistry, ModelCallSample, TurnEvent, TurnTrace};
use crate::working_context::{QuestionOption, TurnQuestionItem, WorkingTask, WorkingTaskStatus};

const DEFAULT_SOUL_ID: &str = "soul";

/// Gateway concierge place (`builtin-concierge` owns `system:gateway`): the
/// soul-less system assistant users configure MonoHarness through by chat.
pub(crate) const CONCIERGE_PLACE: &str = "system:gateway";

/// How long the chat SSE stream waits for this turn's recorded reply after
/// admission. Real provider calls routinely take 3–10s+ (plus embeddings,
/// tools, and approvals), so the previous 2s window (20×100ms) dropped most
/// live replies and leaked them into the next turn. 120s matches the
/// gateway's default model timeout; the axum keep-alive comment stream
/// (15s) holds the connection open meanwhile.
const CHAT_FLUSH_TIMEOUT: Duration = Duration::from_secs(120);
/// Poll cadence while waiting for the turn's reply to be recorded.
const CHAT_FLUSH_POLL: Duration = Duration::from_millis(100);
/// Watchdog for a turn submission that never returns an admission result.
const CHAT_TURN_WATCHDOG: Duration = Duration::from_secs(180);

// ---------------------------------------------------------------- helpers

pub fn err_json(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

pub fn err_code_json(status: StatusCode, code: &str, msg: &str) -> Response {
    (status, Json(json!({ "code": code, "error": msg }))).into_response()
}

pub fn admin_err(e: &AdminError) -> Response {
    let status = match e.code {
        -32602 => StatusCode::BAD_REQUEST,
        -32601 => StatusCode::NOT_FOUND,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, Json(json!({ "error": e.message, "code": e.code }))).into_response()
}

pub fn ok_json(v: Value) -> Response {
    (StatusCode::OK, Json(v)).into_response()
}

fn now_ms(owner: &GatewayOwner) -> u64 {
    owner.handle().clock().now().as_millis()
}

fn default_soul_id(owner: &GatewayOwner) -> String {
    owner
        .souls_list()
        .ok()
        .and_then(|v| {
            v.get("default_soul_id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| DEFAULT_SOUL_ID.to_owned())
}

fn provider_has_credentials(provider: &Value) -> bool {
    provider.get("key_set").and_then(Value::as_bool) == Some(true)
        || provider.get("logged_in").and_then(Value::as_bool) == Some(true)
}

fn provider_is_ready(provider: &Value) -> bool {
    provider.get("keyless").and_then(Value::as_bool) == Some(true)
        || provider_has_credentials(provider)
}

/// Pure setup-readiness check from a `providers.list` payload (single source of
/// truth for `/api/status`, `/api/setup/status`, chat gating, and `/api/doctor`).
#[must_use]
pub fn needs_setup_from_providers_list(list: &Value) -> bool {
    let current = list
        .get("current")
        .and_then(|c| c.get("provider"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let Some(providers) = list.get("providers").and_then(Value::as_array) else {
        return true;
    };
    match current {
        None => !providers.iter().any(provider_has_credentials),
        Some(cur) => !providers
            .iter()
            .find(|p| p.get("id").and_then(Value::as_str) == Some(cur))
            .is_some_and(provider_is_ready),
    }
}

/// Setup is needed when the current provider is not keyless and holds no key.
pub fn needs_setup(owner: &GatewayOwner) -> bool {
    owner
        .providers_list()
        .ok()
        .is_none_or(|list| needs_setup_from_providers_list(&list))
}

async fn all_events_for_soul(
    owner: &GatewayOwner,
    soul_id: &str,
) -> Result<Vec<Value>, AdminError> {
    let v = if soul_id.is_empty() || soul_id == DEFAULT_SOUL_ID {
        owner.events_since(0).await?
    } else {
        owner.events_since_soul(0, Some(soul_id)).await?
    };
    Ok(v.get("events")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default())
}

async fn all_events(owner: &GatewayOwner) -> Result<Vec<Value>, AdminError> {
    all_events_for_soul(owner, DEFAULT_SOUL_ID).await
}

fn event_timestamp_ms(ev: &Value) -> u64 {
    ev.get("timestamp_ms")
        .or_else(|| ev.get("ts_ms"))
        .or_else(|| ev.get("at_ms"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

fn is_internal_place(place: &str) -> bool {
    place == CONCIERGE_PLACE
        || place.starts_with("saas:")
        || place.starts_with("gateway:")
        || place.starts_with("system:")
        || place.starts_with("core:")
        || place.starts_with("plugin:")
        || place.starts_with("body:")
        || place.starts_with("builtin-")
}

fn soul_from_place(place: &str) -> String {
    if let Some(rest) = place.strip_prefix("web:") {
        let soul = rest.split(':').next().unwrap_or("");
        if !soul.is_empty() {
            return soul.to_owned();
        }
    }
    DEFAULT_SOUL_ID.to_owned()
}

fn resolve_soul_for_place(owner: &GatewayOwner, place: &str) -> Option<String> {
    if place == CONCIERGE_PLACE {
        return Some(default_soul_id(owner));
    }
    let candidate = soul_from_place(place);
    if owner.soul_routable_known(&candidate) {
        return Some(candidate);
    }
    if candidate == "mono" && (place == "web:mono" || place.starts_with("web:mono:")) {
        return Some(default_soul_id(owner));
    }
    None
}

// ---------------------------------------------------------------- auth middleware

/// `/api/*` gate: session cookie + loopback Host on every request; CSRF
/// header + loopback Origin (when present) on mutations.
pub async fn require_api_auth(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let host_ok = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(is_loopback_host);
    if !host_ok {
        return err_json(StatusCode::FORBIDDEN, "bad_host");
    }
    // Hosted mode: the Ed25519 service token is the ONLY credential.
    // Browser cookies are rejected outright (no fallback, no downgrade).
    // Validation happens here, at request start only — a token expiring
    // mid-stream never aborts an already-running turn or SSE.
    if let Some(hosted) = &state.hosted {
        let Some(token) = crate::hosted::bearer_token(req.headers()) else {
            crate::hosted::record_telemetry(
                &state.data_dir,
                "auth_rejected",
                json!({"code": "unauthorized", "path": req.uri().path()}),
            );
            return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
        };
        let identity = match hosted.verify(token) {
            Ok(id) => id,
            Err((status, code)) => {
                crate::hosted::record_telemetry(
                    &state.data_dir,
                    "auth_rejected",
                    json!({"code": code, "path": req.uri().path()}),
                );
                return err_json(status, code);
            }
        };
        let path = req.uri().path().to_owned();
        if let Some(scope) = crate::hosted::required_scope(req.method(), &path)
            && !identity.has_scope(scope)
        {
            crate::hosted::record_telemetry(
                &state.data_dir,
                "scope_rejected",
                json!({"scope": scope, "path": path}),
            );
            return err_json(StatusCode::FORBIDDEN, "scope_insufficient");
        }
        let mut req = req;
        req.extensions_mut().insert(identity);
        return next.run(req).await;
    }
    let cookie = req
        .headers()
        .get(header::COOKIE)
        .and_then(|v| session_cookie(v.to_str().ok()))
        .map(ToOwned::to_owned);
    let session_csrf = cookie
        .as_deref()
        .and_then(|v| state.auth.csrf_for_session(v));
    let Some(session_csrf) = session_csrf else {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    let mutating = matches!(
        req.method(),
        &Method::POST | &Method::PATCH | &Method::PUT | &Method::DELETE
    );
    if mutating {
        let csrf_ok = req
            .headers()
            .get(CSRF_HEADER)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| ct_eq(v, &session_csrf));
        if !csrf_ok {
            return err_json(StatusCode::FORBIDDEN, "invalid_csrf");
        }
        if let Some(origin) = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            && !is_allowed_origin(origin, state.auth.port())
        {
            return err_json(StatusCode::FORBIDDEN, "bad_origin");
        }
    }
    next.run(req).await
}

// ------------------------------------------------------- local owner auth
//
// Public auth endpoints are exempt from the `mono_session` cookie and CSRF
// requirements (a first visit has neither), but NOT from loopback pinning:
// `Host` must name loopback and, on POSTs, any `Origin` present must be the
// bound loopback origin. Browsers always send `Origin` on POST, so this
// refuses cross-site form posts while keeping non-browser local clients
// (same trust domain as the boot token) working.

fn caller_session(headers: &HeaderMap, state: &AppState) -> Option<(String, String)> {
    let id = headers
        .get(header::COOKIE)
        .and_then(|v| session_cookie(v.to_str().ok()))?;
    let csrf = state.auth.csrf_for_session(id)?;
    Some((id.to_owned(), csrf))
}

fn auth_session_response(username: &str, session_id: &str, csrf_token: &str) -> Response {
    let mut resp = ok_json(json!({
        "authenticated": true,
        "username": username,
        "csrf_token": csrf_token,
    }));
    if let Ok(v) = HeaderValue::from_str(&crate::auth::AuthState::cookie_value_for(session_id)) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    resp
}

fn auth_error_response(err: AuthError) -> Response {
    match err {
        AuthError::AlreadyRegistered => err_json(StatusCode::CONFLICT, "already_registered"),
        AuthError::InvalidUsername => err_json(StatusCode::BAD_REQUEST, "invalid_username"),
        AuthError::InvalidPassword => err_json(StatusCode::BAD_REQUEST, "invalid_password"),
        AuthError::RateLimited => err_json(StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
        AuthError::BadCredentials => err_json(StatusCode::UNAUTHORIZED, "invalid_credentials"),
        AuthError::Io(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

/// `GET /api/auth/state`: registration + authentication probe for the SPA
/// gate. `csrf_token`/`username` are only present when authenticated.
pub async fn auth_state_handler(State(s): State<AppState>, headers: HeaderMap) -> Response {
    // Hosted mode: identity comes from the service token, never a cookie.
    // This is the native answer to the response consumers used to synthesize.
    if let Some(hosted) = &s.hosted {
        let identity =
            crate::hosted::bearer_token(&headers).and_then(|token| hosted.verify(token).ok());
        return ok_json(json!({
            "registered": true,
            "authenticated": identity.is_some(),
            "username": identity.as_ref().map(|id| id.subject.clone()),
            "managed": true,
            "owner_registered": true,
        }));
    }
    let session = caller_session(&headers, &s);
    let authenticated = session.is_some();
    ok_json(json!({
        "registered": s.owner_auth.is_registered(),
        "authenticated": authenticated,
        "username": if authenticated { s.owner_auth.username() } else { None },
        "csrf_token": session.map(|(_, csrf)| csrf),
    }))
}

fn extract_credentials(body: &Value) -> Result<(String, String), (StatusCode, &'static str)> {
    let Some(username) = body
        .get("username")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
    else {
        return Err((StatusCode::BAD_REQUEST, "missing_username"));
    };
    let Some(password) = body
        .get("password")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
    else {
        return Err((StatusCode::BAD_REQUEST, "missing_password"));
    };
    Ok((username, password))
}

fn hosted_mode_reject(s: &AppState) -> Option<Response> {
    s.hosted.as_ref().map(|_| {
        err_code_json(
            StatusCode::FORBIDDEN,
            "hosted_mode",
            "authentication is owned by the control plane in hosted mode",
        )
    })
}

/// `POST /api/auth/register`: first-visit owner registration (409 once taken).
pub async fn auth_register_handler(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    if let Some(resp) = hosted_mode_reject(&s) {
        return resp;
    }
    let (username, password) = match extract_credentials(&body) {
        Ok(pair) => pair,
        Err((status, msg)) => return err_json(status, msg),
    };
    let owner_auth = Arc::clone(&s.owner_auth);
    let auth = Arc::clone(&s.auth);
    let outcome = tokio::task::spawn_blocking(move || {
        let creds = owner_auth.register(&username, &password)?;
        let (session_id, csrf_token) = auth.try_issue_session()?;
        Ok::<_, AuthError>((creds.username, session_id, csrf_token))
    })
    .await;
    match outcome {
        Ok(Ok((username, session_id, csrf_token))) => {
            auth_session_response(&username, &session_id, &csrf_token)
        }
        Ok(Err(err)) => auth_error_response(err),
        Err(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// `POST /api/auth/login`: constant-time credential check, rate limited.
pub async fn auth_login_handler(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    if let Some(resp) = hosted_mode_reject(&s) {
        return resp;
    }
    let (username, password) = match extract_credentials(&body) {
        Ok(pair) => pair,
        Err((status, msg)) => return err_json(status, msg),
    };
    if s.owner_auth.rate_limited() {
        return err_json(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
    }
    let owner_auth = Arc::clone(&s.owner_auth);
    let auth = Arc::clone(&s.auth);
    let trimmed = username.trim().to_owned();
    let outcome = tokio::task::spawn_blocking(move || {
        owner_auth.verify(&username, &password)?;
        let (session_id, csrf_token) = auth.try_issue_session()?;
        Ok::<_, AuthError>((trimmed, session_id, csrf_token))
    })
    .await;
    match outcome {
        Ok(Ok((username, session_id, csrf_token))) => {
            auth_session_response(&username, &session_id, &csrf_token)
        }
        Ok(Err(err)) => auth_error_response(err),
        Err(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// `POST /api/auth/logout`: revokes the caller's session and clears the cookie.
pub async fn auth_logout_handler(State(s): State<AppState>, headers: HeaderMap) -> Response {
    if s.hosted.is_some() {
        // No upstream session exists in hosted mode; logout is edge-owned.
        return ok_json(json!({ "ok": true }));
    }
    if let Some((session_id, _)) = caller_session(&headers, &s) {
        let auth = Arc::clone(&s.auth);
        match tokio::task::spawn_blocking(move || auth.try_revoke_session(&session_id)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return auth_error_response(e),
            Err(e) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        }
    }
    let mut resp = ok_json(json!({ "ok": true }));
    if let Ok(v) = HeaderValue::from_str(&crate::auth::AuthState::clear_cookie_value()) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    resp
}

/// Loopback pinning for the public auth surface: loopback `Host` always;
/// loopback `Origin` when one is present (browsers send it on every POST).
pub async fn require_loopback_host(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let host_ok = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(is_loopback_host);
    if !host_ok {
        return err_json(StatusCode::FORBIDDEN, "bad_host");
    }
    if matches!(req.method(), &Method::POST)
        && let Some(origin) = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
        && !is_allowed_origin(origin, state.auth.port())
    {
        return err_json(StatusCode::FORBIDDEN, "bad_origin");
    }
    next.run(req).await
}

/// Builds the public `/api/auth/*` router (no session cookie required).
pub fn public_auth_router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/state", get(auth_state_handler))
        .route("/register", post(auth_register_handler))
        .route("/login", post(auth_login_handler))
        .route("/logout", post(auth_logout_handler))
        .layer(middleware::from_fn_with_state(state, require_loopback_host))
}

// ---------------------------------------------------------------- status / setup

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReadinessStatus {
    owner_registered: bool,
    provider_configured: bool,
    needs_setup: bool,
}

fn readiness_status(state: &AppState) -> ReadinessStatus {
    let owner_registered = state.owner_auth.is_registered();
    let needs_setup = needs_setup(&state.owner);
    ReadinessStatus {
        owner_registered,
        provider_configured: !needs_setup,
        needs_setup,
    }
}

pub async fn status_handler(State(s): State<AppState>, headers: HeaderMap) -> Response {
    let pending = all_pending_approvals(&s).await.map_or(0, |v| v.len());
    // Never synthesize a usable CSRF token for unauthenticated callers:
    // the token is only present with a valid session (standalone) and
    // never in hosted mode, where no ambient browser credential exists.
    let csrf_token = if s.hosted.is_some() {
        String::new()
    } else {
        headers
            .get(header::COOKIE)
            .and_then(|v| session_cookie(v.to_str().ok()))
            .and_then(|id| s.auth.csrf_for_session(id))
            .unwrap_or_default()
    };
    let readiness = readiness_status(&s);
    let mut payload = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "api_version": 1,
        "kit_version_min": "0.1.0",
        "auth_mode": if s.hosted.is_some() { "hosted" } else { "standalone" },
        "capabilities": { "artifact_ownership": true },
        "csrf_token": csrf_token,
        "registered": readiness.owner_registered,
        "owner_registered": readiness.owner_registered,
        "provider_configured": readiness.provider_configured,
        "default_soul_id": default_soul_id(&s.owner),
        "needs_setup": readiness.needs_setup,
        "gateway_online": true,
        "pending_approvals": pending,
    });
    if let Some(hosted) = &s.hosted {
        let snap = s.tenant_policy.snapshot();
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("tenant_id".to_string(), json!(hosted.tenant_id()));
            obj.insert(
                "policy_state".to_string(),
                json!(match snap.kind {
                    crate::hosted::PolicyStateKind::Missing => "missing",
                    crate::hosted::PolicyStateKind::Ok => "ok",
                    crate::hosted::PolicyStateKind::Degraded => "degraded",
                }),
            );
            obj.insert(
                "policy_active_version".to_string(),
                json!(snap.active.as_ref().map(|p| p.policy_version)),
            );
            obj.insert("policy_digest".to_string(), json!(snap.digest));
        }
    }
    ok_json(payload)
}

/// Hosted tenant-policy enforcement at write points: every explicit
/// model reference in the request must be entitled. Standalone mode
/// is a no-op. Missing policy denies (deny-by-default).
fn reject_if_model_not_entitled(s: &AppState, body: &Value) -> Option<Response> {
    s.hosted.as_ref()?;
    let mut refs = Vec::new();
    crate::hosted::collect_model_refs(body, &mut refs);
    refs.sort();
    refs.dedup();
    if refs.is_empty() {
        return None;
    }
    let snap = s.tenant_policy.snapshot();
    if snap.active.is_none() {
        return Some(err_code_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "policy_missing",
            "tenant policy is not loaded; model use is denied by default",
        ));
    }
    for (provider, model) in &refs {
        if !snap.allows_model(provider.as_deref(), model) {
            return Some(err_code_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                "policy_model_not_entitled",
                &format!("model '{model}' is not entitled for this tenant"),
            ));
        }
    }
    None
}

pub async fn setup_status_handler(State(s): State<AppState>) -> Response {
    let readiness = readiness_status(&s);
    ok_json(json!({
        "owner_registered": readiness.owner_registered,
        "provider_configured": readiness.provider_configured,
        "needs_setup": readiness.needs_setup,
    }))
}

pub async fn setup_complete_handler(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let provider = body
        .get("provider_id")
        .or_else(|| body.get("provider"))
        .and_then(Value::as_str);
    let api_key = body
        .get("api_key")
        .or_else(|| body.get("key"))
        .and_then(Value::as_str);
    if let (Some(p), Some(k)) = (provider, api_key)
        && !k.trim().is_empty()
        && let Err(e) = s.owner.secrets_set(p, k).await
    {
        return admin_err(&e);
    }
    // Wave 5 N7: onboarding may detect the key from the environment
    // (OPENROUTER_API_KEY) for display/test while the user never typed it.
    // Persist that env key into the secret store now so the chat runtime —
    // which reads secrets.toml — can use it without a manual re-save.
    if let Some(p) = provider
        && api_key.is_none_or(|k| k.trim().is_empty())
        && let Some(env_key) = s.owner.env_api_key_for(p)
    {
        let _ = s.owner.secrets_set(p, &env_key).await;
    }
    let mut patch = serde_json::Map::new();
    let mut soul_patch = serde_json::Map::new();
    if let Some(locale) = body.get("locale").and_then(Value::as_str)
        && matches!(locale, "en" | "id")
    {
        soul_patch.insert("language".to_owned(), json!(locale));
    }
    if let Some(name) = body.get("display_name").and_then(Value::as_str) {
        soul_patch.insert("name".to_owned(), json!(name));
    }
    if let Some(p) = provider
        && !p.trim().is_empty()
    {
        patch.insert("model".to_owned(), json!({ "provider": p.trim() }));
    }
    if !soul_patch.is_empty() {
        patch.insert("soul".to_owned(), Value::Object(soul_patch));
    }
    if !patch.is_empty()
        && let Err(e) = s.owner.config_apply(&Value::Object(patch)).await
    {
        return admin_err(&e);
    }
    let _ = s.owner.config_reload().await;
    let readiness = readiness_status(&s);
    ok_json(json!({
        "ok": true,
        "owner_registered": readiness.owner_registered,
        "provider_configured": readiness.provider_configured,
        "needs_setup": readiness.needs_setup,
    }))
}

// ---------------------------------------------------------------- souls

fn inject_memory_stats(obj: &mut serde_json::Map<String, Value>, stats: &SoulMemoryStats) {
    obj.insert("memory_events".to_owned(), json!(stats.memory_events));
    obj.insert("events_count".to_owned(), json!(stats.memory_events));
    obj.insert("memory_facts".to_owned(), json!(stats.memory_facts));
    obj.insert("facts_count".to_owned(), json!(stats.memory_facts));
    obj.insert(
        "memory_embeddings".to_owned(),
        json!(stats.memory_embeddings),
    );
    obj.insert(
        "embeddings_count".to_owned(),
        json!(stats.memory_embeddings),
    );
}

pub async fn souls_list_handler(State(s): State<AppState>) -> Response {
    let mut v = match s.owner.souls_list() {
        Ok(v) => v,
        Err(e) => return admin_err(&e),
    };
    let stats_map = s.owner.all_souls_memory_stats().await.unwrap_or_default();
    if let Some(arr) = v.get_mut("souls").and_then(Value::as_array_mut) {
        for item in arr {
            if let Some(obj) = item.as_object_mut() {
                let id = obj
                    .get("soul_id")
                    .or_else(|| obj.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or(DEFAULT_SOUL_ID)
                    .to_owned();
                let stats = stats_map.get(&id).cloned().unwrap_or_default();
                inject_memory_stats(obj, &stats);
            }
        }
    }
    ok_json(v)
}

fn with_idempotency(mut params: Value) -> Value {
    if let Some(obj) = params.as_object_mut()
        && !obj.contains_key("idempotency_key")
    {
        obj.insert(
            "idempotency_key".to_owned(),
            json!(format!("web-{}", &crate::auth::random_hex_32()[..16])),
        );
    }
    params
}

/// Lifts the WebUI's flat soul profile fields onto the gateway's canonical
/// soul params: `name` → `display_name`, and `instructions`/`timezone`/
/// `model`/`effort` into the allowlisted `config_patch` sections. Without
/// this the gateway silently dropped `name` and `instructions` on create
/// (new souls appeared as `bot-N`) and rejected edits. `bio`/`avatar_url`
/// stay top-level — the gateway's `with_profile_patch` lifts those itself.
fn normalize_soul_params(params: &mut serde_json::Map<String, Value>) {
    if !params.contains_key("display_name")
        && let Some(name) = params.get("name").and_then(Value::as_str)
        && !name.trim().is_empty()
    {
        params.insert("display_name".to_owned(), json!(name));
    }
    let take_str = |params: &mut serde_json::Map<String, Value>, key: &str| {
        params
            .get(key)
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
    };
    let instructions = take_str(params, "instructions");
    let timezone = take_str(params, "timezone").filter(|v| !v.trim().is_empty());
    let provider = take_str(params, "provider").filter(|v| !v.trim().is_empty());
    let model = take_str(params, "model").filter(|v| !v.trim().is_empty());
    let effort = take_str(params, "effort").filter(|v| !v.trim().is_empty());
    if instructions.is_none()
        && timezone.is_none()
        && provider.is_none()
        && model.is_none()
        && effort.is_none()
    {
        return;
    }
    let mut patch = match params.get("config_patch") {
        Some(Value::Object(m)) => m.clone(),
        _ => serde_json::Map::new(),
    };
    if instructions.is_some() || timezone.is_some() {
        let mut soul = match patch.get("soul") {
            Some(Value::Object(m)) => m.clone(),
            _ => serde_json::Map::new(),
        };
        if let Some(v) = instructions {
            soul.insert("instructions".to_owned(), json!(v));
        }
        if let Some(v) = timezone {
            soul.insert("timezone".to_owned(), json!(v));
        }
        patch.insert("soul".to_owned(), Value::Object(soul));
    }
    if provider.is_some() || model.is_some() || effort.is_some() {
        let mut model_section = match patch.get("model") {
            Some(Value::Object(m)) => m.clone(),
            _ => serde_json::Map::new(),
        };
        if let Some(v) = provider {
            model_section.insert("provider".to_owned(), json!(v));
        }
        if let Some(v) = model {
            model_section.insert("model".to_owned(), json!(v));
        }
        // Only reasoning-effort values the soul allowlist accepts.
        if let Some(v) = effort
            && matches!(
                v.as_str(),
                "auto" | "none" | "minimal" | "low" | "medium" | "high" | "max" | "xhigh"
            )
        {
            model_section.insert("reasoning_effort".to_owned(), json!(v));
        }
        patch.insert("model".to_owned(), Value::Object(model_section));
    }
    params.insert("config_patch".to_owned(), Value::Object(patch));
}

/// Current registry epoch for `id` (optimistic-concurrency token for
/// `souls.update`), when the soul is known.
fn soul_epoch(owner: &GatewayOwner, id: &str) -> Option<u64> {
    owner
        .souls_get(&json!({ "soul_id": id }))
        .ok()
        .and_then(|v| v.get("epoch").and_then(Value::as_u64))
}

pub async fn souls_create_handler(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    if let Some(resp) = reject_if_model_not_entitled(&s, &body) {
        return resp;
    }
    let mut params = body.as_object().cloned().unwrap_or_default();
    normalize_soul_params(&mut params);
    match s
        .owner
        .souls_create(&with_idempotency(Value::Object(params)))
    {
        Ok(v) => {
            let activated = v
                .get("soul_id")
                .and_then(Value::as_str)
                .and_then(|id| s.owner.souls_activate(id).ok())
                .unwrap_or(v);
            (StatusCode::CREATED, Json(activated)).into_response()
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn souls_update_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if let Some(resp) = reject_if_model_not_entitled(&s, &body) {
        return resp;
    }
    let mut params = body.as_object().cloned().unwrap_or_default();
    params.insert("soul_id".to_owned(), json!(id.clone()));
    normalize_soul_params(&mut params);
    // The gateway requires `expected_epoch`; mirror the soul-config path and
    // inject the current epoch when the client did not send one. On an epoch
    // mismatch (stale client state) refresh the epoch and retry exactly once
    // so a normal edit succeeds instead of surfacing a raw conflict error.
    for attempt in 0..2 {
        if params
            .get("expected_epoch")
            .and_then(Value::as_u64)
            .is_none()
            && let Some(epoch) = soul_epoch(&s.owner, &id)
        {
            params.insert("expected_epoch".to_owned(), json!(epoch));
        }
        let candidate = with_idempotency(Value::Object(params.clone()));
        match s.owner.souls_update(&candidate) {
            Ok(v) => return ok_json(v),
            Err(e) => {
                let stale = e.message.contains("epoch mismatch");
                if !(attempt == 0 && stale) {
                    return admin_err(&e);
                }
                params.remove("expected_epoch");
            }
        }
    }
    err_json(StatusCode::INTERNAL_SERVER_ERROR, "soul_update_failed")
}

pub async fn souls_delete_handler(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    if id == default_soul_id(&s.owner) {
        return err_json(StatusCode::BAD_REQUEST, "cannot_delete_default_soul");
    }
    match s
        .owner
        .souls_delete(&with_idempotency(json!({ "soul_id": id })))
    {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

// ---------------------------------------------------------------- sessions / messages

fn compute_session_bell_fields(
    events: &[Value],
    schedules: &[Value],
    place: &str,
    soul_id: &str,
    read_event_id: u64,
) -> (usize, bool, usize) {
    let default_place = format!("web:{soul_id}");
    let active_schedule_count = schedules
        .iter()
        .filter(|s| s.get("status").and_then(Value::as_str) == Some("active"))
        .filter(|s| {
            let sp = s
                .get("place")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            sp == place || (sp.is_empty() && place == default_place)
        })
        .count();

    let mut in_scheduled_turn = false;
    let mut has_promise_alert = false;
    let mut unread_count = 0usize;
    for ev in events {
        if event_place(ev) != place {
            continue;
        }
        let kind = event_kind(ev).to_ascii_lowercase();
        if kind == "percept" {
            let txt = ev.get("payload").map_or_else(String::new, value_text);
            in_scheduled_turn = txt.trim_start().starts_with("[Scheduled:");
        } else if kind == "action"
            && detail_field(ev, "capability_id").and_then(Value::as_str) == Some("chat.speak")
        {
            let eid = event_id_value(ev);
            if eid > read_event_id {
                if in_scheduled_turn {
                    has_promise_alert = true;
                } else {
                    unread_count += 1;
                }
            }
        }
    }
    (active_schedule_count, has_promise_alert, unread_count)
}

fn session_obj(
    meta: &crate::artifacts::SessionsMeta,
    place: &str,
    soul_id: &str,
    last_activity_ms: u64,
    active_schedule_count: usize,
    has_promise_alert: bool,
    unread_count: usize,
) -> Value {
    let title = if place == CONCIERGE_PLACE {
        meta.title_for(place).unwrap_or("Concierge")
    } else {
        meta.title_for(place).unwrap_or(place)
    };
    let effective_activity = last_activity_ms.max(meta.activity_for(place));
    let mut obj = json!({
        "place": place,
        "soul_id": soul_id,
        "title": title,
        "last_activity_ms": effective_activity,
        "active_schedule_count": active_schedule_count,
        "has_promise_alert": has_promise_alert,
        "unread_count": unread_count,
        "untrusted": meta.is_untrusted(place),
        "manual_title": meta.is_manual_title(place),
    });
    if let Some(src) = meta.source_for(place) {
        obj["source"] = json!(src);
    }
    if let Some(parent) = meta
        .extra
        .get(place)
        .and_then(|e| e.get("forked_from"))
        .and_then(Value::as_str)
    {
        obj["forked_from"] = json!(parent);
    }
    if effective_activity > 0 {
        obj["updated_at"] = json!(effective_activity.to_string());
    }
    obj
}

pub async fn sessions_list_handler(
    State(s): State<AppState>,
    Path(soul_id): Path<String>,
) -> Response {
    if !s.owner.soul_routable_known(&soul_id) {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    }
    let events = all_events_for_soul(&s.owner, &soul_id)
        .await
        .unwrap_or_default();
    let meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
    let mut places: Vec<String> = Vec::new();
    let mut latest_by_place: BTreeMap<String, u64> = BTreeMap::new();
    let push = |places: &mut Vec<String>, p: &str| {
        if !p.is_empty() && !meta.is_hidden(p) && !places.iter().any(|x| x == p) {
            places.push(p.to_owned());
        }
    };
    for ev in &events {
        let place = event_place(ev);
        let ts = event_timestamp_ms(ev);
        let owns_place = place == format!("web:{soul_id}")
            || place.starts_with(&format!("web:{soul_id}:"))
            || (!place.starts_with("web:") && event_audience(ev).iter().any(|a| a == &soul_id));
        if owns_place && !is_internal_place(&place) {
            latest_by_place
                .entry(place.clone())
                .and_modify(|cur| *cur = (*cur).max(ts))
                .or_insert(ts);
            push(&mut places, &place);
        }
    }
    let default_place = format!("web:{soul_id}");
    for (place, entry) in &meta.extra {
        let owns_extra = (!place.starts_with("web:") || soul_from_place(place) == soul_id)
            && !is_internal_place(place)
            && entry.get("soul_id").and_then(Value::as_str) == Some(soul_id.as_str());
        if !owns_extra {
            continue;
        }
        // Hide empty untitled sessions (duplicate "New chat" rows after reload);
        // keep the default place and any session that actually has events.
        let entry_title = entry.get("title").and_then(Value::as_str).unwrap_or("");
        let untitled = entry_title.is_empty() || entry_title == place.as_str();
        if !latest_by_place.contains_key(place) && untitled && place != &default_place {
            continue;
        }
        push(&mut places, place);
    }
    push(&mut places, &default_place);
    let schedules = monoharness_gateway::list_persisted_schedules(&s.data_dir, Some(&soul_id));
    let mut sessions: Vec<Value> = places
        .iter()
        .map(|p| {
            let ts = latest_by_place.get(p).copied().unwrap_or(0);
            let read_eid = meta.read_event_id(p);
            let (sched_cnt, alert, unread) =
                compute_session_bell_fields(&events, &schedules, p, &soul_id, read_eid);
            session_obj(&meta, p, &soul_id, ts, sched_cnt, alert, unread)
        })
        .collect();
    sessions.sort_by(|a, b| {
        let ta = a
            .get("last_activity_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let tb = b
            .get("last_activity_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        tb.cmp(&ta)
    });
    ok_json(json!({ "soul_id": soul_id, "sessions": sessions }))
}

pub async fn all_sessions_list_handler(
    State(s): State<AppState>,
    Query(q): Query<Value>,
) -> Response {
    if let Some(soul_id) = q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
    {
        return sessions_list_handler(State(s), Path(soul_id.to_owned())).await;
    }
    let default_sid = default_soul_id(&s.owner);
    let mut soul_ids: Vec<String> = s
        .owner
        .souls_list()
        .ok()
        .and_then(|v| v.get("souls").and_then(Value::as_array).cloned())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.get("soul_id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                })
                .collect()
        })
        .unwrap_or_default();
    if !soul_ids.iter().any(|id| id == &default_sid) {
        soul_ids.insert(0, default_sid.clone());
    }
    let mut combined: Vec<Value> = Vec::new();
    let mut seen_places = std::collections::HashSet::new();
    for sid in soul_ids {
        if !s.owner.soul_routable_known(&sid) {
            continue;
        }
        let events = all_events_for_soul(&s.owner, &sid)
            .await
            .unwrap_or_default();
        let meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let mut latest_by_place: BTreeMap<String, u64> = BTreeMap::new();
        let mut event_places: std::collections::HashSet<String> = std::collections::HashSet::new();
        for ev in &events {
            let place = event_place(ev);
            let ts = event_timestamp_ms(ev);
            if !is_internal_place(&place)
                && (place.starts_with(&format!("web:{sid}"))
                    || (!place.starts_with("web:") && event_audience(ev).iter().any(|a| a == &sid)))
            {
                event_places.insert(place.clone());
                latest_by_place
                    .entry(place)
                    .and_modify(|cur| *cur = (*cur).max(ts))
                    .or_insert(ts);
            }
        }
        let default_place = format!("web:{sid}");
        latest_by_place.entry(default_place.clone()).or_insert(0);
        for (place, entry) in &meta.extra {
            if is_internal_place(place)
                || entry.get("soul_id").and_then(Value::as_str) != Some(sid.as_str())
            {
                continue;
            }
            let entry_title = entry.get("title").and_then(Value::as_str).unwrap_or("");
            let untitled = entry_title.is_empty() || entry_title == place.as_str();
            if !event_places.contains(place) && untitled && place != &default_place {
                continue;
            }
            latest_by_place.entry(place.clone()).or_insert(0);
        }
        let schedules = monoharness_gateway::list_persisted_schedules(&s.data_dir, Some(&sid));
        for (place, ts) in latest_by_place {
            if !meta.is_hidden(&place) && seen_places.insert(place.clone()) {
                let read_eid = meta.read_event_id(&place);
                let (sched_cnt, alert, unread) =
                    compute_session_bell_fields(&events, &schedules, &place, &sid, read_eid);
                combined.push(session_obj(
                    &meta, &place, &sid, ts, sched_cnt, alert, unread,
                ));
            }
        }
    }
    combined.sort_by(|a, b| {
        let ta = a
            .get("last_activity_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let tb = b
            .get("last_activity_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        tb.cmp(&ta)
    });
    ok_json(json!({ "sessions": combined }))
}

pub async fn session_get_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
    let Some(soul_id) = resolve_soul_for_place(&s.owner, &place) else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    let events = all_events_for_soul(&s.owner, &soul_id)
        .await
        .unwrap_or_default();
    let last_activity_ms = events
        .iter()
        .filter(|ev| event_place(ev) == place)
        .map(event_timestamp_ms)
        .max()
        .unwrap_or(0);
    let schedules = monoharness_gateway::list_persisted_schedules(&s.data_dir, Some(&soul_id));
    let meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
    if meta.is_hidden(&place) {
        return err_json(StatusCode::NOT_FOUND, "session_not_found");
    }
    let read_eid = meta.read_event_id(&place);
    let (sched_cnt, alert, unread) =
        compute_session_bell_fields(&events, &schedules, &place, &soul_id, read_eid);
    ok_json(session_obj(
        &meta,
        &place,
        &soul_id,
        last_activity_ms,
        sched_cnt,
        alert,
        unread,
    ))
}

pub async fn sessions_create_handler(
    State(s): State<AppState>,
    Path(soul_id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if !s.owner.soul_routable_known(&soul_id) {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    }
    let explicit_place = body
        .get("place")
        .and_then(Value::as_str)
        .filter(|p| !p.trim().is_empty())
        .map(ToOwned::to_owned);
    let mut meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
    let place = explicit_place.unwrap_or_else(|| {
        format!(
            "web:{soul_id}:{}",
            crate::auth::random_hex_32()[..8].to_owned()
        )
    });
    if place.len() > 128 || place.chars().any(char::is_whitespace) {
        return err_json(StatusCode::BAD_REQUEST, "invalid_place");
    }
    let title = body.get("title").and_then(Value::as_str);
    let entry = meta.add_session(&soul_id, &place, title);
    ok_json(entry)
}

fn msg_id_matches(msg_id: Option<&Value>, target: &Value) -> bool {
    let Some(mid) = msg_id else {
        return false;
    };
    if mid == target {
        return true;
    }
    match (mid, target) {
        (Value::Number(n), Value::String(s)) => s.trim().parse::<u64>().ok() == n.as_u64(),
        (Value::String(s), Value::Number(n)) => s.trim().parse::<u64>().ok() == n.as_u64(),
        _ => false,
    }
}

pub async fn session_fork_handler(
    State(s): State<AppState>,
    Path(source_place): Path<String>,
    body: Option<Json<Value>>,
) -> Response {
    let Some(soul_id) = resolve_soul_for_place(&s.owner, &source_place) else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    let payload = body.map_or(Value::Null, |Json(v)| v);
    let up_to_message_id = payload
        .get("up_to_message_id")
        .filter(|v| !v.is_null())
        .cloned();
    let events = all_events_for_soul(&s.owner, &soul_id)
        .await
        .unwrap_or_default();
    let owner_actor = s.owner.owner_actor().as_str().to_owned();
    let mut messages = messages_from_events(&events, &source_place, &owner_actor);
    if let Some(target_id) = up_to_message_id.as_ref() {
        let Some(pos) = messages
            .iter()
            .position(|m| msg_id_matches(m.get("id"), target_id))
        else {
            return err_json(StatusCode::NOT_FOUND, "message_not_found");
        };
        messages.truncate(pos + 1);
    }

    let new_place = format!(
        "web:{soul_id}:{}",
        crate::auth::random_hex_32()[..8].to_owned()
    );
    let (fork_title, is_untrusted, source_tag) = {
        let meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let parent_title = meta
            .title_for(&source_place)
            .unwrap_or(source_place.as_str())
            .to_owned();
        let explicit = payload
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(ToOwned::to_owned);
        let title = explicit.unwrap_or_else(|| format!("{parent_title} (Fork)"));
        (
            title,
            meta.is_untrusted(&source_place),
            meta.source_for(&source_place).map(ToOwned::to_owned),
        )
    };

    let base_ts = now_ms(&s.owner);
    let seed_items: Vec<monoharness_gateway::runtime::SeedSessionMessage> = messages
        .iter()
        .enumerate()
        .filter_map(|(idx, m)| {
            let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
            let text = m
                .get("text")
                .or_else(|| m.get("content"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())?
                .to_owned();
            let ts = m
                .get("timestamp_ms")
                .and_then(Value::as_u64)
                .filter(|&v| v > 0)
                .unwrap_or_else(|| base_ts.saturating_add(u64::try_from(idx).unwrap_or(0)));
            Some(monoharness_gateway::runtime::SeedSessionMessage {
                role: role.to_owned(),
                text,
                timestamp_ms: ts,
                untrusted: is_untrusted,
                source: source_tag.clone(),
            })
        })
        .collect();
    let count = seed_items.len();
    if let Err(err) = s
        .owner
        .session_seed_messages(&soul_id, &new_place, seed_items)
        .await
    {
        return admin_err(&err);
    }

    let entry = {
        let mut meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let mut ent = meta.add_session(&soul_id, &new_place, Some(&fork_title));
        if is_untrusted {
            meta.mark_untrusted(&new_place, source_tag.as_deref());
            ent["untrusted"] = json!(true);
        }
        meta.mark_forked(&new_place, &source_place);
        ent["forked_from"] = json!(source_place);
        ent
    };

    ok_json(json!({
        "ok": true,
        "id": new_place,
        "place": new_place,
        "soul_id": soul_id,
        "title": fork_title,
        "forked_from": source_place,
        "untrusted": is_untrusted,
        "message_count": count,
        "session": entry,
    }))
}

pub async fn session_import_handler(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let Some(raw_msgs) = body.get("messages").and_then(Value::as_array) else {
        return err_json(StatusCode::BAD_REQUEST, "missing_messages_array");
    };
    let soul_id = body
        .get("soul_id")
        .or_else(|| body.get("soul"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map_or_else(|| default_soul_id(&s.owner), ToOwned::to_owned);
    if !s.owner.soul_routable_known(&soul_id) {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    }
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or("Imported Chat")
        .to_owned();
    let source = body
        .get("source")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or("public_share")
        .to_owned();
    let new_place = body
        .get("place")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map_or_else(
            || {
                format!(
                    "web:{soul_id}:{}",
                    crate::auth::random_hex_32()[..8].to_owned()
                )
            },
            ToOwned::to_owned,
        );
    if new_place.len() > 128 || new_place.chars().any(char::is_whitespace) {
        return err_json(StatusCode::BAD_REQUEST, "invalid_place");
    }

    let base_ts = now_ms(&s.owner);
    let mut seed_items = Vec::with_capacity(raw_msgs.len());
    for (idx, item) in raw_msgs.iter().enumerate() {
        let role = item
            .get("role")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .unwrap_or("user");
        let text = item
            .get("text")
            .or_else(|| item.get("content"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if text.is_empty() {
            continue;
        }
        let ts = item
            .get("timestamp_ms")
            .and_then(Value::as_u64)
            .filter(|&v| v > 0)
            .unwrap_or_else(|| base_ts.saturating_add(u64::try_from(idx).unwrap_or(0)));
        seed_items.push(monoharness_gateway::runtime::SeedSessionMessage {
            role: role.to_owned(),
            text: text.to_owned(),
            timestamp_ms: ts,
            untrusted: true,
            source: Some(source.clone()),
        });
    }
    let count = seed_items.len();
    if let Err(err) = s
        .owner
        .session_seed_messages(&soul_id, &new_place, seed_items)
        .await
    {
        return admin_err(&err);
    }

    let entry = {
        let mut meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let mut ent = meta.add_session(&soul_id, &new_place, Some(&title));
        meta.mark_untrusted(&new_place, Some(&source));
        ent["untrusted"] = json!(true);
        ent["source"] = json!(source);
        ent
    };

    ok_json(json!({
        "ok": true,
        "id": new_place,
        "place": new_place,
        "soul_id": soul_id,
        "title": title,
        "source": source,
        "taint": "untrusted",
        "untrusted": true,
        "message_count": count,
        "session": entry,
    }))
}

pub async fn session_patch_handler(
    State(s): State<AppState>,
    Path(place): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let Some(title) = body.get("title").and_then(Value::as_str) else {
        return err_json(StatusCode::BAD_REQUEST, "missing_title");
    };
    s.sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .rename(&place, title);
    ok_json(json!({ "place": place, "title": title }))
}

pub async fn session_delete_handler(
    State(s): State<AppState>,
    Path(place): Path<String>,
    Query(q): Query<Value>,
    body: Bytes,
) -> Response {
    let delete_files_query = q.get("delete_files").is_some_and(|v| match v {
        Value::Bool(b) => *b,
        Value::String(s) => matches!(s.to_ascii_lowercase().as_str(), "1" | "true" | "yes"),
        _ => false,
    });
    let delete_files_body = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| v.get("delete_files").and_then(Value::as_bool))
        .unwrap_or(false);
    let delete_files = delete_files_query || delete_files_body;
    let soul = soul_from_place(&place);
    if delete_files
        && workspace_plugin_enabled(&s, Some(&soul))
        && let Ok(res) = s
            .owner
            .invoke_body_capability("artifact.list", json!({ "place": place }), Some(&soul))
            .await
        && let Ok(val) = map_workspace_artifact_receipt(Ok(res))
        && let Some(items) = val.get("artifacts").and_then(Value::as_array)
    {
        for item in items {
            if let Some(id) = item.get("id").and_then(Value::as_str) {
                let _ = s
                    .owner
                    .invoke_body_capability("artifact.delete", json!({ "id": id }), Some(&soul))
                    .await;
            }
        }
    }
    s.sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .hide(&place);
    ok_json(json!({ "ok": true, "place": place, "delete_files": delete_files }))
}

/// Per-turn data folded from a persisted trace or the live registry view.
struct MsgTurn {
    turn_id: String,
    view: TurnView,
    started_at: u64,
    finished_at: Option<u64>,
}

impl MsgTurn {
    fn from_trace(trace: &TurnTrace) -> Self {
        Self {
            turn_id: trace.turn_id.clone(),
            view: trace.view(),
            started_at: trace.started_at,
            finished_at: Some(trace.finished_at),
        }
    }

    fn failed(&self) -> bool {
        self.view.error.is_some()
    }

    fn text(&self) -> String {
        self.view.speech_text()
    }

    fn has_work(&self) -> bool {
        !self.view.parts.is_empty()
    }
}

/// Writes `{turn_id, status, parts, meta}` onto an assistant message. Text/content mirror the
/// committed speech so history search and copy stay in sync with the parts.
fn apply_turn_to_assistant_msg(msg: &mut Value, turn: &MsgTurn) {
    let Some(obj) = msg.as_object_mut() else {
        return;
    };
    obj.insert("turn_id".into(), json!(turn.turn_id));
    obj.insert("status".into(), json!(turn.view.status));
    if let Some(reason) = turn.view.reason {
        obj.insert("park_reason".into(), json!(reason));
    }
    if !turn.view.parts.is_empty() {
        let text = turn.text();
        obj.insert("parts".into(), json!(turn.view.parts));
        obj.insert("text".into(), json!(text));
        obj.insert("content".into(), json!(text));
    }
    let mut meta = json!({
        "started_at": iso_from_ms(turn.started_at),
    });
    if let Some(finished) = turn.finished_at {
        meta["finished_at"] = json!(iso_from_ms(finished));
        meta["duration_ms"] = json!(finished.saturating_sub(turn.started_at));
    }
    if let Some(err) = &turn.view.error {
        meta["error"] = json!(err);
    }
    obj.insert("meta".into(), meta);
}

fn synthesized_error_message(turn: &MsgTurn, place: &str) -> Value {
    let text = turn.text();
    let ts = turn.finished_at.unwrap_or(turn.started_at);
    let mut msg = json!({
        "id": format!("trace-{}", turn.turn_id),
        "role": "assistant",
        "text": text,
        "content": text,
        "kind": "trace_error",
        "place": place,
        "timestamp_ms": ts,
    });
    apply_turn_to_assistant_msg(&mut msg, turn);
    msg
}

fn normalize_trace_match_text(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with("[attachment:")
                && !line.starts_with("[staged_workspace_file:")
        })
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Merges persisted per-place turn traces onto `messages_from_events` output
/// and synthesizes assistant error entries for failed turns that emitted no
/// `chat.speak` event, so page reload/relog restores thinking & error cards.
pub(crate) fn merge_traces_into_messages(
    messages: Vec<Value>,
    traces: &[TurnTrace],
    place: &str,
) -> Vec<Value> {
    if traces.is_empty() {
        return messages;
    }
    let turns: Vec<MsgTurn> = traces.iter().map(MsgTurn::from_trace).collect();
    let texts: Vec<String> = turns.iter().map(MsgTurn::text).collect();
    let mut used = vec![false; traces.len()];
    let mut out = Vec::with_capacity(messages.len() + traces.len());
    let mut i = 0usize;
    while i < messages.len() {
        let role = messages[i]
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("");
        if role != "user" {
            out.push(messages[i].clone());
            i += 1;
            continue;
        }
        let user_msg = messages[i].clone();
        if let Some(tid) = user_msg["turn_id"].as_str() {
            let trace = traces.iter().enumerate().find(|(_, t)| t.turn_id == tid);
            let mut next = i + 1;
            let mut assistant = None;
            while let Some(row) = messages.get(next) {
                if row["turn_id"] != tid {
                    break;
                }
                if row["role"] == "assistant" && assistant.is_none() {
                    assistant = Some(row.clone());
                }
                next += 1;
            }
            if let Some((idx, _)) = trace {
                used[idx] = true;
                let mut reply =
                    assistant.unwrap_or_else(|| synthesized_error_message(&turns[idx], place));
                apply_turn_to_assistant_msg(&mut reply, &turns[idx]);
                if !turns[idx].failed() {
                    reply["kind"] = json!("action");
                }
                out.push(user_msg);
                out.push(reply);
                i = next;
            } else {
                // An active/recently evicted turn must never borrow an older
                // trace just because its prompt happened to be identical.
                out.push(user_msg);
                i += 1;
            }
            continue;
        }
        let u_text = messages[i]
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let u_norm = normalize_trace_match_text(&u_text);
        let next_is_assistant = messages
            .get(i + 1)
            .and_then(|m| m.get("role"))
            .and_then(Value::as_str)
            == Some("assistant");
        if next_is_assistant {
            let mut assistant_msg = messages[i + 1].clone();
            let a_text = assistant_msg
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let a_norm = normalize_trace_match_text(&a_text);
            let a_ts = assistant_msg.get("timestamp_ms").and_then(Value::as_u64);
            let matched = traces
                .iter()
                .enumerate()
                .find(|(idx, tr)| {
                    !used[*idx]
                        && !turns[*idx].failed()
                        && (tr.user_text == u_text
                            || texts[*idx] == a_text
                            || (!u_norm.is_empty()
                                && normalize_trace_match_text(&tr.user_text) == u_norm)
                            || (!a_norm.is_empty()
                                && normalize_trace_match_text(&texts[*idx]) == a_norm))
                })
                .or_else(|| {
                    traces.iter().enumerate().find(|(idx, tr)| {
                        !used[*idx]
                            && (tr.user_text == u_text
                                || (!u_norm.is_empty()
                                    && normalize_trace_match_text(&tr.user_text) == u_norm))
                    })
                })
                .or_else(|| {
                    let ts = a_ts.filter(|&t| t > 0)?;
                    traces.iter().enumerate().find(|(idx, tr)| {
                        !used[*idx]
                            && !turns[*idx].failed()
                            && ts >= tr.started_at.saturating_sub(5_000)
                            && ts <= tr.finished_at.saturating_add(10_000)
                    })
                });
            if let Some((idx, _)) = matched {
                used[idx] = true;
                apply_turn_to_assistant_msg(&mut assistant_msg, &turns[idx]);
            }
            out.push(user_msg);
            out.push(assistant_msg);
            // Skip consecutive identical assistant echoes from the same turn.
            let mut advance = 2usize;
            while messages.get(i + advance).is_some_and(|m| {
                m.get("role").and_then(Value::as_str) == Some("assistant")
                    && m.get("text").and_then(Value::as_str).map(str::trim) == Some(a_text.trim())
            }) {
                advance += 1;
            }
            i += advance;
        } else {
            out.push(user_msg);
            let matched = traces
                .iter()
                .enumerate()
                .find(|(idx, tr)| {
                    !used[*idx]
                        && turns[*idx].failed()
                        && (tr.user_text == u_text || tr.user_text.is_empty())
                })
                .or_else(|| {
                    traces.iter().enumerate().find(|(idx, tr)| {
                        !used[*idx] && tr.user_text == u_text && turns[*idx].has_work()
                    })
                });
            if let Some((idx, _)) = matched {
                used[idx] = true;
                out.push(synthesized_error_message(&turns[idx], place));
            }
            i += 1;
        }
    }
    // Any failed trace recorded before a percept was persisted (e.g. early
    // admin error) is still surfaced in chronological order at the end.
    for (idx, tr) in traces.iter().enumerate() {
        if !used[idx] && turns[idx].failed() {
            if !tr.user_text.is_empty() {
                out.push(json!({
                    "id": format!("trace-user-{}", tr.turn_id),
                    "role": "user",
                    "text": tr.user_text,
                    "content": tr.user_text,
                    "kind": "percept",
                    "place": place,
                    "timestamp_ms": tr.started_at,
                    "created_at": iso_from_ms(tr.started_at),
                }));
            }
            out.push(synthesized_error_message(&turns[idx], place));
        }
    }
    out
}

/// Overlays the live registry view (durable parts plus in-flight drafts) onto the assistant
/// message of the turn that is still running, so history during a turn already carries parts.
fn overlay_active_turn(
    turns: &ActiveTurnRegistry,
    soul_id: &str,
    place: &str,
    mut messages: Vec<Value>,
) -> Vec<Value> {
    let Some(turn_id) = turns.active_turn_id_for_place(soul_id, place) else {
        return messages;
    };
    let Some((view, started_at)) = turns.live_turn(&turn_id) else {
        return messages;
    };
    let turn = MsgTurn {
        turn_id: turn_id.clone(),
        view,
        started_at,
        finished_at: None,
    };
    let existing = messages
        .iter_mut()
        .rev()
        .find(|m| m["role"] == "assistant" && m["turn_id"] == json!(turn_id));
    if let Some(msg) = existing {
        apply_turn_to_assistant_msg(msg, &turn);
    } else {
        let mut msg = json!({
            "id": format!("turn-{turn_id}"),
            "role": "assistant",
            "text": "",
            "content": "",
            "kind": "action",
            "place": place,
            "timestamp_ms": started_at,
        });
        apply_turn_to_assistant_msg(&mut msg, &turn);
        messages.push(msg);
    }
    messages
}

pub async fn messages_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
    let Some(soul_id) = resolve_soul_for_place(&s.owner, &place) else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    let events = match all_events_for_soul(&s.owner, &soul_id).await {
        Ok(e) => e,
        Err(e) => return admin_err(&e),
    };
    let max_eid = events
        .iter()
        .filter(|ev| event_place(ev) == place)
        .map(event_id_value)
        .max()
        .unwrap_or(0);
    if max_eid > 0 {
        let mut meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
        meta.mark_read_event(&place, max_eid);
    }
    let owner_actor = s.owner.owner_actor().as_str().to_owned();
    let mut messages = messages_from_events(&events, &place, &owner_actor);
    enrich_message_attachments(&s, &mut messages);
    let traces = s.turns.traces_for_place(&place);
    let messages = merge_traces_into_messages(messages, &traces, &place);
    let messages = overlay_active_turn(&s.turns, &soul_id, &place, messages);
    ok_json(json!({ "place": place, "messages": messages }))
}

// ---------------------------------------------------------------- chat SSE

/// Deduplicates final `chat.speak` texts against already-streamed draft text
/// so `PreviewEvent::Draft` followed by `PreviewEvent::End` never re-emits
/// the full reply or near-identical preambles as duplicate deltas.
fn dedup_flush_deltas(
    texts: &[String],
    current_draft: &str,
    last_emitted_draft: &str,
    emitted_text: &str,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut pushed_trimmed: Vec<String> = Vec::new();
    for text in texts {
        let trimmed = text.trim();
        if *text == current_draft
            || *text == last_emitted_draft
            || *text == emitted_text
            || (!trimmed.is_empty()
                && (trimmed == current_draft.trim()
                    || trimmed == last_emitted_draft.trim()
                    || trimmed == emitted_text.trim()
                    || emitted_text.trim_end().ends_with(trimmed)
                    || emitted_text.contains(trimmed)
                    || crate::sse::is_near_duplicate_text(emitted_text, trimmed)
                    || pushed_trimmed
                        .iter()
                        .any(|p| p == trimmed || crate::sse::is_near_duplicate_text(p, trimmed))))
        {
            continue;
        }
        if !last_emitted_draft.is_empty()
            && let Some(suffix) = text.strip_prefix(last_emitted_draft)
        {
            if !suffix.is_empty() {
                out.push(suffix.to_owned());
                pushed_trimmed.push(trimmed.to_owned());
            }
            continue;
        }
        if !current_draft.is_empty()
            && let Some(suffix) = text.strip_prefix(current_draft)
        {
            if !suffix.is_empty() {
                out.push(suffix.to_owned());
                pushed_trimmed.push(trimmed.to_owned());
            }
            continue;
        }
        out.push(text.clone());
        pushed_trimmed.push(trimmed.to_owned());
    }
    out
}

/// Maps a receipt outcome onto the closed tool state set (one producer, no normalizer).
fn tool_state_for_outcome(outcome: &str) -> ToolState {
    match outcome {
        "ok" | "done" | "success" | "completed" => ToolState::Completed,
        "refused" | "denied" => ToolState::Denied,
        "held" => ToolState::AwaitingApproval,
        _ => ToolState::Error,
    }
}

/// MIME types the kit may render inline (generic artifact metadata, no plugin logic).
fn inline_eligible(mime: &str) -> bool {
    matches!(mime, "text/html" | "image/svg+xml")
        || mime.starts_with("image/")
        || mime.starts_with("video/")
}

fn artifact_part_body(id: &str, data: &Value) -> PartBody {
    let text = |key: &str| data[key].as_str().unwrap_or_default().to_owned();
    let mime = text("mime_type");
    let inline = (!mime.is_empty()).then(|| InlineInfo {
        eligible: inline_eligible(&mime),
        mime,
        bytes: data["size_bytes"].as_u64(),
    });
    PartBody::Artifact {
        artifact_id: id.to_owned(),
        title: if data["title"].as_str().is_some_and(|t| !t.is_empty()) {
            text("title")
        } else {
            id.to_owned()
        },
        artifact_kind: text("kind"),
        version: data["version"].as_u64().unwrap_or(1),
        inline,
    }
}

struct CapUiEntry {
    plugin_id: String,
    activity_label_i18n: Option<BTreeMap<String, String>>,
    completed_label_i18n: Option<BTreeMap<String, String>>,
}

struct TurnDriver {
    turns: Arc<ActiveTurnRegistry>,
    sessions: Arc<std::sync::Mutex<crate::artifacts::SessionsMeta>>,
    turn_id: String,
    owner: Arc<GatewayOwner>,
    data_dir: std::path::PathBuf,
    soul_id: String,
    place: String,
    user_prompt: String,
    preview: Option<monoharness_gateway::PreviewSubscription>,
    result_rx: Option<tokio::sync::oneshot::Receiver<Result<Value, TurnError>>>,
    current_draft: String,
    last_emitted_draft: String,
    emitted_text: String,
    start_total: usize,
    seen_window_events: usize,
    pending_tool_ids: std::collections::HashSet<String>,
    held_tool_ids: std::collections::HashSet<String>,
    action_caps_by_id: std::collections::HashMap<String, String>,
    questions: Arc<crate::working_context::PendingQuestionRegistry>,
    speeches: BTreeMap<String, String>,
    spoken: std::collections::HashSet<String>,
    causal_ids: std::collections::HashSet<u64>,
    final_spoken: bool,
    completed: bool,
    failure: Option<String>,
    /// Media attachment keys (`path`/`handle`/`id`) already emitted this turn, so one
    /// file yields exactly one live card even if its receipt is observed twice.
    emitted_media_keys: std::collections::HashSet<String>,
    media_parts: usize,
    cap_ui_meta: std::collections::HashMap<String, CapUiEntry>,
    working: crate::working_context::WorkingContext,
    _place_guard: Option<tokio::sync::OwnedMutexGuard<()>>,
    started_at: std::time::Instant,
    last_activity_at: std::time::Instant,
    flushing_started_at: Option<std::time::Instant>,
    finished: bool,
}

impl TurnDriver {
    fn publish(&self, event: TurnEvent) {
        self.turns
            .publish(&self.turn_id, event, now_ms(&self.owner));
    }

    /// Generates an LLM topic title for the session (also on failed/stopped turns so
    /// they never stay stuck on the raw prompt prefix).
    fn spawn_titler_if_needed(&self) {
        if self.place == CONCIERGE_PLACE || self.user_prompt.trim().is_empty() {
            return;
        }
        if self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_manual_title(&self.place)
        {
            return;
        }
        let assistant = (!self.emitted_text.trim().is_empty()).then(|| self.emitted_text.clone());
        spawn_background_session_titler(
            Arc::clone(&self.owner),
            Arc::clone(&self.turns),
            Arc::clone(&self.sessions),
            self.turn_id.clone(),
            self.soul_id.clone(),
            self.place.clone(),
            self.user_prompt.clone(),
            assistant,
        );
    }

    /// Attributes one finished model call to this turn (`turn.metrics`). Cost comes from the
    /// user's price table or the discovery cache and is `None` when unknown: never estimated.
    fn record_model_call(&self, event: &PreviewEvent) {
        let PreviewEvent::ModelCall {
            provider_route,
            model,
            effort,
            latency_ms,
            usage,
            ..
        } = event
        else {
            return;
        };
        let cost_usd = usage.and_then(|u| {
            self.owner
                .call_cost_usd(provider_route, model, u.input_tokens, u.output_tokens)
        });
        self.publish(TurnEvent::ModelCall(ModelCallSample {
            input_tokens: usage.map(|u| u.input_tokens),
            cached_tokens: usage.and_then(|u| u.cached_tokens),
            output_tokens: usage.map(|u| u.output_tokens),
            reasoning_tokens: usage.and_then(|u| u.reasoning_tokens),
            latency_ms: *latency_ms,
            cost_usd,
            cost_source: cost_usd.map(|_| CostSource::PriceTable),
            model_alias: model.clone(),
            provider_route: provider_route.clone(),
            effort: effort.clone(),
        }));
    }

    /// Applies model-call events already queued by the gateway so a turn's final call is
    /// attributed before its terminal status.
    async fn drain_model_calls(&mut self) {
        while let Some(preview) = self.preview.as_mut() {
            match tokio::time::timeout(Duration::from_millis(2), preview.recv()).await {
                Ok(Some(call @ PreviewEvent::ModelCall { .. })) => self.record_model_call(&call),
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }
    }

    fn phase(&self, phase: &str, tool: Option<&str>) {
        let parked_phase = matches!(
            phase,
            "approval_wait" | "waiting_for_question" | "waiting_background"
        );
        // A late preview/model phase must not overwrite a parked turn's phase.
        if !parked_phase && self.turns.is_parked(&self.turn_id) {
            return;
        }
        self.publish(TurnEvent::Phase {
            phase: phase.to_owned(),
            tool_name: tool.map(str::to_owned),
            attempt: None,
            detail: None,
        });
    }

    fn part(&self, id: impl Into<String>, status: PartStatus, body: PartBody) {
        self.publish(TurnEvent::Part(Part::new(id, status, body)));
    }

    fn set_tool_state(&self, call_id: &str, state: ToolState, result: Option<Value>) {
        self.publish(TurnEvent::ToolUpdate {
            call_id: call_id.to_owned(),
            state,
            result,
            is_error: matches!(state, ToolState::Error | ToolState::Denied),
        });
    }

    fn publish_tasks(&self, tasks: Vec<WorkingTask>) {
        let open = tasks.iter().any(|t| {
            !matches!(
                t.status,
                WorkingTaskStatus::Completed | WorkingTaskStatus::Failed
            )
        });
        let status = if open {
            PartStatus::Running
        } else {
            PartStatus::Done
        };
        self.part("tasks", status, PartBody::Tasks { tasks });
    }

    fn publish_question(&self, question: TurnQuestionItem) {
        self.part(
            format!("question:{}", question.id),
            PartStatus::Running,
            PartBody::Question {
                question,
                state: QuestionState::Pending,
            },
        );
    }

    fn speech(&mut self, id: &str, role: &str, text: &str) {
        if text.trim().is_empty() || !self.spoken.insert(id.to_owned()) {
            return;
        }
        for delta in dedup_flush_deltas(
            &[text.to_owned()],
            &self.current_draft,
            &self.last_emitted_draft,
            &self.emitted_text,
        ) {
            let suffix = if self.emitted_text.is_empty() || delta.starts_with('\n') {
                delta
            } else {
                format!("\n\n{delta}")
            };
            self.emitted_text.push_str(&suffix);
            self.publish(TurnEvent::Delta { text: suffix });
        }
        let speech_role = match role {
            "opening" => SpeechRole::Opening,
            "final" => SpeechRole::Final,
            _ => SpeechRole::Progress,
        };
        self.part(
            format!("speech:{id}"),
            PartStatus::Done,
            PartBody::Speech {
                role: speech_role,
                text: text.to_owned(),
            },
        );
        self.last_emitted_draft.clear();
        self.final_spoken = role == "final";
    }

    fn tool_action(&mut self, ev: &Value, aid: &str, cap: &str) {
        self.action_caps_by_id
            .insert(aid.to_owned(), cap.to_owned());
        if cap == "chat.speak" {
            self.speeches
                .insert(aid.to_owned(), crate::sse::action_text(ev));
            return;
        }
        // A plan/task update is bookkeeping, not new work output: it must not clear
        // `final_spoken` (a batch with chat.speak + working_memory.update previously
        // ended with completed=true, final_spoken=false -> empty_reply).
        if cap == "working_memory.update" {
            let args = ev.get("payload").cloned().map(decode_payload_value);
            if let Some(tasks) = extract_tasks_from_working_memory_payload(args.as_ref()) {
                self.working.tasks.clone_from(&tasks);
                self.publish_tasks(tasks);
            }
            return;
        }
        // Media delivery is rendered as a delivery card from its receipt, not as a
        // raw tool row; it must not clear a final speech from the same batch.
        if cap == "chat.send_media" {
            return;
        }
        self.final_spoken = false;
        // Synchronous actions can finish without a separate asynchronous receipt.
        if !matches!(cap, "memory.recall" | "artifact.read") {
            self.pending_tool_ids.insert(aid.to_owned());
        }
        let args = ev.get("payload").cloned().map(decode_payload_value);
        let ui = self.cap_ui_meta.get(cap);
        let body = PartBody::Tool {
            call_id: aid.to_owned(),
            name: cap.to_owned(),
            state: ToolState::Running,
            args: self.safe_detail(args),
            result: None,
            is_error: false,
            plugin_id: ui.map(|u| u.plugin_id.clone()),
            approval_id: None,
            label_i18n: ui.and_then(|u| u.activity_label_i18n.clone()),
            completed_label_i18n: ui.and_then(|u| u.completed_label_i18n.clone()),
        };
        self.part(format!("tool:{aid}"), PartStatus::Running, body);
        self.phase("tool_call", Some(cap));
    }

    // Project a bounded set of display fields. Never copy whole request bodies,
    // credentials, interaction values or binary content into public traces.
    fn safe_detail(&self, raw: Option<Value>) -> Option<Value> {
        project_safe_detail(raw, |s| self.owner.runlog().mask(s))
    }

    fn media(&mut self, result: &Value) {
        let Some(items) = result["attachments"].as_array() else {
            return;
        };
        let fresh: Vec<_> = items
            .iter()
            .filter(|item| {
                let key = ["path", "handle", "id"]
                    .iter()
                    .find_map(|key| item[*key].as_str())
                    .map_or_else(|| item.to_string(), str::to_owned);
                self.emitted_media_keys.insert(key)
            })
            .cloned()
            .collect();
        if fresh.is_empty() {
            return;
        }
        let caption = fresh
            .iter()
            .find_map(|a| a["caption"].as_str())
            .map(str::to_owned);
        auto_register_binary_deliverables(&self.owner, &self.soul_id, &self.place, &fresh);
        let _ = caption;
        let n = self.media_parts;
        self.media_parts += 1;
        self.part(
            format!("media:{n}"),
            PartStatus::Done,
            PartBody::Media { items: fresh },
        );
    }

    fn receipt(&mut self, ev: &Value, aid: &str) {
        let outcome = detail_field(ev, "outcome")
            .and_then(Value::as_str)
            .unwrap_or("ok")
            .to_ascii_lowercase();
        let Some(cap) = self.action_caps_by_id.get(aid).cloned() else {
            return;
        };
        self.pending_tool_ids.remove(aid);
        if outcome == "held" {
            self.set_tool_state(aid, ToolState::AwaitingApproval, None);
            self.hold(aid);
            return;
        }
        self.held_tool_ids.remove(aid);
        if cap == "chat.speak" {
            return;
        }
        let raw = detail_field(ev, "detail")
            .filter(|v| !v.is_null())
            .or_else(|| ev.get("payload"))
            .cloned()
            .map(decode_payload_value);
        let safe = self.safe_detail(raw.clone());
        let result = maybe_spill_tool_result(
            &mut self.working,
            &self.data_dir,
            &self.turn_id,
            aid,
            &cap,
            safe,
        );
        self.set_tool_state(aid, tool_state_for_outcome(&outcome), result);
        self.phase("waiting_model", None);
        if !matches!(outcome.as_str(), "ok" | "done") {
            return;
        }
        let Some(data) = raw.as_ref().and_then(parse_value_json) else {
            return;
        };
        if cap == "chat.send_media" {
            self.media(&data);
        }
        if cap == "artifact.write"
            && let Some(id) = data["id"].as_str().filter(|s| !s.is_empty())
        {
            self.part(
                format!("artifact:{id}"),
                PartStatus::Done,
                artifact_part_body(id, &data),
            );
        }
        if data["job_id"].is_string() {
            let mut job = self
                .safe_detail(Some(data.clone()))
                .unwrap_or_else(|| json!({}));
            for field in ["bg", "running"] {
                job[field] = data[field].clone();
            }
            self.emit_bg_events_from_receipt(Some(&job));
        }
        self.emit_interaction_events_from_receipt(&cap, Some(&data));
    }

    fn hold(&mut self, aid: &str) {
        if aid.is_empty() || !self.held_tool_ids.insert(aid.to_owned()) {
            return;
        }
        self.phase("approval_wait", None);
        self.publish(TurnEvent::ApprovalRequested {
            action_id: Some(aid.to_owned()),
            soul_id: self.soul_id.clone(),
            place: self.place.clone(),
            verdict: None,
        });
    }

    fn observe_marker(&mut self, label: &str, data: &Value) {
        let aid = data["action_id"].as_str().unwrap_or_default();
        match label {
            "turn.speech" => {
                if let Some(text) = self
                    .speeches
                    .get(aid)
                    .cloned()
                    .or_else(|| data["text"].as_str().map(str::to_owned))
                {
                    self.speech(
                        aid,
                        data["speech_role"].as_str().unwrap_or("progress"),
                        &text,
                    );
                }
            }
            "turn.waiting_approval" => self.hold(aid),
            "turn.waiting_background" => self.phase("waiting_background", None),
            "turn.waiting_question" => {
                if let (Some(id), Some(prompt)) =
                    (data["question_id"].as_str(), data["question"].as_str())
                {
                    // A receipt-driven interaction card may already be registered with
                    // richer options; never overwrite it with the marker's summary.
                    if self.questions.get(id).is_none() {
                        let question = TurnQuestionItem {
                            id: id.into(),
                            header: data["header"].as_str().unwrap_or("").into(),
                            question: prompt.into(),
                            options: serde_json::from_value(data["options"].clone())
                                .unwrap_or_default(),
                            multiple: data["multiple"].as_bool().unwrap_or(false),
                            custom: data["custom"].as_bool().unwrap_or(true),
                            answered: false,
                            dismissed: false,
                            answers: None,
                        };
                        self.questions.register_card(
                            &self.soul_id,
                            &self.place,
                            &self.turn_id,
                            question.clone(),
                        );
                        self.publish_question(question);
                    }
                }
                self.phase("waiting_for_question", None);
            }
            "turn.question_resolved" => self.phase("waiting_model", None),
            "turn.background_completed" => {
                if let Some(id) = data["job_id"].as_str() {
                    let preview_raw = data["stderr_tail"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| {
                            data["stdout_tail"]
                                .as_str()
                                .filter(|s| !s.trim().is_empty())
                        });
                    let output_preview =
                        preview_raw.map(|s| s.chars().take(240).collect::<String>());
                    self.publish(TurnEvent::JobUpdate {
                        job_id: id.to_owned(),
                        command: None,
                        state: JobState::Exited,
                        exit_code: data["exit_code"]
                            .as_i64()
                            .and_then(|c| i32::try_from(c).ok()),
                        output_preview,
                    });
                }
                self.phase("waiting_model", None);
            }
            "turn.completed" => self.completed = true,
            "turn.failed" | "turn.cancelled" => {
                self.failure = Some(data["reason"].as_str().unwrap_or("turn_failed").to_owned())
            }
            _ => {}
        }
    }

    async fn poll_flush_step(&mut self) -> bool {
        let Ok(batch) = self
            .owner
            .events_since_soul(
                self.start_total + self.seen_window_events,
                Some(&self.soul_id),
            )
            .await
        else {
            return false;
        };
        let Some(events) = batch["events"].as_array() else {
            return false;
        };
        self.seen_window_events += events.len();
        let mut error = None;
        for ev in events {
            let kind = event_kind(ev);
            let aid = detail_field(ev, "action_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if kind == "verdict"
                && let Some(label) = detail_field(ev, "label").and_then(Value::as_str)
                && label.starts_with("turn.")
            {
                if let Some(data) = ev
                    .get("payload")
                    .cloned()
                    .map(decode_payload_value)
                    .as_ref()
                    .and_then(parse_value_json)
                    && data["turn_id"] == self.turn_id
                {
                    self.observe_marker(label, &data);
                }
                continue;
            }
            let scoped = detail_field(ev, "correlation_id").and_then(Value::as_str);
            let belongs = scoped == Some(self.turn_id.as_str())
                || (!aid.is_empty() && self.action_caps_by_id.contains_key(aid))
                || (scoped.is_none() && event_place(ev) == self.place)
                || event_caused_by(ev)
                    .iter()
                    .any(|id| self.causal_ids.contains(id));
            if !belongs {
                continue;
            }
            self.causal_ids.insert(event_id_value(ev));
            self.last_activity_at = std::time::Instant::now();
            match kind.as_str() {
                "action" => {
                    if let Some(cap) = detail_field(ev, "capability_id").and_then(Value::as_str) {
                        self.tool_action(ev, aid, cap);
                    }
                }
                "receipt" => self.receipt(ev, aid),
                // Only a model-call failure is terminal here. Withheld/decision
                // records are intermediate: the logical turn recovers and its
                // terminal state is signalled by turn.completed / turn.failed.
                "failure" => {
                    if let Some(e) = extract_turn_error(std::slice::from_ref(ev), &self.place) {
                        error = Some(e);
                    }
                }
                _ => {}
            }
        }
        if !self.current_draft.is_empty() {
            return false;
        }
        // A structured provider error extracted from the failure event wins
        // over the generic turn.failed marker reason; classify the marker
        // reason only when no structured error was found.
        let failure = self.failure.take();
        if error.is_none()
            && let Some(reason) = failure
        {
            error = Some(classify_turn_error(&reason));
        }
        if !self.completed && error.is_none() {
            return false;
        }
        if self.completed && self.final_spoken && self.pending_tool_ids.is_empty() {
            self.drain_model_calls().await;
            self.publish(TurnEvent::Done { ok: true });
            self.spawn_titler_if_needed();
        } else {
            let err = error.unwrap_or_else(|| TurnError::empty_reply(self.place.clone()));
            err.record(&self.owner, &self.place);
            self.drain_model_calls().await;
            self.publish(TurnEvent::Error {
                payload: err.payload(),
            });
            self.publish(TurnEvent::Done { ok: false });
            // Failed/stopped turns still get a proper LLM title instead of the raw prompt prefix.
            self.spawn_titler_if_needed();
        }
        true
    }

    fn emit_bg_events_from_receipt(&mut self, raw_res: Option<&Value>) {
        let Some(parsed) = raw_res.and_then(parse_value_json) else {
            return;
        };
        if parsed.get("bg").and_then(Value::as_bool).unwrap_or(false)
            && let Some(job_id) = parsed.get("job_id").and_then(Value::as_str)
        {
            let command = parsed
                .get("command")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let status = parsed
                .get("status")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            self.working
                .upsert_bg_task(crate::working_context::BgTaskSummary {
                    job_id: job_id.to_owned(),
                    command: command.clone(),
                    status: status.clone().unwrap_or_else(|| "running".to_owned()),
                    exit_code: None,
                    output_preview: None,
                });
            self.publish(TurnEvent::JobUpdate {
                job_id: job_id.to_owned(),
                command,
                state: JobState::Running,
                exit_code: None,
                output_preview: None,
            });
            return;
        }
        if (parsed.get("running").is_some() || parsed.get("exit_code").is_some())
            && let Some(job_id) = parsed.get("job_id").and_then(Value::as_str)
        {
            let status = parsed
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("exited")
                .to_owned();
            let exit_code = parsed
                .get("exit_code")
                .and_then(Value::as_i64)
                .and_then(|c| i32::try_from(c).ok());
            let stdout = parsed.get("stdout").and_then(Value::as_str).unwrap_or("");
            let stderr = parsed.get("stderr").and_then(Value::as_str).unwrap_or("");
            let preview_raw = if stderr.is_empty() { stdout } else { stderr };
            let output_preview = (!preview_raw.trim().is_empty())
                .then(|| preview_raw.chars().take(240).collect::<String>());
            self.working
                .upsert_bg_task(crate::working_context::BgTaskSummary {
                    job_id: job_id.to_owned(),
                    command: parsed
                        .get("command")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    status: status.clone(),
                    exit_code,
                    output_preview: output_preview.clone(),
                });
            let state = if status == "running" {
                JobState::Running
            } else {
                JobState::Exited
            };
            self.publish(TurnEvent::JobUpdate {
                job_id: job_id.to_owned(),
                command: None,
                state,
                exit_code,
                output_preview,
            });
        }
    }

    fn emit_interaction_events_from_receipt(&self, cap_id: &str, raw_res: Option<&Value>) {
        if cap_id != "system.interaction_request" {
            return;
        }
        let Some(parsed) = raw_res.and_then(parse_value_json) else {
            return;
        };
        let Some(interaction_id) = parsed.get("interaction_id").and_then(Value::as_str) else {
            return;
        };
        let Some(sess) = self.owner.interactions().get(interaction_id) else {
            return;
        };
        self.turns.emit_global(json!({
            "type": "interaction_request",
            "interaction": sess,
            "place": self.place,
            "soul_id": self.soul_id,
        }));
        if let Some(question) = interaction_to_turn_question(&sess) {
            self.questions.register_card(
                &self.soul_id,
                &self.place,
                &self.turn_id,
                question.clone(),
            );
            self.publish_question(question);
            self.phase("waiting_for_question", None);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_background_session_titler(
    owner: Arc<GatewayOwner>,
    turns: Arc<ActiveTurnRegistry>,
    sessions: Arc<std::sync::Mutex<crate::artifacts::SessionsMeta>>,
    turn_id: String,
    soul_id: String,
    place: String,
    user_prompt: String,
    assistant_text: Option<String>,
) {
    tokio::spawn(async move {
        let owner_bg = Arc::clone(&owner);
        let sid = soul_id.clone();
        let prompt = user_prompt.clone();
        let reply = assistant_text.clone();
        let generated = tokio::task::spawn_blocking(move || {
            owner_bg.generate_short_title(&sid, &prompt, reply.as_deref())
        })
        .await
        .ok()
        .flatten();
        let Some(title) = generated else {
            return;
        };
        // A slow title from an earlier turn must not overwrite a newer topic.
        if turns
            .traces_for_place(&place)
            .last()
            .is_some_and(|t| t.turn_id != turn_id)
        {
            return;
        }
        let applied = sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_auto_title(&place, &title);
        if applied {
            turns.publish(
                &turn_id,
                TurnEvent::SessionTitle {
                    place: place.clone(),
                    title: title.clone(),
                },
                now_ms(&owner),
            );
            turns.emit_global(json!({
                "type": "session_title",
                "place": place,
                "title": title,
            }));
        }
    });
}

fn auto_register_binary_deliverables(
    owner: &Arc<GatewayOwner>,
    soul_id: &str,
    place: &str,
    attachments: &[Value],
) {
    if place == CONCIERGE_PLACE || !owner.has_live_capability("artifact.write", Some(soul_id)) {
        return;
    }
    let deliverables: Vec<(String, String)> = attachments
        .iter()
        .filter_map(|att| {
            let path = att
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let presentation = att
                .get("presentation")
                .and_then(Value::as_str)
                .unwrap_or("");
            // Durable paths can be of any type. Explicitly inline previews
            // and existing artifact references never create another record.
            if presentation == "inline" || att.get("artifact_id").is_some_and(Value::is_string) {
                return None;
            }
            let title = att
                .get("filename")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path))
                .to_owned();
            Some((path.to_owned(), title))
        })
        .collect();
    if deliverables.is_empty() {
        return;
    }
    let owner_bg = Arc::clone(owner);
    let sid = soul_id.to_owned();
    let pl = place.to_owned();
    tokio::spawn(async move {
        for (path, title) in deliverables {
            let payload = json!({
                "title": title,
                "source_path": path,
                "origin": "auto",
                "place": pl,
                "soul_id": sid,
            });
            let _ = owner_bg
                .invoke_body_capability("artifact.write", payload, Some(&sid))
                .await;
        }
    });
}

fn parse_value_json(v: &Value) -> Option<Value> {
    match v {
        Value::Object(_) | Value::Array(_) => Some(v.clone()),
        Value::String(s) => serde_json::from_str::<Value>(s.trim()).ok(),
        _ => None,
    }
}

fn extract_tasks_from_working_memory_payload(
    payload: Option<&Value>,
) -> Option<Vec<crate::working_context::WorkingTask>> {
    let parsed = payload.and_then(parse_value_json)?;
    let steps = parsed
        .get("plan_steps")
        .or_else(|| parsed.get("plan"))
        .or_else(|| parsed.get("steps"))
        .and_then(Value::as_array)?;
    let mut out = Vec::new();
    for (idx, step) in steps.iter().enumerate() {
        let (title, raw_status, id, detail) = if let Some(text) = step.as_str() {
            let trimmed = text.trim();
            let (status, rest) = if let Some(rest) = trimmed.strip_prefix("[x]") {
                ("done", rest)
            } else if let Some(rest) = trimmed.strip_prefix("[>]") {
                ("in_progress", rest)
            } else if let Some(rest) = trimmed.strip_prefix("[!]") {
                ("blocked", rest)
            } else if let Some(rest) = trimmed.strip_prefix("[ ]") {
                ("pending", rest)
            } else {
                ("pending", trimmed)
            };
            (rest.trim(), status, None, None)
        } else {
            let title = step
                .get("step")
                .or_else(|| step.get("label"))
                .or_else(|| step.get("title"))
                .or_else(|| step.get("description"))
                .or_else(|| step.get("task"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let raw_status = step
                .get("status")
                .or_else(|| step.get("state"))
                .and_then(Value::as_str)
                .unwrap_or("pending");
            let id = step
                .get("id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let detail = step
                .get("detail")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            (title, raw_status, id, detail)
        };
        if title.is_empty() {
            continue;
        }
        let status = match raw_status {
            "failed" | "skipped" => crate::working_context::WorkingTaskStatus::Failed,
            other => match monoharness_core::PlanStepStatus::from_str_ci(other) {
                Some(monoharness_core::PlanStepStatus::InProgress) => {
                    crate::working_context::WorkingTaskStatus::InProgress
                }
                Some(monoharness_core::PlanStepStatus::Done) => {
                    crate::working_context::WorkingTaskStatus::Completed
                }
                Some(monoharness_core::PlanStepStatus::Blocked) => {
                    crate::working_context::WorkingTaskStatus::Blocked
                }
                _ => crate::working_context::WorkingTaskStatus::Pending,
            },
        };
        out.push(crate::working_context::WorkingTask {
            id: id.unwrap_or_else(|| format!("step-{}", idx + 1)),
            title: title.to_owned(),
            status,
            detail,
            bg_job_id: None,
        });
    }
    (!out.is_empty()).then_some(out)
}

fn maybe_spill_tool_result(
    working: &mut crate::working_context::WorkingContext,
    data_dir: &std::path::Path,
    turn_id: &str,
    action_id: &str,
    cap_id: &str,
    raw: Option<Value>,
) -> Option<Value> {
    let val = raw?;
    match &val {
        Value::String(s) if s.len() > 8192 => {
            let res = working.spill_tool_output(data_dir, turn_id, action_id, cap_id, s, None);
            Some(Value::String(res.text))
        }
        Value::Object(_) | Value::Array(_) => {
            let serialized = val.to_string();
            if serialized.len() > 8192 {
                let res = working.spill_tool_output(
                    data_dir,
                    turn_id,
                    action_id,
                    cap_id,
                    &serialized,
                    None,
                );
                Some(Value::String(res.text))
            } else {
                Some(val)
            }
        }
        _ => Some(val),
    }
}

fn project_safe_detail(raw: Option<Value>, mask: impl Fn(&str) -> String) -> Option<Value> {
    let value = raw?;
    let parsed = match parse_value_json(&value) {
        Some(parsed) => parsed,
        None => {
            let Value::String(text) = &value else {
                return None;
            };
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return None;
            }
            let preview: String = trimmed.chars().take(400).collect();
            return Some(json!({ "summary": preview }));
        }
    };
    let mut safe = serde_json::Map::new();
    let insert_field = |target: &mut serde_json::Map<String, Value>, field: &str, v: &Value| {
        let display = match v {
            Value::String(s) => json!(mask(s).chars().take(1000).collect::<String>()),
            Value::Bool(_) | Value::Number(_) => v.clone(),
            _ => return,
        };
        target.entry(field.to_owned()).or_insert(display);
    };
    for field in [
        "path",
        "filename",
        "title",
        "kind",
        "status",
        "exit_code",
        "duration_ms",
        "size_bytes",
        "count",
        "job_id",
        "mime_type",
        "query",
        "command",
        "stdout",
        "stderr",
        "summary",
        "error",
        "source_path",
        "cwd",
        "hash",
        "offset_bytes",
        "limit_bytes",
        "offset_line",
        "limit_lines",
        "head",
        "tail",
        "slug",
        "name",
        "description",
        "source",
        "scope",
        "content",
        "plugin_id",
        "enabled",
    ] {
        if let Some(v) = parsed.get(field) {
            insert_field(&mut safe, field, v);
        }
    }
    // `skill.read` returns `{ok, skill:{slug,name,description,content,...}}`;
    // flatten the skill object so the expanded tool card shows what was read
    // instead of an empty payload.
    if let Some(skill) = parsed.get("skill").and_then(Value::as_object) {
        for field in [
            "slug",
            "name",
            "description",
            "source",
            "scope",
            "content",
            "plugin_id",
            "enabled",
        ] {
            if let Some(v) = skill.get(field) {
                insert_field(&mut safe, field, v);
            }
        }
    }
    (!safe.is_empty()).then_some(Value::Object(safe))
}

fn build_cap_ui_meta_map(state: &AppState) -> std::collections::HashMap<String, CapUiEntry> {
    let mut out = std::collections::HashMap::new();
    let listed = state.owner.plugins_list();
    if let Some(arr) = listed.get("plugins").and_then(Value::as_array) {
        for p in arr {
            let Some(plugin_id) = p.get("id").and_then(Value::as_str) else {
                continue;
            };
            let visual = crate::plugin_ui::resolve_plugin_visual_in_state(state, plugin_id);
            for (cap_id, meta) in &visual.capability_meta {
                out.insert(
                    cap_id.clone(),
                    CapUiEntry {
                        plugin_id: plugin_id.to_owned(),
                        activity_label_i18n: (!meta.activity_label_i18n.is_empty())
                            .then(|| meta.activity_label_i18n.clone()),
                        completed_label_i18n: (!meta.completed_label_i18n.is_empty())
                            .then(|| meta.completed_label_i18n.clone()),
                    },
                );
            }
            if let Some(caps) = p.get("capabilities").and_then(Value::as_array) {
                for c in caps {
                    let Some(cap_id) = c.as_str() else {
                        continue;
                    };
                    out.entry(cap_id.to_owned()).or_insert_with(|| CapUiEntry {
                        plugin_id: plugin_id.to_owned(),
                        activity_label_i18n: None,
                        completed_label_i18n: None,
                    });
                }
            }
        }
    }
    for (cap_id, activity_en, activity_id, completed_en, completed_id) in [
        (
            "skill.read",
            "Reading skill",
            "Membaca skill",
            "Read skill",
            "Membaca skill",
        ),
        (
            "artifact.read",
            "Reading artifact",
            "Membaca artefak",
            "Read artifact",
            "Membaca artefak",
        ),
        (
            "system.interaction_request",
            "Asking for input",
            "Menanyakan klarifikasi",
            "Asked for input",
            "Menanyakan klarifikasi",
        ),
        (
            "system.soul_manage",
            "Managing assistant",
            "Mengelola asisten",
            "Managed assistant",
            "Mengelola asisten",
        ),
        (
            "system.schedule_manage",
            "Managing schedule",
            "Mengelola jadwal",
            "Managed schedule",
            "Mengelola jadwal",
        ),
        (
            "system.status_diagnose",
            "Diagnosing status",
            "Mendiagnosis status",
            "Diagnosed status",
            "Mendiagnosis status",
        ),
        (
            "system.config_inspect",
            "Inspecting settings",
            "Memeriksa pengaturan",
            "Inspected settings",
            "Memeriksa pengaturan",
        ),
        (
            "system.config_set",
            "Updating settings",
            "Memperbarui pengaturan",
            "Updated settings",
            "Memperbarui pengaturan",
        ),
    ] {
        out.entry(cap_id.to_owned()).or_insert_with(|| {
            let mut activity = BTreeMap::new();
            activity.insert("en".to_owned(), activity_en.to_owned());
            activity.insert("id".to_owned(), activity_id.to_owned());
            let mut completed = BTreeMap::new();
            completed.insert("en".to_owned(), completed_en.to_owned());
            completed.insert("id".to_owned(), completed_id.to_owned());
            CapUiEntry {
                plugin_id: "gateway".to_owned(),
                activity_label_i18n: Some(activity),
                completed_label_i18n: Some(completed),
            }
        });
    }
    out
}

/// Structured turn failure surfaced to the web client (never a bare message).
#[derive(Debug, Clone, PartialEq, Eq)]
struct TurnError {
    code: String,
    message: String,
    detail: String,
    upstream_status: Option<u16>,
}

impl TurnError {
    fn new(
        code: &str,
        message: impl Into<String>,
        detail: impl Into<String>,
        upstream_status: Option<u16>,
    ) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            detail: detail.into(),
            upstream_status,
        }
    }

    fn empty_reply(place: String) -> Self {
        Self::new(
            "empty_reply",
            "The assistant did not produce a reply. Check Settings \u{2192} AI Providers or System & Status for details.",
            format!(
                "no chat.speak action, failure, refusal, or withheld event was recorded for this turn at {place}"
            ),
            None,
        )
    }

    fn payload(&self) -> Value {
        let mut obj = json!({
            "type": "error",
            "code": self.code,
            "message": self.message,
            "user_message": self.message,
            "detail": self.detail,
            "technical_detail": self.detail,
        });
        if let Some(status) = self.upstream_status {
            obj["upstream_status"] = json!(status);
        }
        obj
    }

    /// Records the failure in the runlog so System & Status mirrors it.
    fn record(&self, owner: &GatewayOwner, place: &str) {
        owner.runlog().warn(
            "web.chat",
            &format!(
                "chat turn failed at {place} [{}]: {}",
                self.code, self.detail
            ),
        );
    }
}

/// First plausible HTTP status mentioned in free error text.
fn upstream_status_of(text: &str) -> Option<u16> {
    let mut digits = String::new();
    for ch in text.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else {
            if digits.len() == 3
                && let Ok(n) = digits.parse::<u16>()
                && (400..=599).contains(&n)
            {
                return Some(n);
            }
            digits.clear();
        }
    }
    None
}

/// Maps a gateway admin error from turn submission into a structured
/// turn error, preserving the exact underlying message as `detail`.
fn turn_error_from_admin(e: &AdminError) -> TurnError {
    let detail = format!("admin error {}: {}", e.code, e.message);
    match e.code {
        -32602 => TurnError::new(
            "invalid_request",
            "The request was rejected as invalid.",
            detail,
            None,
        ),
        -32601 => TurnError::new(
            "not_found",
            "The requested soul or place was not found.",
            detail,
            None,
        ),
        _ => classify_turn_error(&detail),
    }
}

/// Classifies a free-text failure detail into a structured turn error.
fn classify_turn_error(detail: &str) -> TurnError {
    let lower = detail.to_ascii_lowercase();
    let status = upstream_status_of(detail);
    let has = |needle: &str| lower.contains(needle);
    if has("rate_limit") || has("rate limit") || has("429") || has("too many requests") {
        TurnError::new(
            "rate_limited",
            "The AI provider rate-limited the request. Wait a moment and try again.",
            detail,
            status.or(Some(429)),
        )
    } else if has("authentication")
        || has("unauthorized")
        || has("invalid api key")
        || has("invalid_api_key")
        || has("401")
    {
        TurnError::new(
            "provider_auth_failed",
            "The AI provider rejected the configured credentials. Check the API key in Settings \u{2192} AI Providers.",
            detail,
            status.or(Some(401)),
        )
    } else if has("403") || has("forbidden") || has("permission denied") {
        TurnError::new(
            "provider_forbidden",
            "The AI provider refused access (403). Check the API key and model permissions.",
            detail,
            status.or(Some(403)),
        )
    } else if has("404")
        || has("model not found")
        || (has("model") && has("not found"))
        || has("unknown model")
    {
        TurnError::new(
            "model_not_found",
            "The configured model was not found at the provider. Pick another model in Settings \u{2192} AI Providers.",
            detail,
            status.or(Some(404)),
        )
    } else if has("timeout") || has("timed out") || has("deadline") {
        TurnError::new(
            "provider_timeout",
            "The AI provider timed out before answering. Try again.",
            detail,
            status,
        )
    } else if has("invalid_output")
        || has("failed_wake")
        || has("unreadable")
        || has("invalid output")
    {
        TurnError::new(
            "invalid_model_output",
            "The AI provider returned an unreadable response, so nothing could be delivered.",
            detail,
            status,
        )
    } else if has("budget") {
        TurnError::new(
            "budget_exhausted",
            "The daily model budget is exhausted. Raise it in Settings or wait for the reset.",
            detail,
            status,
        )
    } else if has("cancelled") || has("canceled") {
        TurnError::new(
            "turn_cancelled",
            "The turn was cancelled before a reply was produced.",
            detail,
            status,
        )
    } else if has("final_delivery_failed") || has("delivery_refused") || has("delivery refused") {
        TurnError::new(
            "delivery_refused",
            "The reply was produced but delivery was refused.",
            detail,
            status,
        )
    } else if has("error sending request")
        || has("connection refused")
        || has("connection reset")
        || has("connection closed")
        || has("unexpected eof")
    {
        TurnError::new(
            "provider_connection_failed",
            "The connection to the AI provider was interrupted. Retry to continue.",
            detail,
            status,
        )
    } else if has("no_progress") {
        TurnError::new(
            "turn_failed",
            "The assistant could not make progress on the task.",
            detail,
            status,
        )
    } else if has("no connected body") || has("unknown_place") || has("owns target place") {
        TurnError::new(
            "place_not_routed",
            "No body is connected for this conversation place, so the reply could not be delivered.",
            detail,
            status,
        )
    } else if has("capability_not_supported") || has("does not support") || has("not supported") {
        TurnError::new(
            "capability_not_supported",
            "No connected body supports delivering this reply at this place.",
            detail,
            status,
        )
    } else if status.is_some_and(|s| s >= 500) || has("upstream") || has("server error") {
        TurnError::new(
            "upstream_error",
            "The AI provider failed with a server error. Try again shortly.",
            detail,
            status,
        )
    } else {
        TurnError::new(
            "turn_failed",
            "The assistant could not generate a response.",
            detail,
            status,
        )
    }
}

/// Extracts the structured cause of a silent turn from its event window:
/// model failure, refused/failed delivery receipt, door refusal, or a
/// withheld/silent decision. Place matching follows `caused_by` so
/// mis-addressed actions still attribute their receipts to this turn.
fn extract_turn_error(events: &[Value], place: &str) -> Option<TurnError> {
    let triggers: std::collections::HashSet<u64> = events
        .iter()
        .filter(|ev| {
            event_place(ev) == place && matches!(event_kind(ev).as_str(), "percept" | "thought")
        })
        .map(event_id_value)
        .filter(|id| *id != 0)
        .collect();
    let mut action_caps: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for ev in events {
        if event_kind(ev).eq_ignore_ascii_case("action")
            && let Some(aid) = detail_field(ev, "action_id").and_then(Value::as_str)
            && let Some(cap) = detail_field(ev, "capability_id").and_then(Value::as_str)
        {
            action_caps.insert(aid.to_owned(), cap.to_owned());
        }
    }
    let belongs = |ev: &Value| {
        event_place(ev) == place
            || event_place(ev).is_empty()
            || (!triggers.is_empty() && event_caused_by(ev).iter().any(|id| triggers.contains(id)))
    };
    for ev in events.iter().rev() {
        if !belongs(ev) {
            continue;
        }
        let kind = event_kind(ev).to_ascii_lowercase();
        match kind.as_str() {
            "failure" => {
                let Some(detail) = detail_field(ev, "detail")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .or_else(|| {
                        ev.get("payload").and_then(|p| {
                            let text = value_text(p);
                            (!text.trim().is_empty()).then_some(text)
                        })
                    })
                else {
                    continue;
                };
                let component = detail_field(ev, "component")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let combined = if component.is_empty() {
                    detail.clone()
                } else {
                    format!("{component}: {detail}")
                };
                return Some(classify_turn_error(&combined));
            }
            "receipt" => {
                let outcome = detail_field(ev, "outcome")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !outcome.eq_ignore_ascii_case("refused")
                    && !outcome.eq_ignore_ascii_case("failed")
                {
                    continue;
                }
                let action_id = detail_field(ev, "action_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let cap_id = action_caps
                    .get(action_id)
                    .map(String::as_str)
                    .or_else(|| detail_field(ev, "capability_id").and_then(Value::as_str))
                    .unwrap_or("");
                let reason_code = detail_field(ev, "reason_code")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let reason_detail = detail_field(ev, "detail")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let detail = match (reason_code.is_empty(), reason_detail.is_empty()) {
                    (true, true) => format!("delivery receipt outcome: {outcome}"),
                    (false, true) => reason_code.to_owned(),
                    (true, false) => reason_detail.to_owned(),
                    (false, false) => format!("{reason_code}: {reason_detail}"),
                };
                if !cap_id.is_empty() && cap_id != "chat.speak" {
                    let err = if reason_code == "tool_loop_brake" {
                        TurnError::new(
                            "doom_loop",
                            "Stopped repeating failing tool calls so you can review or adjust the approach.",
                            detail,
                            None,
                        )
                    } else {
                        TurnError::new(
                            "tool_failed",
                            format!("Tool '{cap_id}' failed during execution."),
                            detail,
                            None,
                        )
                    };
                    return Some(err);
                }
                let err = match reason_code {
                    "ERR_UNKNOWN_PLACE" => TurnError::new(
                        "place_not_routed",
                        "No body is connected for this conversation place, so the reply could not be delivered.",
                        detail,
                        None,
                    ),
                    "ERR_CAPABILITY_NOT_SUPPORTED" => TurnError::new(
                        "capability_not_supported",
                        "No connected body supports delivering this reply at this place.",
                        detail,
                        None,
                    ),
                    _ => TurnError::new(
                        "delivery_refused",
                        "The reply was produced but delivery was refused.",
                        detail,
                        None,
                    ),
                };
                return Some(err);
            }
            "doorverdict" | "door_verdict" => {
                let verdict = detail_field(ev, "verdict")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !verdict.to_ascii_lowercase().starts_with("refuse") {
                    continue;
                }
                let rule = detail_field(ev, "rule")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let detail = if rule.is_empty() {
                    verdict.to_owned()
                } else {
                    format!("{rule}: {verdict}")
                };
                if verdict.contains("budget_exhausted") {
                    return Some(TurnError::new(
                        "daily_token_budget_exhausted",
                        "Daily token budget reached. Raise your daily budget in Settings or wait for the daily reset.",
                        detail,
                        None,
                    ));
                }
                return Some(TurnError::new(
                    "door_refused",
                    "Action blocked by safety policy.",
                    detail,
                    None,
                ));
            }
            "withheld" => {
                let reason = detail_field(ev, "reason")
                    .and_then(Value::as_str)
                    .unwrap_or("withheld");
                if reason == "premature_speak_with_pending_tool" {
                    continue;
                }
                if reason == "daily_token_budget_exhausted" || reason == "budget_exhausted" {
                    return Some(TurnError::new(
                        "daily_token_budget_exhausted",
                        "Daily token budget reached. Raise your daily budget in Settings or wait for the daily reset.",
                        "daily_token_budget_exhausted",
                        None,
                    ));
                }
                return Some(TurnError::new(
                    "reply_withheld",
                    format!("The assistant withheld its reply ({reason})."),
                    reason.to_owned(),
                    None,
                ));
            }
            "decision" => {
                let outcome = detail_field(ev, "outcome")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if outcome.eq_ignore_ascii_case("silent") {
                    return Some(TurnError::new(
                        "empty_reply",
                        "The assistant chose not to reply to this message.",
                        "decision outcome: silent",
                        None,
                    ));
                }
                if outcome.eq_ignore_ascii_case("door_blocked") {
                    return Some(TurnError::new(
                        "door_refused",
                        "Action blocked by safety policy.",
                        "decision outcome: door_blocked",
                        None,
                    ));
                }
            }
            _ => {}
        }
    }
    None
}

async fn run_turn_driver(mut drv: TurnDriver) {
    let mut max_flush_start: Option<std::time::Instant> = None;
    while !drv.finished {
        if !drv.turns.contains_running(&drv.turn_id) {
            drv.finished = true;
            break;
        }
        drv.turns.heartbeat(&drv.turn_id, now_ms(&drv.owner));
        if (drv.result_rx.is_some() || drv.flushing_started_at.is_some())
            && let Some(preview) = drv.preview.as_mut()
        {
            match tokio::time::timeout(Duration::from_millis(30), preview.recv()).await {
                Ok(Some(PreviewEvent::Draft { text, .. })) => {
                    let is_fresh_step_draft = drv.current_draft.is_empty();
                    let suppress_repeat =
                        is_fresh_step_draft && text.trim() == drv.emitted_text.trim();
                    if suppress_repeat {
                        drv.last_activity_at = std::time::Instant::now();
                        if drv.flushing_started_at.is_some() {
                            drv.flushing_started_at = Some(std::time::Instant::now());
                        }
                        continue;
                    }
                    let suffix = if !drv.current_draft.is_empty() {
                        text.strip_prefix(&drv.current_draft)
                            .unwrap_or(&text)
                            .to_owned()
                    } else if !drv.emitted_text.is_empty()
                        && !drv.emitted_text.ends_with('\n')
                        && !text.starts_with('\n')
                    {
                        format!("\n\n{text}")
                    } else {
                        text.clone()
                    };
                    drv.current_draft = text.clone();
                    if !text.is_empty() {
                        drv.last_emitted_draft = text;
                    }
                    if !suffix.is_empty() {
                        drv.emitted_text.push_str(&suffix);
                        drv.publish(TurnEvent::Delta { text: suffix });
                    }
                    drv.last_activity_at = std::time::Instant::now();
                    if drv.flushing_started_at.is_some() {
                        drv.flushing_started_at = Some(std::time::Instant::now());
                    }
                    continue;
                }
                Ok(Some(PreviewEvent::Reasoning { text, .. })) => {
                    // Owner decision: show the model's real reasoning in the collapsed
                    // Thought disclosure. Reasoning is observer-only text, never tool
                    // payloads or secrets.
                    if !text.is_empty() {
                        drv.publish(TurnEvent::Thinking { text });
                    }
                    drv.last_activity_at = std::time::Instant::now();
                    if drv.flushing_started_at.is_some() {
                        drv.flushing_started_at = Some(std::time::Instant::now());
                    }
                    continue;
                }
                Ok(Some(PreviewEvent::Phase {
                    phase,
                    tool_name,
                    attempt,
                    detail,
                    ..
                })) => {
                    if phase == "retry" {
                        drv.current_draft.clear();
                    }
                    drv.publish(TurnEvent::Phase {
                        phase,
                        tool_name,
                        attempt: attempt.map(u64::from),
                        detail,
                    });
                    drv.last_activity_at = std::time::Instant::now();
                    if drv.flushing_started_at.is_some() {
                        drv.flushing_started_at = Some(std::time::Instant::now());
                    }
                    continue;
                }
                Ok(Some(call @ PreviewEvent::ModelCall { .. })) => {
                    // Usage attribution only; never counts as stream activity.
                    drv.record_model_call(&call);
                    continue;
                }
                Ok(Some(PreviewEvent::End { .. })) => {
                    if !drv.current_draft.is_empty() {
                        drv.last_emitted_draft = drv.current_draft.clone();
                    }
                    drv.current_draft.clear();
                }
                Ok(None) => drv.preview = None,
                Err(_) => {}
            }
        }

        if let Some(rx) = drv.result_rx.as_mut()
            && let Ok(result) = rx.try_recv()
        {
            drv.result_rx = None;
            match result {
                Ok(_) => {
                    let now = std::time::Instant::now();
                    drv.flushing_started_at = Some(now);
                    max_flush_start = Some(now);
                    if drv.poll_flush_step().await {
                        drv.finished = true;
                        drv.flushing_started_at = None;
                    }
                }
                Err(err) => {
                    drv.finished = true;
                    err.record(&drv.owner, &drv.place);
                    drv.drain_model_calls().await;
                    drv.publish(TurnEvent::Error {
                        payload: err.payload(),
                    });
                    drv.publish(TurnEvent::Done { ok: false });
                    drv.spawn_titler_if_needed();
                }
            }
            continue;
        }

        if let Some(flush_start) = drv.flushing_started_at {
            let prev_seen = drv.seen_window_events;
            if drv.poll_flush_step().await {
                drv.finished = true;
                drv.flushing_started_at = None;
                continue;
            }
            let now = std::time::Instant::now();
            if drv.seen_window_events > prev_seen || !drv.pending_tool_ids.is_empty() {
                drv.flushing_started_at = Some(now);
            }
            if drv.turns.is_parked(&drv.turn_id) {
                // A parked turn stays `requires_action` with its stream open; the flush
                // watchdog is held back until approval/question/background work resumes it.
                max_flush_start = Some(now);
                drv.flushing_started_at = Some(now);
                tokio::time::sleep(Duration::from_millis(350)).await;
                continue;
            }
            let hard_cap_elapsed =
                max_flush_start.is_some_and(|s| s.elapsed() >= CHAT_FLUSH_TIMEOUT * 5);
            if flush_start.elapsed() >= CHAT_FLUSH_TIMEOUT || hard_cap_elapsed {
                drv.finished = true;
                drv.flushing_started_at = None;
                let err = TurnError::new(
                    "provider_timeout",
                    "The assistant timed out before answering. Try again.",
                    format!(
                        "no reply recorded within {}s for this turn at {}",
                        CHAT_FLUSH_TIMEOUT.as_secs(),
                        drv.place
                    ),
                    None,
                );
                err.record(&drv.owner, &drv.place);
                drv.drain_model_calls().await;
                drv.publish(TurnEvent::Error {
                    payload: err.payload(),
                });
                drv.publish(TurnEvent::Done { ok: false });
                drv.spawn_titler_if_needed();
                continue;
            }
            tokio::time::sleep(CHAT_FLUSH_POLL).await;
            continue;
        }

        let stream_cap_elapsed = drv.started_at.elapsed() >= Duration::from_secs(600);
        if drv.result_rx.is_some()
            && (drv.last_activity_at.elapsed() >= CHAT_TURN_WATCHDOG || stream_cap_elapsed)
        {
            drv.result_rx = None;
            drv.finished = true;
            let err = TurnError::new(
                "provider_timeout",
                "The assistant timed out before answering. Try again.",
                format!(
                    "turn submission did not complete within {}s at {}",
                    CHAT_TURN_WATCHDOG.as_secs(),
                    drv.place
                ),
                None,
            );
            err.record(&drv.owner, &drv.place);
            drv.drain_model_calls().await;
            drv.publish(TurnEvent::Error {
                payload: err.payload(),
            });
            drv.publish(TurnEvent::Done { ok: false });
            drv.spawn_titler_if_needed();
            continue;
        }

        if drv.result_rx.is_none() && drv.flushing_started_at.is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Server closes a turn connection that saw no durable event for this long. The turn keeps
/// its status; clients reconnect with `?after=<last_seq>`.
const STREAM_IDLE_CLOSE: Duration = Duration::from_secs(10 * 60);

struct TurnSseState {
    turns: Arc<ActiveTurnRegistry>,
    owner: Arc<GatewayOwner>,
    initial: VecDeque<TurnEnvelope>,
    rx: Option<tokio::sync::broadcast::Receiver<TurnEnvelope>>,
    turn_id: Option<String>,
    last_sent: u64,
    last_durable_at: std::time::Instant,
    done: bool,
}

/// Only a terminal status (or a resync that already carries one) closes a turn stream;
/// parking for approval, questions, or background jobs keeps it open.
fn envelope_closes_stream(env: &TurnEnvelope) -> bool {
    match &env.ev {
        TurnEv::Status { status, .. } | TurnEv::Resync { status, .. } => status.is_terminal(),
        _ => false,
    }
}

impl TurnSseState {
    /// Next frame to send, handling lag with a `resync` and idle with a clean close.
    async fn next_frame(&mut self) -> Option<TurnEnvelope> {
        loop {
            if self.done {
                return None;
            }
            let env = if let Some(env) = self.initial.pop_front() {
                env
            } else {
                let remaining = STREAM_IDLE_CLOSE.saturating_sub(self.last_durable_at.elapsed());
                let rx = self.rx.as_mut()?;
                match tokio::time::timeout(remaining, rx.recv()).await {
                    Err(_) => return None,
                    Ok(Ok(env)) => env,
                    Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                        let attach = self
                            .turn_id
                            .as_deref()
                            .and_then(|id| self.turns.resubscribe(id, now_ms(&self.owner)));
                        if let Some(attach) = attach {
                            self.initial.extend(attach.initial);
                            self.rx = attach.rx;
                        }
                        continue;
                    }
                    Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => return None,
                }
            };
            if !env.turn_id.is_empty() {
                self.turn_id.get_or_insert_with(|| env.turn_id.clone());
            }
            let resync = matches!(env.ev, TurnEv::Resync { .. });
            if env.ev.is_durable() {
                if env.seq <= self.last_sent && !resync {
                    continue;
                }
                self.last_durable_at = std::time::Instant::now();
            }
            if resync || env.ev.is_durable() {
                self.last_sent = env.seq;
            }
            if envelope_closes_stream(&env) {
                self.done = true;
            }
            return Some(env);
        }
    }
}

fn turn_event_sse_stream(
    state: &AppState,
    initial: Vec<TurnEnvelope>,
    rx: Option<tokio::sync::broadcast::Receiver<TurnEnvelope>>,
) -> Response {
    let st = TurnSseState {
        turns: Arc::clone(&state.turns),
        owner: Arc::clone(&state.owner),
        initial: VecDeque::from(initial),
        rx,
        turn_id: None,
        last_sent: 0,
        last_durable_at: std::time::Instant::now(),
        done: false,
    };
    let stream = futures_util::stream::unfold(st, |mut st| async move {
        let env = st.next_frame().await?;
        Some((Ok::<Event, Infallible>(crate::sse::sse_envelope(&env)), st))
    });
    let mut resp = Sse::new(stream.boxed())
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response();
    resp.headers_mut().extend(headers_event_stream());
    resp
}

/// Frames for a turn that failed before it could start (no registry record exists).
fn pre_turn_failure_frames(
    place: &str,
    auto_title: Option<String>,
    err: &TurnError,
    now: u64,
) -> Vec<TurnEnvelope> {
    let mut frames = Vec::new();
    if let Some(title) = auto_title {
        frames.push(TurnEnvelope::new(
            "",
            0,
            now,
            TurnEv::SessionTitle {
                place: place.to_owned(),
                title,
            },
        ));
    }
    let mut part = Part::new(
        "notice:error",
        PartStatus::Error,
        PartBody::Notice {
            level: NoticeLevel::Error,
            code: Some(err.code.clone()),
            text: err.message.clone(),
        },
    );
    part.seq = 1;
    part.t0 = now;
    part.t1 = Some(now);
    frames.push(TurnEnvelope::new("", 1, now, TurnEv::PartUpsert { part }));
    frames.push(TurnEnvelope::new(
        "",
        2,
        now,
        TurnEv::Status {
            status: TurnStatus::Failed,
            reason: None,
            error: Some(TurnErrorInfo {
                code: err.code.clone(),
                message: err.message.clone(),
                detail: Some(err.detail.clone()),
                upstream_status: err.upstream_status,
            }),
        },
    ));
    frames
}

async fn chat_sse_response(
    state: &AppState,
    place: String,
    soul_id: String,
    text: String,
    auto_title: Option<String>,
    attachment_handle_ids: Vec<String>,
) -> Response {
    if needs_setup(&state.owner) {
        let err = TurnError::new(
            "no_provider",
            "No AI provider is configured yet. Open Settings \u{2192} AI Providers to add an API key.",
            "current provider is not configured (no API key set and not a keyless logged-in provider)",
            None,
        );
        err.record(&state.owner, &place);
        let frames = pre_turn_failure_frames(&place, auto_title, &err, now_ms(&state.owner));
        return turn_event_sse_stream(state, frames, None);
    }
    let gate = state.turns.place_gate(&soul_id, &place);
    if let Ok(place_guard) = gate.clone().try_lock_owned() {
        let (_, rx) = spawn_queued_or_immediate_turn(
            state.clone(),
            place,
            soul_id,
            text,
            auto_title,
            attachment_handle_ids,
            place_guard,
        )
        .await;
        return turn_event_sse_stream(state, Vec::new(), Some(rx));
    }

    // Active turn is in progress at `(soul_id, place)`: enqueue cleanly in FIFO order without
    // dropping input or clobbering the running turn (OpenCode v2 pending-input queue contract).
    let (queue_tx, queue_rx) = tokio::sync::broadcast::channel(128);
    let now = now_ms(&state.owner);
    let _ = queue_tx.send(TurnEnvelope::new(
        "",
        0,
        now,
        TurnEv::Activity {
            activity: Activity {
                kind: ActivityKind::Queued,
                label_key: "activity.queued".to_owned(),
                tool_name: None,
                part_id: None,
                since_ms: now,
                last_event_ms: now,
            },
        },
    ));
    let state_q = state.clone();
    tokio::spawn(async move {
        let place_guard = gate.lock_owned().await;
        let (turn_id, mut inner_rx) = spawn_queued_or_immediate_turn(
            state_q.clone(),
            place,
            soul_id,
            text,
            auto_title,
            attachment_handle_ids,
            place_guard,
        )
        .await;
        loop {
            match inner_rx.recv().await {
                Ok(env) => {
                    let closes = envelope_closes_stream(&env);
                    let _ = queue_tx.send(env);
                    if closes {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    let now = now_ms(&state_q.owner);
                    let Some(attach) = state_q.turns.resubscribe(&turn_id, now) else {
                        break;
                    };
                    for env in attach.initial {
                        let _ = queue_tx.send(env);
                    }
                    match attach.rx {
                        Some(rx) => inner_rx = rx,
                        None => break,
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    turn_event_sse_stream(state, Vec::new(), Some(queue_rx))
}

async fn spawn_queued_or_immediate_turn(
    state: AppState,
    place: String,
    soul_id: String,
    text: String,
    auto_title: Option<String>,
    attachment_handle_ids: Vec<String>,
    place_guard: tokio::sync::OwnedMutexGuard<()>,
) -> (String, tokio::sync::broadcast::Receiver<TurnEnvelope>) {
    let owner = Arc::clone(&state.owner);
    let started_ms = now_ms(&owner);
    let (turn_id, rx) = state.turns.start_turn_with_prompt(
        soul_id.clone(),
        place.clone(),
        started_ms,
        auto_title,
        text.clone(),
    );
    // Capture the pre-turn event count AFTER acquiring the per-place gate so prior turn's
    // assistant texts never leak into this turn's window.
    let start_total = all_events_for_soul(&owner, &soul_id)
        .await
        .map_or(0, |e| e.len());
    let preview = owner.handle().preview().subscribe_for_place(&place);
    let correlation = turn_id.clone();
    let (tx, result_rx) = tokio::sync::oneshot::channel::<Result<Value, TurnError>>();
    let owner_t = Arc::clone(&owner);
    let place_t = place.clone();
    let soul_t = soul_id.clone();
    let prompt_for_title = text.clone();
    tokio::spawn(async move {
        let res = owner_t
            .chat_turn_submit_with_id(
                &soul_t,
                &place_t,
                &text,
                &attachment_handle_ids,
                &correlation,
            )
            .await;
        let _ = tx.send(res.map_err(|e| turn_error_from_admin(&e)));
    });
    let cap_ui_meta = build_cap_ui_meta_map(&state);
    let now_inst = std::time::Instant::now();
    let turn_id_out = turn_id.clone();
    let driver = TurnDriver {
        turns: Arc::clone(&state.turns),
        sessions: Arc::clone(&state.sessions),
        turn_id,
        owner,
        data_dir: state.data_dir.clone(),
        soul_id,
        place,
        user_prompt: prompt_for_title,
        preview: Some(preview),
        result_rx: Some(result_rx),
        current_draft: String::new(),
        last_emitted_draft: String::new(),
        emitted_text: String::new(),
        start_total,
        seen_window_events: 0,
        pending_tool_ids: std::collections::HashSet::new(),
        held_tool_ids: std::collections::HashSet::new(),
        action_caps_by_id: std::collections::HashMap::new(),
        questions: Arc::clone(&state.questions),
        speeches: Default::default(),
        spoken: Default::default(),
        causal_ids: Default::default(),
        final_spoken: false,
        completed: false,
        failure: None,
        emitted_media_keys: std::collections::HashSet::new(),
        media_parts: 0,
        cap_ui_meta,
        working: crate::working_context::WorkingContext::default(),
        _place_guard: Some(place_guard),
        started_at: now_inst,
        last_activity_at: now_inst,
        flushing_started_at: None,
        finished: false,
    };
    tokio::spawn(run_turn_driver(driver));
    (turn_id_out, rx)
}

/// `GET /api/turns/metrics?since=<ms>[&soul_id=][&place=]`: one NDJSON line per terminal turn
/// (`{turn_id, soul_id, place, started_at, finished_at, status, metrics}`), oldest finish first.
/// Operator export for hypothesis analysis; the kit never calls it and it is not proxied.
pub async fn turn_metrics_export_handler(
    State(s): State<AppState>,
    Query(q): Query<Value>,
) -> Response {
    let text = |key: &str| q.get(key).and_then(Value::as_str).filter(|v| !v.is_empty());
    let since = text("since")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let (soul, place) = (text("soul_id"), text("place"));
    let mut body = String::new();
    for trace in s.turns.traces_since(since) {
        if soul.is_some_and(|v| trace.soul_id != v) || place.is_some_and(|v| trace.place != v) {
            continue;
        }
        let view = trace.view();
        let metrics = view.parts.iter().find_map(|p| match &p.body {
            PartBody::Metrics { metrics } => Some(metrics),
            _ => None,
        });
        let line = json!({
            "turn_id": trace.turn_id,
            "soul_id": trace.soul_id,
            "place": trace.place,
            "started_at": trace.started_at,
            "finished_at": trace.finished_at,
            "status": view.status,
            "metrics": metrics,
        });
        body.push_str(&line.to_string());
        body.push('\n');
    }
    let mut resp = (StatusCode::OK, body).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    resp
}

pub async fn active_turns_handler(State(s): State<AppState>) -> Response {
    ok_json(json!({ "turns": s.turns.list_active() }))
}

pub async fn turn_stream_handler(
    State(s): State<AppState>,
    Path(turn_id): Path<String>,
    Query(q): Query<Value>,
    headers: HeaderMap,
) -> Response {
    // Cursor: `?after=<seq>` (what the kit sends), else the standard SSE header.
    let after = q
        .get("after")
        .and_then(Value::as_str)
        .or_else(|| headers.get("last-event-id").and_then(|v| v.to_str().ok()))
        .and_then(|v| v.trim().parse::<u64>().ok());
    let Some(attach) = s.turns.reattach(&turn_id, after, now_ms(&s.owner)) else {
        return err_json(StatusCode::NOT_FOUND, "turn_not_found");
    };
    turn_event_sse_stream(&s, attach.initial, attach.rx)
}

fn headers_event_stream() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    h
}

/// `POST /api/turns/feedback`: records the user's A/B answer preference.
/// `a` = prefer this answer, `b` = prefer a different answer. This is
/// the learning signal shared with the control plane (which mirrors it
/// into its own telemetry for optimization); persistence failure is
/// surfaced, never silently swallowed.
pub async fn feedback_handler(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let raw = body
        .get("choice")
        .or_else(|| body.get("preference"))
        .or_else(|| body.get("rating"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let choice = match raw.trim().to_lowercase().as_str() {
        "a" | "prefer_a" | "up" | "positive" | "good" => "a",
        "b" | "prefer_b" | "down" | "negative" | "bad" => "b",
        _ => return err_json(StatusCode::BAD_REQUEST, "invalid_choice"),
    };
    let subject = if let Some(hosted) = &s.hosted {
        crate::hosted::bearer_token(&headers)
            .and_then(|t| hosted.verify(t).ok())
            .map(|id| id.subject)
            .unwrap_or_default()
    } else {
        "owner".to_string()
    };
    let opt_str = |key: &str| body.get(key).and_then(Value::as_str).map(ToOwned::to_owned);
    let mut record = serde_json::Map::new();
    record.insert("choice".to_string(), json!(choice));
    record.insert("subject".to_string(), json!(subject));
    for key in ["turn_id", "message_id", "soul_id", "model", "provider"] {
        if let Some(v) = opt_str(key) {
            record.insert(key.to_string(), json!(v));
        }
    }
    if let Some(comment) = body.get("comment").and_then(Value::as_str) {
        record.insert(
            "comment".to_string(),
            json!(comment.chars().take(500).collect::<String>()),
        );
    }
    if let Err(e) = crate::hosted::record_feedback(&s.data_dir, &Value::Object(record)) {
        crate::hosted::record_telemetry(
            &s.data_dir,
            "feedback_store_failed",
            json!({"choice": choice}),
        );
        return err_json(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    crate::hosted::record_telemetry(&s.data_dir, "feedback_recorded", json!({"choice": choice}));
    ok_json(json!({ "ok": true, "choice": choice }))
}

pub async fn chat_handler(
    State(s): State<AppState>,
    Path(place): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let text = body
        .get("text")
        .or_else(|| body.get("message"))
        .or_else(|| body.get("content"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let Some(raw_text) = text.filter(|t| !t.trim().is_empty()) else {
        return err_json(StatusCode::BAD_REQUEST, "missing_text");
    };
    let is_concierge = place == CONCIERGE_PLACE;
    let Some(soul_id) = (if let Some(explicit) = body.get("soul_id").and_then(Value::as_str) {
        if is_concierge || s.owner.soul_routable_known(explicit) {
            Some(explicit.to_owned())
        } else {
            None
        }
    } else {
        resolve_soul_for_place(&s.owner, &place)
    }) else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    if let Some(resp) = reject_if_model_not_entitled(&s, &body) {
        return resp;
    }

    let now_ms = s.owner.handle().clock().now().as_millis();
    let max_eid = all_events_for_soul(&s.owner, &soul_id)
        .await
        .ok()
        .and_then(|evs| {
            evs.iter()
                .filter(|ev| event_place(ev) == place)
                .map(event_id_value)
                .max()
        })
        .unwrap_or(0);
    let auto_title = {
        let mut meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
        meta.touch(&place, now_ms);
        if max_eid > 0 {
            meta.mark_read_event(&place, max_eid);
        }
        let cur = meta.title_for(&place).map(str::trim);
        let needs_auto = !is_concierge
            && matches!(cur, None | Some("") | Some("Chat baru") | Some("New chat"))
            || cur == Some(place.as_str());
        if needs_auto {
            if let Some(derived) = derive_session_title(&raw_text) {
                meta.set_auto_title(&place, &derived);
                Some(derived)
            } else {
                None
            }
        } else {
            None
        }
    };

    // Reference attachment handles (or stage non-PDF files into workspace
    // `.uploads/` via generic Waist-2 `workspace.stage_blob` when available).
    let mut text = raw_text;
    let can_stage_workspace = s
        .owner
        .has_live_capability("workspace.stage_blob", Some(&soul_id));
    let actor_str = s.owner.owner_actor().as_str().to_owned();
    let mut attachment_handle_ids: Vec<String> = Vec::new();
    if let Some(handles) = body.get("attachments").and_then(Value::as_array) {
        let att_meta: Vec<(String, Option<(String, String)>)> = {
            let meta_map = s.attachment_meta.lock().unwrap_or_else(|e| e.into_inner());
            handles
                .iter()
                .filter_map(|h| {
                    h.as_str()
                        .or_else(|| h.get("handle").and_then(Value::as_str))
                        .map(|id| {
                            let info = meta_map.get(id).map(|m| {
                                let fname = m
                                    .get("filename")
                                    .and_then(Value::as_str)
                                    .unwrap_or("upload")
                                    .to_owned();
                                let mime = m
                                    .get("mime_type")
                                    .and_then(Value::as_str)
                                    .unwrap_or("application/octet-stream")
                                    .to_owned();
                                (fname, mime)
                            });
                            (id.to_owned(), info)
                        })
                })
                .collect()
        };
        attachment_handle_ids = att_meta.iter().map(|(id, _)| id.clone()).collect();
        for (id, info) in att_meta {
            let staged_line = if let Some((ref filename, ref mime)) = info
                && can_stage_workspace
                && !mime.starts_with("image/")
                && mime != "application/pdf"
                && !filename.to_ascii_lowercase().ends_with(".pdf")
            {
                let res = s
                    .owner
                    .invoke_body_capability(
                        "workspace.stage_blob",
                        json!({
                            "blob_ref": id,
                            "filename": filename,
                            "actor": actor_str,
                        }),
                        Some(&soul_id),
                    )
                    .await;
                if let Ok(val) = map_workspace_artifact_receipt(res)
                    && let Some(staged_path) = val.get("staged_path").and_then(Value::as_str)
                {
                    let safe_name = sanitize_attachment_filename(filename).replace('"', "");
                    Some(format!(
                        "\n[staged_workspace_file: path=\"{staged_path}\" filename=\"{safe_name}\" mime=\"{mime}\" handle=\"{id}\"]"
                    ))
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(line) = staged_line {
                text.push_str(&line);
            } else if let Some((ref filename, ref mime)) = info {
                let safe_name = sanitize_attachment_filename(filename).replace('"', "");
                text.push_str(&format!(
                    "\n[attachment:{id} filename=\"{safe_name}\" mime=\"{mime}\"]"
                ));
            } else {
                text.push_str(&format!("\n[attachment:{id}]"));
            }
        }
    }
    chat_sse_response(&s, place, soul_id, text, auto_title, attachment_handle_ids).await
}

pub async fn cancel_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
    let soul = resolve_soul_for_place(&s.owner, &place).unwrap_or_else(|| soul_from_place(&place));
    if s.owner.soul_routable_known(&soul) {
        let turn_id = s.turns.active_turn_id_for_place(&soul, &place);
        if let Some(tid) = &turn_id {
            // Pending question cards settle as `cancelled` when the turn turns terminal.
            let _ = s.questions.cancel_for_turn(tid);
        }
        let cancelled = s
            .turns
            .cancel_active_for_place(&soul, &place, now_ms(&s.owner));
        let reasoning_cancelled = s
            .owner
            .turn_cancel_soul(Some(&soul))
            .ok()
            .and_then(|v| v.get("cancelled").and_then(Value::as_bool))
            .unwrap_or(false);
        if let Some(tid) = &turn_id {
            // Mark the logical turn terminal so parked approvals, questions or
            // background jobs cannot wake it after the user stopped it.
            let _ = s.owner.turn_cancel_by_id(&soul, tid).await;
        }
        ok_json(json!({ "cancelled": cancelled || reasoning_cancelled }))
    } else {
        ok_json(s.owner.turn_cancel())
    }
}

pub async fn regenerate_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
    let Some(soul) = resolve_soul_for_place(&s.owner, &place) else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    // Cleanly cancel any lingering active turn on this soul/place before
    // submitting a retry so prior timeouts/stalls never contend for the turn lock.
    let stale_turn_id = s.turns.active_turn_id_for_place(&soul, &place);
    if let Some(tid) = &stale_turn_id {
        // Pending question cards settle as `cancelled` when the turn turns terminal.
        let _ = s.questions.cancel_for_turn(tid);
    }
    let cancelled_reg = s
        .turns
        .cancel_active_for_place(&soul, &place, now_ms(&s.owner));
    let cancelled_owner = if s.owner.soul_routable_known(&soul) {
        s.owner
            .turn_cancel_soul(Some(&soul))
            .ok()
            .and_then(|v| v.get("cancelled").and_then(Value::as_bool))
            .unwrap_or(false)
    } else {
        s.owner
            .turn_cancel()
            .get("cancelled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    if let Some(tid) = &stale_turn_id
        && s.owner.soul_routable_known(&soul)
    {
        let _ = s.owner.turn_cancel_by_id(&soul, tid).await;
    }
    if cancelled_reg || cancelled_owner {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let events = match all_events_for_soul(&s.owner, &soul).await {
        Ok(e) => e,
        Err(e) => return admin_err(&e),
    };
    let max_eid = events
        .iter()
        .filter(|ev| event_place(ev) == place)
        .map(event_id_value)
        .max()
        .unwrap_or(0);
    if max_eid > 0 {
        let mut meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
        meta.mark_read_event(&place, max_eid);
    }
    let owner_actor = s.owner.owner_actor().as_str().to_owned();
    let messages = messages_from_events(&events, &place, &owner_actor);
    let traces = s.turns.traces_for_place(&place);
    let last_user = messages
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .and_then(|m| m.get("text").and_then(Value::as_str).map(ToOwned::to_owned))
        .or_else(|| {
            traces
                .iter()
                .rev()
                .find(|tr| !tr.user_text.trim().is_empty())
                .map(|tr| tr.user_text.clone())
        });
    let Some(last_user) = last_user else {
        return err_json(StatusCode::BAD_REQUEST, "no_user_message_to_regenerate");
    };
    chat_sse_response(&s, place, soul, last_user, None, Vec::new()).await
}

// ---------------------------------------------------------------- attachments

fn attachment_kind(mime: &str) -> &'static str {
    if mime.starts_with("image/") {
        "image"
    } else if mime.starts_with("audio/") {
        "audio"
    } else if mime.starts_with("video/") {
        "video"
    } else {
        "file"
    }
}

fn sanitize_attachment_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("upload").trim();
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && *c != '"' && *c != '\'')
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "upload".to_owned()
    } else {
        trimmed.chars().take(180).collect()
    }
}

fn encode_attachment_handle_uri(handle: &str) -> String {
    handle.replace('%', "%25").replace(':', "%3A")
}

fn decode_percent_once(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn decode_attachment_handle_param(raw: &str) -> Option<String> {
    let mut decoded = decode_percent_once(raw)?;
    if decoded.contains('%')
        && let Some(second) = decode_percent_once(&decoded)
    {
        decoded = second;
    }
    let trimmed = decoded.trim();
    if !trimmed.starts_with("att:")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.bytes().any(|b| b.is_ascii_control() || b == b' ')
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn enrich_message_attachments(s: &AppState, messages: &mut [Value]) {
    let owner_scope = s.owner.owner_actor().as_str().to_owned();
    let meta_map = s.attachment_meta.lock().unwrap_or_else(|e| e.into_inner());
    let store = s.attachments.lock().unwrap_or_else(|e| e.into_inner());
    for msg in messages {
        let Some(atts) = msg.get_mut("attachments").and_then(Value::as_array_mut) else {
            continue;
        };
        for att in atts {
            let Some(obj) = att.as_object_mut() else {
                continue;
            };
            let handle = obj
                .get("handle")
                .or_else(|| obj.get("handle_id"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_default();
            if handle.is_empty() {
                continue;
            }
            let cached = meta_map.get(&handle);
            let stored = store.get_scoped_metadata("web", &handle).or_else(|| {
                if handle.starts_with(&format!("att:{owner_scope}:")) {
                    store.get_scoped_metadata(&owner_scope, &handle)
                } else {
                    None
                }
            });
            let existing_name = obj
                .get("filename")
                .and_then(Value::as_str)
                .filter(|n| !n.is_empty() && !n.starts_with("att:"));
            if existing_name.is_none()
                && let Some(fname) = cached
                    .and_then(|m| m.get("filename").and_then(Value::as_str))
                    .or_else(|| stored.as_ref().and_then(|(f, _)| f.as_deref()))
            {
                obj.insert("filename".to_owned(), json!(fname));
            }
            if obj.get("mime_type").and_then(Value::as_str).is_none()
                && let Some(mime) = cached
                    .and_then(|m| m.get("mime_type").and_then(Value::as_str))
                    .or_else(|| stored.as_ref().and_then(|(_, m)| m.as_deref()))
            {
                obj.insert("mime_type".to_owned(), json!(mime));
                obj.insert("kind".to_owned(), json!(attachment_kind(mime)));
            }
            if obj.get("size_bytes").is_none()
                && let Some(sz) = cached.and_then(|m| m.get("size_bytes"))
            {
                obj.insert("size_bytes".to_owned(), sz.clone());
            }
            obj.entry("url".to_owned()).or_insert_with(|| {
                json!(format!(
                    "/api/attachments/{}",
                    encode_attachment_handle_uri(&handle)
                ))
            });
        }
    }
}

pub async fn attachment_post_handler(State(s): State<AppState>, mut mp: Multipart) -> Response {
    while let Some(field) = match mp.next_field().await {
        Ok(f) => f,
        Err(e) => return err_json(StatusCode::BAD_REQUEST, &format!("multipart_error:{e}")),
    } {
        if field.name() != Some("file") {
            continue;
        }
        let filename = sanitize_attachment_filename(field.file_name().unwrap_or("upload"));
        let mime = field
            .content_type()
            .unwrap_or("application/octet-stream")
            .to_owned();
        let bytes = match field.bytes().await {
            Ok(b) => b,
            Err(e) => return err_json(StatusCode::BAD_REQUEST, &format!("read_error:{e}")),
        };
        if bytes.len() > MAX_UPLOAD_ATTACHMENT_BYTES {
            return err_json(StatusCode::PAYLOAD_TOO_LARGE, "attachment_too_large");
        }
        let now = s.owner.handle().clock().now();
        let actor = s.owner.owner_actor().clone();
        let size = bytes.len() as u64;
        let slot = upload_modality_slot_for_mime(&mime).unwrap_or(ModalitySlot::SensorBlob);
        let result: Result<monoharness_protocol::AttachmentHandle, (StatusCode, String)> = {
            let mut store = s.attachments.lock().unwrap_or_else(|e| e.into_inner());
            if bytes.len() <= MAX_INLINE_ATTACHMENT_BYTES {
                store
                    .ingest_inline_bytes_named(
                        "web",
                        &actor,
                        None,
                        slot,
                        &bytes,
                        now,
                        Some(&filename),
                        Some(&mime),
                    )
                    .map_err(|e| match e {
                        monoharness_gateway::AttachmentCustodyError::InlineLimitExceeded {
                            ..
                        } => (
                            StatusCode::PAYLOAD_TOO_LARGE,
                            "attachment_too_large".to_owned(),
                        ),
                        other => (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("custody_error:{other}"),
                        ),
                    })
            } else {
                let params = BlobPutParams {
                    headers: Waist2Headers::new("web-upload"),
                    sha256: sha256_hex(&bytes),
                    byte_len: size,
                    inline_bytes: Some(OpaquePayload::from_bytes(bytes.to_vec())),
                };
                match store.put_staged_blob(Some("web"), params, now) {
                    Ok(staged) => store
                        .promote_staged_blob_named(
                            &staged.blob_ref,
                            "web",
                            &actor,
                            None,
                            slot,
                            now,
                            Some(&filename),
                            Some(&mime),
                        )
                        .map_err(|e| {
                            (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                format!("custody_error:{e}"),
                            )
                        }),
                    Err(e) => Err((
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("custody_error:{e}"),
                    )),
                }
            }
        };
        return match result {
            Ok(handle) => {
                let meta = json!({
                    "filename": filename, "mime_type": mime, "size_bytes": size,
                    "kind": attachment_kind(&mime),
                });
                s.attachment_meta
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(handle.handle_id.clone(), meta);
                ok_json(json!({
                    "handle": handle.handle_id,
                    "filename": filename,
                    "mime_type": mime,
                    "size_bytes": size,
                    "kind": attachment_kind(&mime),
                    "url": format!("/api/attachments/{}", encode_attachment_handle_uri(&handle.handle_id)),
                }))
            }
            Err((status, msg)) => err_json(status, &msg),
        };
    }
    err_json(StatusCode::BAD_REQUEST, "missing_file_field")
}

pub async fn attachment_get_handler(
    State(s): State<AppState>,
    Path(raw_handle): Path<String>,
) -> Response {
    let Some(handle) = decode_attachment_handle_param(&raw_handle) else {
        return err_json(StatusCode::BAD_REQUEST, "invalid_attachment_handle");
    };
    let now = s.owner.handle().clock().now();
    let owner_scope = s.owner.owner_actor().as_str().to_owned();
    let (bytes_res, stored_meta) = {
        let mut store = s.attachments.lock().unwrap_or_else(|e| e.into_inner());
        match store.fetch_scoped_bytes("web", &handle, now) {
            Ok(data) => (Ok(data), store.get_scoped_metadata("web", &handle)),
            Err(monoharness_gateway::AttachmentCustodyError::NotFound { .. })
                if handle.starts_with(&format!("att:{owner_scope}:")) =>
            {
                let res = store.fetch_scoped_bytes(&owner_scope, &handle, now);
                let meta = store.get_scoped_metadata(&owner_scope, &handle);
                (res, meta)
            }
            Err(e) => (Err(e), None),
        }
    };
    match bytes_res {
        Ok(data) => {
            let cached = s
                .attachment_meta
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&handle)
                .cloned();
            let mime = cached
                .as_ref()
                .and_then(|m| m.get("mime_type"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| stored_meta.as_ref().and_then(|(_, m)| m.clone()))
                .unwrap_or_else(|| "application/octet-stream".to_owned());
            let filename = cached
                .as_ref()
                .and_then(|m| m.get("filename"))
                .and_then(Value::as_str)
                .map(sanitize_attachment_filename)
                .or_else(|| {
                    stored_meta
                        .as_ref()
                        .and_then(|(f, _)| f.as_deref().map(sanitize_attachment_filename))
                });
            let mut builder = Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, &mime)
                .header("x-content-type-options", "nosniff")
                .header(header::CONTENT_LENGTH, data.len().to_string());
            if let Some(ref fname) = filename {
                let disp = if mime.starts_with("image/")
                    || mime.starts_with("audio/")
                    || mime.starts_with("video/")
                    || mime == "application/pdf"
                {
                    "inline"
                } else {
                    "attachment"
                };
                builder = builder.header(
                    header::CONTENT_DISPOSITION,
                    format!("{disp}; filename=\"{fname}\""),
                );
            }
            builder
                .body(axum::body::Body::from(Bytes::from(data)))
                .unwrap_or_else(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal"))
        }
        Err(monoharness_gateway::AttachmentCustodyError::NotFound { .. }) => {
            err_json(StatusCode::NOT_FOUND, "attachment_not_found")
        }
        Err(_) => err_json(StatusCode::NOT_FOUND, "attachment_not_found"),
    }
}

// ---------------------------------------------------------------- artifacts

/// Whether a live connected Waist-2 body currently advertises `artifact.list`
/// (the Gateway-first single source of truth for workspace-owned artifacts).
/// When the workspace plugin is off or disconnected, this is `false` and all
/// artifact routes fail closed without falling back to `web_artifacts.json`.
fn workspace_plugin_enabled(s: &AppState, soul: Option<&str>) -> bool {
    s.owner.has_live_capability("artifact.list", soul)
}

fn map_workspace_artifact_receipt(
    res: Result<Receipt, AdminError>,
) -> Result<Value, (StatusCode, String)> {
    let receipt = match res {
        Ok(r) => r,
        Err(err) if err.code == ERR_CAPABILITY_UNAVAILABLE => {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "workspace_plugin_unavailable".to_owned(),
            ));
        }
        Err(err) => return Err((StatusCode::BAD_GATEWAY, err.message)),
    };
    match receipt.outcome {
        ReceiptOutcome::Done => {
            serde_json::from_str::<Value>(receipt.detail.as_deref().unwrap_or("{}")).map_err(|_| {
                (
                    StatusCode::BAD_GATEWAY,
                    "invalid_workspace_response".to_owned(),
                )
            })
        }
        ReceiptOutcome::Refused
        | ReceiptOutcome::Failed
        | ReceiptOutcome::Held
        | ReceiptOutcome::Unknown => {
            let (status, code) = match receipt.reason_code.as_deref() {
                Some("ERR_NOT_FOUND") => (StatusCode::NOT_FOUND, "artifact_not_found"),
                Some("ERR_PATH_OUTSIDE_SANDBOX") => {
                    (StatusCode::BAD_REQUEST, "path_outside_sandbox")
                }
                Some("ERR_INVALID_ARGS") => (StatusCode::BAD_REQUEST, "invalid_args"),
                Some("ERR_QUOTA_EXCEEDED") => (StatusCode::INSUFFICIENT_STORAGE, "quota_exceeded"),
                Some("ERR_FILE_TOO_LARGE") => (StatusCode::PAYLOAD_TOO_LARGE, "file_too_large"),
                Some(other) => (StatusCode::BAD_GATEWAY, other),
                None => (StatusCode::BAD_GATEWAY, "workspace_plugin_failed"),
            };
            Err((status, code.to_owned()))
        }
    }
}

pub async fn artifacts_list_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let soul = q.get("soul_id").and_then(Value::as_str);
    let place = q.get("place").and_then(Value::as_str);
    if !workspace_plugin_enabled(&s, soul) {
        return ok_json(json!({
            "artifacts": [],
            "surface": "workspace",
            "workspace_plugin_enabled": false,
        }));
    }
    let mut payload = serde_json::Map::new();
    if let Some(sid) = soul {
        payload.insert("soul_id".to_owned(), json!(sid));
    }
    if let Some(pl) = place {
        payload.insert("place".to_owned(), json!(pl));
    }
    match s
        .owner
        .invoke_body_capability("artifact.list", Value::Object(payload), soul)
        .await
    {
        Err(err) if err.code == ERR_CAPABILITY_UNAVAILABLE => ok_json(json!({
            "artifacts": [],
            "surface": "workspace",
            "workspace_plugin_enabled": false,
        })),
        res => match map_workspace_artifact_receipt(res) {
            Ok(val) => {
                let artifacts = val.get("artifacts").cloned().unwrap_or_else(|| json!([]));
                ok_json(json!({
                    "artifacts": artifacts,
                    "surface": "workspace",
                    "workspace_plugin_enabled": true,
                }))
            }
            Err((status, code)) => err_json(status, &code),
        },
    }
}

fn build_artifact_write_payload(id: Option<&str>, body: &Value) -> serde_json::Map<String, Value> {
    let mut payload = serde_json::Map::new();
    if let Some(id_val) = id.filter(|s| !s.trim().is_empty()) {
        payload.insert("id".to_owned(), json!(id_val));
    } else if let Some(val) = body.get("id").and_then(Value::as_str) {
        payload.insert("id".to_owned(), json!(val));
    }
    for key in [
        "title",
        "content",
        "mime_type",
        "soul_id",
        "origin",
        "bundle_kind",
        "entry_file",
        "workspace_dir",
    ] {
        if let Some(val) = body.get(key).and_then(Value::as_str) {
            payload.insert(key.to_owned(), json!(val));
        }
    }
    if let Some(src) = body
        .get("source_path")
        .or_else(|| body.get("path"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        payload.insert("source_path".to_owned(), json!(src));
    }
    if let Some(files) = body.get("files").filter(|v| v.is_array()) {
        payload.insert("files".to_owned(), files.clone());
    }
    if let Some(pinned) = body.get("pinned").and_then(Value::as_bool) {
        payload.insert("pinned".to_owned(), json!(pinned));
    }
    if let Some(kind) = body
        .get("kind")
        .or_else(|| body.get("type"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        payload.insert("kind".to_owned(), json!(kind));
    }
    if let Some(place) = body
        .get("place")
        .or_else(|| body.get("session_place"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        payload.insert("place".to_owned(), json!(place));
    }
    payload
}

pub async fn artifacts_create_handler(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let soul = body.get("soul_id").and_then(Value::as_str);
    let payload = build_artifact_write_payload(None, &body);
    let res = s
        .owner
        .invoke_body_capability("artifact.write", Value::Object(payload), soul)
        .await;
    match map_workspace_artifact_receipt(res) {
        Ok(mut created) => {
            if let Some(obj) = created.as_object_mut() {
                obj.entry("surface".to_owned())
                    .or_insert_with(|| json!("workspace"));
            }
            (StatusCode::CREATED, Json(created)).into_response()
        }
        Err((status, code)) => err_json(status, &code),
    }
}

pub async fn artifacts_put_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let soul = body.get("soul_id").and_then(Value::as_str);
    let payload = build_artifact_write_payload(Some(&id), &body);
    let res = s
        .owner
        .invoke_body_capability("artifact.write", Value::Object(payload), soul)
        .await;
    match map_workspace_artifact_receipt(res) {
        Ok(mut updated) => {
            if let Some(obj) = updated.as_object_mut() {
                obj.entry("surface".to_owned())
                    .or_insert_with(|| json!("workspace"));
            }
            ok_json(updated)
        }
        Err((status, code)) => err_json(status, &code),
    }
}

pub async fn artifacts_save_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<Value>>,
) -> Response {
    let body_val = body.map_or(Value::Null, |Json(v)| v);
    let soul = body_val.get("soul_id").and_then(Value::as_str);
    let mut payload = serde_json::Map::new();
    payload.insert("id".to_owned(), json!(id));
    payload.insert("origin".to_owned(), json!("saved"));
    if let Some(title) = body_val
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        payload.insert("title".to_owned(), json!(title));
    }
    if let Some(pinned) = body_val.get("pinned").and_then(Value::as_bool) {
        payload.insert("pinned".to_owned(), json!(pinned));
    }
    if let Some(sid) = soul {
        payload.insert("soul_id".to_owned(), json!(sid));
    }
    let res = s
        .owner
        .invoke_body_capability("artifact.write", Value::Object(payload), soul)
        .await;
    match map_workspace_artifact_receipt(res) {
        Ok(mut saved) => {
            if let Some(obj) = saved.as_object_mut() {
                obj.entry("surface".to_owned())
                    .or_insert_with(|| json!("workspace"));
            }
            ok_json(saved)
        }
        Err((status, code)) => err_json(status, &code),
    }
}

pub async fn artifacts_get_handler(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    let res = s
        .owner
        .invoke_body_capability("artifact.get", json!({ "id": id }), None)
        .await;
    match map_workspace_artifact_receipt(res) {
        Ok(v) => ok_json(v),
        Err((status, code)) => err_json(status, &code),
    }
}

pub async fn artifacts_patch_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let soul = body.get("soul_id").and_then(Value::as_str);
    let title = body.get("title").and_then(Value::as_str);
    let pinned = body.get("pinned").and_then(Value::as_bool);
    let origin = body.get("origin").and_then(Value::as_str);
    if title.is_none() && pinned.is_none() && origin.is_none() {
        return err_json(StatusCode::BAD_REQUEST, "missing_patch_fields");
    }
    let mut latest: Option<Value> = None;
    if let Some(orig) = origin {
        let mut p = serde_json::Map::new();
        p.insert("id".to_owned(), json!(id));
        p.insert("origin".to_owned(), json!(orig));
        if let Some(sid) = soul {
            p.insert("soul_id".to_owned(), json!(sid));
        }
        let res = s
            .owner
            .invoke_body_capability("artifact.write", Value::Object(p), soul)
            .await;
        match map_workspace_artifact_receipt(res) {
            Ok(v) => latest = Some(v),
            Err((status, code)) => return err_json(status, &code),
        }
    }
    if let Some(title) = title {
        let res = s
            .owner
            .invoke_body_capability("artifact.rename", json!({ "id": id, "title": title }), soul)
            .await;
        match map_workspace_artifact_receipt(res) {
            Ok(v) => latest = Some(v),
            Err((status, code)) => return err_json(status, &code),
        }
    }
    if let Some(pinned) = pinned {
        let res = s
            .owner
            .invoke_body_capability("artifact.pin", json!({ "id": id, "pinned": pinned }), soul)
            .await;
        match map_workspace_artifact_receipt(res) {
            Ok(v) => latest = Some(v),
            Err((status, code)) => return err_json(status, &code),
        }
    }
    ok_json(latest.unwrap_or_else(|| json!({ "ok": true })))
}

pub async fn artifacts_delete_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    let soul = q.get("soul_id").and_then(Value::as_str);
    let res = s
        .owner
        .invoke_body_capability("artifact.delete", json!({ "id": id }), soul)
        .await;
    match map_workspace_artifact_receipt(res) {
        Ok(v) => ok_json(v),
        Err((status, code)) => err_json(status, &code),
    }
}

pub async fn artifacts_version_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let mut payload = serde_json::Map::new();
    payload.insert("id".to_owned(), json!(id));
    payload.insert(
        "content".to_owned(),
        json!(body.get("content").and_then(Value::as_str).unwrap_or("")),
    );
    for key in ["mime_type", "title"] {
        if let Some(val) = body.get(key).and_then(Value::as_str) {
            payload.insert(key.to_owned(), json!(val));
        }
    }
    if let Some(kind) = body
        .get("kind")
        .or_else(|| body.get("type"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        payload.insert("kind".to_owned(), json!(kind));
    }
    let res = s
        .owner
        .invoke_body_capability("artifact.version", Value::Object(payload), None)
        .await;
    match map_workspace_artifact_receipt(res) {
        Ok(v) => ok_json(v),
        Err((status, code)) => err_json(status, &code),
    }
}

fn decode_base64_bytes(input: &str) -> Result<Vec<u8>, ()> {
    let mut out = Vec::with_capacity((input.len() / 4) * 3);
    let mut buf = 0u32;
    let mut bits = 0u8;
    let mut padding = 0u8;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            padding += 1;
            continue;
        }
        if padding > 0 {
            return Err(());
        }
        let val = match b {
            b'A'..=b'Z' => u32::from(b - b'A'),
            b'a'..=b'z' => u32::from(b - b'a' + 26),
            b'0'..=b'9' => u32::from(b - b'0' + 52),
            b'+' => 62,
            b'/' => 63,
            _ => return Err(()),
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    if padding > 2 {
        return Err(());
    }
    Ok(out)
}

fn parse_single_byte_range(header_val: &str, total_len: usize) -> Result<(usize, usize), ()> {
    if total_len == 0 {
        return Err(());
    }
    let spec = header_val.trim().strip_prefix("bytes=").ok_or(())?.trim();
    if spec.is_empty() || spec.contains(',') {
        return Err(());
    }
    let (start_s, end_s) = spec.split_once('-').ok_or(())?;
    let start_s = start_s.trim();
    let end_s = end_s.trim();
    if start_s.is_empty() {
        let suffix: usize = end_s.parse().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        let start = total_len.saturating_sub(suffix);
        return Ok((start, total_len - 1));
    }
    let start: usize = start_s.parse().map_err(|_| ())?;
    if start >= total_len {
        return Err(());
    }
    let end = if end_s.is_empty() {
        total_len - 1
    } else {
        let parsed: usize = end_s.parse().map_err(|_| ())?;
        if parsed < start {
            return Err(());
        }
        parsed.min(total_len - 1)
    };
    Ok((start, end))
}

fn sanitize_download_filename(path: &str) -> String {
    let base = path.rsplit(['/', '\\']).next().unwrap_or("file");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '"' | '\\') {
                '_'
            } else {
                c
            }
        })
        .collect();
    if cleaned.is_empty() {
        "file".to_owned()
    } else {
        cleaned
    }
}

/// `GET /api/workspace/file?path=<relpath>&soul_id=<opt>&plugin_id=<opt>&download=<0|1>`:
/// streams a workspace file via Waist-2 `workspace.read_binary` with HTTP `Range` (`206`)
/// support for video/audio seeking and optional `Content-Disposition: attachment` download.
pub async fn workspace_file_get_handler(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<Value>,
) -> Response {
    let Some(rel_path) = q
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(ToOwned::to_owned)
    else {
        return err_json(StatusCode::BAD_REQUEST, "invalid_path");
    };
    let soul_id = q
        .get("soul_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned);
    if let Some(sid) = &soul_id
        && !s.owner.soul_routable_known(sid)
    {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    }
    let _plugin_id = q
        .get("plugin_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let as_download = q
        .get("download")
        .and_then(Value::as_str)
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

    let owner_actor = s.owner.owner_actor().clone();
    let soul_part = soul_id.as_deref().unwrap_or("soul");
    let place = monoharness_protocol::PlaceId::new(format!("web:{soul_part}"));
    let cfg = s.owner.config_snapshot();
    if let Some(rbac) = &cfg.rbac
        && let monoharness_valve::RbacDecision::Deny { .. } = rbac.evaluate(
            &owner_actor,
            &owner_actor,
            Some(&place),
            "workspace.read_binary",
        )
    {
        return err_json(StatusCode::FORBIDDEN, "denied");
    }

    let res = s
        .owner
        .invoke_body_capability(
            "workspace.read_binary",
            json!({ "path": rel_path }),
            soul_id.as_deref(),
        )
        .await;
    let val = match map_workspace_artifact_receipt(res) {
        Ok(v) => v,
        Err((status, code)) => return err_json(status, &code),
    };
    let Some(b64) = val.get("content_base64").and_then(Value::as_str) else {
        return err_json(StatusCode::BAD_GATEWAY, "invalid_workspace_response");
    };
    let Ok(bytes) = decode_base64_bytes(b64) else {
        return err_json(StatusCode::BAD_GATEWAY, "invalid_workspace_response");
    };
    let detected_mime = val
        .get("mime")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            mime_guess::from_path(&rel_path)
                .first_or_octet_stream()
                .essence_str()
                .to_owned()
        });
    let filename = sanitize_download_filename(&rel_path);
    let disposition = if as_download {
        format!("attachment; filename=\"{filename}\"")
    } else {
        format!("inline; filename=\"{filename}\"")
    };
    let total = bytes.len();

    let (status, body_bytes, content_range) = if let Some(range_hdr) =
        headers.get(header::RANGE).and_then(|v| v.to_str().ok())
    {
        match parse_single_byte_range(range_hdr, total) {
            Ok((start, end)) => (
                StatusCode::PARTIAL_CONTENT,
                Bytes::copy_from_slice(&bytes[start..=end]),
                Some(format!("bytes {start}-{end}/{total}")),
            ),
            Err(()) => {
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{total}"))
                    .header(header::ACCEPT_RANGES, "bytes")
                    .body(axum::body::Body::empty())
                    .unwrap_or_else(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal"));
            }
        }
    } else {
        (StatusCode::OK, Bytes::from(bytes), None)
    };

    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, detected_mime.as_str())
        .header(header::CONTENT_DISPOSITION, disposition)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::CONTENT_LENGTH, body_bytes.len().to_string())
        .header("x-content-type-options", "nosniff");
    if let Some(cr) = content_range {
        builder = builder.header(header::CONTENT_RANGE, cr);
    }
    if !as_download && (detected_mime.contains("html") || detected_mime.contains("svg")) {
        builder = builder.header(header::CONTENT_SECURITY_POLICY, "sandbox");
    }
    builder
        .body(axum::body::Body::from(body_bytes))
        .unwrap_or_else(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal"))
}

// ---------------------------------------------------------------- config / providers

pub async fn config_schema_handler(State(s): State<AppState>) -> Response {
    ok_json(s.owner.config_schema())
}

/// Effective `[valve]` state for the WebUI approval-preset selector: the
/// live gateway snapshot overlaid with the soul's own valve patch (soul
/// scope), so the UI can reflect the active preset truthfully instead of
/// guessing from the raw TOML text `config.get` returns.
fn valve_projection(owner: &GatewayOwner, soul_config: Option<&Value>) -> Value {
    let cfg = owner.config_snapshot();
    let mut valve = json!({
        "mode": cfg.valve.mode,
        "max_chain_wakes": cfg.valve.max_chain_wakes,
        "guest_access": cfg.valve.guest_access,
        "cedar_abac": cfg.valve.cedar_abac,
        "line2_scope": cfg.valve.line2_scope,
        "taint_blocking": cfg.valve.taint_blocking,
        "pending_approval": cfg.valve.pending_approval,
        "budget_guard": cfg.valve.budget_guard,
        "chain_brake": cfg.valve.chain_brake,
        "quiet_hours": cfg.valve.quiet_hours,
        "quiet_hours_start": cfg.valve.quiet_hours_start,
        "quiet_hours_end": cfg.valve.quiet_hours_end,
        "proactive_cap": cfg.valve.proactive_cap,
    });
    if let Some(patch) = soul_config
        .and_then(|c| c.get("valve"))
        .and_then(Value::as_object)
        && let Some(obj) = valve.as_object_mut()
    {
        for (key, value) in patch {
            obj.insert(key.clone(), value.clone());
        }
    }
    valve
}

pub async fn config_get_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let mut params = serde_json::Map::new();
    let queried_soul = q
        .get("soul_id")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_SOUL_ID);
    if let Some(sid) = q.get("soul_id").and_then(Value::as_str) {
        params.insert("soul_id".to_owned(), json!(sid));
    }
    let stats_map = s.owner.all_souls_memory_stats().await.ok();
    match s.owner.config_get_soul(&Value::Object(params)) {
        Ok(mut v) => {
            let soul_config = v.get("soul_config").cloned();
            let valve = valve_projection(&s.owner, soul_config.as_ref());
            if let Some(obj) = v.as_object_mut() {
                obj.insert("valve".to_owned(), valve);
                obj.insert(
                    "web".to_owned(),
                    json!({ "dictation": s.owner.config_snapshot().web.dictation }),
                );
                if let Some(stats) = stats_map.as_ref().and_then(|m| m.get(queried_soul)) {
                    inject_memory_stats(obj, stats);
                }
            }
            ok_json(v)
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn config_patch_handler(
    State(s): State<AppState>,
    Query(q): Query<Value>,
    Json(body): Json<Value>,
) -> Response {
    if let Some(resp) = reject_if_model_not_entitled(&s, &body) {
        return resp;
    }
    let soul_id = q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty());
    match soul_id {
        None | Some(DEFAULT_SOUL_ID) => match s.owner.config_apply(&body).await {
            Ok(report) => ok_json(json!({ "ok": true, "reload": report })),
            Err(e) => admin_err(&e),
        },
        Some(sid) => {
            let epoch = s
                .owner
                .config_get_soul(&json!({ "soul_id": sid }))
                .ok()
                .and_then(|v| v.get("epoch").and_then(Value::as_u64));
            let mut params = json!({ "soul_id": sid, "config_patch": body });
            if let Some(epoch) = epoch {
                params["expected_epoch"] = json!(epoch);
            }
            match s.owner.souls_update(&params) {
                Ok(v) => ok_json(json!({ "ok": true, "soul": v })),
                Err(e) => admin_err(&e),
            }
        }
    }
}

fn mark_provider_discovery_needed(s: &AppState, id: &str) {
    s.provider_discovery_attempted
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(id);
}

fn should_attempt_auto_discovery(s: &AppState, id: &str) -> bool {
    s.provider_discovery_attempted
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id.to_owned())
}

fn reject_if_provider_managed(s: &AppState, id: &str) -> Option<Response> {
    if s.owner.is_provider_managed(id) {
        Some(err_code_json(
            StatusCode::FORBIDDEN,
            "provider_managed",
            &format!("provider '{id}' is managed and cannot be modified or deleted"),
        ))
    } else {
        None
    }
}

pub async fn providers_list_handler(State(s): State<AppState>) -> Response {
    match s.owner.providers_list() {
        Ok(mut v) => {
            let current_provider = v
                .get("current")
                .and_then(|c| c.get("provider"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let mut to_discover: Vec<(usize, String, bool)> = Vec::new();
            if let Some(rows) = v.get_mut("providers").and_then(Value::as_array_mut) {
                for (idx, row) in rows.iter_mut().enumerate() {
                    let Some(obj) = row.as_object_mut() else {
                        continue;
                    };
                    let key_set = obj.get("key_set").and_then(Value::as_bool).unwrap_or(false);
                    let logged_in = obj
                        .get("logged_in")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                    let managed = obj.get("managed").and_then(Value::as_bool).unwrap_or(false);
                    let configured = key_set || logged_in;
                    obj.insert("key_set".to_owned(), json!(key_set));
                    obj.insert("logged_in".to_owned(), json!(logged_in));
                    obj.insert("configured".to_owned(), json!(configured));
                    if let Some(id) = obj.get("id").and_then(Value::as_str).map(ToOwned::to_owned) {
                        let is_current = current_provider.as_deref() == Some(id.as_str());
                        obj.insert("current".to_owned(), json!(is_current));
                        let cached = s.owner.models_discover(&id, false).await.ok();
                        let models_vec = cached
                            .as_ref()
                            .and_then(|c| c.get("models"))
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let model_count = models_vec.len();
                        let fetched_at_ms = cached
                            .as_ref()
                            .and_then(|c| c.get("fetched_at_ms"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        obj.insert("model_count".to_owned(), json!(model_count));
                        if !models_vec.is_empty() || managed {
                            obj.insert("models".to_owned(), json!(models_vec));
                        }
                        if model_count == 0
                            && fetched_at_ms == 0
                            && (configured || is_current || managed)
                            && (enabled || managed)
                            && should_attempt_auto_discovery(&s, &id)
                        {
                            to_discover.push((idx, id, managed));
                        }
                    }
                }
                if !to_discover.is_empty() {
                    let results = futures_util::future::join_all(to_discover.into_iter().map(
                        |(idx, id, managed)| {
                            let state = s.clone();
                            async move {
                                let res = tokio::time::timeout(
                                    Duration::from_millis(2000),
                                    state.owner.models_discover(&id, true),
                                )
                                .await;
                                match res {
                                    Ok(Ok(fresh)) => {
                                        let models = fresh
                                            .get("models")
                                            .and_then(Value::as_array)
                                            .cloned()
                                            .unwrap_or_default();
                                        if models.is_empty() && managed {
                                            // Managed relays can still be warming up on first boot;
                                            // allow the next settings load to retry discovery.
                                            mark_provider_discovery_needed(&state, &id);
                                        }
                                        Some((idx, models))
                                    }
                                    Err(_) => {
                                        if managed {
                                            mark_provider_discovery_needed(&state, &id);
                                        }
                                        let bg_owner = Arc::clone(&state.owner);
                                        tokio::spawn(async move {
                                            let _ = bg_owner.models_discover(&id, true).await;
                                        });
                                        None
                                    }
                                    Ok(Err(_)) => {
                                        if managed {
                                            mark_provider_discovery_needed(&state, &id);
                                        }
                                        None
                                    }
                                }
                            }
                        },
                    ))
                    .await;
                    for (idx, models) in results.into_iter().flatten() {
                        if let Some(obj) = rows.get_mut(idx).and_then(Value::as_object_mut) {
                            obj.insert("model_count".to_owned(), json!(models.len()));
                            obj.insert("models".to_owned(), json!(models));
                        }
                    }
                }
            }
            if s.hosted.is_some() {
                crate::hosted::filter_provider_models(&s.tenant_policy.snapshot(), &mut v);
            }
            ok_json(v)
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn provider_secret_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if let Some(resp) = reject_if_provider_managed(&s, &id) {
        return resp;
    }
    let Some(api_key) = body
        .get("api_key")
        .or_else(|| body.get("key"))
        .and_then(Value::as_str)
    else {
        return err_json(StatusCode::BAD_REQUEST, "missing_api_key");
    };
    mark_provider_discovery_needed(&s, &id);
    match s.owner.secrets_set(&id, api_key).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn provider_toggle_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<Value>>,
) -> Response {
    if let Some(resp) = reject_if_provider_managed(&s, &id) {
        return resp;
    }
    let explicit = body.and_then(|Json(v)| v.get("enabled").and_then(Value::as_bool));
    mark_provider_discovery_needed(&s, &id);
    match s.owner.provider_toggle(&id, explicit).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn provider_update_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if let Some(resp) = reject_if_provider_managed(&s, &id) {
        return resp;
    }
    mark_provider_discovery_needed(&s, &id);
    match s.owner.provider_update(&id, &body).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn provider_delete_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if let Some(resp) = reject_if_provider_managed(&s, &id) {
        return resp;
    }
    match s.owner.provider_delete(&id).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn provider_custom_create_handler(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    match s.owner.provider_create_custom(&body).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn models_list_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let provider_filter = q
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let refresh = refresh_requested(&q);
    let listed = match s.owner.providers_list() {
        Ok(v) => v,
        Err(e) => return admin_err(&e),
    };
    let providers = listed
        .get("providers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut all_models: Vec<Value> = Vec::new();
    for p in providers {
        let Some(id) = p.get("id").and_then(Value::as_str).map(ToOwned::to_owned) else {
            continue;
        };
        if let Some(want) = provider_filter
            && want != id
        {
            continue;
        }
        let enabled = p.get("enabled").and_then(Value::as_bool).unwrap_or(false);
        let current = p.get("current").and_then(Value::as_bool).unwrap_or(false);
        let managed = p.get("managed").and_then(Value::as_bool).unwrap_or(false);
        let key_set = p.get("key_set").and_then(Value::as_bool).unwrap_or(false);
        let logged_in = p.get("logged_in").and_then(Value::as_bool).unwrap_or(false);
        let configured = key_set || logged_in;
        if provider_filter.is_none() && !enabled && !current && !managed && !configured {
            continue;
        }
        let provider_label = p
            .get("display_name")
            .and_then(Value::as_str)
            .or_else(|| p.get("label").and_then(Value::as_str))
            .unwrap_or(&id)
            .to_owned();
        let res = if refresh {
            s.owner.models_discover(&id, true).await
        } else {
            let cached = s.owner.models_discover(&id, false).await;
            match cached {
                Ok(c) => {
                    let empty = c.get("fetched_at_ms").and_then(Value::as_u64).unwrap_or(0) == 0
                        || c.get("models")
                            .and_then(Value::as_array)
                            .is_none_or(Vec::is_empty);
                    if empty
                        && (configured || current || managed || enabled)
                        && should_attempt_auto_discovery(&s, &id)
                    {
                        match tokio::time::timeout(
                            Duration::from_millis(2000),
                            s.owner.models_discover(&id, true),
                        )
                        .await
                        {
                            Ok(Ok(fresh))
                                if !fresh
                                    .get("models")
                                    .and_then(Value::as_array)
                                    .is_none_or(Vec::is_empty) =>
                            {
                                Ok(fresh)
                            }
                            _ => {
                                // Do not permanently poison retry if first discovery failed/timed out.
                                s.provider_discovery_attempted
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(&id);
                                Ok(c)
                            }
                        }
                    } else {
                        Ok(c)
                    }
                }
                Err(e) => Err(e),
            }
        };
        let discovered_models = res
            .ok()
            .and_then(|disc| disc.get("models").and_then(Value::as_array).cloned())
            .filter(|m| !m.is_empty())
            .or_else(|| p.get("models").and_then(Value::as_array).cloned())
            .filter(|m| !m.is_empty())
            .or_else(|| fallback_models_for_provider(&s.owner, &id, &p, current));
        if let Some(models) = discovered_models {
            for m in models {
                let mut row = m.clone();
                if let Some(obj) = row.as_object_mut() {
                    obj.entry("provider".to_owned())
                        .or_insert_with(|| json!(id));
                    obj.insert("provider_label".to_owned(), json!(provider_label));
                }
                all_models.push(row);
            }
        }
    }
    ok_json(json!({ "models": all_models }))
}

pub async fn models_preferences_get_handler(State(s): State<AppState>) -> Response {
    ok_json(s.owner.models_preferences_get())
}

pub async fn models_preferences_put_handler(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    match s.owner.models_preferences_put(&body).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn provider_test_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let api_key = body.get("api_key").and_then(Value::as_str);
    let ephemeral_key = api_key.is_some_and(|k| !k.trim().is_empty());
    match s.owner.providers_test(&id, api_key).await {
        Ok(mut v) => {
            // Warm the discovery cache with the stored credentials so the
            // next models read is served from cache. A caller-supplied
            // (unsaved) key must not overwrite cached discovery.
            let warmed = v.get("ok").and_then(Value::as_bool) == Some(true)
                && !ephemeral_key
                && s.owner.models_discover(&id, true).await.is_ok();
            if let Some(obj) = v.as_object_mut() {
                obj.insert("discovery_warmed".to_owned(), json!(warmed));
            }
            ok_json(v)
        }
        Err(e) => admin_err(&e),
    }
}

fn refresh_requested(q: &Value) -> bool {
    let truthy = |v: Option<&Value>| match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => {
            matches!(s.to_ascii_lowercase().as_str(), "1" | "true" | "yes")
        }
        _ => false,
    };
    truthy(q.get("refresh")) || truthy(q.get("force"))
}

pub async fn provider_models_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    let cached = match s.owner.models_discover(&id, false).await {
        Ok(v) => v,
        Err(e) => return admin_err(&e),
    };
    let empty_cache = cached
        .get("fetched_at_ms")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        == 0
        || cached
            .get("models")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty);
    if !refresh_requested(&q) && !empty_cache {
        return ok_json(cached);
    }
    // Explicit refresh (`?refresh=1` / `?force=1`) or an empty cache:
    // discover live so callers never stick on `{"models":[],"fetched_at_ms":0}`.
    match s.owner.models_discover(&id, true).await {
        Ok(v) => ok_json(v),
        Err(_) => ok_json(cached),
    }
}

// ---------------------------------------------------------------- plugins / marketplace

/// Honest wire status for a plugin: `"running"` only with evidence (a live
/// pid or a connected body), `"error"` for failed/needs-setup states and
/// for a `running` claim without evidence, `"stopped"` otherwise.
fn plugin_status(state: &str, pid: Option<u32>, body_connected: bool) -> &'static str {
    match state {
        "running" if pid.is_some() || body_connected => "running",
        "running" => "error",
        "failed" | "needs_setup" => "error",
        "running_elsewhere" => "running",
        _ => "stopped",
    }
}

fn enrich_web_plugin_entry(s: &AppState, obj: &mut serde_json::Map<String, Value>) {
    let Some(id) = obj.get("id").and_then(Value::as_str).map(ToOwned::to_owned) else {
        return;
    };
    let manifest = crate::plugin_ui::resolve_plugin_manifest_in_state(s, &id);
    let existing_display = obj
        .get("display_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned);
    let fallback_humanized = monoharness_gateway::friendly_plugin_label(&id, None);
    let resolved_display = match (
        existing_display,
        manifest.as_ref().and_then(|m| m.display_name.as_ref()),
    ) {
        (Some(existing), Some(m_name)) if existing == fallback_humanized => m_name.clone(),
        (Some(existing), _) => existing,
        (None, Some(m_name)) => m_name.clone(),
        (None, None) => fallback_humanized,
    };
    obj.insert("display_name".to_owned(), Value::String(resolved_display));

    let visual = crate::plugin_ui::resolve_plugin_visual_in_state(s, &id);
    let has_file_icon = matches!(
        crate::plugin_ui::resolve_plugin_icon_in_state(s, &id),
        monoharness_gateway::PluginIconResolution::Valid(_)
    );
    let has_icon = has_file_icon || visual.icon_svg.is_some();
    obj.insert("has_icon".to_owned(), Value::Bool(has_icon));
    obj.insert(
        "icon_url".to_owned(),
        if has_icon {
            Value::String(format!("/api/plugins/{id}/icon"))
        } else {
            Value::Null
        },
    );
    if !obj.contains_key("icon_svg") || obj.get("icon_svg").is_some_and(Value::is_null) {
        obj.insert("icon_svg".to_owned(), json!(visual.icon_svg));
    }
    obj.insert(
        "assistant_scope".to_owned(),
        Value::String(visual.assistant_scope.as_str().to_owned()),
    );
    if !visual.config_schema.is_empty()
        || !obj.contains_key("config_schema")
        || obj
            .get("config_schema")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
    {
        obj.insert("config_schema".to_owned(), json!(visual.config_schema));
    }
    if !visual.capability_meta.is_empty()
        || !obj.contains_key("capability_meta")
        || obj
            .get("capability_meta")
            .and_then(Value::as_object)
            .is_some_and(serde_json::Map::is_empty)
    {
        obj.insert("capability_meta".to_owned(), json!(visual.capability_meta));
    }
    let managed = s.owner.is_plugin_managed(&id);
    obj.entry("managed".to_owned())
        .or_insert(Value::Bool(managed));
    obj.entry("runtime_managed_lifecycle".to_owned())
        .or_insert(Value::Bool(false));
    let info = s.owner.supervisor().info(&id);
    let state = obj
        .get("state")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| info.as_ref().map(|i| i.state.as_str().to_owned()))
        .unwrap_or_default();
    let body_connected = info.as_ref().is_some_and(|i| {
        i.body_id.as_ref().is_some_and(|bid| {
            s.owner
                .handle()
                .router()
                .is_body_connected(&monoharness_protocol::BodyId::new(bid))
        })
    });
    let pid = info.as_ref().and_then(|i| i.pid);
    obj.insert(
        "status".to_owned(),
        Value::String(plugin_status(&state, pid, body_connected).to_owned()),
    );
    // Generic pairing capability signal (no product hardcoding): any plugin
    // whose supervisor `needs` includes `pairing` gets the pairing UI.
    let needs: Vec<String> = info.as_ref().map_or_else(Vec::new, |i| i.needs.clone());
    obj.insert("needs".to_owned(), json!(needs));
    obj.insert(
        "needs_pairing".to_owned(),
        Value::Bool(needs.iter().any(|n| n == "pairing")),
    );
}

fn enrich_web_marketplace_entry(s: &AppState, obj: &mut serde_json::Map<String, Value>) {
    let Some(id) = obj.get("id").and_then(Value::as_str).map(ToOwned::to_owned) else {
        return;
    };
    let manifest = crate::plugin_ui::resolve_plugin_manifest_in_state(s, &id);
    let existing_display = obj
        .get("display_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned);
    let resolved_display = existing_display
        .or_else(|| manifest.and_then(|m| m.display_name))
        .unwrap_or_else(|| monoharness_gateway::friendly_plugin_label(&id, None));
    obj.insert("display_name".to_owned(), Value::String(resolved_display));

    let existing_icon_svg = obj
        .get("icon_svg")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let visual = crate::plugin_ui::resolve_plugin_visual_in_state(s, &id);
    let resolved_icon_svg = visual
        .icon_svg
        .clone()
        .or(existing_icon_svg)
        .or_else(|| monoharness_gateway::official_plugin_icon_svg(&id).map(ToOwned::to_owned));
    let has_file_icon = matches!(
        crate::plugin_ui::resolve_plugin_icon_in_state(s, &id),
        monoharness_gateway::PluginIconResolution::Valid(_)
    );
    let has_icon = has_file_icon || resolved_icon_svg.is_some();
    obj.insert(
        "icon_url".to_owned(),
        if has_icon {
            Value::String(format!("/api/plugins/{id}/icon"))
        } else {
            Value::Null
        },
    );
    obj.insert("icon_svg".to_owned(), json!(resolved_icon_svg));
    obj.insert(
        "assistant_scope".to_owned(),
        Value::String(visual.assistant_scope.as_str().to_owned()),
    );
    obj.insert("config_schema".to_owned(), json!(visual.config_schema));
}

fn opt_soul_id(q: &Value) -> Option<&str> {
    q.get("soul_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

fn reject_if_plugin_managed(s: &AppState, id: &str) -> Option<Response> {
    if s.owner.is_plugin_managed(id) {
        Some(err_code_json(
            StatusCode::FORBIDDEN,
            "plugin_managed",
            &format!(
                "plugin '{id}' is managed and cannot be stopped, restarted, disabled, or removed"
            ),
        ))
    } else {
        None
    }
}

pub async fn plugins_list_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let soul_id = opt_soul_id(&q);
    match s.owner.plugins_list_soul(soul_id) {
        Ok(mut v) => {
            if let Some(arr) = v.get_mut("plugins").and_then(Value::as_array_mut) {
                for item in arr {
                    if let Some(obj) = item.as_object_mut() {
                        enrich_web_plugin_entry(&s, obj);
                    }
                }
            }
            ok_json(v)
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn marketplace_handler(State(s): State<AppState>) -> Response {
    match s.owner.marketplace_catalog() {
        Ok(mut v) => {
            for key in ["entries", "online_plugins"] {
                if let Some(arr) = v.get_mut(key).and_then(Value::as_array_mut) {
                    for item in arr {
                        if let Some(obj) = item.as_object_mut() {
                            enrich_web_marketplace_entry(&s, obj);
                        }
                    }
                }
            }
            ok_json(v)
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn plugins_install_handler(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let Some(target) = body
        .get("id")
        .or_else(|| body.get("plugin_id"))
        .or_else(|| body.get("repo"))
        .and_then(Value::as_str)
    else {
        return err_json(StatusCode::BAD_REQUEST, "missing_plugin_id");
    };
    let version = body.get("version").and_then(Value::as_str);
    let explicit_from_source = body.get("from_source").and_then(Value::as_bool);
    let from_source = explicit_from_source.unwrap_or(false);
    if version.is_none()
        && explicit_from_source != Some(true)
        && !monoharness_gateway::looks_like_github_target(target)
        && let Some((bin_path, _, _)) = monoharness_gateway::discover_plugin_command_on_disk(target)
    {
        let enable_override = body.get("enabled").and_then(Value::as_bool);
        match s
            .owner
            .register_local_plugin_install(target, &bin_path, enable_override)
            .await
        {
            Ok(v) => return ok_json(v),
            Err(e) => return admin_err(&e),
        }
    }
    match s
        .owner
        .marketplace_install(target, version, from_source, false)
        .await
    {
        Ok(v) => ok_json(v),
        Err(e) if explicit_from_source.is_none() && is_install_404_error(&e) => {
            match s
                .owner
                .marketplace_install(target, version, true, false)
                .await
            {
                Ok(mut v) => {
                    if let Some(obj) = v.as_object_mut() {
                        obj.insert("fallback_from_source".to_owned(), json!(true));
                    }
                    ok_json(v)
                }
                Err(fallback_err) => plugin_install_err(&fallback_err),
            }
        }
        Err(e) => plugin_install_err(&e),
    }
}

fn is_install_404_error(e: &AdminError) -> bool {
    let msg = e.message.as_str();
    let lower = msg.to_ascii_lowercase();
    e.code == -32601
        || msg.contains("HTTP 404")
        || msg.contains("no release asset")
        || lower.contains("no prebuilt release")
        || lower.contains("not found")
}

fn plugin_install_err(e: &AdminError) -> Response {
    if e.code == -32602 {
        return admin_err(e);
    }
    let msg = e.message.as_str();
    let status = if is_install_404_error(e) {
        StatusCode::NOT_FOUND
    } else if msg.contains("download failed for")
        || msg.contains("failed to read response body")
        || msg.contains("invalid GitHub release JSON")
        || msg.contains("git clone")
        || msg.contains("HTTP 4")
        || msg.contains("HTTP 5")
    {
        StatusCode::BAD_GATEWAY
    } else {
        return admin_err(e);
    };
    let hint = if status == StatusCode::NOT_FOUND {
        "No matching prebuilt GitHub release asset was found; try installing with from_source: true or verify the plugin repository/version."
    } else {
        "Check network connectivity and GitHub/source accessibility, then retry plugin installation."
    };
    (
        status,
        Json(json!({
            "error": e.message,
            "error_code": "plugin_install_failed",
            "code": e.code,
            "reason": e.message,
            "hint": hint,
        })),
    )
        .into_response()
}

async fn plugin_action(s: &AppState, id: &str, action: &str, soul_id: Option<&str>) -> Response {
    match s.owner.plugins_action_soul(action, id, soul_id).await {
        Ok(()) => ok_json(json!({ "ok": true, "id": id, "action": action })),
        Err(e) => admin_err(&e),
    }
}

pub async fn plugin_start_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    plugin_action(&s, &id, "start", opt_soul_id(&q)).await
}
pub async fn plugin_stop_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    if let Some(resp) = reject_if_plugin_managed(&s, &id) {
        return resp;
    }
    plugin_action(&s, &id, "stop", opt_soul_id(&q)).await
}
pub async fn plugin_restart_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    if let Some(resp) = reject_if_plugin_managed(&s, &id) {
        return resp;
    }
    plugin_action(&s, &id, "restart", opt_soul_id(&q)).await
}

pub async fn plugin_enable_true_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    let soul_id = opt_soul_id(&q);
    if soul_id.is_none()
        && crate::plugin_ui::resolve_plugin_visual_in_state(&s, &id).assistant_scope
            == AssistantScope::PerAssistant
    {
        return err_code_json(
            StatusCode::BAD_REQUEST,
            "plugin_scope_per_assistant_only",
            &format!(
                "plugin '{id}' has per_assistant scope and cannot be enabled globally without ?soul_id=<id>"
            ),
        );
    }
    match s.owner.plugin_set_enabled_soul(&id, true, soul_id).await {
        Ok(()) => ok_json(json!({ "ok": true, "id": id, "enabled": true, "soul_id": soul_id })),
        Err(e) => admin_err(&e),
    }
}
pub async fn plugin_enable_false_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    if let Some(resp) = reject_if_plugin_managed(&s, &id) {
        return resp;
    }
    let soul_id = opt_soul_id(&q);
    match s.owner.plugin_set_enabled_soul(&id, false, soul_id).await {
        Ok(()) => ok_json(json!({ "ok": true, "id": id, "enabled": false, "soul_id": soul_id })),
        Err(e) => admin_err(&e),
    }
}

pub async fn plugin_remove_handler(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    if let Some(resp) = reject_if_plugin_managed(&s, &id) {
        return resp;
    }
    match s.owner.plugin_remove(&id).await {
        Ok(report) => ok_json(json!({ "ok": true, "id": id, "removed": true, "reload": report })),
        Err(e) => admin_err(&e),
    }
}

pub async fn plugin_config_get_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    match s.owner.plugin_config_get(&id, opt_soul_id(&q)) {
        Ok(mut v) => {
            let visual = crate::plugin_ui::resolve_plugin_visual_in_state(&s, &id);
            if !visual.config_schema.is_empty()
                && let Some(obj) = v.as_object_mut()
            {
                obj.insert("config_schema".to_owned(), json!(visual.config_schema));
            }
            ok_json(v)
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn plugin_config_put_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
    Json(body): Json<Value>,
) -> Response {
    let mut patch = match body.get("config").and_then(Value::as_object) {
        Some(obj) => obj.clone(),
        None => match body.as_object() {
            Some(obj) => obj.clone(),
            None => return err_json(StatusCode::BAD_REQUEST, "plugin_config_must_be_object"),
        },
    };
    patch.remove("soul_id");
    match s
        .owner
        .plugin_config_set(&id, &patch, opt_soul_id(&q))
        .await
    {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

struct PairStream {
    owner: Arc<GatewayOwner>,
    plugin_id: String,
    ticks: u32,
    last_state: String,
}

pub async fn plugin_pair_handler(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    let stream = futures_util::stream::unfold(
        PairStream {
            owner: Arc::clone(&s.owner),
            plugin_id: id,
            ticks: 0,
            last_state: String::new(),
        },
        |mut st| async move {
            if st.ticks == u32::MAX {
                return None;
            }
            if st.ticks >= 120 {
                st.ticks = u32::MAX;
                let ev = sse_event(
                    "done",
                    &json!({ "ok": false, "error": "pairing_timed_out", "plugin_id": st.plugin_id }),
                );
                return Some((Ok::<Event, Infallible>(ev), st));
            }
            st.ticks += 1;
            tokio::time::sleep(Duration::from_millis(500)).await;
            let info = st.owner.supervisor().info(&st.plugin_id);
            let state = info
                .as_ref()
                .map(|i| {
                    serde_json::to_value(i.state)
                        .ok()
                        .and_then(|v| v.as_str().map(ToOwned::to_owned))
                        .unwrap_or_else(|| format!("{:?}", i.state))
                })
                .unwrap_or_else(|| "unknown".to_owned());
            // Generic pairing surface for ANY plugin that declares a pairing
            // need (supervisor `needs` carries `pairing`): the stream emits
            // readiness state only; a plugin that wants an interactive
            // QR/code exchange renders it in its own UI section fed by
            // `system.interaction_request`. No product name appears here.
            let needs: Vec<String> = info.as_ref().map(|i| i.needs.clone()).unwrap_or_default();
            let needs_pairing = needs.iter().any(|n| n == "pairing");
            if state == "running" {
                let ev = sse_event(
                    "done",
                    &json!({
                        "ok": true, "plugin_id": st.plugin_id, "state": state,
                        "phase": "ready", "action": "pair", "needs": needs,
                    }),
                );
                st.last_state = state;
                return Some((Ok::<Event, Infallible>(ev), st));
            }
            if state == st.last_state && st.ticks > 1 {
                return Some((
                    Ok::<Event, Infallible>(sse_event(
                        "keep-alive",
                        &json!({
                            "plugin_id": st.plugin_id, "state": state,
                            "phase": "pairing", "action": "pair", "needs": needs,
                        }),
                    )),
                    st,
                ));
            }
            st.last_state = state.clone();
            Some((
                Ok::<Event, Infallible>(sse_event(
                    "pairing",
                    &json!({
                        "plugin_id": st.plugin_id, "state": state,
                        "phase": if needs_pairing { "pairing" } else { "waiting" },
                        "action": "pair", "needs": needs,
                    }),
                )),
                st,
            ))
        },
    );
    let mut resp = Sse::new(stream.boxed())
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response();
    resp.headers_mut().extend(headers_event_stream());
    resp
}

// ---------------------------------------------------------------- approvals / delegations

/// Derives `(soul_id, soul_name)` for a pending approval: the soul encoded in
/// a `web:<soul>:...` place or audience wins, else the default soul. The
/// display name resolves from the soul registry (`souls.list`).
fn approval_soul(owner: &GatewayOwner, places: &[String], audience: &[String]) -> (String, String) {
    let names: std::collections::BTreeMap<String, String> = owner
        .souls_list()
        .ok()
        .and_then(|v| v.get("souls").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|row| {
            Some((
                row.get("soul_id")?.as_str()?.to_owned(),
                row.get("display_name")
                    .and_then(Value::as_str)
                    .unwrap_or("soul")
                    .to_owned(),
            ))
        })
        .collect();
    let mut soul_id: Option<String> = places.iter().find_map(|p| {
        p.strip_prefix("web:")
            .map(|rest| rest.split(':').next().unwrap_or(""))
            .filter(|s| !s.is_empty() && names.contains_key(*s))
            .map(ToOwned::to_owned)
    });
    if soul_id.is_none() {
        soul_id = audience
            .iter()
            .find(|a| names.contains_key(a.as_str()))
            .cloned();
    }
    let soul_id = soul_id.unwrap_or_else(|| default_soul_id(owner));
    let soul_name = names
        .get(&soul_id)
        .cloned()
        .unwrap_or_else(|| soul_id.clone());
    (soul_id, soul_name)
}

/// Extracts the agent-written natural-language permission question
/// (`human_prompt`) from a JSON-object action payload, when present.
fn approval_human_prompt(canonical_payload_utf8: &str) -> Option<String> {
    let value: Value = serde_json::from_str(canonical_payload_utf8).ok()?;
    value
        .get("human_prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

async fn all_pending_approvals(
    state: &AppState,
) -> Result<Vec<monoharness_gateway::governance::PendingApprovalEntry>, AdminError> {
    let owner = &state.owner;
    let mut entries = owner.approvals_pending().await?;
    let mut seen: std::collections::HashSet<String> =
        entries.iter().map(|e| e.action_id.clone()).collect();
    if let Ok(souls_val) = owner.souls_list()
        && let Some(souls) = souls_val.get("souls").and_then(Value::as_array)
    {
        for item in souls {
            let Some(sid) = item
                .get("soul_id")
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && *s != DEFAULT_SOUL_ID)
            else {
                continue;
            };
            if let Ok(extra) = owner.approvals_pending_for_soul(sid).await {
                for e in extra {
                    if seen.insert(e.action_id.clone()) {
                        entries.push(e);
                    }
                }
            }
        }
    }
    let now_ms = owner.handle().clock().now().as_millis();
    let live_ids: Option<std::collections::HashSet<String>> = owner
        .handle()
        .live_pending_approval_ids()
        .await
        .map(|ids| ids.into_iter().collect());
    let stale_ids = state
        .stale_approvals
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    entries.retain(|e| {
        if stale_ids.contains(&e.action_id) {
            return false;
        }
        if e.expires_at_ms > 0 && now_ms > e.expires_at_ms {
            return false;
        }
        if let Some(ref live) = live_ids {
            return live.contains(&e.action_id);
        }
        true
    });
    Ok(entries)
}

fn parse_approval_decision(body: &Value) -> Result<bool, &'static str> {
    if let Some(v) = body.get("approved").and_then(Value::as_bool) {
        return Ok(v);
    }
    if let Some(v) = body.get("approve").and_then(Value::as_bool) {
        return Ok(v);
    }
    if let Some(dec) = body.get("decision").and_then(Value::as_str) {
        return match dec.trim().to_ascii_lowercase().as_str() {
            "approve" | "approved" | "allow" | "yes" | "true" => Ok(true),
            "deny" | "denied" | "reject" | "rejected" | "no" | "false" => Ok(false),
            _ => Err("invalid_approval_decision"),
        };
    }
    Ok(false)
}

pub async fn approvals_list_handler(State(s): State<AppState>) -> Response {
    match all_pending_approvals(&s).await {
        Ok(entries) => {
            let list: Vec<Value> = entries
                .iter()
                .map(|e| {
                    let (soul_id, soul_name) = approval_soul(&s.owner, &e.places, &e.audience);
                    json!({
                        "id": e.action_id, "action_id": e.action_id,
                        "capability_id": e.capability_id, "places": e.places,
                        "audience": e.audience, "taint": e.taint,
                        "state_epoch": e.state_epoch, "h_act": e.h_act,
                        "reason_code": e.reason_code, "requester": e.requester,
                        "origin": e.origin, "timestamp_ms": e.timestamp_ms,
                        "expires_at_ms": e.expires_at_ms,
                        "soul_id": soul_id, "soul_name": soul_name,
                        "human_prompt": approval_human_prompt(&e.canonical_payload_utf8),
                    })
                })
                .collect();
            ok_json(json!({ "approvals": list, "pending": list }))
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn approval_resolve_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let approved = match parse_approval_decision(&body) {
        Ok(v) => v,
        Err(code) => return err_json(StatusCode::BAD_REQUEST, code),
    };
    let entries = match all_pending_approvals(&s).await {
        Ok(v) => v,
        Err(e) => return admin_err(&e),
    };
    let Some(entry) = entries.iter().find(|e| e.action_id == id) else {
        return err_json(StatusCode::NOT_FOUND, "approval_not_found");
    };
    let h_act = body
        .get("h_act")
        .and_then(Value::as_str)
        .unwrap_or(&entry.h_act)
        .to_owned();
    let state_epoch = body
        .get("state_epoch")
        .and_then(Value::as_u64)
        .unwrap_or(entry.state_epoch);
    let secrets =
        match monoharness_gateway::load_approval_secrets(Some(s.owner.secrets_path()), |k| {
            std::env::var(k).ok()
        }) {
            Ok(v) => v,
            Err(e) => return admin_err(&AdminError::server(e.to_string())),
        };
    let mac_key = monoharness_gateway::resolve_approval_mac_key(&secrets);
    let action_id = monoharness_protocol::ActionId::new(&id);
    let h_act_typed = monoharness_protocol::HAct::new(&h_act);
    let resolved_at_ms = s.owner.handle().clock().now();
    let signature = monoharness_valve::sign_approval_resolution(
        &mac_key,
        &action_id,
        &h_act_typed,
        state_epoch,
        approved,
        resolved_at_ms,
    );
    let params = monoharness_protocol::ApprovalResolveParams {
        headers: Waist2Headers::new(format!("web-{}", &crate::auth::random_hex_32()[..16])),
        action_id,
        h_act: h_act_typed,
        state_epoch,
        approved,
        resolver: s.owner.owner_actor().clone(),
        resolved_at_ms,
        signature: Some(signature),
        out_of_band_channel: true,
    };
    let (mut soul_id, _) = approval_soul(&s.owner, &entry.places, &entry.audience);
    let mut place = entry
        .places
        .iter()
        .find(|p| p.starts_with("web:"))
        .cloned()
        .unwrap_or_else(|| entry.places.first().cloned().unwrap_or_default());
    let pre_events = all_events_for_soul(&s.owner, &soul_id)
        .await
        .unwrap_or_default();
    if !place.starts_with("web:")
        && let Some(ev_place) = pre_events.iter().rev().find_map(|ev| {
            let kind = event_kind(ev);
            if !matches!(kind.as_str(), "receipt" | "action") {
                return None;
            }
            let aid = detail_field(ev, "action_id").and_then(Value::as_str)?;
            let evp = event_place(ev);
            (aid == id && evp.starts_with("web:")).then(|| evp.to_owned())
        })
    {
        place = ev_place;
        if let Some(resolved_soul) = resolve_soul_for_place(&s.owner, &place) {
            soul_id = resolved_soul;
        }
    }
    let origin = s.turns.pending_origin(&soul_id, "approval", &id);
    if let Some((sid, p, _)) = &origin {
        soul_id.clone_from(sid);
        place.clone_from(p);
    }
    match s.owner.approvals_resolve(params).await {
        Ok(mut v) => {
            let followup_turn_id = origin.map(|(_, _, tid)| tid);
            if let Some(tid) = &followup_turn_id
                && v["applied"].as_bool().unwrap_or(true)
            {
                s.turns.publish(
                    tid,
                    TurnEvent::ApprovalResolved {
                        action_id: id.clone(),
                        approved,
                    },
                    now_ms(&s.owner),
                );
                s.turns
                    .notify_approval_resolved(&soul_id, &place, approved, now_ms(&s.owner));
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("turn_id".into(), json!(tid));
                    obj.insert("place".into(), json!(place));
                    obj.insert(
                        "stream_url".into(),
                        json!(format!("/api/turns/{tid}/stream")),
                    );
                }
            }
            s.turns.emit_global(json!({
                "type": "approval.resolved",
                "action_id": id,
                "approved": approved,
                "soul_id": soul_id,
                "place": place,
                "turn_id": followup_turn_id,
            }));
            ok_json(v)
        }
        Err(e) => {
            if e.message.contains("unknown_or_settled_action") || e.message.contains("expired_ttl")
            {
                s.stale_approvals
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .insert(id);
                return err_code_json(StatusCode::GONE, "approval_stale", &e.message);
            }
            admin_err(&e)
        }
    }
}

pub async fn delegations_handler(State(s): State<AppState>) -> Response {
    match s.owner.delegations_list(&json!({ "limit": 50 })) {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

// ---------------------------------------------------------------- global event stream

struct EventsStream {
    owner: Arc<GatewayOwner>,
    turns: Arc<ActiveTurnRegistry>,
    global_rx: tokio::sync::broadcast::Receiver<Value>,
    cursors: BTreeMap<String, usize>,
    started: bool,
    pending: VecDeque<Event>,
}

pub async fn events_stream_handler(State(s): State<AppState>) -> Response {
    let global_rx = s.turns.subscribe_global();
    let stream = futures_util::stream::unfold(
        EventsStream {
            owner: Arc::clone(&s.owner),
            turns: Arc::clone(&s.turns),
            global_rx,
            cursors: BTreeMap::new(),
            started: false,
            pending: VecDeque::new(),
        },
        |mut st| async move {
            if let Some(ev) = st.pending.pop_front() {
                return Some((Ok::<Event, Infallible>(ev), st));
            }
            let sleep_fut = tokio::time::sleep(Duration::from_millis(400));
            tokio::pin!(sleep_fut);
            let immediate_global = tokio::select! {
                () = &mut sleep_fut => None,
                recv = st.global_rx.recv() => match recv {
                    Ok(v) => Some(v),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => None,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => None,
                },
            };
            if let Some(ev) = immediate_global {
                let kind = ev.get("type").and_then(Value::as_str).unwrap_or("event");
                return Some((Ok::<Event, Infallible>(sse_event(kind, &ev)), st));
            }
            let mut soul_ids: Vec<String> = st
                .owner
                .souls_list()
                .ok()
                .and_then(|v| v.get("souls").and_then(Value::as_array).cloned())
                .unwrap_or_default()
                .into_iter()
                .filter_map(|item| {
                    item.get("soul_id")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                })
                .collect();
            if soul_ids.is_empty() {
                soul_ids.push(DEFAULT_SOUL_ID.to_owned());
            }
            let mut grand_total = 0usize;
            let mut batch: Vec<Value> = Vec::new();
            let mut derived_events: Vec<Event> = Vec::new();
            for sid in &soul_ids {
                let cursor = st.cursors.get(sid).copied().unwrap_or(0);
                let res = if sid == DEFAULT_SOUL_ID {
                    st.owner.events_since(cursor).await
                } else {
                    st.owner.events_since_soul(cursor, Some(sid)).await
                };
                let Ok(v) = res else { continue };
                let total = v.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
                grand_total = grand_total.saturating_add(total);
                st.cursors.insert(sid.clone(), total);
                if st.started
                    && let Some(events) = v.get("events").and_then(Value::as_array)
                {
                    let batch_has_promise = events.iter().any(|ev| {
                        event_kind(ev).to_ascii_lowercase().contains("promise")
                            || detail_field(ev, "capability_id")
                                .and_then(Value::as_str)
                                .is_some_and(|c| c.starts_with("promise."))
                            || detail_field(ev, "trigger")
                                .and_then(Value::as_str)
                                .is_some_and(|t| t.contains("promise"))
                    });
                    for ev in events {
                        let place = event_place(ev);
                        let kind = event_kind(ev).to_ascii_lowercase();
                        if kind == "percept" && !place.is_empty() && !place.starts_with("web:") {
                            derived_events.push(sse_event(
                                "turn.started",
                                &json!({
                                    "type": "turn.started",
                                    "place": place,
                                    "soul_id": sid,
                                }),
                            ));
                        } else if (kind == "doorverdict" || kind == "door_verdict")
                            && !place.is_empty()
                        {
                            let verdict = detail_field(ev, "verdict")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if verdict.starts_with("hold:") {
                                st.turns.notify_place_approval(sid, &place, Some(verdict));
                                derived_events.push(sse_event(
                                    "approval.created",
                                    &json!({
                                        "type": "approval.created",
                                        "place": place,
                                        "soul_id": sid,
                                        "verdict": verdict,
                                    }),
                                ));
                            } else if verdict == "approval_granted" || verdict == "approval_denied"
                            {
                                derived_events.push(sse_event(
                                    "approval.resolved",
                                    &json!({
                                        "type": "approval.resolved",
                                        "place": place,
                                        "soul_id": sid,
                                        "approved": verdict == "approval_granted",
                                    }),
                                ));
                            }
                        } else if kind == "action"
                            && let Some(cap_id) =
                                detail_field(ev, "capability_id").and_then(Value::as_str)
                        {
                            if cap_id == "chat.speak" && !place.is_empty() {
                                let text = value_text(ev.get("payload").unwrap_or(&Value::Null));
                                if !text.is_empty() {
                                    let ev_name = if batch_has_promise {
                                        "promise"
                                    } else {
                                        "reply"
                                    };
                                    derived_events.push(sse_event(
                                        ev_name,
                                        &json!({
                                            "type": ev_name,
                                            "place": place,
                                            "soul_id": sid,
                                            "text": text,
                                        }),
                                    ));
                                    if !batch_has_promise && !place.starts_with("web:") {
                                        derived_events.push(sse_event(
                                            "turn.completed",
                                            &json!({
                                                "type": "turn.completed",
                                                "place": place,
                                                "soul_id": sid,
                                                "ok": true,
                                            }),
                                        ));
                                    }
                                }
                            } else if cap_id.starts_with("promise.") && !place.is_empty() {
                                derived_events.push(sse_event(
                                    "promise",
                                    &json!({
                                        "type": "promise",
                                        "place": place,
                                        "soul_id": sid,
                                    }),
                                ));
                            }
                        }
                        batch.push(ev.clone());
                    }
                }
            }
            if !st.started {
                st.started = true;
                return Some((
                    Ok::<Event, Infallible>(sse_event(
                        "ready",
                        &json!({ "type": "ready", "total": grand_total }),
                    )),
                    st,
                ));
            }
            if batch.is_empty() {
                return Some((
                    Ok::<Event, Infallible>(sse_event(
                        "keep-alive",
                        &json!({ "type": "keep-alive", "total": grand_total }),
                    )),
                    st,
                ));
            }
            for ev in derived_events {
                st.pending.push_back(ev);
            }
            Some((
                Ok::<Event, Infallible>(sse_event(
                    "event",
                    &json!({ "type": "event", "events": batch, "total": grand_total }),
                )),
                st,
            ))
        },
    );
    let mut resp = Sse::new(stream.boxed())
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response();
    resp.headers_mut().extend(headers_event_stream());
    resp
}

// ------------------------------------------------------- operator endpoints
//
// TUI-parity operator surface backed by `GatewayOwner` and
// `monoharness_gateway::governance::governance_call` — the exact dispatch
// the owner admin socket serves to the TUI/CLI.

async fn gov_call(state: &AppState, method: &str, params: Value) -> Response {
    match monoharness_gateway::governance::governance_call(&state.owner, method, &params).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

/// `{soul_id}` params object when the query carries a non-empty soul.
fn soul_params(q: &Value) -> Value {
    match q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
    {
        Some(sid) => json!({ "soul_id": sid }),
        None => json!({}),
    }
}

/// Copies typed query params (integers parsed, the rest strings) for governance.
fn typed_query_params(q: &Value, keys: &[&str]) -> Value {
    let mut params = serde_json::Map::new();
    for key in keys {
        let Some(raw) = q.get(*key).and_then(Value::as_str) else {
            continue;
        };
        if let Ok(n) = raw.parse::<u64>() {
            params.insert((*key).to_owned(), json!(n));
        } else {
            params.insert((*key).to_owned(), json!(raw));
        }
    }
    Value::Object(params)
}

pub async fn usage_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let soul_id = q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty());
    match s.owner.usage_get_soul(soul_id) {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn people_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    gov_call(&s, "people.list", soul_params(&q)).await
}

pub async fn people_link_create_handler(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    gov_call(&s, "links.initiate", body).await
}

/// `DELETE /api/people/links/{id}` where `id` is `"<body>:<account>"`, or
/// `?body=&account=` query params override the split.
pub async fn people_link_delete_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    let body_q = q
        .get("body")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty());
    let account_q = q
        .get("account")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty());
    let (body, account) = match (body_q, account_q) {
        (Some(b), Some(a)) => (b.to_owned(), a.to_owned()),
        _ => match id.split_once(':') {
            Some((b, a)) if !b.is_empty() && !a.is_empty() => (b.to_owned(), a.to_owned()),
            _ => return err_json(StatusCode::BAD_REQUEST, "invalid_link_id"),
        },
    };
    gov_call(
        &s,
        "links.unlink",
        json!({ "body": body, "account": account }),
    )
    .await
}

/// Epoch-ms value of a detail field (`due_ms`): a bare number or a
/// `{ "ms": n }` time object.
fn time_field_ms(ev: &Value, key: &str) -> u64 {
    detail_field(ev, key).map_or(0, |v| {
        v.as_u64()
            .or_else(|| v.get("ms").and_then(Value::as_u64))
            .unwrap_or(0)
    })
}

/// Promise/reminder items derived from the event log: `ExpectKind::Promise`
/// expectation records (`expectation_record_opened`, or legacy
/// `expectation_opened` carrying `promise_meta`). The governance
/// `promises.list` projection reads the live expectation book, which
/// routinely returns `[]` for web-recorded promises whose expectation
/// events are in the log but not (or no longer) in that book snapshot —
/// so the WebUI endpoint merges both sources, governance first.
fn promises_from_events(events: &[Value], soul_id: Option<&str>, now_ms: u64) -> Vec<Value> {
    let mut items: Vec<Value> = Vec::new();
    let mut index_by_id: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for ev in events {
        let kind = event_kind(ev);
        if kind == "expectation_changed" || kind == "expectation_revised" {
            let target_id =
                detail_field(ev, "expectation_id").map_or_else(String::new, |v| match v {
                    Value::Number(_) => v.to_string(),
                    _ => value_text(v),
                });
            if let Some(&idx) = index_by_id.get(&target_id)
                && let Some(obj) = items.get_mut(idx).and_then(Value::as_object_mut)
            {
                let next_state = detail_field(ev, "new_state")
                    .or_else(|| detail_field(ev, "state"))
                    .or_else(|| detail_field(ev, "status"))
                    .map_or_else(String::new, value_text)
                    .to_ascii_lowercase();
                if !next_state.is_empty() {
                    let mapped = match next_state.as_str() {
                        "kept" | "completed" => "kept",
                        "cancelled" | "canceled" => "cancelled",
                        "expired" => "expired",
                        "failed" | "missed" => "failed",
                        _ => "open",
                    };
                    obj.insert("status".to_owned(), json!(mapped));
                }
                if let Some(cond) = detail_field(ev, "condition")
                    .map(value_text)
                    .filter(|s| !s.is_empty())
                {
                    obj.insert("condition".to_owned(), json!(cond));
                    obj.insert("text".to_owned(), json!(cond));
                }
                let due_ms = time_field_ms(ev, "due_ms");
                if due_ms > 0 {
                    obj.insert("due_ms".to_owned(), json!(due_ms));
                    obj.insert("overdue".to_owned(), json!(now_ms >= due_ms));
                }
                let exp_ms = time_field_ms(ev, "expiry_ms");
                if exp_ms > 0 {
                    obj.insert("expiry_ms".to_owned(), json!(exp_ms));
                }
            }
            continue;
        }
        if kind != "expectation_record_opened" && kind != "expectation_opened" {
            continue;
        }
        let kind_text = detail_field(ev, "kind").map_or_else(String::new, value_text);
        if kind_text != "promise" && detail_field(ev, "promise_meta").is_none() {
            continue;
        }
        let id = detail_field(ev, "expectation_id").map_or_else(
            || event_id_value(ev).to_string(),
            |v| match v {
                Value::Number(_) => v.to_string(),
                _ => value_text(v),
            },
        );
        if id.is_empty() || id == "0" {
            continue;
        }
        let places: Vec<String> = detail_field(ev, "places")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(value_text).filter(|p| !p.is_empty()).collect())
            .unwrap_or_default();
        if let Some(sid) = soul_id
            && !places.is_empty()
            && !places
                .iter()
                .any(|p| p == sid || p.starts_with(&format!("web:{sid}")))
            && !event_audience(ev).iter().any(|a| a == sid)
        {
            continue;
        }
        let condition = detail_field(ev, "condition").map_or_else(String::new, value_text);
        let condition = if condition.is_empty() {
            ev.get("payload").map_or_else(String::new, value_text)
        } else {
            condition
        };
        let Some(condition) = clean_promise_condition(&condition) else {
            continue;
        };
        let people: Vec<String> = detail_field(ev, "people")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(value_text).filter(|p| !p.is_empty()).collect())
            .unwrap_or_default();
        let due_ms = time_field_ms(ev, "due_ms");
        let item = json!({
            "id": id.clone(),
            "text": condition,
            "condition": condition,
            "status": "open",
            "due_ms": due_ms,
            "expiry_ms": time_field_ms(ev, "expiry_ms"),
            "overdue": due_ms > 0 && now_ms >= due_ms,
            "due_woken": false,
            "places": if places.is_empty() {
                let place = event_place(ev);
                if place.is_empty() { vec![] } else { vec![place] }
            } else {
                places
            },
            "people": people,
            "kind": "promise",
            "source": "event_log",
        });
        // A later revision/re-opening of the same expectation wins.
        match index_by_id.get(&id) {
            Some(&idx) => items[idx] = item,
            None => {
                index_by_id.insert(id, items.len());
                items.push(item);
            }
        }
    }
    items
}

/// Merged promises response: governance `promises.list` items first, then
/// event-log-derived promises not already present (deduped by id).
async fn merged_promises(
    state: &AppState,
    soul_id: Option<&str>,
    include_internal: bool,
) -> Vec<Value> {
    let params = match soul_id {
        Some(sid) => json!({ "soul_id": sid }),
        None => json!({}),
    };
    let mut merged: Vec<Value> = Vec::new();
    if let Ok(v) =
        monoharness_gateway::governance::governance_call(&state.owner, "promises.list", &params)
            .await
        && let Some(rows) = v.get("promises").and_then(Value::as_array)
    {
        for row in rows {
            let mut row = row.clone();
            if let Some(obj) = row.as_object_mut() {
                let kind_str = obj.get("kind").and_then(Value::as_str).unwrap_or("");
                let raw_cond = obj
                    .get("text")
                    .or_else(|| obj.get("condition"))
                    .map_or_else(String::new, value_text);
                let clean_opt = clean_promise_condition(&raw_cond);
                let internal_kind = matches!(
                    kind_str.trim().to_ascii_lowercase().as_str(),
                    "effect" | "response" | "wait"
                );
                if !include_internal && (internal_kind || clean_opt.is_none()) {
                    continue;
                }
                let text = clean_opt.unwrap_or_else(|| raw_cond.trim().to_owned());
                if text.is_empty() {
                    continue;
                }
                obj.insert("text".to_owned(), json!(text));
                obj.insert("condition".to_owned(), json!(text));
                obj.entry("status".to_owned())
                    .or_insert_with(|| json!("open"));
            }
            merged.push(row);
        }
    }
    let known: std::collections::HashSet<String> = merged
        .iter()
        .filter_map(|r| r.get("id").and_then(Value::as_str).map(ToOwned::to_owned))
        .collect();
    let events = all_events(&state.owner).await.unwrap_or_default();
    for item in promises_from_events(&events, soul_id, now_ms(&state.owner)) {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if !known.contains(&id) {
            merged.push(item);
        }
    }
    let now = now_ms(&state.owner);
    let known_all: std::collections::HashSet<String> = merged
        .iter()
        .filter_map(|r| r.get("id").and_then(Value::as_str).map(ToOwned::to_owned))
        .collect();
    for sched in monoharness_gateway::list_persisted_schedules(&state.data_dir, soul_id) {
        if let Some(formatted) = format_schedule_promise_item(&sched, now) {
            let id = formatted
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if !known_all.contains(&id) {
                merged.push(formatted);
            }
        }
    }
    merged
}

/// Filters out raw internal `{"effect":...,"response":...}` expectation fragments
/// that are not user-facing promises, while extracting human `condition`/`text`/`label` if present.
fn value_is_truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"),
        _ => false,
    }
}

fn clean_promise_condition(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "effect" | "response" | "wait") {
        return None;
    }
    if trimmed.starts_with('{')
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed)
    {
        for key in ["condition", "text", "label", "title", "prompt"] {
            if let Some(s) = map
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(s.to_owned());
            }
        }
        if map.contains_key("effect") || map.contains_key("response") {
            return None;
        }
    }
    Some(trimmed.to_owned())
}

fn format_schedule_promise_item(sched: &Value, now_ms: u64) -> Option<Value> {
    let id = sched.get("id").and_then(Value::as_str)?.trim();
    if id.is_empty() {
        return None;
    }
    let label = sched
        .get("label")
        .or_else(|| sched.get("title"))
        .or_else(|| sched.get("prompt"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    let prompt = sched.get("prompt").and_then(Value::as_str).unwrap_or(label);
    let place = sched
        .get("place")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let soul_id = sched
        .get("soul_id")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_SOUL_ID);
    let next_due_ms = sched
        .get("next_due_ms")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let status = sched
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("active");
    let cron = sched.get("cron").cloned().unwrap_or(Value::Null);
    let last_run_ms = sched.get("last_run_ms").cloned().unwrap_or(Value::Null);
    Some(json!({
        "id": id,
        "label": label,
        "title": label,
        "text": label,
        "condition": label,
        "prompt": prompt,
        "place": place,
        "places": if place.is_empty() { vec![] } else { vec![place] },
        "soul_id": soul_id,
        "due_ms": next_due_ms,
        "next_due_ms": next_due_ms,
        "cron": cron,
        "status": status,
        "last_run_ms": last_run_ms,
        "overdue": status == "active" && next_due_ms > 0 && now_ms >= next_due_ms,
        "kind": "schedule",
        "source": "schedule",
    }))
}

fn fallback_models_for_provider(
    owner: &GatewayOwner,
    id: &str,
    provider_row: &Value,
    is_current: bool,
) -> Option<Vec<Value>> {
    let cfg = owner.config_snapshot();
    let mut seen = std::collections::BTreeSet::new();
    let mut models = Vec::new();
    let mut push_model = |mid: &str| {
        let trimmed = mid.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
            models.push(json!({
                "id": trimmed,
                "name": trimmed,
                "provider": id,
                "source": "config_fallback",
            }));
        }
    };
    if is_current || cfg.model.catalog_provider.as_deref() == Some(id) {
        push_model(&cfg.model.model);
    }
    if let Some(def) = provider_row.get("default_model").and_then(Value::as_str) {
        push_model(def);
    }
    if let Some(seeds) = provider_row.get("seed_models").and_then(Value::as_array) {
        for m in seeds {
            if let Some(s) = m.as_str() {
                push_model(s);
            }
        }
    }
    (!models.is_empty()).then_some(models)
}

pub async fn promises_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let soul_id = q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned);
    let include_internal = q.get("include_internal").is_some_and(value_is_truthy);
    let soul_filter = soul_id.as_deref().filter(|sid| *sid != DEFAULT_SOUL_ID);
    let promises = merged_promises(&s, soul_filter, include_internal).await;
    ok_json(json!({
        "promises": promises,
        "expectations": promises,
        "reminders": promises,
    }))
}

pub async fn jobs_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let soul_id = q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned);
    let include_internal = q.get("include_internal").is_some_and(value_is_truthy);
    let soul_filter = soul_id.as_deref().filter(|sid| *sid != DEFAULT_SOUL_ID);
    let jobs = merged_promises(&s, soul_filter, include_internal).await;
    let schedules = monoharness_gateway::list_persisted_schedules(&s.data_dir, soul_id.as_deref());
    ok_json(json!({ "jobs": jobs, "reminders": jobs, "schedules": schedules }))
}

/// Epoch-ms -> ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SSZ`, civil-from-days).
fn iso_from_ms(ms: u64) -> String {
    let secs = ms / 1000;
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let day_secs = secs % 86_400;
    let (hh, mm, ss) = (day_secs / 3600, (day_secs / 60) % 60, day_secs % 60);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

pub async fn activity_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let mut params = typed_query_params(&q, &["limit", "since", "until"]);
    if let Some(sid) = q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
    {
        params
            .as_object_mut()
            .expect("params object")
            .insert("soul_id".to_owned(), json!(sid));
    }
    match monoharness_gateway::governance::governance_call(&s.owner, "activity.list", &params).await
    {
        Ok(mut v) => {
            // Governance returns `{rows, total}`; the WebUI reads an
            // `activity`/`items` array, so alias the rows (otherwise the
            // Activity log always renders empty) and enrich each row with
            // the id/type/timestamp fields the UI displays.
            if let Some(rows) = v.get("rows").and_then(Value::as_array).cloned() {
                let mut enriched = Vec::with_capacity(rows.len());
                for row in &rows {
                    let mut row = row.clone();
                    if let Some(obj) = row.as_object_mut() {
                        let outcome = obj
                            .get("outcome")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        if !obj.contains_key("id")
                            && let Some(trace) = obj.get("trace").cloned()
                        {
                            obj.insert("id".to_owned(), trace);
                        }
                        if let Some(ts) = obj.get("timestamp_ms").and_then(Value::as_u64) {
                            let iso = iso_from_ms(ts);
                            obj.entry("timestamp".to_owned())
                                .or_insert_with(|| json!(iso));
                            obj.entry("created_at".to_owned())
                                .or_insert_with(|| json!(iso));
                        }
                        obj.entry("type".to_owned())
                            .or_insert_with(|| json!(outcome));
                        obj.entry("kind".to_owned())
                            .or_insert_with(|| json!(outcome));
                    }
                    enriched.push(row);
                }
                v["activity"] = json!(enriched);
                v["items"] = v["activity"].clone();
            }
            ok_json(v)
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn events_query_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let mut params = typed_query_params(
        &q,
        &[
            "limit", "cursor", "since", "until", "place", "source", "kind", "trace", "soul_id",
        ],
    );
    // `kind`/`place` etc. stay strings; integer keys were parsed above only
    // when numeric, which governance accepts for its u64 params.
    if params.as_object().is_none() {
        params = json!({});
    }
    gov_call(&s, "events.query", params).await
}

pub async fn event_explain_handler(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    let Ok(id) = id.parse::<u64>() else {
        return err_json(StatusCode::BAD_REQUEST, "invalid_event_id");
    };
    gov_call(&s, "events.explain", json!({ "id": id })).await
}

pub async fn policy_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    gov_call(&s, "policy.get", soul_params(&q)).await
}

/// Blocking writability probe for the doctor handler: always run via
/// `spawn_blocking` so the executor threads are never stalled on disk I/O.
fn probe_data_dir_writable(probe: &std::path::Path) -> bool {
    let writable = std::fs::write(probe, b"ok").is_ok();
    let _ = std::fs::remove_file(probe);
    writable
}

fn doctor_row(name: &str, status: &str, detail: String, hint: &str) -> Value {
    json!({ "name": name, "status": status, "detail": detail, "hint": hint })
}

/// `GET /api/doctor`: structured, model-call-free health checks mirroring
/// the TUI `/doctor` surface (gateway, provider, plugins, data dir, souls).
pub async fn doctor_handler(State(s): State<AppState>) -> Response {
    let mut checks = Vec::new();
    checks.push(doctor_row(
        "gateway",
        "pass",
        format!("gateway online (web {})", env!("CARGO_PKG_VERSION")),
        "",
    ));
    match s.owner.providers_list() {
        Ok(list) => {
            let current = list
                .get("current")
                .and_then(|c| c.get("provider"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let configured = !needs_setup_from_providers_list(&list);
            if configured {
                let detail = if current.is_empty() {
                    "provider credentials configured (env/secrets)".to_owned()
                } else {
                    format!("provider '{current}' configured")
                };
                checks.push(doctor_row("providers", "pass", detail, ""));
            } else {
                checks.push(doctor_row(
                    "providers",
                    "fail",
                    "no provider configured with credentials".to_owned(),
                    "open Settings · Providers and add a key, or pick a keyless local provider",
                ));
            }
        }
        Err(e) => checks.push(doctor_row(
            "providers",
            "fail",
            e.message,
            "check gateway config",
        )),
    }
    let plugins = s.owner.plugins_list();
    let rows = plugins
        .get("plugins")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let running = rows
        .iter()
        .filter(|p| p.get("state").and_then(Value::as_str) == Some("running"))
        .count();
    let degraded = rows
        .iter()
        .filter(|p| {
            matches!(
                p.get("state").and_then(Value::as_str),
                Some("failed" | "needs_setup" | "backing_off")
            )
        })
        .count();
    checks.push(doctor_row(
        "plugins",
        if degraded == 0 { "pass" } else { "fail" },
        format!("{running}/{} plugins running", rows.len()),
        if degraded == 0 {
            ""
        } else {
            "open Plugins and restart the degraded plugin"
        },
    ));
    let probe = s.data_dir.join(format!(
        ".doctor-probe-{}",
        &crate::auth::random_hex_32()[..8]
    ));
    let writable = tokio::task::spawn_blocking(move || probe_data_dir_writable(&probe))
        .await
        .unwrap_or(false);
    checks.push(if writable {
        doctor_row(
            "data_dir",
            "pass",
            format!("{} writable", s.data_dir.display()),
            "",
        )
    } else {
        doctor_row(
            "data_dir",
            "fail",
            format!("{} not writable", s.data_dir.display()),
            "check the data directory permissions",
        )
    });
    match s.owner.souls_list() {
        Ok(list) => {
            let n = list
                .get("souls")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            checks.push(doctor_row(
                "souls",
                "pass",
                format!("{n} soul(s) registered"),
                "",
            ));
        }
        Err(e) => checks.push(doctor_row(
            "souls",
            "fail",
            e.message,
            "check the soul registry",
        )),
    }
    let ok = checks
        .iter()
        .all(|c| c.get("status").and_then(Value::as_str) != Some("fail"));
    ok_json(json!({ "ok": ok, "checks": checks }))
}

pub async fn rbac_get_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let params = soul_params(&q);
    match monoharness_gateway::governance::governance_call(&s.owner, "rbac.get", &params).await {
        Ok(mut v) => {
            let rbac = v.get("rbac").cloned().unwrap_or(Value::Null);
            let keys = |key: &str| -> Vec<String> {
                rbac.get(key)
                    .and_then(Value::as_object)
                    .map_or_else(Vec::new, |m| m.keys().cloned().collect())
            };
            let plugin_ids: Vec<String> = s
                .owner
                .config_snapshot()
                .effective_plugins()
                .iter()
                .filter(|p| p.enabled)
                .map(|p| p.id.clone())
                .collect();
            let permission_bases = keys("permission_bases");
            v["roles"] = json!(keys("roles"));
            v["actors"] = json!(keys("actor_roles"));
            v["places"] = json!(keys("places"));
            v["permission_bases"] = json!(permission_bases);
            v["domains"] = json!({
                "core": permission_bases,
                "plugins": plugin_ids,
                "custom": permission_bases,
            });
            ok_json(v)
        }
        Err(e) => admin_err(&e),
    }
}

/// Translates an `RbacConfig`-shaped JSON object (as returned by
/// `GET /api/rbac`) into the gateway TOML config sections the parser
/// actually reads: `[roles]` (+`fallback`), `[places]`,
/// `[permission_bases]`, and `[[persons]]` roles for `actor_roles`.
/// Returns a `config.apply` patch, or an error message.
fn rbac_config_patch(state: &AppState, rbac: &Value) -> Result<Value, String> {
    let mut patch = serde_json::Map::new();
    let mut roles_tbl = serde_json::Map::new();
    if let Some(fallback) = rbac.get("fallback_role") {
        roles_tbl.insert("fallback".to_owned(), fallback.clone());
    }
    if let Some(roles) = rbac.get("roles").and_then(Value::as_object) {
        for (name, def) in roles {
            if name == "fallback" {
                roles_tbl
                    .entry("fallback".to_owned())
                    .or_insert_with(|| def.clone());
                continue;
            }
            let Some(def) = def.as_object() else {
                return Err(format!("role '{name}' must be an object"));
            };
            let mut out = serde_json::Map::new();
            for field in [
                "base", "allow", "deny", "approval", "label", "context", "settings",
            ] {
                if let Some(v) = def.get(field) {
                    out.insert(field.to_owned(), v.clone());
                }
            }
            roles_tbl.insert(name.clone(), Value::Object(out));
        }
    }
    if !roles_tbl.is_empty() {
        patch.insert("roles".to_owned(), Value::Object(roles_tbl));
    }
    for section in ["places", "permission_bases"] {
        if let Some(v) = rbac.get(section) {
            if !v.is_object() && !v.is_null() {
                return Err(format!("rbac.{section} must be an object"));
            }
            patch.insert(section.to_owned(), v.clone());
        }
    }
    if let Some(actor_roles) = rbac.get("actor_roles").and_then(Value::as_object) {
        let cfg = state.owner.config_snapshot();
        // PersonMappingConfig is Deserialize-only; project the fields the
        // [[persons]] TOML parser reads.
        let mut persons: Vec<Value> = cfg
            .persons
            .iter()
            .map(|p| {
                json!({
                    "actor_id": p.actor_id.as_str(),
                    "name": p.name,
                    "is_owner": p.is_owner,
                    "accounts": p
                        .accounts
                        .iter()
                        .map(|a| json!({ "body_id": a.body_id.as_str(), "account_id": a.account_id }))
                        .collect::<Vec<_>>(),
                    "roles": p.roles,
                })
            })
            .collect();
        for (actor, roles) in actor_roles {
            let Some(row) = persons
                .iter_mut()
                .find(|p| p.get("actor_id").and_then(Value::as_str) == Some(actor.as_str()))
            else {
                return Err(format!("unknown actor '{actor}' in actor_roles"));
            };
            row.as_object_mut()
                .expect("person object")
                .insert("roles".to_owned(), roles.clone());
        }
        patch.insert("persons".to_owned(), Value::Array(persons));
    }
    Ok(Value::Object(patch))
}

/// `PATCH /api/rbac`: body is the RBAC object (or `{rbac: {...}}`). Default
/// soul applies through the live gateway config sections; other souls
/// through their registry config patch (epoch-checked in the gateway).
pub async fn rbac_patch_handler(
    State(s): State<AppState>,
    Query(q): Query<Value>,
    Json(body): Json<Value>,
) -> Response {
    let rbac = body.get("rbac").cloned().unwrap_or_else(|| body.clone());
    if !rbac.is_object() {
        return err_json(StatusCode::BAD_REQUEST, "rbac_must_be_object");
    }
    let soul_id = q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty());
    match soul_id {
        None | Some(DEFAULT_SOUL_ID) => match rbac_config_patch(&s, &rbac) {
            Ok(patch) => match s.owner.config_apply(&patch).await {
                Ok(report) => ok_json(json!({ "ok": true, "reload": report })),
                Err(e) => admin_err(&e),
            },
            Err(msg) => err_json(StatusCode::BAD_REQUEST, &msg),
        },
        Some(sid) => {
            let current = match s.owner.souls_get(&json!({ "soul_id": sid })) {
                Ok(v) => v,
                Err(e) => return admin_err(&e),
            };
            let epoch = current.get("epoch").and_then(Value::as_u64).unwrap_or(0);
            let params = json!({
                "soul_id": sid,
                "expected_epoch": epoch,
                "config_patch": { "rbac": rbac },
            });
            match s.owner.souls_update(&params) {
                Ok(v) => ok_json(json!({ "ok": true, "soul": v })),
                Err(e) => admin_err(&e),
            }
        }
    }
}

/// `POST /api/souls/{id}/reset`: typed-confirmation memory reset through the
/// gateway `memory.forget` primitive (the same erasure the TUI `/reset`
/// runs): `soft` erases only owner-linked actors (`scope=yours`), `hard`
/// erases every stored actor (`scope=all`). The soul id scopes/validates
/// the request; the underlying store scrub is gateway-wide by design.
pub async fn soul_reset_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if body.get("confirm").and_then(Value::as_bool) != Some(true) {
        return err_json(StatusCode::BAD_REQUEST, "confirm_required");
    }
    let mode = body.get("mode").and_then(Value::as_str).unwrap_or("");
    if mode != "soft" && mode != "hard" {
        return err_json(StatusCode::BAD_REQUEST, "invalid_mode");
    }
    if s.owner.souls_get(&json!({ "soul_id": id })).is_err() {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    }
    let (scope, confirmation) = if mode == "hard" {
        ("all", "RESET")
    } else {
        ("yours", "YOUR DATA")
    };
    let params = json!({ "scope": scope, "confirmation": confirmation, "soul_id": id });
    match monoharness_gateway::governance::governance_call(&s.owner, "memory.forget", &params).await
    {
        Ok(mut v) => {
            if let Some(obj) = v.as_object_mut() {
                obj.insert("soul_id".to_owned(), json!(id));
                obj.insert("mode".to_owned(), json!(mode));
            }
            ok_json(v)
        }
        Err(e) => admin_err(&e),
    }
}

/// `GET /api/update/check`: current version plus update-availability info.
/// The web layer never fetches the network on a GET; availability reports
/// `unchecked` honestly until an explicit updater runs.
pub async fn update_check_handler(State(_s): State<AppState>) -> Response {
    ok_json(json!({
        "current_version": env!("CARGO_PKG_VERSION"),
        "latest_version": Value::Null,
        "update_available": false,
        "checked": false,
        "repository": "AMQStudio/MonoHarness",
        "releases_url": "https://github.com/AMQStudio/MonoHarness/releases",
    }))
}

// ---------------------------------------------------------------- router

/// Builds the authenticated `/api/*` router; `state` seeds the auth layer.
pub fn api_router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/status", get(status_handler))
        .route("/setup/status", get(setup_status_handler))
        .route("/setup/complete", post(setup_complete_handler))
        .route("/souls", get(souls_list_handler).post(souls_create_handler))
        .route(
            "/souls/{id}",
            patch(souls_update_handler).delete(souls_delete_handler),
        )
        .route(
            "/souls/{id}/sessions",
            get(sessions_list_handler).post(sessions_create_handler),
        )
        .route("/sessions/import", post(session_import_handler))
        .route(
            "/sessions/{place}",
            get(session_get_handler)
                .patch(session_patch_handler)
                .delete(session_delete_handler),
        )
        .route("/sessions/{place}/fork", post(session_fork_handler))
        .route("/sessions/{place}/messages", get(messages_handler))
        .route("/sessions/{place}/chat", post(chat_handler))
        .route("/sessions/{place}/cancel", post(cancel_handler))
        .route("/sessions/{place}/regenerate", post(regenerate_handler))
        .route("/turns/feedback", post(feedback_handler))
        .route("/turns/active", get(active_turns_handler))
        .route("/turns/metrics", get(turn_metrics_export_handler))
        .route("/turns/{turn_id}/stream", get(turn_stream_handler))
        .route(
            "/attachments",
            post(attachment_post_handler).layer(DefaultBodyLimit::max(
                MAX_UPLOAD_ATTACHMENT_BYTES + 1024 * 1024,
            )),
        )
        .route("/attachments/{handle}", get(attachment_get_handler))
        .route("/workspace/file", get(workspace_file_get_handler))
        .route(
            "/artifacts",
            get(artifacts_list_handler).post(artifacts_create_handler),
        )
        .route(
            "/artifacts/{id}",
            get(artifacts_get_handler)
                .put(artifacts_put_handler)
                .patch(artifacts_patch_handler)
                .delete(artifacts_delete_handler),
        )
        .route(
            "/artifacts/{id}/save",
            put(artifacts_save_handler).post(artifacts_save_handler),
        )
        .route("/artifacts/{id}/versions", post(artifacts_version_handler))
        .route("/config/schema", get(config_schema_handler))
        .route(
            "/config",
            get(config_get_handler).patch(config_patch_handler),
        )
        .route("/providers", get(providers_list_handler))
        .route("/providers/custom", post(provider_custom_create_handler))
        .route(
            "/providers/{id}",
            put(provider_update_handler).delete(provider_delete_handler),
        )
        .route("/providers/{id}/toggle", post(provider_toggle_handler))
        .route("/providers/{id}/secret", post(provider_secret_handler))
        .route("/providers/{id}/test", post(provider_test_handler))
        .route("/providers/{id}/models", get(provider_models_handler))
        .route("/models", get(models_list_handler))
        .route(
            "/models/preferences",
            get(models_preferences_get_handler).put(models_preferences_put_handler),
        )
        .route("/plugins", get(plugins_list_handler))
        .route("/marketplace", get(marketplace_handler))
        .route("/plugins/install", post(plugins_install_handler))
        .route("/plugins/{id}", delete(plugin_remove_handler))
        .route("/plugins/{id}/remove", post(plugin_remove_handler))
        .route("/plugins/{id}/uninstall", post(plugin_remove_handler))
        .route("/plugins/{id}/start", post(plugin_start_handler))
        .route("/plugins/{id}/stop", post(plugin_stop_handler))
        .route("/plugins/{id}/restart", post(plugin_restart_handler))
        .route("/plugins/{id}/enable", post(plugin_enable_true_handler))
        .route("/plugins/{id}/disable", post(plugin_enable_false_handler))
        .route(
            "/plugins/{id}/config",
            get(plugin_config_get_handler).put(plugin_config_put_handler),
        )
        .route("/plugins/{id}/pair", post(plugin_pair_handler))
        .route("/approvals", get(approvals_list_handler))
        .route("/approvals/{id}/resolve", post(approval_resolve_handler))
        .route("/delegations", get(delegations_handler))
        .route("/events/stream", get(events_stream_handler))
        .route(
            "/plugins/contributions",
            get(crate::plugin_ui::contributions_handler),
        )
        .route(
            "/plugins/{id}/icon",
            get(crate::plugin_ui::plugin_icon_handler),
        )
        .route(
            "/plugins/{id}/ui/{*path}",
            get(crate::plugin_ui::ui_asset_handler),
        )
        .route(
            "/plugins/{id}/ui/invoke",
            post(crate::plugin_ui::ui_invoke_handler),
        )
        .route("/usage", get(usage_handler))
        .route("/people", get(people_handler))
        .route("/people/links", post(people_link_create_handler))
        .route(
            "/people/links/{id}",
            axum::routing::delete(people_link_delete_handler),
        )
        .route("/promises", get(promises_handler))
        .route("/jobs", get(jobs_handler))
        .route("/schedules", get(jobs_handler))
        .route(
            "/plugins/ui-visibility",
            get(crate::plugin_ui::ui_visibility_get_handler)
                .put(crate::plugin_ui::ui_visibility_put_handler),
        )
        .route("/activity", get(activity_handler))
        .route("/events/query", get(events_query_handler))
        .route("/events/{id}/explain", get(event_explain_handler))
        .route("/policy", get(policy_handler))
        .route("/doctor", get(doctor_handler))
        .route("/rbac", get(rbac_get_handler).patch(rbac_patch_handler))
        .route("/souls/{id}/reset", post(soul_reset_handler))
        .route("/sessions", get(all_sessions_list_handler))
        .route("/questions", get(questions_list_handler))
        .route("/questions/{id}/reply", post(question_reply_handler))
        .route("/questions/{id}/dismiss", post(question_dismiss_handler))
        .route("/interactions", get(interactions_list_handler))
        .route(
            "/interactions/{id}/submit",
            post(interactions_submit_handler),
        )
        .route(
            "/interactions/{id}/cancel",
            post(interactions_cancel_handler),
        )
        .route(
            "/skills",
            get(skills_list_handler).post(skills_create_handler),
        )
        .route(
            "/skills/{slug}",
            get(skills_get_handler)
                .put(skills_update_handler)
                .delete(skills_delete_handler),
        )
        .route("/skills/learned/{id}/promote", post(skills_promote_handler))
        .route(
            "/turns/spills/{turn_id}/{file}",
            get(turn_spill_get_handler),
        )
        .route("/update/check", get(update_check_handler))
        .layer(middleware::from_fn_with_state(state, require_api_auth))
}

fn interaction_to_turn_question(sess: &InteractionSession) -> Option<TurnQuestionItem> {
    let header = if sess.title.trim().is_empty() {
        "Interactive Input".to_owned()
    } else {
        sess.title.clone()
    };
    let mut question = if sess.prompt.trim().is_empty() {
        header.clone()
    } else {
        sess.prompt.clone()
    };
    let mut custom = true;
    let options = match &sess.kind {
        InteractionKind::Form { fields } => {
            if let Some(field) = fields.iter().find(|f| !f.options.is_empty()) {
                field
                    .options
                    .iter()
                    .map(|opt| QuestionOption {
                        label: opt.clone(),
                        description: String::new(),
                    })
                    .collect()
            } else {
                Vec::new()
            }
        }
        InteractionKind::LiveStatus { can_confirm, .. } => {
            if *can_confirm {
                vec![QuestionOption {
                    label: "Confirm".to_owned(),
                    description: String::new(),
                }]
            } else {
                Vec::new()
            }
        }
        InteractionKind::SecretInput { key, help_url, .. } => {
            if let Some(url) = help_url.as_deref().filter(|s| !s.trim().is_empty()) {
                question = format!("{question} ({key} — {url})");
            }
            Vec::new()
        }
        InteractionKind::QrOrCode { code, .. } => {
            custom = false;
            if let Some(c) = code.as_deref().filter(|s| !s.trim().is_empty()) {
                question = format!("{question} (Code: {c})");
            }
            Vec::new()
        }
        InteractionKind::OAuthLink { url, code } => {
            custom = false;
            if let Some(c) = code.as_deref().filter(|s| !s.trim().is_empty()) {
                question = format!("{question} — {url} (Code: {c})");
            } else {
                question = format!("{question} — {url}");
            }
            Vec::new()
        }
    };
    let answered = !sess.state.is_open() && !matches!(sess.state, InteractionState::Cancelled);
    let dismissed = matches!(sess.state, InteractionState::Cancelled);
    Some(TurnQuestionItem {
        id: sess.id.clone(),
        header,
        question,
        options,
        multiple: false,
        custom,
        answered,
        dismissed,
        answers: None,
    })
}

pub async fn questions_list_handler(State(s): State<AppState>) -> Response {
    let mut items: Vec<TurnQuestionItem> = s
        .questions
        .list()
        .into_iter()
        .filter(|q| !q.answered && !q.dismissed)
        .collect();
    for sess in s.owner.interactions().list() {
        if sess.state.is_open()
            && !items.iter().any(|q| q.id == sess.id)
            && let Some(q) = interaction_to_turn_question(&sess)
        {
            items.push(q);
        }
    }
    ok_json(json!({ "questions": items }))
}

pub async fn interactions_list_handler(State(s): State<AppState>) -> Response {
    ok_json(s.owner.interactions_list())
}

pub async fn interactions_submit_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(mut body): Json<Value>,
) -> Response {
    if let Some(obj) = body.as_object_mut() {
        obj.insert("id".to_owned(), Value::String(id.clone()));
    } else {
        body = json!({ "id": id });
    }
    match s.owner.interactions_submit(&body).await {
        Ok(res) => {
            s.turns.emit_global(json!({
                "type": "interaction_resolved",
                "id": id,
                "interaction": res.get("interaction").cloned().unwrap_or(Value::Null),
            }));
            ok_json(res)
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn interactions_cancel_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    match s.owner.interactions_cancel(&id) {
        Ok(res) => {
            s.turns.emit_global(json!({
                "type": "interaction_resolved",
                "id": id,
                "cancelled": true,
                "interaction": res.get("interaction").cloned().unwrap_or(Value::Null),
            }));
            ok_json(res)
        }
        Err(e) => admin_err(&e),
    }
}

async fn resume_question(
    s: &AppState,
    resolved: &crate::working_context::ResolvedQuestionRecord,
) -> Result<(), AdminError> {
    if resolved.had_waiter || !s.turns.contains_running(&resolved.turn_id) {
        return Ok(());
    }
    s.turns.publish(
        &resolved.turn_id,
        TurnEvent::Phase {
            phase: "waiting_model".into(),
            tool_name: None,
            attempt: None,
            detail: None,
        },
        now_ms(&s.owner),
    );
    s.owner
        .chat_turn_submit_with_id(
            &resolved.soul_id,
            &resolved.place,
            &resolved.continuation_text,
            &[],
            &resolved.turn_id,
        )
        .await?;
    Ok(())
}

pub async fn question_reply_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let answers: Vec<String> = body
        .get("answers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_else(|| {
            body.get("answer")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|v| vec![v.to_owned()])
                .unwrap_or_default()
        });
    if answers.is_empty() || answers.iter().any(|a| a.len() > 16_384) {
        return err_json(StatusCode::BAD_REQUEST, "invalid_answer");
    }
    if let Some(resolved) = s.questions.reply(&id, answers.clone()) {
        let now = now_ms(&s.owner);
        if let Some(sess) = s.owner.interactions().get(&id)
            && sess.state.is_open()
            && let Some(updated) = s.owner.interactions().complete(
                &id,
                "Question answered",
                Some(json!({ "answers": answers.clone() })),
                now,
            )
        {
            s.turns.emit_global(json!({
                "type": "interaction_resolved",
                "id": id,
                "interaction": updated,
            }));
        }
        s.turns.publish(
            &resolved.turn_id,
            TurnEvent::QuestionResolved {
                id: resolved.item.id.clone(),
                dismissed: false,
                answers: resolved.item.answers.clone(),
            },
            now_ms(&s.owner),
        );
        if let Err(err) = resume_question(&s, &resolved).await {
            return admin_err(&err);
        }
        return ok_json(json!({
            "ok": true,
            "id": resolved.item.id,
            "answered": true,
            "answers": resolved.item.answers,
            "turn_id": resolved.turn_id,
            "place": resolved.place,
            "stream_url": format!("/api/turns/{}/stream", resolved.turn_id),
        }));
    }

    let Some(sess) = s.owner.interactions().get(&id) else {
        return err_json(StatusCode::NOT_FOUND, "question_not_found");
    };
    let is_secret = matches!(sess.kind, InteractionKind::SecretInput { .. });
    let joined = answers.join(", ");
    let submit_params = match &sess.kind {
        InteractionKind::SecretInput { .. } => json!({ "id": id, "value": joined }),
        InteractionKind::Form { fields } => {
            if let Some(values_obj) = body.get("values").filter(|v| v.is_object()) {
                json!({ "id": id, "values": values_obj })
            } else if let Some(field) = fields
                .iter()
                .find(|f| !f.options.is_empty())
                .or_else(|| fields.first())
            {
                json!({ "id": id, "values": { field.key.clone(): joined } })
            } else {
                json!({ "id": id, "values": { "answers": answers } })
            }
        }
        InteractionKind::LiveStatus { .. } => {
            let confirmed = !answers.iter().any(|a| {
                a.eq_ignore_ascii_case("cancel")
                    || a.eq_ignore_ascii_case("no")
                    || a.eq_ignore_ascii_case("false")
            });
            json!({ "id": id, "confirmed": confirmed })
        }
        InteractionKind::QrOrCode { .. } | InteractionKind::OAuthLink { .. } => {
            return err_json(
                StatusCode::BAD_REQUEST,
                "interaction_requires_completion_or_cancel",
            );
        }
    };
    match s.owner.interactions_submit(&submit_params).await {
        Ok(res) => {
            s.turns.emit_global(json!({
                "type": "interaction_resolved",
                "id": id,
                "interaction": res.get("interaction").cloned().unwrap_or(Value::Null),
            }));
            let soul_id = sess
                .soul_id
                .clone()
                .unwrap_or_else(|| DEFAULT_SOUL_ID.to_owned());
            let place = body
                .get("place")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| {
                    if soul_id == DEFAULT_SOUL_ID {
                        "web:mono".to_owned()
                    } else {
                        format!("web:{soul_id}")
                    }
                });
            let continuation = if is_secret {
                "User has securely stored the requested secret via interactive prompt. Continue with the pending setup or verification."
                    .to_owned()
            } else {
                format!(
                    "User submitted interactive prompt \"{}\": {}. Continue with this response.",
                    sess.title, joined
                )
            };
            // Same-turn resume when the interaction card belongs to a parked logical turn.
            if let Some((origin_soul, origin_place, origin_turn)) = s
                .turns
                .pending_origin(&soul_id, "question", &id)
                .or_else(|| s.turns.pending_origin_any_soul("question", &id))
            {
                s.turns.publish(
                    &origin_turn,
                    TurnEvent::QuestionResolved {
                        id: id.clone(),
                        dismissed: false,
                        answers: Some(answers.clone()),
                    },
                    now_ms(&s.owner),
                );
                s.turns.publish(
                    &origin_turn,
                    TurnEvent::Phase {
                        phase: "waiting_model".into(),
                        tool_name: None,
                        attempt: None,
                        detail: None,
                    },
                    now_ms(&s.owner),
                );
                if let Err(err) = s
                    .owner
                    .chat_turn_submit_with_id(
                        &origin_soul,
                        &origin_place,
                        &continuation,
                        &[],
                        &origin_turn,
                    )
                    .await
                {
                    return admin_err(&err);
                }
                return ok_json(json!({
                    "ok": true,
                    "id": id,
                    "answered": true,
                    "interaction": res.get("interaction").cloned().unwrap_or(Value::Null),
                    "turn_id": origin_turn,
                    "place": origin_place,
                    "stream_url": format!("/api/turns/{}/stream", origin_turn),
                }));
            }
            let owner = Arc::clone(&s.owner);
            tokio::spawn(async move {
                if soul_id == DEFAULT_SOUL_ID {
                    let _ = owner
                        .turn_submit(&continuation, None, Some(&place), None)
                        .await;
                } else {
                    let _ = owner
                        .turn_submit_to_soul(&continuation, None, Some(&place), None, &soul_id)
                        .await;
                }
            });
            ok_json(json!({
                "ok": true,
                "id": id,
                "answered": true,
                "interaction": res.get("interaction").cloned().unwrap_or(Value::Null),
            }))
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn question_dismiss_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if let Some(resolved) = s.questions.dismiss(&id) {
        let now = now_ms(&s.owner);
        if let Some(sess) = s.owner.interactions().get(&id)
            && sess.state.is_open()
            && let Some(updated) = s.owner.interactions().cancel(&id, now)
        {
            s.turns.emit_global(json!({
                "type": "interaction_resolved",
                "id": id,
                "cancelled": true,
                "interaction": updated,
            }));
        }
        s.turns.publish(
            &resolved.turn_id,
            TurnEvent::QuestionResolved {
                id: resolved.item.id.clone(),
                dismissed: true,
                answers: Some(Vec::new()),
            },
            now_ms(&s.owner),
        );
        if let Err(err) = resume_question(&s, &resolved).await {
            return admin_err(&err);
        }
        return ok_json(json!({
            "ok": true,
            "id": resolved.item.id,
            "dismissed": true,
            "turn_id": resolved.turn_id,
            "place": resolved.place,
            "stream_url": format!("/api/turns/{}/stream", resolved.turn_id),
        }));
    }
    if let Some(sess) = s.owner.interactions().get(&id) {
        let soul_id = sess
            .soul_id
            .clone()
            .unwrap_or_else(|| DEFAULT_SOUL_ID.to_owned());
        let origin = s
            .turns
            .pending_origin(&soul_id, "question", &id)
            .or_else(|| s.turns.pending_origin_any_soul("question", &id));
        return match s.owner.interactions_cancel(&id) {
            Ok(res) => {
                s.turns.emit_global(json!({
                    "type": "interaction_resolved",
                    "id": id,
                    "cancelled": true,
                    "interaction": res.get("interaction").cloned().unwrap_or(Value::Null),
                }));
                if let Some((origin_soul, origin_place, origin_turn)) = origin {
                    let continuation = format!(
                        "User dismissed your question \"{}\". Proceed carefully or ask differently if needed.",
                        sess.title
                    );
                    s.turns.publish(
                        &origin_turn,
                        TurnEvent::QuestionResolved {
                            id: id.clone(),
                            dismissed: true,
                            answers: Some(Vec::new()),
                        },
                        now_ms(&s.owner),
                    );
                    s.turns.publish(
                        &origin_turn,
                        TurnEvent::Phase {
                            phase: "waiting_model".into(),
                            tool_name: None,
                            attempt: None,
                            detail: None,
                        },
                        now_ms(&s.owner),
                    );
                    if let Err(err) = s
                        .owner
                        .chat_turn_submit_with_id(
                            &origin_soul,
                            &origin_place,
                            &continuation,
                            &[],
                            &origin_turn,
                        )
                        .await
                    {
                        return admin_err(&err);
                    }
                    return ok_json(json!({
                        "ok": true,
                        "id": id,
                        "dismissed": true,
                        "turn_id": origin_turn,
                        "place": origin_place,
                        "stream_url": format!("/api/turns/{}/stream", origin_turn),
                    }));
                }
                ok_json(json!({
                    "ok": true,
                    "id": id,
                    "dismissed": true,
                }))
            }
            Err(e) => admin_err(&e),
        };
    }
    err_json(StatusCode::NOT_FOUND, "question_not_found")
}

pub async fn skills_list_handler(
    State(s): State<AppState>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Response {
    let soul = q
        .get("soul")
        .or_else(|| q.get("soul_id"))
        .map(String::as_str);
    match s.owner.skills_list(soul).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn skills_get_handler(
    State(s): State<AppState>,
    Path(slug): Path<String>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Response {
    let soul = q
        .get("soul")
        .or_else(|| q.get("soul_id"))
        .map(String::as_str);
    match s.owner.skills_read(&slug, soul).await {
        Ok(skill) => ok_json(json!({ "skill": skill })),
        Err(e) => admin_err(&e),
    }
}

pub async fn skills_create_handler(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    match s.owner.skills_create(&body) {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn skills_update_handler(
    State(s): State<AppState>,
    Path(slug): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    match s.owner.skills_update(&slug, &body) {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn skills_delete_handler(
    State(s): State<AppState>,
    Path(slug): Path<String>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Response {
    let scope = q.get("scope").map(String::as_str);
    let soul = q
        .get("soul")
        .or_else(|| q.get("soul_id"))
        .map(String::as_str);
    match s.owner.skills_delete(&slug, scope, soul) {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn skills_promote_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<Value>>,
) -> Response {
    let body_val = body.map_or(Value::Null, |Json(v)| v);
    let soul = body_val
        .get("soul")
        .or_else(|| body_val.get("soul_id"))
        .and_then(Value::as_str);
    let scope = body_val.get("scope").and_then(Value::as_str);
    match s.owner.skills_promote_learned(&id, soul, scope).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn turn_spill_get_handler(
    State(s): State<AppState>,
    Path((turn_id, file)): Path<(String, String)>,
) -> Response {
    match crate::working_context::read_spill_file(&s.data_dir, &turn_id, &file) {
        Ok(content) => ok_json(json!({
            "turn_id": turn_id,
            "file": file,
            "content": content,
        })),
        Err(code) => {
            let status = if code == "invalid_spill_path" {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::NOT_FOUND
            };
            err_json(status, code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_places_are_hidden_from_sidebar_sessions() {
        assert!(is_internal_place("saas:workspace"));
        assert!(is_internal_place("gateway:model"));
        assert!(is_internal_place("system:gateway"));
        assert!(is_internal_place("core:body_state"));
        assert!(!is_internal_place("web:soul"));
        assert!(!is_internal_place("web:soul:abc123"));
    }

    #[test]
    fn interaction_question_maps_form_options_not_field_keys() {
        let sess = InteractionSession {
            id: "ix-1".to_owned(),
            title: "Pertanyaan klarifikasi".to_owned(),
            prompt: "Pilih salah satu".to_owned(),
            plugin_id: None,
            kind: InteractionKind::Form {
                fields: vec![
                    monoharness_gateway::interactions::InteractionField {
                        key: "pilihan".to_owned(),
                        label: "Mau dibuatkan apa?".to_owned(),
                        description: String::new(),
                        options: vec![
                            "laporan".to_owned(),
                            "ringkasan".to_owned(),
                            "ide lain".to_owned(),
                        ],
                        default_value: None,
                        required: true,
                    },
                    monoharness_gateway::interactions::InteractionField {
                        key: "ide_lain".to_owned(),
                        label: "Tulis idemu".to_owned(),
                        description: String::new(),
                        options: Vec::new(),
                        default_value: None,
                        required: false,
                    },
                ],
            },
            state: InteractionState::Pending,
            created_at_ms: 1,
            updated_at_ms: 1,
            result: None,
            auto_start_plugin: None,
            soul_id: None,
        };
        let q = interaction_to_turn_question(&sess).expect("question");
        let labels: Vec<&str> = q.options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(labels, vec!["laporan", "ringkasan", "ide lain"]);
    }

    #[test]
    fn safe_detail_projects_skill_read_args_and_nested_skill() {
        let args = project_safe_detail(
            Some(json!({ "slug": "frontend-interactive" })),
            str::to_owned,
        )
        .expect("args projected");
        assert_eq!(args["slug"], "frontend-interactive");

        let result = project_safe_detail(
            Some(json!({
                "ok": true,
                "skill": {
                    "slug": "frontend-interactive",
                    "name": "Interactive Frontend & Web Apps",
                    "description": "desc",
                    "content": "# SOP",
                    "source": "plugin",
                    "scope": "global",
                    "enabled": true
                }
            })),
            str::to_owned,
        )
        .expect("result projected");
        assert_eq!(result["slug"], "frontend-interactive");
        assert_eq!(result["name"], "Interactive Frontend & Web Apps");
        assert_eq!(result["content"], "# SOP");
        assert_eq!(result["enabled"], true);
    }

    #[test]
    fn plugin_status_requires_evidence_for_running() {
        assert_eq!(plugin_status("running", Some(42), false), "running");
        assert_eq!(plugin_status("running", None, true), "running");
        assert_eq!(plugin_status("running", None, false), "error");
        assert_eq!(plugin_status("failed", Some(42), true), "error");
        assert_eq!(plugin_status("needs_setup", None, false), "error");
        assert_eq!(plugin_status("stopped", None, false), "stopped");
        assert_eq!(plugin_status("starting", None, false), "stopped");
        assert_eq!(plugin_status("anything_else", None, false), "stopped");
    }

    #[test]
    fn upstream_status_parses_plausible_codes_only() {
        assert_eq!(upstream_status_of("HTTP 429: quota"), Some(429));
        assert_eq!(upstream_status_of("status_code=503"), Some(503));
        assert_eq!(upstream_status_of("model call failed in 123ms"), None);
        assert_eq!(upstream_status_of("no codes here"), None);
    }

    #[test]
    fn classify_maps_known_failure_shapes() {
        let err = classify_turn_error("model call failed (rate_limit, model 'x'): HTTP 429 quota");
        assert_eq!(err.code, "rate_limited");
        assert_eq!(err.upstream_status, Some(429));
        assert!(err.detail.contains("429"));

        let err = classify_turn_error("authentication failed: invalid api key");
        assert_eq!(err.code, "provider_auth_failed");
        assert_eq!(err.upstream_status, Some(401));

        let err = classify_turn_error("model 'gpt-x' not found (404)");
        assert_eq!(err.code, "model_not_found");

        let err = classify_turn_error("no connected body owns target place");
        assert_eq!(err.code, "place_not_routed");

        let err = classify_turn_error("something odd happened");
        assert_eq!(err.code, "turn_failed");
        assert_eq!(err.detail, "something odd happened");
    }

    #[test]
    fn refresh_flag_accepts_truthy_spellings() {
        assert!(refresh_requested(&json!({"refresh": "1"})));
        assert!(refresh_requested(&json!({"force": "true"})));
        assert!(refresh_requested(&json!({"refresh": true})));
        assert!(!refresh_requested(&json!({"refresh": "0"})));
        assert!(!refresh_requested(&json!({})));
    }

    #[test]
    fn iso_from_ms_known_values() {
        assert_eq!(iso_from_ms(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_from_ms(1_700_000_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(iso_from_ms(86_400_000), "1970-01-02T00:00:00Z");
    }

    #[test]
    fn promises_from_events_reads_promise_records_and_skips_other_kinds() {
        let events = vec![
            json!({"id": 1, "place": "web:soul", "kind": "expectation_record_opened",
                   "detail": {"detail_kind": "expectation_record_opened",
                              "expectation_id": 42, "kind": "promise",
                              "condition": "Send the Q4 report tomorrow",
                              "due_ms": {"ms": 1_700_000_000_000_i64},
                              "places": ["web:soul"], "people": ["per_owner"]}}),
            json!({"id": 2, "place": "web:soul", "kind": "expectation_record_opened",
                   "detail": {"detail_kind": "expectation_record_opened",
                              "expectation_id": 43, "kind": "response",
                              "condition": "Awaiting a reply"}}),
            // A later revision of expectation 42 wins over the first opening.
            json!({"id": 3, "place": "web:soul", "kind": "expectation_record_opened",
                   "detail": {"detail_kind": "expectation_record_opened",
                              "expectation_id": 42, "kind": "promise",
                              "condition": "Send the Q4 report Friday",
                              "due_ms": 1_700_086_400_000_i64,
                              "places": ["web:soul"]}}),
        ];
        let items = promises_from_events(&events, None, 0);
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0]["id"], json!("42"));
        assert_eq!(items[0]["text"], json!("Send the Q4 report Friday"));
        assert_eq!(items[0]["due_ms"], json!(1_700_086_400_000_i64));
        assert_eq!(items[0]["places"], json!(["web:soul"]));
        assert_eq!(items[0]["people"], json!([]));
        // Soul filtering drops other souls' promises.
        assert!(promises_from_events(&events, Some("sushi"), 0).is_empty());
    }

    #[test]
    fn extract_turn_error_reads_receipt_reason_code() {
        let events = vec![
            json!({"id": 1, "place": "web:soul", "kind": "percept"}),
            json!({"id": 2, "place": "web:soul", "kind": "receipt",
                   "detail": {"detail_kind": "receipt", "outcome": "refused",
                              "reason_code": "ERR_UNKNOWN_PLACE",
                              "detail": "no connected body owns target place"}}),
        ];
        let err = extract_turn_error(&events, "web:soul").expect("receipt error");
        assert_eq!(err.code, "place_not_routed");
        assert!(err.detail.contains("ERR_UNKNOWN_PLACE"));
    }

    #[test]
    fn needs_setup_from_providers_list_recognizes_env_and_keyless_providers() {
        // No current provider selected, no credentials anywhere -> needs setup
        // even though keyless providers like ollama exist in the catalog.
        let unconfigured = json!({
            "current": { "provider": Value::Null, "model": "gpt-4o-mini" },
            "providers": [
                { "id": "openai", "keyless": false, "key_set": false, "logged_in": false },
                { "id": "ollama", "keyless": true, "key_set": false, "logged_in": false }
            ]
        });
        assert!(needs_setup_from_providers_list(&unconfigured));

        // No current provider selected, but env-var provider key is reported -> ready.
        let env_configured = json!({
            "current": { "provider": Value::Null, "model": "gpt-4o-mini" },
            "providers": [
                { "id": "openai", "keyless": false, "key_set": true, "key_source": "env", "logged_in": true },
                { "id": "ollama", "keyless": true, "key_set": false, "logged_in": false }
            ]
        });
        assert!(!needs_setup_from_providers_list(&env_configured));

        // No current provider selected, enabled keyless provider -> ready.
        let enabled_keyless = json!({
            "current": { "provider": Value::Null, "model": "llama3" },
            "providers": [
                { "id": "openai", "keyless": false, "key_set": false, "logged_in": false },
                { "id": "ollama", "keyless": true, "key_set": false, "logged_in": true }
            ]
        });
        assert!(!needs_setup_from_providers_list(&enabled_keyless));

        // Current provider is openai with env key -> ready.
        let current_env = json!({
            "current": { "provider": "openai", "model": "gpt-4o" },
            "providers": [
                { "id": "openai", "keyless": false, "key_set": true, "key_source": "env", "logged_in": true }
            ]
        });
        assert!(!needs_setup_from_providers_list(&current_env));

        // Current provider is openai without key -> needs setup.
        let current_missing_key = json!({
            "current": { "provider": "openai", "model": "gpt-4o" },
            "providers": [
                { "id": "openai", "keyless": false, "key_set": false, "logged_in": false }
            ]
        });
        assert!(needs_setup_from_providers_list(&current_missing_key));

        // Current provider is keyless ollama -> ready.
        let current_keyless = json!({
            "current": { "provider": "ollama", "model": "alpha" },
            "providers": [
                { "id": "ollama", "keyless": true, "key_set": false, "logged_in": false }
            ]
        });
        assert!(!needs_setup_from_providers_list(&current_keyless));

        // Unknown current provider id -> needs setup.
        let current_unknown = json!({
            "current": { "provider": "missing-provider", "model": "m" },
            "providers": [
                { "id": "openai", "keyless": false, "key_set": true, "logged_in": true }
            ]
        });
        assert!(needs_setup_from_providers_list(&current_unknown));
    }

    #[test]
    fn extract_turn_error_ignores_premature_speak_with_pending_tool() {
        let events = vec![
            json!({"id": 1, "place": "web:soul", "kind": "percept"}),
            json!({"id": 2, "place": "web:soul", "kind": "withheld",
                   "detail": {"detail_kind": "withheld", "reason": "premature_speak_with_pending_tool"}}),
        ];
        assert!(extract_turn_error(&events, "web:soul").is_none());

        let policy_events = vec![
            json!({"id": 1, "place": "web:soul", "kind": "percept"}),
            json!({"id": 2, "place": "web:soul", "kind": "withheld",
                   "detail": {"detail_kind": "withheld", "reason": "policy_blocked"}}),
        ];
        let err = extract_turn_error(&policy_events, "web:soul").expect("non-pending withheld");
        let payload = err.payload();
        assert_eq!(payload["code"], json!("reply_withheld"));
        assert_eq!(payload["user_message"], payload["message"]);
        assert_eq!(payload["technical_detail"], payload["detail"]);
    }

    #[test]
    fn derive_session_title_strips_attachment_lines_and_bounds_length() {
        let raw = "[attachment:att_1]\n  Summarize Q3 financial slides  \nSecond line";
        assert_eq!(
            crate::artifacts::derive_session_title(raw).as_deref(),
            Some("Summarize Q3 financial slides")
        );
        let att_only = "[attachment:att_1]\n[staged_workspace_file: path=\".uploads/a.pptx\"]";
        assert_eq!(crate::artifacts::derive_session_title(att_only), None);
    }

    #[test]
    fn dedup_flush_deltas_prevents_double_emit_after_preview_end() {
        // Case 1: Single wake streamed "Hello world", PreviewEvent::End cleared
        // current_draft while preserving last_emitted_draft = "Hello world".
        let texts = vec!["Hello world".to_owned()];
        let deltas = dedup_flush_deltas(&texts, "", "Hello world", "Hello world");
        assert!(deltas.is_empty(), "expected no duplicate delta: {deltas:?}");

        // Case 2: Multi-wake (tool call) where wake 1 streamed "Checking..."
        // and wake 2 streamed "Done!".
        let deltas2 = dedup_flush_deltas(&["Done!".to_owned()], "", "Done!", "Checking...Done!");
        assert!(
            deltas2.is_empty(),
            "expected no duplicate delta: {deltas2:?}"
        );

        // Case 3: Partial draft streamed "Hel", final chat.speak is "Hello".
        let deltas3 = dedup_flush_deltas(&["Hello".to_owned()], "", "Hel", "Hel");
        assert_eq!(deltas3, vec!["lo".to_owned()]);

        // Case 4: Non-streaming provider (no draft emitted yet).
        let deltas4 = dedup_flush_deltas(&["Full reply".to_owned()], "", "", "");
        assert_eq!(deltas4, vec!["Full reply".to_owned()]);
    }

    #[test]
    fn parse_approval_decision_accepts_approved_approve_and_decision() {
        assert_eq!(
            parse_approval_decision(&json!({ "approved": true })),
            Ok(true)
        );
        assert_eq!(
            parse_approval_decision(&json!({ "approved": false })),
            Ok(false)
        );
        assert_eq!(
            parse_approval_decision(&json!({ "approve": true })),
            Ok(true)
        );
        assert_eq!(
            parse_approval_decision(&json!({ "decision": "approve" })),
            Ok(true)
        );
        assert_eq!(
            parse_approval_decision(&json!({ "decision": "approved" })),
            Ok(true)
        );
        assert_eq!(
            parse_approval_decision(&json!({ "decision": "deny" })),
            Ok(false)
        );
        assert_eq!(
            parse_approval_decision(&json!({ "decision": "denied" })),
            Ok(false)
        );
        assert!(parse_approval_decision(&json!({ "decision": "maybe" })).is_err());
    }

    fn test_trace(
        turn_id: &str,
        user_text: &str,
        (started_at, finished_at): (u64, u64),
        parts: Vec<(&str, PartBody)>,
        error: Option<TurnErrorInfo>,
    ) -> TurnTrace {
        let mut log: Vec<TurnEnvelope> = parts
            .into_iter()
            .enumerate()
            .map(|(i, (id, body))| {
                let status = if error.is_some() && id == "notice:error" {
                    PartStatus::Error
                } else {
                    PartStatus::Done
                };
                TurnEnvelope::new(
                    turn_id,
                    i as u64 + 1,
                    finished_at,
                    TurnEv::PartUpsert {
                        part: Part::new(id, status, body),
                    },
                )
            })
            .collect();
        let seq = log.len() as u64 + 1;
        let failed = error.is_some();
        log.push(TurnEnvelope::new(
            turn_id,
            seq,
            finished_at,
            TurnEv::Status {
                status: if failed {
                    TurnStatus::Failed
                } else {
                    TurnStatus::Completed
                },
                reason: None,
                error,
            },
        ));
        TurnTrace {
            turn_id: turn_id.to_owned(),
            user_text: user_text.to_owned(),
            started_at,
            finished_at,
            duration_ms: finished_at - started_at,
            log,
            ..TurnTrace::default()
        }
    }

    fn test_speech(text: &str) -> PartBody {
        PartBody::Speech {
            role: SpeechRole::Final,
            text: text.to_owned(),
        }
    }

    fn test_reasoning(text: &str) -> PartBody {
        PartBody::Reasoning {
            text: text.to_owned(),
            model_ms: Some(10),
        }
    }

    #[test]
    fn merge_traces_restores_parts_and_synthesizes_failed_turn_error() {
        let msgs = vec![
            json!({ "id": "1", "role": "user", "text": "hello", "timestamp_ms": 1000 }),
            json!({ "id": "2", "role": "assistant", "text": "hi!", "timestamp_ms": 1500 }),
            json!({ "id": "3", "role": "user", "text": "build 3d game", "timestamp_ms": 2000 }),
        ];
        let traces = vec![
            test_trace(
                "t1",
                "hello",
                (1000, 1500),
                vec![
                    ("reasoning:1", test_reasoning("greeting plan")),
                    ("speech:a", test_speech("hi!")),
                ],
                None,
            ),
            test_trace(
                "t2",
                "build 3d game",
                (2000, 47000),
                vec![
                    ("reasoning:1", test_reasoning("designing scene")),
                    (
                        "notice:error",
                        PartBody::Notice {
                            level: NoticeLevel::Error,
                            code: Some("provider_timeout".to_owned()),
                            text: "The AI provider timed out before answering.".to_owned(),
                        },
                    ),
                ],
                Some(TurnErrorInfo {
                    code: "provider_timeout".to_owned(),
                    message: "The AI provider timed out before answering.".to_owned(),
                    detail: Some("idle timeout".to_owned()),
                    upstream_status: Some(504),
                }),
            ),
        ];
        let merged = merge_traces_into_messages(msgs, &traces, "web:s1");
        assert_eq!(merged.len(), 4);
        assert_eq!(merged[1]["status"], json!("completed"));
        assert_eq!(merged[1]["parts"][0]["kind"], json!("reasoning"));
        assert_eq!(merged[1]["parts"][0]["text"], json!("greeting plan"));
        assert_eq!(merged[1]["meta"]["duration_ms"], json!(500));
        assert_eq!(merged[1]["text"], json!("hi!"));
        assert_eq!(merged[3]["role"], json!("assistant"));
        assert_eq!(merged[3]["status"], json!("failed"));
        assert_eq!(merged[3]["parts"][0]["text"], json!("designing scene"));
        assert_eq!(
            merged[3]["meta"]["error"]["code"],
            json!("provider_timeout")
        );
        assert_eq!(merged[3]["meta"]["error"]["upstream_status"], json!(504));
        assert_eq!(merged[3]["meta"]["duration_ms"], json!(45000));
        assert!(merged[1].get("reasoning").is_none() && merged[1].get("tool_calls").is_none());
    }

    #[test]
    fn plugin_install_err_maps_upstream_404_and_download_failures() {
        let not_found = plugin_install_err(&AdminError::server(
            "download failed for 'https://api.github.com/repos/a/b/releases/latest': HTTP 404 Not Found"
                .to_owned(),
        ));
        assert_eq!(not_found.status(), StatusCode::NOT_FOUND);

        let bad_gateway = plugin_install_err(&AdminError::server(
            "download failed for 'https://api.github.com/repos/a/b/releases/latest': connection refused"
                .to_owned(),
        ));
        assert_eq!(bad_gateway.status(), StatusCode::BAD_GATEWAY);

        let invalid = plugin_install_err(&AdminError::invalid_params("invalid repo".to_owned()));
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);

        let no_release = plugin_install_err(&AdminError::server(
            "No prebuilt release published yet for AMQStudio/mono-whatsapp".to_owned(),
        ));
        assert_eq!(no_release.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn merge_traces_coalesces_duplicate_assistant_echoes() {
        let msgs = vec![
            json!({ "id": "1", "role": "user", "text": "halo", "timestamp_ms": 1000 }),
            json!({ "id": "2", "role": "assistant", "text": "Hai!", "timestamp_ms": 1200 }),
            json!({ "id": "3", "role": "assistant", "text": "Hai!", "timestamp_ms": 1201 }),
        ];
        let traces = vec![test_trace(
            "t1",
            "halo",
            (1000, 1200),
            vec![
                ("reasoning:1", test_reasoning("greeting")),
                ("speech:a", test_speech("Hai!")),
            ],
            None,
        )];
        let merged = merge_traces_into_messages(msgs, &traces, "web:soul");
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[1]["parts"][0]["text"], json!("greeting"));
        assert_eq!(merged[1]["meta"]["duration_ms"], json!(200));
    }

    #[test]
    fn extract_turn_error_distinguishes_budget_doom_loop_and_tool_failure() {
        let budget = vec![json!({
            "place": "web:soul",
            "kind": "withheld",
            "detail": { "detail_kind": "withheld", "reason": "daily_token_budget_exhausted" }
        })];
        let b_err = extract_turn_error(&budget, "web:soul").expect("budget error");
        assert_eq!(b_err.code, "daily_token_budget_exhausted");

        let tool_fail = vec![
            json!({
                "place": "web:soul",
                "kind": "action",
                "detail": { "detail_kind": "action", "action_id": "act-9", "capability_id": "workspace.edit" }
            }),
            json!({
                "place": "web:soul",
                "kind": "receipt",
                "detail": { "detail_kind": "receipt", "action_id": "act-9", "outcome": "failed", "reason_code": "ERR_EDIT_FAILED" }
            }),
        ];
        let t_err = extract_turn_error(&tool_fail, "web:soul").expect("tool error");
        assert_eq!(t_err.code, "tool_failed");

        let doom = vec![
            json!({
                "place": "web:soul",
                "kind": "action",
                "detail": { "detail_kind": "action", "action_id": "act-10", "capability_id": "workspace.edit" }
            }),
            json!({
                "place": "web:soul",
                "kind": "receipt",
                "detail": { "detail_kind": "receipt", "action_id": "act-10", "outcome": "refused", "reason_code": "tool_loop_brake" }
            }),
        ];
        let d_err = extract_turn_error(&doom, "web:soul").expect("doom error");
        assert_eq!(d_err.code, "doom_loop");
    }

    #[test]
    fn promises_from_events_reflects_opened_and_changed_status() {
        let events = vec![
            json!({
                "id": 10,
                "place": "web:soul",
                "kind": "expectation_record_opened",
                "detail": {
                    "detail_kind": "expectation_record_opened",
                    "expectation_id": 10,
                    "kind": "promise",
                    "condition": "Send daily status report",
                    "places": ["web:soul"],
                    "people": ["owner"],
                    "due_ms": 2000,
                    "expiry_ms": 5000
                }
            }),
            json!({
                "id": 11,
                "place": "web:soul",
                "kind": "expectation_changed",
                "detail": {
                    "detail_kind": "expectation_changed",
                    "expectation_id": 10,
                    "new_state": "kept"
                }
            }),
        ];
        let rows = promises_from_events(&events, None, 1500);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["text"], json!("Send daily status report"));
        assert_eq!(rows[0]["status"], json!("kept"));
    }

    #[test]
    fn derive_session_title_strips_bracket_prefixes_and_imperative_filler() {
        assert_eq!(
            derive_session_title("[NORMAL] Jelaskan singkat cara kerja Rust ownership"),
            Some("Kerja Rust ownership".to_owned())
        );
        assert_eq!(
            derive_session_title(
                "[attachment:att_1]\n  Summarize Q3 financial slides  \nSecond line"
            ),
            Some("Summarize Q3 financial slides".to_owned())
        );
    }

    #[test]
    fn clean_promise_condition_filters_internal_fragments_and_bells_distinguish_scheduled_alerts() {
        assert_eq!(
            clean_promise_condition(r#"{"effect":"notify","response":"ack"}"#),
            None
        );
        assert_eq!(
            clean_promise_condition(r#"{"condition":"Remind user at 9am","effect":"notify"}"#),
            Some("Remind user at 9am".to_owned())
        );
        let sched = format_schedule_promise_item(
            &json!({
                "id": "sch-1",
                "label": "Morning brief",
                "prompt": "Send morning brief",
                "place": "web:soul",
                "soul_id": "soul",
                "next_due_ms": 2000,
                "cron": "0 9 * * *",
                "status": "active",
            }),
            1000,
        )
        .expect("formatted schedule");
        assert_eq!(sched["text"], json!("Morning brief"));
        assert_eq!(sched["due_ms"], json!(2000));

        let events = vec![
            json!({ "id": 1, "place": "web:soul", "kind": "percept", "payload": "hi" }),
            json!({ "id": 2, "place": "web:soul", "kind": "action", "detail": { "detail_kind": "action", "capability_id": "chat.speak" }, "payload": "normal reply" }),
            json!({ "id": 3, "place": "web:soul", "kind": "percept", "payload": "[Scheduled: Morning brief] run" }),
            json!({ "id": 4, "place": "web:soul", "kind": "action", "detail": { "detail_kind": "action", "capability_id": "chat.speak" }, "payload": "scheduled alert reply" }),
        ];
        // Read cursor = 1 -> 1 normal unread reply + 1 scheduled promise alert.
        let (cnt, alert, unread) = compute_session_bell_fields(
            &events,
            std::slice::from_ref(&sched),
            "web:soul",
            "soul",
            1,
        );
        assert_eq!(cnt, 1);
        assert!(alert);
        assert_eq!(unread, 1);

        // Once opened/read up to id 4 -> unread & promise alert clear while active_schedule_count remains 1.
        let (cnt2, alert2, unread2) = compute_session_bell_fields(
            &events,
            std::slice::from_ref(&sched),
            "web:soul",
            "soul",
            4,
        );
        assert_eq!(cnt2, 1);
        assert!(!alert2);
        assert_eq!(unread2, 0);
    }

    #[test]
    fn merge_traces_restores_parts_when_user_text_had_attachment_tags() {
        let messages = vec![
            json!({ "role": "user", "text": "Jelaskan gambar ini", "timestamp_ms": 1_000 }),
            json!({ "role": "assistant", "text": "Ini gambar gunung.", "timestamp_ms": 2_000 }),
        ];
        let traces = vec![test_trace(
            "t-1",
            "[attachment:att-1 image/png 10B]\nJelaskan gambar ini",
            (1_000, 2_000),
            vec![
                (
                    "reasoning:1",
                    test_reasoning("Inspecting the attached image details first."),
                ),
                ("speech:a", test_speech("Ini gambar gunung.")),
            ],
            None,
        )];
        let merged = merge_traces_into_messages(messages, &traces, "web:soul");
        assert_eq!(
            merged[1]["parts"][0]["text"],
            json!("Inspecting the attached image details first.")
        );
    }

    #[test]
    fn dedup_flush_deltas_drops_near_duplicate_preambles() {
        let deltas = dedup_flush_deltas(
            &[
                "Sebentar ya, saya akan mengecek dulu.".to_owned(),
                "Selesai, file sudah dibuat.".to_owned(),
            ],
            "",
            "",
            "Sebentar ya, saya mengecek dulu.",
        );
        assert_eq!(deltas, vec!["Selesai, file sudah dibuat.".to_owned()]);
    }

    #[test]
    fn classify_turn_error_maps_relay_connection_failure_accurately() {
        let err = classify_turn_error(
            "model: model call failed (server): Web stream error\nCause: error sending request for url (http://127.0.0.1:4319/api/relay/chat/completions)",
        );
        assert_eq!(err.code, "provider_connection_failed");
        assert!(err.message.contains("connection"), "{}", err.message);
        assert!(!err.message.contains("127.0.0.1"), "{}", err.message);
    }
}
