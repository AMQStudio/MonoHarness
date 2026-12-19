//! Attachment upload and download routes, and attachment fields on stored messages.
use super::*;

fn attachment_kind(mime: &str) -> &'static str {
    match mime.split_once('/').map(|(kind, _)| kind) {
        Some("image") => "image",
        Some("audio") => "audio",
        Some("video") => "video",
        _ => "file",
    }
}

pub(super) fn sanitize_attachment_filename(raw: &str) -> String {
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

pub(super) fn enrich_message_attachments(s: &AppState, messages: &mut [Value]) {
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

/// Files served from the app origin (uploads, model output, workspace files) are untrusted
/// content: whatever their declared type (SVG, XML, HTML or a type the client chose), a
/// document opened from them runs sandboxed, in an opaque origin without the owner's session.
/// PDF is left out because browsers do not render a PDF under a sandbox policy, and its
/// viewer runs no page script.
pub(super) fn sandbox_served_file(
    builder: axum::http::response::Builder,
    mime: &str,
) -> axum::http::response::Builder {
    let essence = mime.split(';').next().unwrap_or_default().trim();
    if essence.eq_ignore_ascii_case("application/pdf") {
        builder
    } else {
        builder.header(header::CONTENT_SECURITY_POLICY, "sandbox")
    }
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
            builder = sandbox_served_file(builder, &mime);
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
