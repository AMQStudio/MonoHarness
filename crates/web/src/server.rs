//! Axum bootstrap: loopback listener, boot-token exchange, API nesting,
//! SPA fallback. Binds `127.0.0.1` only — never `0.0.0.0`.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::Deserialize;

use crate::AppState;
use crate::auth::{AuthState, ct_eq};
use crate::routes;

#[derive(Debug, Clone, Default)]
pub struct WebConfig {
    /// Requested port; `0` = OS-chosen ephemeral port.
    pub port: u16,
    /// Frontend dev-server base URL for `--dev-proxy` (e.g. `http://127.0.0.1:5173`).
    pub dev_proxy: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BootQuery {
    pub t: Option<String>,
}

/// `GET /auth/boot?t=<boot_token>`: exchanges the one-time boot token and
/// redirects to the SPA shell. Before the local owner registers, no session
/// cookie is issued — the SPA lands on the first-visit Register screen, with the
/// setup cookie that lets this browser (and only it) create the owner account.
/// Once registered, the first boot exchange issues the boot session cookie so the
/// CLI-opened browser is signed in immediately; later exchanges of the same token
/// issue no cookie, and like direct visits to `/` without a cookie they see the
/// Login screen (via `GET /api/auth/state`).
pub async fn boot_handler(State(state): State<AppState>, Query(q): Query<BootQuery>) -> Response {
    let valid =
        q.t.as_deref()
            .is_some_and(|t| ct_eq(t, state.auth.boot_token()));
    if !valid {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "invalid_boot_token" })),
        )
            .into_response();
    }
    let mut resp = Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, "/")
        .body(axum::body::Body::empty())
        .expect("static redirect headers are valid");
    if state.owner_auth.is_registered() && state.auth.claim_boot_sign_in() {
        let auth = Arc::clone(&state.auth);
        let res = tokio::task::spawn_blocking(move || auth.persist_boot_session())
            .await
            .map_err(|e| e.to_string())
            .and_then(|inner| inner.map_err(|e| e.to_string()));
        let sid = match res {
            Ok(sid) => sid,
            Err(msg) => {
                state.auth.release_boot_sign_in();
                return routes::err_json(StatusCode::INTERNAL_SERVER_ERROR, &msg);
            }
        };
        resp.headers_mut().insert(
            header::SET_COOKIE,
            HeaderValue::from_str(&AuthState::cookie_value_for(&sid))
                .unwrap_or_else(|_| HeaderValue::from_static("mono_session=; Path=/")),
        );
    } else if !state.owner_auth.is_registered()
        && let Ok(v) = HeaderValue::from_str(&state.auth.setup_cookie_value())
    {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    resp
}

async fn assets_fallback(State(state): State<AppState>, req: axum::extract::Request) -> Response {
    crate::assets::serve_asset(&state, req).await
}

/// Builds the full application router for `state`.
pub fn build_app(state: AppState) -> Router {
    // Live SSE bridges: soul creation and schedule firings
    // happen inside the gateway owner; forward them onto the global SSE channel so
    // sidebars and session bells update instantly without reload.
    {
        let turns = std::sync::Arc::clone(&state.turns);
        state
            .owner
            .set_soul_created_hook(std::sync::Arc::new(move |payload| {
                turns.emit_global(payload);
            }));
        let turns = std::sync::Arc::clone(&state.turns);
        state
            .owner
            .set_schedule_fired_hook(std::sync::Arc::new(move |payload| {
                turns.emit_global(payload);
            }));
        let turns = std::sync::Arc::clone(&state.turns);
        state
            .owner
            .set_channels_changed_hook(std::sync::Arc::new(move |payload| {
                turns.emit_global(payload);
            }));
    }
    if let Err(e) = state.auth.bind_data_dir(&state.data_dir) {
        eprintln!("web auth: failed to bind session store: {e}");
    }
    let api = routes::api_router(state.clone());
    let public_auth = routes::public_auth_router(state.clone());
    Router::new()
        .route("/auth/boot", get(boot_handler))
        .nest("/api/auth", public_auth)
        .nest("/api", api)
        .fallback(assets_fallback)
        .with_state(state)
}

/// Running server handle returned by [`start`].
pub struct WebServerHandle {
    /// Actually bound loopback port.
    pub port: u16,
    /// `http://127.0.0.1:<port>/auth/boot?t=<token>` — print/open this.
    pub boot_url: String,
    /// Per-boot auth secrets (cookie + CSRF already derivable).
    pub auth: Arc<AuthState>,
    shutdown: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl WebServerHandle {
    /// Signals open SSE streams and graceful HTTP shutdown, exiting cleanly
    /// within a short bound.
    pub async fn shutdown(mut self) {
        let _ = self.shutdown.send(true);
        if tokio::time::timeout(std::time::Duration::from_secs(3), &mut self.task)
            .await
            .is_err()
        {
            self.task.abort();
            let _ = self.task.await;
        }
    }
}

/// Binds `127.0.0.1:<port>` (falling back to an ephemeral port when a
/// requested port is busy) and serves in a spawned task.
pub async fn start(state: AppState, config: WebConfig) -> Result<WebServerHandle, String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], config.port));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) if config.port != 0 && e.kind() == std::io::ErrorKind::AddrInUse => {
            eprintln!(
                "web: port {} busy, falling back to an ephemeral port",
                config.port
            );
            tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .map_err(|e| format!("failed to bind web server: {e}"))?
        }
        Err(e) => return Err(format!("failed to bind web server on {addr}: {e}")),
    };
    let port = listener.local_addr().map_or(config.port, |a| a.port());
    state.auth.set_port(port);
    let auth_for_bind = Arc::clone(&state.auth);
    let data_dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || auth_for_bind.bind_data_dir(&data_dir))
        .await
        .map_err(|e| format!("failed to bind session store: {e}"))?
        .map_err(|e| format!("failed to bind session store: {e}"))?;
    let boot_url = format!(
        "http://127.0.0.1:{port}/auth/boot?t={}",
        state.auth.boot_token()
    );
    let auth = Arc::clone(&state.auth);
    if let Some(warning) = state.web_assets.placeholder_warning() {
        eprintln!("{warning}");
    }
    let app = build_app(state.clone());
    let shutdown = state.shutdown.clone();
    let mut shutdown_rx = shutdown.subscribe();
    tokio::spawn(routes::resume_interrupted_turns(state));
    let task = tokio::spawn(async move {
        let signal = async move {
            while !*shutdown_rx.borrow() {
                if shutdown_rx.changed().await.is_err() {
                    break;
                }
            }
        };
        if let Err(e) = axum::serve(listener, app)
            .with_graceful_shutdown(signal)
            .await
        {
            eprintln!("web server error: {e}");
        }
    });
    Ok(WebServerHandle {
        port,
        boot_url,
        auth,
        shutdown,
        task,
    })
}
