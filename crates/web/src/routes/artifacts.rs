//! Artifact list, create, save, version and delete routes, and ranged workspace file downloads.
use super::*;

/// Whether a live connected Waist-2 body currently advertises `artifact.list`
/// (the Gateway-first single source of truth for workspace-owned artifacts).
/// When the workspace plugin is off or disconnected, this is `false` and all
/// artifact routes fail closed without falling back to `web_artifacts.json`.
pub(super) fn workspace_plugin_enabled(s: &AppState, soul: Option<&str>) -> bool {
    s.owner.has_live_capability("artifact.list", soul)
}

pub(super) fn map_workspace_artifact_receipt(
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

/// Marks an artifact as living on the workspace surface unless the plugin named one.
fn with_workspace_surface(mut artifact: Value) -> Value {
    if let Some(obj) = artifact.as_object_mut() {
        obj.entry("surface".to_owned())
            .or_insert_with(|| json!("workspace"));
    }
    artifact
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
        Ok(created) => (StatusCode::CREATED, Json(with_workspace_surface(created))).into_response(),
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
        Ok(updated) => ok_json(with_workspace_surface(updated)),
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
        Ok(saved) => ok_json(with_workspace_surface(saved)),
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
