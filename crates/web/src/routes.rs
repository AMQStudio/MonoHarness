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
use axum::routing::{get, patch, post};
use axum::{Router, extract::Request};
use futures_util::StreamExt;
use monoharness_gateway::{
    AdminError, ERR_CAPABILITY_UNAVAILABLE, GatewayOwner, MAX_UPLOAD_ATTACHMENT_BYTES,
    PreviewEvent, SoulMemoryStats, sha256_hex, upload_modality_slot_for_mime,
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
    detail_field, event_audience, event_caused_by, event_id_value, event_kind, event_place,
    messages_from_events, sse_event, turn_reply_texts_in_window, value_text,
};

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

fn soul_from_place(place: &str) -> String {
    if let Some(rest) = place.strip_prefix("web:") {
        let soul = rest.split(':').next().unwrap_or("");
        if !soul.is_empty() {
            return soul.to_owned();
        }
    }
    DEFAULT_SOUL_ID.to_owned()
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

/// `POST /api/auth/register`: first-visit owner registration (409 once taken).
pub async fn auth_register_handler(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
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
    let pending = s.owner.approvals_pending().await.map_or(0, |v| v.len());
    let csrf_token = headers
        .get(header::COOKIE)
        .and_then(|v| session_cookie(v.to_str().ok()))
        .and_then(|id| s.auth.csrf_for_session(id))
        .unwrap_or_else(|| s.auth.csrf_token().to_owned());
    let readiness = readiness_status(&s);
    ok_json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "csrf_token": csrf_token,
        "registered": readiness.owner_registered,
        "owner_registered": readiness.owner_registered,
        "provider_configured": readiness.provider_configured,
        "default_soul_id": default_soul_id(&s.owner),
        "needs_setup": readiness.needs_setup,
        "gateway_online": true,
        "pending_approvals": pending,
    }))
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
    let model = take_str(params, "model").filter(|v| !v.trim().is_empty());
    let effort = take_str(params, "effort").filter(|v| !v.trim().is_empty());
    if instructions.is_none() && timezone.is_none() && model.is_none() && effort.is_none() {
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
    if model.is_some() || effort.is_some() {
        let mut model_section = match patch.get("model") {
            Some(Value::Object(m)) => m.clone(),
            _ => serde_json::Map::new(),
        };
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
    let mut params = body.as_object().cloned().unwrap_or_default();
    normalize_soul_params(&mut params);
    match s
        .owner
        .souls_create(&with_idempotency(Value::Object(params)))
    {
        Ok(v) => (StatusCode::CREATED, Json(v)).into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn souls_update_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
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

fn session_obj(
    meta: &crate::artifacts::SessionsMeta,
    place: &str,
    soul_id: &str,
    last_activity_ms: u64,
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
    });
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
        if place.starts_with(&format!("web:{soul_id}"))
            || event_audience(ev).iter().any(|a| a == &soul_id)
        {
            latest_by_place
                .entry(place.clone())
                .and_modify(|cur| *cur = (*cur).max(ts))
                .or_insert(ts);
            push(&mut places, &place);
        }
    }
    for (place, entry) in &meta.extra {
        if entry.get("soul_id").and_then(Value::as_str) == Some(soul_id.as_str()) {
            push(&mut places, place);
        }
    }
    push(&mut places, &format!("web:{soul_id}"));
    let mut sessions: Vec<Value> = places
        .iter()
        .map(|p| {
            let ts = latest_by_place.get(p).copied().unwrap_or(0);
            session_obj(&meta, p, &soul_id, ts)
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

pub async fn sessions_create_handler(
    State(s): State<AppState>,
    Path(soul_id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if !s.owner.soul_routable_known(&soul_id) {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    }
    let place = body
        .get("place")
        .and_then(Value::as_str)
        .filter(|p| !p.trim().is_empty())
        .map_or_else(
            || {
                format!(
                    "web:{soul_id}:{}",
                    crate::auth::random_hex_32()[..8].to_owned()
                )
            },
            ToOwned::to_owned,
        );
    if place.len() > 128 || place.chars().any(char::is_whitespace) {
        return err_json(StatusCode::BAD_REQUEST, "invalid_place");
    }
    let title = body.get("title").and_then(Value::as_str);
    let mut meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
    let entry = meta.add_session(&soul_id, &place, title);
    ok_json(entry)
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

pub async fn messages_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
    let soul_id = soul_from_place(&place);
    let events = match all_events_for_soul(&s.owner, &soul_id).await {
        Ok(e) => e,
        Err(e) => return admin_err(&e),
    };
    let owner_actor = s.owner.owner_actor().as_str().to_owned();
    let messages = messages_from_events(&events, &place, &owner_actor);
    ok_json(json!({ "place": place, "messages": messages }))
}

// ---------------------------------------------------------------- chat SSE

struct ChatStream {
    owner: Arc<GatewayOwner>,
    soul_id: String,
    place: String,
    preview: Option<monoharness_gateway::PreviewSubscription>,
    result_rx: Option<tokio::sync::oneshot::Receiver<Result<Value, TurnError>>>,
    last_draft: String,
    start_total: usize,
    seen_window_events: usize,
    started_at: std::time::Instant,
    flushing_started_at: Option<std::time::Instant>,
    finished: bool,
    pending: VecDeque<Event>,
}

impl ChatStream {
    /// Checks the event log window once for newly executed tools (emitting
    /// honest `phase` events) and checks whether this turn has produced
    /// final assistant speech or a terminal error. Returns `true` when
    /// terminal events (`delta`/`error` + `done`) have been queued.
    async fn poll_flush_step(&mut self) -> bool {
        let events = all_events_for_soul(&self.owner, &self.soul_id)
            .await
            .unwrap_or_default();
        let texts = turn_reply_texts_in_window(&events, self.start_total, &self.place);
        let window = &events[self.start_total.min(events.len())..];

        if window.len() > self.seen_window_events {
            for ev in &window[self.seen_window_events..] {
                match event_kind(ev).to_ascii_lowercase().as_str() {
                    "action" => {
                        if let Some(cap_id) =
                            detail_field(ev, "capability_id").and_then(Value::as_str)
                            && cap_id != "chat.speak"
                        {
                            self.pending.push_back(sse_event(
                                "phase",
                                &json!({
                                    "type": "phase",
                                    "phase": "tool_call",
                                    "tool_name": cap_id,
                                }),
                            ));
                        }
                    }
                    "receipt" => {
                        self.pending.push_back(sse_event(
                            "phase",
                            &json!({
                                "type": "phase",
                                "phase": "waiting_model",
                            }),
                        ));
                    }
                    _ => {}
                }
            }
            self.seen_window_events = window.len();
        }

        if !texts.is_empty() || extract_turn_error(window, &self.place).is_some() {
            let had_error = texts.is_empty();
            for text in &texts {
                if *text == self.last_draft {
                    continue;
                }
                self.pending
                    .push_back(sse_event("delta", &json!({ "text": text })));
            }
            if had_error {
                let err = extract_turn_error(window, &self.place)
                    .unwrap_or_else(|| TurnError::empty_reply(self.place.clone()));
                err.record(&self.owner, &self.place);
                self.pending.push_back(sse_event("error", &err.payload()));
            }
            self.pending
                .push_back(sse_event("done", &json!({ "ok": !had_error })));
            return true;
        }
        false
    }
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
        message: &str,
        detail: impl Into<String>,
        upstream_status: Option<u16>,
    ) -> Self {
        Self {
            code: code.to_owned(),
            message: message.to_owned(),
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
                return Some(TurnError::new(
                    "reply_withheld",
                    "The assistant withheld its reply.",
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

async fn next_chat_event(st: &mut ChatStream) -> Option<Event> {
    loop {
        if let Some(ev) = st.pending.pop_front() {
            return Some(ev);
        }
        if st.finished {
            return None;
        }
        // Poll live preview stream during admission and multi-turn flushing.
        if (st.result_rx.is_some() || st.flushing_started_at.is_some())
            && let Some(preview) = st.preview.as_mut()
        {
            match tokio::time::timeout(Duration::from_millis(30), preview.recv()).await {
                Ok(Some(PreviewEvent::Draft { text, .. })) => {
                    let suffix = text
                        .strip_prefix(&st.last_draft)
                        .unwrap_or(&text)
                        .to_owned();
                    st.last_draft = text;
                    if !suffix.is_empty() {
                        return Some(sse_event("delta", &json!({ "text": suffix })));
                    }
                    continue;
                }
                Ok(Some(PreviewEvent::Reasoning { text, .. })) => {
                    if !text.is_empty() {
                        return Some(sse_event("reasoning", &json!({ "text": text })));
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
                    let mut obj = json!({ "type": "phase", "phase": phase });
                    if let Some(t) = tool_name {
                        obj["tool_name"] = json!(t);
                    }
                    if let Some(a) = attempt {
                        obj["attempt"] = json!(a);
                    }
                    if let Some(d) = detail {
                        obj["detail"] = json!(d);
                    }
                    return Some(sse_event("phase", &obj));
                }
                Ok(Some(PreviewEvent::End { .. })) => {
                    // Keep subscription alive so subsequent tool-call turns continue streaming.
                    st.last_draft.clear();
                }
                Ok(None) => st.preview = None,
                Err(_) => {}
            }
        }
        if let Some(rx) = st.result_rx.as_mut()
            && let Ok(result) = rx.try_recv()
        {
            st.result_rx = None;
            match result {
                Ok(_) => {
                    st.flushing_started_at = Some(std::time::Instant::now());
                    if st.poll_flush_step().await {
                        st.finished = true;
                        st.flushing_started_at = None;
                    }
                }
                Err(err) => {
                    st.finished = true;
                    err.record(&st.owner, &st.place.clone());
                    st.pending.push_back(sse_event("error", &err.payload()));
                    st.pending
                        .push_back(sse_event("done", &json!({ "ok": false })));
                }
            }
            continue;
        }
        if let Some(flush_start) = st.flushing_started_at {
            if st.poll_flush_step().await {
                st.finished = true;
                st.flushing_started_at = None;
                continue;
            }
            if !st.pending.is_empty() {
                continue;
            }
            if flush_start.elapsed() >= CHAT_FLUSH_TIMEOUT {
                st.finished = true;
                st.flushing_started_at = None;
                let err = TurnError::new(
                    "provider_timeout",
                    "The assistant timed out before answering. Try again.",
                    format!(
                        "no reply recorded within {}s for this turn at {}",
                        CHAT_FLUSH_TIMEOUT.as_secs(),
                        st.place
                    ),
                    None,
                );
                err.record(&st.owner, &st.place);
                st.pending.push_back(sse_event("error", &err.payload()));
                st.pending
                    .push_back(sse_event("done", &json!({ "ok": false })));
                continue;
            }
            tokio::time::sleep(CHAT_FLUSH_POLL).await;
            continue;
        }
        // Watchdog: a submission that never returns admission must not hold
        // the SSE stream open forever (keep-alive comments flow meanwhile).
        if st.result_rx.is_some() && st.started_at.elapsed() >= CHAT_TURN_WATCHDOG {
            st.result_rx = None;
            st.finished = true;
            let err = TurnError::new(
                "provider_timeout",
                "The assistant timed out before answering. Try again.",
                format!(
                    "turn submission did not complete within {}s at {}",
                    CHAT_TURN_WATCHDOG.as_secs(),
                    st.place
                ),
                None,
            );
            err.record(&st.owner, &st.place.clone());
            st.pending.push_back(sse_event("error", &err.payload()));
            st.pending
                .push_back(sse_event("done", &json!({ "ok": false })));
            continue;
        }
        st.result_rx.as_ref()?;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn chat_sse_response(
    state: &AppState,
    place: String,
    soul_id: String,
    text: String,
    auto_title: Option<String>,
) -> Response {
    let mut pending = VecDeque::new();
    if let Some(title) = auto_title {
        pending.push_back(sse_event(
            "session_title",
            &json!({ "type": "session_title", "place": place, "title": title }),
        ));
    }
    if needs_setup(&state.owner) {
        let err = TurnError::new(
            "no_provider",
            "No AI provider is configured yet. Open Settings \u{2192} AI Providers to add an API key.",
            "current provider is not configured (no API key set and not a keyless logged-in provider)",
            None,
        );
        err.record(&state.owner, &place);
        pending.push_back(sse_event("error", &err.payload()));
        pending.push_back(sse_event("done", &json!({ "ok": false })));
        let stream = futures_util::stream::iter(pending.into_iter().map(Ok::<Event, Infallible>));
        let mut resp = Sse::new(stream.boxed()).into_response();
        resp.headers_mut().extend(headers_event_stream());
        return resp;
    }
    let owner = Arc::clone(&state.owner);
    // Capture the pre-turn event count so the final flush only emits this
    // turn's assistant texts.
    let start_total = all_events_for_soul(&owner, &soul_id)
        .await
        .map_or(0, |e| e.len());
    let preview = owner.handle().preview().subscribe();
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<Value, TurnError>>();
    let owner_t = Arc::clone(&owner);
    let place_t = place.clone();
    let soul_t = soul_id.clone();
    tokio::spawn(async move {
        let is_default = soul_t == DEFAULT_SOUL_ID;
        let res = if is_default {
            owner_t.turn_submit(&text, None, Some(&place_t), None).await
        } else {
            owner_t
                .turn_submit_to_soul(&text, None, Some(&place_t), None, &soul_t)
                .await
        };
        let _ = tx.send(res.map_err(|e| turn_error_from_admin(&e)));
    });
    let stream = futures_util::stream::unfold(
        ChatStream {
            owner,
            soul_id,
            place,
            preview: Some(preview),
            result_rx: Some(rx),
            last_draft: String::new(),
            start_total,
            seen_window_events: 0,
            started_at: std::time::Instant::now(),
            flushing_started_at: None,
            finished: false,
            pending,
        },
        |mut st| async move {
            let ev = next_chat_event(&mut st).await?;
            Some((Ok::<Event, Infallible>(ev), st))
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

fn headers_event_stream() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    h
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
    let soul_id = if is_concierge {
        DEFAULT_SOUL_ID.to_owned()
    } else {
        body.get("soul_id")
            .and_then(Value::as_str)
            .map_or_else(|| soul_from_place(&place), ToOwned::to_owned)
    };
    if !is_concierge && !s.owner.soul_routable_known(&soul_id) {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    }

    let now_ms = s.owner.handle().clock().now().as_millis();
    let auto_title = {
        let mut meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
        meta.touch(&place, now_ms);
        let cur = meta.title_for(&place).map(str::trim);
        let needs_auto = !is_concierge
            && matches!(
                cur,
                None | Some("") | Some("Chat baru") | Some("New chat")
            )
            || cur == Some(place.as_str());
        if needs_auto {
            if let Some(derived) = derive_session_title(&raw_text) {
                meta.rename(&place, &derived);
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
    if let Some(handles) = body.get("attachments").and_then(Value::as_array) {
        let att_meta: Vec<(String, Option<(String, String)>)> = {
            let meta_map = s
                .attachment_meta
                .lock()
                .unwrap_or_else(|e| e.into_inner());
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
                    Some(format!(
                        "\n[staged_workspace_file: path=\"{staged_path}\" filename=\"{filename}\" mime=\"{mime}\"]"
                    ))
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(line) = staged_line {
                text.push_str(&line);
            } else {
                text.push_str(&format!("\n[attachment:{id}]"));
            }
        }
    }
    chat_sse_response(&s, place, soul_id, text, auto_title).await
}

pub async fn cancel_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
    let soul = soul_from_place(&place);
    if s.owner.soul_routable_known(&soul) {
        match s.owner.turn_cancel_soul(Some(&soul)) {
            Ok(v) => ok_json(v),
            Err(e) => admin_err(&e),
        }
    } else {
        ok_json(s.owner.turn_cancel())
    }
}

pub async fn regenerate_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
    let soul = soul_from_place(&place);
    let events = match all_events_for_soul(&s.owner, &soul).await {
        Ok(e) => e,
        Err(e) => return admin_err(&e),
    };
    let owner_actor = s.owner.owner_actor().as_str().to_owned();
    let messages = messages_from_events(&events, &place, &owner_actor);
    let Some(last_user) = messages
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .and_then(|m| m.get("text").and_then(Value::as_str).map(ToOwned::to_owned))
    else {
        return err_json(StatusCode::BAD_REQUEST, "no_user_message_to_regenerate");
    };
    chat_sse_response(&s, place, soul, last_user, None).await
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

pub async fn attachment_post_handler(State(s): State<AppState>, mut mp: Multipart) -> Response {
    while let Some(field) = match mp.next_field().await {
        Ok(f) => f,
        Err(e) => return err_json(StatusCode::BAD_REQUEST, &format!("multipart_error:{e}")),
    } {
        if field.name() != Some("file") {
            continue;
        }
        let filename = field.file_name().unwrap_or("upload").to_owned();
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
                    .ingest_inline_bytes("web", &actor, None, slot, &bytes, now)
                    .map_err(|e| match e {
                        monoharness_gateway::AttachmentCustodyError::InlineLimitExceeded { .. } => {
                            (StatusCode::PAYLOAD_TOO_LARGE, "attachment_too_large".to_owned())
                        }
                        other => (StatusCode::INTERNAL_SERVER_ERROR, format!("custody_error:{other}")),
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
                        .promote_staged_blob(&staged.blob_ref, "web", &actor, None, slot, now)
                        .map_err(|e| {
                            (StatusCode::INTERNAL_SERVER_ERROR, format!("custody_error:{e}"))
                        }),
                    Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, format!("custody_error:{e}"))),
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
                    "url": format!("/api/attachments/{}", handle.handle_id),
                }))
            }
            Err((status, msg)) => err_json(status, &msg),
        };
    }
    err_json(StatusCode::BAD_REQUEST, "missing_file_field")
}

pub async fn attachment_get_handler(
    State(s): State<AppState>,
    Path(handle): Path<String>,
) -> Response {
    let now = s.owner.handle().clock().now();
    let bytes = {
        let mut store = s.attachments.lock().unwrap_or_else(|e| e.into_inner());
        store.fetch_scoped_bytes("web", &handle, now)
    };
    match bytes {
        Ok(data) => {
            let mime = s
                .attachment_meta
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&handle)
                .and_then(|m| m.get("mime_type"))
                .and_then(Value::as_str)
                .unwrap_or("application/octet-stream")
                .to_owned();
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, mime)
                .header("x-content-type-options", "nosniff")
                .header(header::CONTENT_LENGTH, data.len().to_string())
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

pub async fn artifacts_create_handler(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let soul = body.get("soul_id").and_then(Value::as_str);
    let mut payload = serde_json::Map::new();
    for key in ["id", "title", "content", "mime_type", "soul_id", "origin"] {
        if let Some(val) = body.get(key).and_then(Value::as_str) {
            payload.insert(key.to_owned(), json!(val));
        }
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
    if title.is_none() && pinned.is_none() {
        return err_json(StatusCode::BAD_REQUEST, "missing_patch_fields");
    }
    let mut latest: Option<Value> = None;
    if let Some(title) = title {
        let res = s
            .owner
            .invoke_body_capability(
                "artifact.rename",
                json!({ "id": id, "title": title }),
                soul,
            )
            .await;
        match map_workspace_artifact_receipt(res) {
            Ok(v) => latest = Some(v),
            Err((status, code)) => return err_json(status, &code),
        }
    }
    if let Some(pinned) = pinned {
        let res = s
            .owner
            .invoke_body_capability(
                "artifact.pin",
                json!({ "id": id, "pinned": pinned }),
                soul,
            )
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
    let queried_soul = q.get("soul_id").and_then(Value::as_str).unwrap_or(DEFAULT_SOUL_ID);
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

pub async fn providers_list_handler(State(s): State<AppState>) -> Response {
    match s.owner.providers_list() {
        Ok(mut v) => {
            let current_provider = v
                .get("current")
                .and_then(|c| c.get("provider"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            if let Some(rows) = v.get_mut("providers").and_then(Value::as_array_mut) {
                for row in rows {
                    let Some(obj) = row.as_object_mut() else {
                        continue;
                    };
                    let key_set = obj.get("key_set").and_then(Value::as_bool).unwrap_or(false);
                    let logged_in = obj
                        .get("logged_in")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    obj.insert("key_set".to_owned(), json!(key_set));
                    obj.insert("logged_in".to_owned(), json!(logged_in));
                    obj.insert("configured".to_owned(), json!(key_set || logged_in));
                    if let Some(id) = obj.get("id").and_then(Value::as_str).map(ToOwned::to_owned) {
                        obj.insert(
                            "current".to_owned(),
                            json!(current_provider.as_deref() == Some(id.as_str())),
                        );
                        // Cached discovery count only (cache read, no network).
                        let model_count = match s.owner.models_discover(&id, false).await {
                            Ok(cached) => cached
                                .get("models")
                                .and_then(Value::as_array)
                                .map_or(0, Vec::len),
                            Err(_) => 0,
                        };
                        obj.insert("model_count".to_owned(), json!(model_count));
                    }
                }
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
    let Some(api_key) = body
        .get("api_key")
        .or_else(|| body.get("key"))
        .and_then(Value::as_str)
    else {
        return err_json(StatusCode::BAD_REQUEST, "missing_api_key");
    };
    match s.owner.secrets_set(&id, api_key).await {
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

    let has_icon = matches!(
        crate::plugin_ui::resolve_plugin_icon_in_state(s, &id),
        monoharness_gateway::PluginIconResolution::Valid(_)
    );
    obj.insert("has_icon".to_owned(), Value::Bool(has_icon));
    obj.insert(
        "icon_url".to_owned(),
        if has_icon {
            Value::String(format!("/api/plugins/{id}/icon"))
        } else {
            Value::Null
        },
    );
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

    let has_icon = matches!(
        crate::plugin_ui::resolve_plugin_icon_in_state(s, &id),
        monoharness_gateway::PluginIconResolution::Valid(_)
    );
    obj.insert(
        "icon_url".to_owned(),
        if has_icon {
            Value::String(format!("/api/plugins/{id}/icon"))
        } else {
            Value::Null
        },
    );
}

pub async fn plugins_list_handler(State(s): State<AppState>) -> Response {
    let mut v = s.owner.plugins_list();
    if let Some(arr) = v.get_mut("plugins").and_then(Value::as_array_mut) {
        for item in arr {
            if let Some(obj) = item.as_object_mut() {
                enrich_web_plugin_entry(&s, obj);
            }
        }
    }
    ok_json(v)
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
    let from_source = body
        .get("from_source")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    match s
        .owner
        .marketplace_install(target, version, from_source, false)
        .await
    {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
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
    plugin_action(&s, &id, "start", q.get("soul_id").and_then(Value::as_str)).await
}
pub async fn plugin_stop_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    plugin_action(&s, &id, "stop", q.get("soul_id").and_then(Value::as_str)).await
}
pub async fn plugin_restart_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    plugin_action(&s, &id, "restart", q.get("soul_id").and_then(Value::as_str)).await
}

async fn plugin_enable_handler(s: &AppState, id: String, enabled: bool) -> Response {
    let patch = json!({ "plugins": { id.clone(): { "enabled": enabled } } });
    match s.owner.config_apply(&patch).await {
        Ok(_) => ok_json(json!({ "ok": true, "id": id, "enabled": enabled })),
        Err(e) => admin_err(&e),
    }
}

pub async fn plugin_enable_true_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    plugin_enable_handler(&s, id, true).await
}
pub async fn plugin_enable_false_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    plugin_enable_handler(&s, id, false).await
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

pub async fn approvals_list_handler(State(s): State<AppState>) -> Response {
    match s.owner.approvals_pending().await {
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
    let approved = body
        .get("approved")
        .and_then(Value::as_bool)
        .or_else(|| body.get("approve").and_then(Value::as_bool))
        .unwrap_or(false);
    let entries = match s.owner.approvals_pending().await {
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
    let params_json = json!({
        "headers": {
            "idempotency_key": format!("web-{}", crate::auth::random_hex_32()[..16].to_owned()),
            "protocol_version": { "major": 1, "minor": 0 },
        },
        "action_id": id,
        "h_act": h_act,
        "state_epoch": state_epoch,
        "approved": approved,
        "resolver": s.owner.owner_actor().as_str(),
        "resolved_at_ms": now_ms(&s.owner),
    });
    let params: monoharness_protocol::ApprovalResolveParams =
        match serde_json::from_value(params_json) {
            Ok(p) => p,
            Err(e) => {
                return err_json(
                    StatusCode::BAD_REQUEST,
                    &format!("invalid_resolve_params:{e}"),
                );
            }
        };
    match s.owner.approvals_resolve(params).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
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
    cursors: BTreeMap<String, usize>,
    started: bool,
    pending: VecDeque<Event>,
}

pub async fn events_stream_handler(State(s): State<AppState>) -> Response {
    let stream = futures_util::stream::unfold(
        EventsStream {
            owner: Arc::clone(&s.owner),
            cursors: BTreeMap::new(),
            started: false,
            pending: VecDeque::new(),
        },
        |mut st| async move {
            if let Some(ev) = st.pending.pop_front() {
                return Some((Ok::<Event, Infallible>(ev), st));
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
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
                        if kind == "percept" && !place.is_empty() {
                            derived_events.push(sse_event(
                                "turn.started",
                                &json!({
                                    "type": "turn.started",
                                    "place": place,
                                    "soul_id": sid,
                                }),
                            ));
                        } else if kind == "action"
                            && let Some(cap_id) =
                                detail_field(ev, "capability_id").and_then(Value::as_str)
                        {
                            if cap_id == "chat.speak" && !place.is_empty() {
                                let text =
                                    value_text(ev.get("payload").unwrap_or(&Value::Null));
                                if !text.is_empty() {
                                    let ev_name =
                                        if batch_has_promise { "promise" } else { "reply" };
                                    derived_events.push(sse_event(
                                        ev_name,
                                        &json!({
                                            "type": ev_name,
                                            "place": place,
                                            "soul_id": sid,
                                            "text": text,
                                        }),
                                    ));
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
async fn merged_promises(state: &AppState, soul_id: Option<&str>) -> Vec<Value> {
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
                if !obj.contains_key("text") {
                    let condition = obj.get("condition").cloned().unwrap_or(Value::Null);
                    obj.insert("text".to_owned(), condition);
                }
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
    merged
}

pub async fn promises_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let soul_id = q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned);
    let soul_filter = soul_id.as_deref().filter(|sid| *sid != DEFAULT_SOUL_ID);
    let promises = merged_promises(&s, soul_filter).await;
    ok_json(json!({
        "promises": promises,
        "expectations": promises,
        "reminders": promises,
    }))
}

/// `GET /api/jobs`: scheduled promise/reminder expectations as jobs. There
/// is no separate user-job store in the gateway (lab jobs stay on the
/// admin socket), so jobs are the open promise expectations with due
/// times projected from the same merged source as `/api/promises`.
pub async fn jobs_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let soul_id = q
        .get("soul_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned);
    let soul_filter = soul_id.as_deref().filter(|sid| *sid != DEFAULT_SOUL_ID);
    let jobs = merged_promises(&s, soul_filter).await;
    ok_json(json!({ "jobs": jobs, "reminders": jobs }))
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
        .route(
            "/sessions/{place}",
            patch(session_patch_handler).delete(session_delete_handler),
        )
        .route("/sessions/{place}/messages", get(messages_handler))
        .route("/sessions/{place}/chat", post(chat_handler))
        .route("/sessions/{place}/cancel", post(cancel_handler))
        .route("/sessions/{place}/regenerate", post(regenerate_handler))
        .route(
            "/attachments",
            post(attachment_post_handler)
                .layer(DefaultBodyLimit::max(MAX_UPLOAD_ATTACHMENT_BYTES + 1024 * 1024)),
        )
        .route("/attachments/{handle}", get(attachment_get_handler))
        .route(
            "/artifacts",
            get(artifacts_list_handler).post(artifacts_create_handler),
        )
        .route(
            "/artifacts/{id}",
            get(artifacts_get_handler)
                .patch(artifacts_patch_handler)
                .delete(artifacts_delete_handler),
        )
        .route("/artifacts/{id}/versions", post(artifacts_version_handler))
        .route("/config/schema", get(config_schema_handler))
        .route(
            "/config",
            get(config_get_handler).patch(config_patch_handler),
        )
        .route("/providers", get(providers_list_handler))
        .route("/providers/{id}/secret", post(provider_secret_handler))
        .route("/providers/{id}/test", post(provider_test_handler))
        .route("/providers/{id}/models", get(provider_models_handler))
        .route("/plugins", get(plugins_list_handler))
        .route("/marketplace", get(marketplace_handler))
        .route("/plugins/install", post(plugins_install_handler))
        .route("/plugins/{id}/start", post(plugin_start_handler))
        .route("/plugins/{id}/stop", post(plugin_stop_handler))
        .route("/plugins/{id}/restart", post(plugin_restart_handler))
        .route("/plugins/{id}/enable", post(plugin_enable_true_handler))
        .route("/plugins/{id}/disable", post(plugin_enable_false_handler))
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
        .route("/update/check", get(update_check_handler))
        .layer(middleware::from_fn_with_state(state, require_api_auth))
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
