//! Auth middleware for `/api/*` and the local owner register/login/logout routes.
use super::*;

/// `/api/*` gate: session cookie + loopback Host on every request; CSRF
/// header + loopback Origin (when present) on mutations.
pub async fn require_api_auth(State(state): State<AppState>, req: Request, next: Next) -> Response {
    if let Some(refused) = refuse_other_host(&state, req.headers()) {
        return refused;
    }
    // Static plugin UI files are public: a sandboxed (opaque-origin) plugin frame
    // loads its own scripts and styles without cookies or bearer tokens.
    if req.method() == Method::GET && is_plugin_ui_asset_path(req.uri().path()) {
        return next.run(req).await;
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
    let cookie = state.auth.session_in(req.headers()).map(ToOwned::to_owned);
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
        if !is_own_origin(req.headers(), state.auth.port()) {
            return err_json(StatusCode::FORBIDDEN, "bad_origin");
        }
    }
    next.run(req).await
}

// Public auth endpoints are exempt from the `mono_session` cookie and CSRF
// requirements (a first visit has neither), but NOT from loopback pinning:
// `Host` must name loopback and, on POSTs, any `Origin` present must be the
// bound loopback origin. Browsers always send `Origin` on POST, so this
// refuses cross-site form posts while keeping non-browser local clients
// (same trust domain as the boot token) working.

fn caller_session(headers: &HeaderMap, state: &AppState) -> Option<(String, String)> {
    let id = state.auth.session_in(headers)?;
    let csrf = state.auth.csrf_for_session(id)?;
    Some((id.to_owned(), csrf))
}

fn auth_session_response(
    state: &AppState,
    username: &str,
    session_id: &str,
    csrf_token: &str,
) -> Response {
    let mut resp = ok_json(json!({
        "authenticated": true,
        "username": username,
        "csrf_token": csrf_token,
    }));
    if let Ok(v) = HeaderValue::from_str(&state.auth.cookie_value_for(session_id)) {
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
        // `false`: this browser did not come through the boot link, so it cannot register.
        "can_register": !s.owner_auth.is_registered()
            && s.auth.proves_boot_link(
                headers.get(header::COOKIE).and_then(|v| v.to_str().ok()),
                None,
            ),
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

/// `POST /api/auth/register`: first-visit owner registration (409 once taken). Only the
/// browser the boot link opened (setup cookie) or a caller holding the boot token may
/// register, so another local user cannot claim the owner account first.
pub async fn auth_register_handler(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Some(resp) = hosted_mode_reject(&s) {
        return resp;
    }
    let cookie_header = headers.get(header::COOKIE).and_then(|v| v.to_str().ok());
    let body_token = body.get("boot_token").and_then(Value::as_str);
    // Without a body token the proof is the setup cookie: this browser came through the boot
    // link, so registering signs it in and spends the link's one sign-in.
    let spends_boot_link = body_token.is_none();
    if !s.auth.proves_boot_link(cookie_header, body_token) {
        return err_code_json(
            StatusCode::FORBIDDEN,
            "boot_link_required",
            "open the WebUI link printed in the terminal to create the owner account",
        );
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
            if spends_boot_link {
                s.auth.claim_boot_sign_in();
            }
            auth_session_response(&s, &username, &session_id, &csrf_token)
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
            auth_session_response(&s, &username, &session_id, &csrf_token)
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
    if let Ok(v) = HeaderValue::from_str(&s.auth.clear_cookie_value()) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    resp
}

/// The answer to a request under another name than this computer's own; a person who opened such an
/// address reads where to go instead.
fn refuse_other_host(state: &AppState, headers: &axum::http::HeaderMap) -> Option<Response> {
    let text = |name| headers.get(name).and_then(|v| v.to_str().ok());
    if text(header::HOST).is_some_and(is_loopback_host) {
        return None;
    }
    if !text(header::ACCEPT).is_some_and(|accept| accept.contains("text/html")) {
        return Some(err_json(StatusCode::FORBIDDEN, "bad_host"));
    }
    let home = format!("http://127.0.0.1:{}", state.auth.port());
    let page = format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width\"><title>MonoHarness</title>\
         <body style=\"font:16px/1.5 system-ui;max-width:32rem;margin:20vh auto;padding:0 1rem\">\
         <p>For your safety MonoHarness opens only on the computer where it runs, at <a href=\"{home}\">{home}</a>.</p>\
         <p lang=id>Demi keamanan, MonoHarness hanya terbuka di komputer tempat ia dijalankan, di alamat itu.</p>"
    );
    Some((StatusCode::FORBIDDEN, axum::response::Html(page)).into_response())
}

/// Loopback pinning for the public auth surface: loopback `Host` always;
/// loopback `Origin` when one is present (browsers send it on every POST).
pub async fn require_loopback_host(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    if let Some(refused) = refuse_other_host(&state, req.headers()) {
        return refused;
    }
    if matches!(req.method(), &Method::POST) && !is_own_origin(req.headers(), state.auth.port()) {
        return err_json(StatusCode::FORBIDDEN, "bad_origin");
    }
    next.run(req).await
}

/// `true` for `[/api]/plugins/{id}/ui/{file...}` except the `ui/invoke` endpoint.
fn is_plugin_ui_asset_path(path: &str) -> bool {
    let path = path.strip_prefix("/api").unwrap_or(path);
    let mut segs = path.trim_start_matches('/').splitn(4, '/');
    matches!(
        (segs.next(), segs.next(), segs.next(), segs.next()),
        (Some("plugins"), Some(id), Some("ui"), Some(rest))
            if !id.is_empty() && !rest.is_empty() && rest != "invoke"
    )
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
