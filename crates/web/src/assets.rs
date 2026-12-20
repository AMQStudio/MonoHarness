//! WebUI SPA asset discovery and serving: checks `MONOHARNESS_WEB_DIR`, then
//! `<exe_dir>/web`, then embedded assets from `../../web/dist` (seeded by
//! `build.rs` when the frontend has not been built). Includes CSRF meta
//! injection, SPA fallback, and an optional Vite dev proxy.

use std::path::{Path, PathBuf};

use axum::body::Bytes;
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::Response;
use rust_embed::RustEmbed;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::AppState;
use crate::auth::{ct_eq, session_cookie};

/// Environment variable overriding WebUI static asset discovery.
pub const WEB_DIR_ENV: &str = "MONOHARNESS_WEB_DIR";

/// Marker present in the placeholder `index.html` seeded by `build.rs`.
pub const PLACEHOLDER_MARKER: &str = "MonoHarness WebUI (placeholder:";

#[derive(RustEmbed)]
#[folder = "../../web/dist"]
pub struct WebAssets;

/// Resolved runtime source for WebUI static assets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebAssetSource {
    /// Static directory on disk (`MONOHARNESS_WEB_DIR` or `<exe_dir>/web`).
    Dir(PathBuf),
    /// Assets compiled into the binary via `rust-embed`.
    Embedded,
}

impl WebAssetSource {
    /// Returns a startup warning if this source will serve the placeholder page.
    #[must_use]
    pub fn placeholder_warning(&self) -> Option<&'static str> {
        match self {
            Self::Dir(_) => None,
            Self::Embedded if embedded_is_placeholder() => Some(
                "warning: MonoHarness WebUI is serving the placeholder page (embedded SPA was not built). \
                 Fix: run `cd web && npm ci && npm run build` and rebuild, or set MONOHARNESS_WEB_DIR=<path-to-web/dist>.",
            ),
            Self::Embedded => None,
        }
    }

    /// Reads an asset at `rel_path` (e.g. `"index.html"` or `"assets/app.js"`).
    pub(crate) fn get(&self, rel_path: &str) -> Option<Bytes> {
        match self {
            Self::Dir(root) => read_dir_asset(root, rel_path),
            Self::Embedded => WebAssets::get(rel_path).map(|f| Bytes::from(f.data.into_owned())),
        }
    }
}

/// Resolves WebUI assets in priority order:
/// 1. `MONOHARNESS_WEB_DIR` (when set and containing `index.html`),
/// 2. `<exe_dir>/web` next to the binary (when containing `index.html`),
/// 3. the embedded `rust-embed` bundle.
#[must_use]
pub fn resolve_asset_source(env_dir: Option<&Path>, exe_dir: Option<&Path>) -> WebAssetSource {
    if let Some(dir) =
        env_dir.filter(|d| !d.as_os_str().is_empty() && d.join("index.html").is_file())
    {
        return WebAssetSource::Dir(dir.to_path_buf());
    }
    if let Some(exe_web) = exe_dir.map(|d| d.join("web"))
        && exe_web.join("index.html").is_file()
    {
        return WebAssetSource::Dir(exe_web);
    }
    WebAssetSource::Embedded
}

/// Discovers WebUI assets from the current process environment and executable location.
#[must_use]
pub fn discover_asset_source() -> WebAssetSource {
    let env_dir = std::env::var_os(WEB_DIR_ENV).map(PathBuf::from);
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    resolve_asset_source(env_dir.as_deref(), exe_dir.as_deref())
}

/// Returns `true` when `html` is the `build.rs` placeholder page rather than a built SPA.
#[must_use]
pub fn is_placeholder_html(html: &[u8]) -> bool {
    std::str::from_utf8(html).is_ok_and(|s| s.contains(PLACEHOLDER_MARKER))
}

/// Returns `true` when the compiled-in embedded `index.html` is the `build.rs`
/// placeholder (or missing).
#[must_use]
pub fn embedded_is_placeholder() -> bool {
    WebAssets::get("index.html").is_none_or(|f| is_placeholder_html(&f.data))
}

fn read_dir_asset(root: &Path, rel_path: &str) -> Option<Bytes> {
    if rel_path.is_empty() || rel_path.starts_with('/') || rel_path.contains('\\') {
        return None;
    }
    let canonical_root = root.canonicalize().ok()?;
    let canonical = root.join(rel_path).canonicalize().ok()?;
    if !canonical.starts_with(&canonical_root) || !canonical.is_file() {
        return None;
    }
    std::fs::read(canonical).ok().map(Bytes::from)
}

/// Clean fallback served when `web/dist` held no usable `index.html`.
pub const FALLBACK_HTML: &str = "<!doctype html><html><head><title>MonoHarness</title></head>\
<body id=\"root\">MonoHarness WebUI needs a frontend build (cd web && npm run build).</body></html>";

/// Injects `<meta name="mono-csrf" ...>` before `</head>` (first occurrence).
#[must_use]
pub fn inject_csrf(html: &str, csrf_token: &str) -> String {
    let meta = format!("<meta name=\"mono-csrf\" content=\"{csrf_token}\">");
    match html.find("</head>") {
        Some(pos) => format!("{}{meta}{}", &html[..pos], &html[pos..]),
        None => format!("{meta}{html}"),
    }
}

fn index_bytes(state: &AppState, headers: &HeaderMap) -> (Bytes, String) {
    let raw = state
        .web_assets
        .get("index.html")
        .unwrap_or_else(|| Bytes::from_static(FALLBACK_HTML.as_bytes()));
    let authenticated = session_cookie(headers.get(header::COOKIE).and_then(|v| v.to_str().ok()))
        .is_some_and(|v| ct_eq(v, state.auth.session_id()));
    if authenticated {
        let text = String::from_utf8_lossy(&raw);
        (
            Bytes::from(inject_csrf(&text, state.auth.csrf_token())),
            "text/html; charset=utf-8".to_owned(),
        )
    } else {
        (raw, "text/html; charset=utf-8".to_owned())
    }
}

fn content_type_for(path: &str) -> &'static str {
    mime_guess::from_path(path)
        .first_raw()
        .filter(|raw| !raw.is_empty())
        .unwrap_or("application/octet-stream")
}

/// Minimal `http://` GET proxy for `--dev-proxy` hot-reload mode (loopback dev servers).
async fn proxy_get(base: &str, path: &str) -> Option<(u16, Vec<u8>, String)> {
    let rest = base.strip_prefix("http://")?.trim_end_matches('/');
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok()?),
        None => (rest, 80),
    };
    let mut stream = TcpStream::connect((host, port)).await.ok()?;
    let req =
        format!("GET {path} HTTP/1.1\r\nHost: {rest}\r\nConnection: close\r\nAccept: */*\r\n\r\n");
    stream.write_all(req.as_bytes()).await.ok()?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.ok()?;
    let text = String::from_utf8_lossy(&raw);
    let header_end = text.find("\r\n\r\n")?;
    let (head, body) = raw.split_at(header_end + 4);
    let head = String::from_utf8_lossy(head);
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(502);
    let ctype = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-type:")
                .map(|v| v.trim().to_owned())
        })
        .unwrap_or_else(|| "application/octet-stream".to_owned());
    Some((status, body.to_vec(), ctype))
}

/// Serves an embedded asset, the SPA index (with client-route fallback), or a
/// dev-proxy response. Unmatched `/api/*` never reaches here (router 404s first).
pub async fn serve_asset(state: &AppState, req: Request<axum::body::Body>) -> Response {
    let path = req.uri().path().trim_start_matches('/').to_owned();
    let query = req
        .uri()
        .query()
        .map_or_else(String::new, |q| format!("?{q}"));

    if path.is_empty() || path == "index.html" {
        let (bytes, ctype) = index_bytes(state, req.headers());
        return html_response(bytes, &ctype);
    }
    if let Some(bytes) = state.web_assets.get(&path) {
        let ctype = content_type_for(&path);
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, ctype)
            .body(axum::body::Body::from(bytes))
            .expect("static response headers are valid");
    }
    if let Some(proxy) = &state.dev_proxy {
        let full = format!("/{path}{query}");
        if let Some((status, body, ctype)) = proxy_get(proxy, &full).await {
            return Response::builder()
                .status(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY))
                .header(header::CONTENT_TYPE, ctype)
                .body(axum::body::Body::from(body))
                .expect("static response headers are valid");
        }
    }
    // SPA fallback: client-side routes get the shell.
    if !path.contains('.') {
        let (bytes, ctype) = index_bytes(state, req.headers());
        return html_response(bytes, &ctype);
    }
    let mut resp = axum::response::IntoResponse::into_response(StatusCode::NOT_FOUND);
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp
}

fn html_response(bytes: Bytes, ctype: &str) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, ctype)
        .header(header::CACHE_CONTROL, "no-cache")
        .body(axum::body::Body::from(bytes))
        .expect("static response headers are valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csrf_meta_injected_into_head() {
        let out = inject_csrf("<html><head><title>x</title></head><body>", "tok123");
        assert!(out.contains("<meta name=\"mono-csrf\" content=\"tok123\">"));
        assert!(out.find("mono-csrf").unwrap() < out.find("</head>").unwrap());
    }

    #[test]
    fn embedded_placeholder_index_exists() {
        assert!(WebAssets::get("index.html").is_some());
    }

    #[test]
    fn content_types_cover_spa_assets() {
        assert_eq!(content_type_for("app.js"), "text/javascript");
        assert!(content_type_for("style.css").starts_with("text/css"));
        assert_eq!(content_type_for("logo.svg"), "image/svg+xml");
    }

    #[test]
    fn asset_discovery_order_env_beats_exe_beats_embedded() {
        let root = tempfile::tempdir().unwrap();
        let env_dir = root.path().join("env_web");
        let exe_dir = root.path().join("bin");
        let exe_web = exe_dir.join("web");
        std::fs::create_dir_all(&env_dir).unwrap();
        std::fs::create_dir_all(&exe_web).unwrap();
        std::fs::write(env_dir.join("index.html"), "<html>env</html>").unwrap();
        std::fs::write(exe_web.join("index.html"), "<html>exe</html>").unwrap();
        std::fs::write(root.path().join("secret.txt"), "nope").unwrap();

        // 1. MONOHARNESS_WEB_DIR wins when both are present.
        let src = resolve_asset_source(Some(&env_dir), Some(&exe_dir));
        assert_eq!(src, WebAssetSource::Dir(env_dir.clone()));
        assert_eq!(src.get("index.html").unwrap().as_ref(), b"<html>env</html>");
        assert!(src.get("../secret.txt").is_none());

        // 2. <exe_dir>/web wins when env dir is unset or lacks index.html.
        let empty_env = root.path().join("empty_env");
        std::fs::create_dir_all(&empty_env).unwrap();
        let src = resolve_asset_source(Some(&empty_env), Some(&exe_dir));
        assert_eq!(src, WebAssetSource::Dir(exe_web.clone()));
        assert_eq!(src.get("index.html").unwrap().as_ref(), b"<html>exe</html>");

        let src = resolve_asset_source(None, Some(&exe_dir));
        assert_eq!(src, WebAssetSource::Dir(exe_web));

        // 3. Embedded fallback when neither directory provides index.html.
        let empty_exe = root.path().join("empty_bin");
        std::fs::create_dir_all(&empty_exe).unwrap();
        assert_eq!(
            resolve_asset_source(None, Some(&empty_exe)),
            WebAssetSource::Embedded
        );
        assert_eq!(resolve_asset_source(None, None), WebAssetSource::Embedded);
    }

    #[test]
    fn placeholder_detection_distinguishes_placeholder_from_real_spa() {
        let placeholder = b"<!doctype html><html><head><title>MonoHarness</title></head><body id=\"root\">MonoHarness WebUI (placeholder: run npm run build in web/)</body></html>\n";
        let real_spa = b"<!doctype html><html><head><title>MonoHarness</title></head><body><div id=\"root\"></div><script type=\"module\" src=\"/assets/index.js\"></script></body></html>";

        assert!(is_placeholder_html(placeholder));
        assert!(!is_placeholder_html(real_spa));

        let dir = tempfile::tempdir().unwrap();
        assert!(
            WebAssetSource::Dir(dir.path().to_path_buf())
                .placeholder_warning()
                .is_none()
        );
        if embedded_is_placeholder() {
            let warning = WebAssetSource::Embedded
                .placeholder_warning()
                .expect("placeholder embedded build must warn");
            assert!(warning.contains("cd web && npm ci && npm run build"));
        } else {
            assert!(WebAssetSource::Embedded.placeholder_warning().is_none());
        }
    }
}
