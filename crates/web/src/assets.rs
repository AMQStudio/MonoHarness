//! Embedded SPA assets from `../../web/dist` (seeded by `build.rs` when the
//! frontend has not been built), CSRF meta injection, SPA fallback, and an
//! optional Vite dev proxy.

use axum::body::Bytes;
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::Response;
use rust_embed::RustEmbed;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::AppState;
use crate::auth::{ct_eq, session_cookie};

#[derive(RustEmbed)]
#[folder = "../../web/dist"]
pub struct WebAssets;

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
    let raw = WebAssets::get("index.html").map_or_else(
        || Bytes::from_static(FALLBACK_HTML.as_bytes()),
        |f| Bytes::from(f.data.into_owned()),
    );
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
    if let Some(file) = WebAssets::get(&path) {
        let ctype = content_type_for(&path);
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, ctype)
            .body(axum::body::Body::from(file.data))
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
}
