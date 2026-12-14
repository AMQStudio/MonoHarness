//! REST + SSE API handlers backing `/api/*`, plus the auth middleware.
//! Every handler talks to `Arc<GatewayOwner>` directly; no secret material
//! from `secrets.toml` is ever echoed (provider endpoints are write-only).

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Router, extract::Request};
use futures_util::StreamExt;
use monoharness_gateway::{AdminError, GatewayOwner};
use monoharness_protocol::ModalitySlot;
use serde_json::{Value, json};

use crate::AppState;
use crate::auth::{CSRF_HEADER, ct_eq, is_allowed_origin, is_loopback_host, session_cookie};
use crate::sse::{
    event_audience, event_kind, event_place, event_text, messages_from_events, sse_event,
};

const DEFAULT_SOUL_ID: &str = "soul";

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

fn ok_json(v: Value) -> Response {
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

/// Setup is needed when the current provider is not keyless and holds no key.
pub fn needs_setup(owner: &GatewayOwner) -> bool {
    let Ok(list) = owner.providers_list() else {
        return true;
    };
    let current = list
        .get("current")
        .and_then(|c| c.get("provider"))
        .and_then(Value::as_str);
    let Some(providers) = list.get("providers").and_then(Value::as_array) else {
        return true;
    };
    match current {
        None => !providers
            .iter()
            .any(|p| p.get("key_set").and_then(Value::as_bool) == Some(true)),
        Some(cur) => providers
            .iter()
            .find(|p| p.get("id").and_then(Value::as_str) == Some(cur))
            .is_some_and(|p| {
                p.get("keyless").and_then(Value::as_bool) != Some(true)
                    && p.get("key_set").and_then(Value::as_bool) != Some(true)
                    && p.get("logged_in").and_then(Value::as_bool) != Some(true)
            }),
    }
}

async fn all_events(owner: &GatewayOwner) -> Result<Vec<Value>, AdminError> {
    let v = owner.events_since(0).await?;
    Ok(v.get("events")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default())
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
        .and_then(|v| session_cookie(v.to_str().ok()));
    if !cookie.is_some_and(|v| ct_eq(v, state.auth.session_id())) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let mutating = matches!(
        req.method(),
        &Method::POST | &Method::PATCH | &Method::PUT | &Method::DELETE
    );
    if mutating {
        let csrf_ok = req
            .headers()
            .get(CSRF_HEADER)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| ct_eq(v, state.auth.csrf_token()));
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

// ---------------------------------------------------------------- status / setup

pub async fn status_handler(State(s): State<AppState>) -> Response {
    let pending = s.owner.approvals_pending().await.map_or(0, |v| v.len());
    ok_json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "csrf_token": s.auth.csrf_token(),
        "default_soul_id": default_soul_id(&s.owner),
        "needs_setup": needs_setup(&s.owner),
        "gateway_online": true,
        "pending_approvals": pending,
    }))
}

pub async fn setup_status_handler(State(s): State<AppState>) -> Response {
    ok_json(json!({ "needs_setup": needs_setup(&s.owner) }))
}

pub async fn setup_complete_handler(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let provider = body.get("provider").and_then(Value::as_str);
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
    if let Some(locale) = body.get("locale").and_then(Value::as_str) {
        patch.insert("soul".to_owned(), json!({ "language": locale }));
    }
    let mut soul_patch = patch
        .get("soul")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(theme) = body.get("theme").and_then(Value::as_str) {
        patch.insert("ui".to_owned(), json!({ "theme": theme }));
    }
    if let Some(name) = body.get("display_name").and_then(Value::as_str) {
        soul_patch.insert("name".to_owned(), json!(name));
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
    ok_json(json!({ "ok": true, "needs_setup": needs_setup(&s.owner) }))
}

// ---------------------------------------------------------------- souls

pub async fn souls_list_handler(State(s): State<AppState>) -> Response {
    match s.owner.souls_list() {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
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

pub async fn souls_create_handler(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    match s.owner.souls_create(&with_idempotency(body)) {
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
    params.insert("soul_id".to_owned(), json!(id));
    match s
        .owner
        .souls_update(&with_idempotency(Value::Object(params)))
    {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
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

fn session_obj(meta: &crate::artifacts::SessionsMeta, place: &str, soul_id: &str) -> Value {
    json!({
        "place": place,
        "soul_id": soul_id,
        "title": meta.title_for(place).unwrap_or(place),
    })
}

pub async fn sessions_list_handler(
    State(s): State<AppState>,
    Path(soul_id): Path<String>,
) -> Response {
    if !s.owner.soul_routable_known(&soul_id) {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    }
    let events = all_events(&s.owner).await.unwrap_or_default();
    let meta = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
    let mut places: Vec<String> = Vec::new();
    let push = |places: &mut Vec<String>, p: &str| {
        if !p.is_empty() && !meta.is_hidden(p) && !places.iter().any(|x| x == p) {
            places.push(p.to_owned());
        }
    };
    for ev in &events {
        let place = event_place(ev);
        if place.starts_with(&format!("web:{soul_id}"))
            || event_audience(ev).iter().any(|a| a == &soul_id)
        {
            push(&mut places, &place);
        }
    }
    for (place, entry) in &meta.extra {
        if entry.get("soul_id").and_then(Value::as_str) == Some(soul_id.as_str()) {
            push(&mut places, place);
        }
    }
    push(&mut places, &format!("web:{soul_id}"));
    let sessions: Vec<Value> = places
        .iter()
        .map(|p| session_obj(&meta, p, &soul_id))
        .collect();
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
) -> Response {
    s.sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .hide(&place);
    ok_json(json!({ "ok": true, "place": place }))
}

pub async fn messages_handler(State(s): State<AppState>, Path(place): Path<String>) -> Response {
    let events = match all_events(&s.owner).await {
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
    place: String,
    preview: Option<monoharness_gateway::PreviewSubscription>,
    result_rx: Option<tokio::sync::oneshot::Receiver<Result<Value, String>>>,
    last_draft: String,
    start_total: usize,
    finished: bool,
    pending: VecDeque<Event>,
}

impl ChatStream {
    /// Queues final assistant texts from the event log (post-turn), then `done`.
    async fn flush_final(&mut self) {
        // The receipt/assistant event can land just after turn submission
        // returns; poll briefly so the final delta is not lost to a race.
        let mut events = all_events(&self.owner).await.unwrap_or_default();
        for _ in 0..20 {
            let has_text = events.iter().skip(self.start_total).any(|ev| {
                event_place(ev) == self.place
                    && event_kind(ev) != "percept"
                    && !event_text(ev, &self.place).trim().is_empty()
            });
            if has_text {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            events = all_events(&self.owner).await.unwrap_or_default();
        }
        for ev in events.iter().skip(self.start_total) {
            if event_place(ev) != self.place || event_kind(ev) == "percept" {
                continue;
            }
            let text = event_text(ev, &self.place);
            if text.trim().is_empty() || text == self.last_draft {
                continue;
            }
            self.pending
                .push_back(sse_event("delta", &json!({ "text": text })));
        }
        self.pending
            .push_back(sse_event("done", &json!({ "ok": true })));
    }
}

async fn next_chat_event(st: &mut ChatStream) -> Option<Event> {
    loop {
        if let Some(ev) = st.pending.pop_front() {
            return Some(ev);
        }
        if st.finished {
            return None;
        }
        // Poll preview briefly while the turn runs.
        if st.result_rx.is_some()
            && let Some(preview) = st.preview.as_mut()
        {
            match tokio::time::timeout(Duration::from_millis(30), preview.recv()).await {
                Ok(Some(monoharness_gateway::PreviewEvent::Draft { text, .. })) => {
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
                Ok(Some(monoharness_gateway::PreviewEvent::End { .. })) => {
                    st.preview = None;
                }
                Ok(None) => st.preview = None,
                Err(_) => {}
            }
        }
        if let Some(rx) = st.result_rx.as_mut()
            && let Ok(result) = rx.try_recv()
        {
            st.result_rx = None;
            st.finished = true;
            match result {
                Ok(_) => st.flush_final().await,
                Err(msg) => {
                    st.pending
                        .push_back(sse_event("error", &json!({ "error": msg })));
                }
            }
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
) -> Response {
    let owner = Arc::clone(&state.owner);
    // Capture the pre-turn event count so the final flush only emits this
    // turn's assistant texts.
    let start_total = all_events(&owner).await.map_or(0, |e| e.len());
    let preview = owner.handle().preview().subscribe();
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<Value, String>>();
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
        let _ = tx.send(res.map_err(|e| e.to_string()));
    });
    let stream = futures_util::stream::unfold(
        ChatStream {
            owner,
            place,
            preview: Some(preview),
            result_rx: Some(rx),
            last_draft: String::new(),
            start_total,
            finished: false,
            pending: VecDeque::new(),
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
    let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
        return err_json(StatusCode::BAD_REQUEST, "missing_text");
    };
    let soul_id = body
        .get("soul_id")
        .and_then(Value::as_str)
        .map_or_else(|| soul_from_place(&place), ToOwned::to_owned);
    if !s.owner.soul_routable_known(&soul_id) {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    }
    // Reference attachment handles in the turn text so custody handles travel
    // with the percept instead of raw bytes.
    let mut text = text;
    if let Some(handles) = body.get("attachments").and_then(Value::as_array) {
        for h in handles {
            if let Some(id) = h
                .as_str()
                .or_else(|| h.get("handle").and_then(Value::as_str))
            {
                text.push_str(&format!("\n[attachment:{id}]"));
            }
        }
    }
    chat_sse_response(&s, place, soul_id, text).await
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
    let events = match all_events(&s.owner).await {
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
    chat_sse_response(&s, place.clone(), soul_from_place(&place), last_user).await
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

fn modality_for(mime: &str) -> ModalitySlot {
    if mime.starts_with("image/") {
        ModalitySlot::Image
    } else if mime.starts_with("audio/") {
        ModalitySlot::AudioVoice
    } else if mime.starts_with("video/") {
        ModalitySlot::Video
    } else {
        ModalitySlot::SensorBlob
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
        let now = s.owner.handle().clock().now();
        let actor = s.owner.owner_actor().clone();
        let size = bytes.len() as u64;
        let result = {
            let mut store = s.attachments.lock().unwrap_or_else(|e| e.into_inner());
            store.ingest_inline_bytes("web", &actor, None, modality_for(&mime), &bytes, now)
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
            Err(monoharness_gateway::AttachmentCustodyError::InlineLimitExceeded { .. }) => {
                err_json(StatusCode::PAYLOAD_TOO_LARGE, "attachment_too_large")
            }
            Err(e) => err_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("custody_error:{e}"),
            ),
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

pub async fn artifacts_list_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let soul = q.get("soul_id").and_then(Value::as_str);
    let store = s.artifacts.lock().unwrap_or_else(|e| e.into_inner());
    ok_json(json!({ "artifacts": store.list(soul) }))
}

pub async fn artifacts_create_handler(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let mut store = s.artifacts.lock().unwrap_or_else(|e| e.into_inner());
    let created = store.create(&body);
    (StatusCode::CREATED, Json(created)).into_response()
}

pub async fn artifacts_get_handler(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    let store = s.artifacts.lock().unwrap_or_else(|e| e.into_inner());
    match store.get(&id) {
        Some(v) => ok_json(v),
        None => err_json(StatusCode::NOT_FOUND, "artifact_not_found"),
    }
}

pub async fn artifacts_version_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let mut store = s.artifacts.lock().unwrap_or_else(|e| e.into_inner());
    match store.add_version(&id, &body) {
        Some(v) => ok_json(v),
        None => err_json(StatusCode::NOT_FOUND, "artifact_not_found"),
    }
}

// ---------------------------------------------------------------- config / providers

pub async fn config_schema_handler(State(s): State<AppState>) -> Response {
    ok_json(s.owner.config_schema())
}

pub async fn config_get_handler(State(s): State<AppState>, Query(q): Query<Value>) -> Response {
    let mut params = serde_json::Map::new();
    if let Some(sid) = q.get("soul_id").and_then(Value::as_str) {
        params.insert("soul_id".to_owned(), json!(sid));
    }
    match s.owner.config_get_soul(&Value::Object(params)) {
        Ok(v) => ok_json(v),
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
        Ok(v) => ok_json(v),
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
    match s.owner.providers_test(&id, api_key).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn provider_models_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    match s.owner.models_discover(&id, false).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

// ---------------------------------------------------------------- plugins / marketplace

pub async fn plugins_list_handler(State(s): State<AppState>) -> Response {
    ok_json(s.owner.plugins_list())
}

pub async fn marketplace_handler(State(s): State<AppState>) -> Response {
    match s.owner.marketplace_catalog() {
        Ok(v) => ok_json(v),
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
            if state == "running" {
                let ev = sse_event(
                    "done",
                    &json!({ "ok": true, "plugin_id": st.plugin_id, "state": state }),
                );
                st.last_state = state;
                return Some((Ok::<Event, Infallible>(ev), st));
            }
            if state == st.last_state && st.ticks > 1 {
                return Some((
                    Ok::<Event, Infallible>(sse_event(
                        "keep-alive",
                        &json!({ "plugin_id": st.plugin_id, "state": state }),
                    )),
                    st,
                ));
            }
            st.last_state = state.clone();
            Some((
                Ok::<Event, Infallible>(sse_event(
                    "pairing",
                    &json!({ "plugin_id": st.plugin_id, "state": state }),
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

pub async fn approvals_list_handler(State(s): State<AppState>) -> Response {
    match s.owner.approvals_pending().await {
        Ok(entries) => {
            let list: Vec<Value> = entries
                .iter()
                .map(|e| {
                    json!({
                        "id": e.action_id, "action_id": e.action_id,
                        "capability_id": e.capability_id, "places": e.places,
                        "audience": e.audience, "taint": e.taint,
                        "state_epoch": e.state_epoch, "h_act": e.h_act,
                        "reason_code": e.reason_code, "requester": e.requester,
                        "origin": e.origin, "timestamp_ms": e.timestamp_ms,
                        "expires_at_ms": e.expires_at_ms,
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
    cursor: usize,
    started: bool,
}

pub async fn events_stream_handler(State(s): State<AppState>) -> Response {
    let stream = futures_util::stream::unfold(
        EventsStream {
            owner: Arc::clone(&s.owner),
            cursor: 0,
            started: false,
        },
        |mut st| async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            let v = st.owner.events_since(st.cursor).await.ok()?;
            let total = v.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
            if !st.started {
                st.started = true;
                st.cursor = total;
                return Some((
                    Ok::<Event, Infallible>(sse_event(
                        "ready",
                        &json!({ "type": "ready", "total": total }),
                    )),
                    st,
                ));
            }
            let events = v
                .get("events")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            st.cursor = total;
            if events.is_empty() {
                return Some((
                    Ok::<Event, Infallible>(sse_event(
                        "keep-alive",
                        &json!({ "type": "keep-alive", "total": total }),
                    )),
                    st,
                ));
            }
            // Emit the batch head; remaining entries follow on later polls via
            // `cursor` already advanced — batch as one event to stay lossless.
            Some((
                Ok::<Event, Infallible>(sse_event(
                    "event",
                    &json!({ "type": "event", "events": events, "total": total }),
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
        .route("/attachments", post(attachment_post_handler))
        .route("/attachments/{handle}", get(attachment_get_handler))
        .route(
            "/artifacts",
            get(artifacts_list_handler).post(artifacts_create_handler),
        )
        .route("/artifacts/{id}", get(artifacts_get_handler))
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
        .layer(middleware::from_fn_with_state(state, require_api_auth))
}
