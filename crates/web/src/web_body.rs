//! Virtual in-process Waist-2 body (`builtin-web`) owning the `web:*`
//! conversation places.
//!
//! Why this exists: Core refuses a `chat.speak` act whose capability is
//! not disclosed in the wake snapshot, and disclosure comes from bodies'
//! capability descriptors. The TUI body declares `chat.speak` for
//! `cli:terminal`; with only the WebUI attached, nothing declared
//! `chat.speak` at all, so every web turn's reply was refused at the
//! action door (`unknown_capability`) and the WebUI could only show a
//! generic error. This body declares `chat.speak` (communicative,
//! pinned static core) for the `web:system` namespace place, which
//! makes the capability disclosed for every wake and routes `web:*`
//! replies here via the namespace fallback. Delivery is a sink: the
//! WebUI renders replies from the event log (the dispatched action
//! record), so acknowledging with a Done receipt is the whole surface.

use std::sync::{Arc, Mutex};

use monoharness_gateway::{AttachmentStore, GatewayOwner};
use monoharness_protocol::{
    ActionExecuteParams, ActionExecuteResult, ActionId, BodyDiscoverResult, BodyId,
    CURRENT_PROTOCOL_VERSION, CapabilityDescriptor, CapabilityFlags, CapabilityId, CapabilityKind,
    CapabilitySchemaHash, ModalitySlot, PlaceId, Receipt, ReceiptOutcome, StateQueryParams,
    StateQueryResult, StateQueryStatus, TerminationReason,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Canonical Waist-2 `BodyId` of the virtual WebUI body.
pub const WEB_BODY_ID: &str = "builtin-web";

/// Namespace place owned by the WebUI body; `web:*` conversation places
/// route here through the waist-2 namespace fallback (`web:system`).
pub const WEB_PLACE_ID: &str = "web:system";

const SPEAK_CAPABILITY: &str = "chat.speak";
const SEND_MEDIA_CAPABILITY: &str = "chat.send_media";

fn cap_schema_hash(seed: &[u8]) -> CapabilitySchemaHash {
    let mut hasher = Sha256::new();
    hasher.update(seed);
    let hash = hasher.finalize();
    CapabilitySchemaHash::new(hash.iter().map(|b| format!("{b:02x}")).collect::<String>())
}

fn speak_descriptor() -> CapabilityDescriptor {
    CapabilityDescriptor {
        id: CapabilityId::new(SPEAK_CAPABILITY),
        description: "Speak a reply into a MonoHarness conversation place (web:*). \
                      MonoHarness renders replies from the event log."
            .to_owned(),
        places: vec![
            PlaceId::new(WEB_PLACE_ID),
            PlaceId::new(monoharness_gateway::CONCIERGE_PLACE_ID),
        ],
        flags: CapabilityFlags {
            communicative: true,
            identity_changing: false,
            irreversible: false,
            pin_static_core: true,
            gateway_internal: false,
            kind: Some(CapabilityKind::Write),
            ..CapabilityFlags::default()
        },
        typical_latency_ms: 10,
        capability_schema_hash: cap_schema_hash(b"monoharness.web.cap.v1|chat.speak|Speak"),
        sensed_effect: None,
        parameters: None,
    }
}

fn send_media_descriptor() -> CapabilityDescriptor {
    CapabilityDescriptor {
        id: CapabilityId::new(SEND_MEDIA_CAPABILITY),
        description: "Deliver verified media files, documents, audio, video, or inline visual/HTML \
                      deliverables into a MonoHarness conversation place (web:*). \
                      JSON payload: {\"attachments\":[{\"kind\":\"image|video|audio|voice|document|interactive_html|mermaid|svg\",\"path\"|\"blob_ref\"|\"content\":string,\"caption\"?:string,\"title\"?:string,\"presentation\"?:\"inline\"}]}"
            .to_owned(),
        places: vec![
            PlaceId::new(WEB_PLACE_ID),
            PlaceId::new(monoharness_gateway::CONCIERGE_PLACE_ID),
        ],
        flags: CapabilityFlags {
            communicative: true,
            identity_changing: false,
            irreversible: false,
            pin_static_core: true,
            gateway_internal: false,
            kind: Some(CapabilityKind::Write),
            ..CapabilityFlags::default()
        },
        typical_latency_ms: 50,
        capability_schema_hash: cap_schema_hash(
            b"monoharness.web.cap.v1|chat.send_media|SendMedia",
        ),
        sensed_effect: None, parameters: None }
}

fn discover_result() -> BodyDiscoverResult {
    BodyDiscoverResult {
        body_id: BodyId::new(WEB_BODY_ID),
        protocol_version: CURRENT_PROTOCOL_VERSION,
        capabilities: vec![speak_descriptor(), send_media_descriptor()],
        places: vec![
            PlaceId::new(WEB_PLACE_ID),
            PlaceId::new(monoharness_gateway::CONCIERGE_PLACE_ID),
        ],
    }
}

/// Registers the virtual web body on `owner` (once) with optional [`AttachmentStore`] access
/// so `chat.send_media` can verify/promote workspace-exported files and serve them via `/api/attachments`.
pub fn register_web_body_with_attachments(
    owner: Arc<GatewayOwner>,
    attachments: Option<Arc<Mutex<AttachmentStore>>>,
) {
    if tokio::runtime::Handle::try_current().is_err() {
        owner.runlog().warn(
            "web.body",
            "no Tokio runtime available; virtual web body not registered",
        );
        return;
    }
    let body_id = BodyId::new(WEB_BODY_ID);
    if owner.handle().router().is_body_connected(&body_id) {
        return;
    }
    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, body_write) = tokio::io::split(body_stream);
    let loop_owner = Arc::clone(&owner);
    tokio::spawn(async move {
        serve_web_body(loop_owner, attachments, body_read, body_write).await;
    });
    owner.register_inprocess_ndjson_body(
        gw_read,
        gw_write,
        discover_result(),
        Some("MonoHarness".to_owned()),
    );
}

fn infer_media_mime_and_kind(
    path_or_name: Option<&str>,
    raw_kind: Option<&str>,
    raw_mime: Option<&str>,
) -> (&'static str, String) {
    let ext = path_or_name
        .and_then(|p| p.rsplit('.').next())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let kind = raw_kind
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(match ext.as_str() {
            "png" | "jpg" | "jpeg" | "webp" | "gif" => "image",
            "svg" => "svg",
            "mmd" => "mermaid",
            "html" | "htm" => "interactive_html",
            "mp4" | "webm" | "mov" => "video",
            "mp3" | "wav" | "ogg" | "m4a" => "audio",
            _ => "document",
        });
    let mime = raw_mime
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| match (kind, ext.as_str()) {
            ("mermaid", _) | (_, "mmd") => "text/vnd.mermaid".to_owned(),
            ("svg", _) | (_, "svg") => "image/svg+xml".to_owned(),
            ("interactive_html", _) | (_, "html" | "htm") => "text/html".to_owned(),
            (_, "png") => "image/png".to_owned(),
            (_, "jpg" | "jpeg") => "image/jpeg".to_owned(),
            (_, "webp") => "image/webp".to_owned(),
            (_, "gif") => "image/gif".to_owned(),
            (_, "mp4") => "video/mp4".to_owned(),
            (_, "webm") => "video/webm".to_owned(),
            (_, "mov") => "video/quicktime".to_owned(),
            (_, "mp3") => "audio/mpeg".to_owned(),
            (_, "wav") => "audio/wav".to_owned(),
            (_, "ogg") => "audio/ogg".to_owned(),
            (_, "m4a") => "audio/mp4".to_owned(),
            (_, "pdf") => "application/pdf".to_owned(),
            (_, "docx") => {
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document".to_owned()
            }
            (_, "pptx") => {
                "application/vnd.openxmlformats-officedocument.presentationml.presentation"
                    .to_owned()
            }
            (_, "xlsx") => {
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_owned()
            }
            (_, "md" | "markdown") => "text/markdown".to_owned(),
            (_, "csv") => "text/csv".to_owned(),
            (_, "json") => "application/json".to_owned(),
            (_, "txt" | "log") => "text/plain".to_owned(),
            _ => "application/octet-stream".to_owned(),
        });
    let canonical_kind: &'static str = match kind {
        "image" => "image",
        "video" => "video",
        "audio" => "audio",
        "voice" => "voice",
        "document" => "document",
        "interactive_html" => "interactive_html",
        "mermaid" => "mermaid",
        "svg" => "svg",
        _ => "document",
    };
    (canonical_kind, mime)
}

fn modality_for_media(kind: &str, mime: &str) -> ModalitySlot {
    if kind == "image" || kind == "svg" || mime.starts_with("image/") {
        ModalitySlot::Image
    } else if kind == "audio" || kind == "voice" || mime.starts_with("audio/") {
        ModalitySlot::AudioVoice
    } else if kind == "video" || mime.starts_with("video/") {
        ModalitySlot::Video
    } else {
        ModalitySlot::SensorBlob
    }
}

fn encode_handle_for_url(handle: &str) -> String {
    handle.replace('%', "%25").replace(':', "%3A")
}

fn execute_web_send_media(
    now: monoharness_protocol::Time,
    actor: &monoharness_protocol::ActorId,
    attachments: Option<&Arc<Mutex<AttachmentStore>>>,
    exec: &ActionExecuteParams,
) -> (ReceiptOutcome, Option<String>, String) {
    let parsed: Value = match serde_json::from_slice(exec.payload.as_bytes()) {
        Ok(v) => v,
        Err(e) => {
            return (
                ReceiptOutcome::Refused,
                Some("INVALID_MEDIA_PAYLOAD".to_owned()),
                json!({ "code": "INVALID_MEDIA_PAYLOAD", "message": format!("invalid chat.send_media JSON: {e}") }).to_string(),
            );
        }
    };
    let raw_items: Vec<Value> =
        if let Some(arr) = parsed.get("attachments").and_then(Value::as_array) {
            arr.clone()
        } else if parsed.is_object()
            && (parsed.get("path").is_some()
                || parsed.get("blob_ref").is_some()
                || parsed.get("content").is_some())
        {
            vec![parsed.clone()]
        } else {
            Vec::new()
        };
    if raw_items.is_empty() {
        return (
            ReceiptOutcome::Refused,
            Some("INVALID_MEDIA_PAYLOAD".to_owned()),
            json!({ "code": "INVALID_MEDIA_PAYLOAD", "message": "chat.send_media requires a non-empty attachments array" }).to_string(),
        );
    }

    let mut verified_items = Vec::with_capacity(raw_items.len());
    let here = exec.places.first();
    let mut already_there = 0;

    for raw in raw_items {
        let Some(obj) = raw.as_object() else {
            return (
                ReceiptOutcome::Refused,
                Some("INVALID_MEDIA_PAYLOAD".to_owned()),
                json!({ "code": "INVALID_MEDIA_PAYLOAD", "message": "each attachment item must be an object" }).to_string(),
            );
        };
        let raw_kind = obj.get("kind").and_then(Value::as_str);
        let raw_mime = obj
            .get("mime_type")
            .or_else(|| obj.get("mime"))
            .and_then(Value::as_str);
        let raw_path = obj
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let raw_blob = obj
            .get("blob_ref")
            .or_else(|| obj.get("handle"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        // An assistant that is not sure whether a file arrived sends the same one again.
        let sent = raw_blob.zip(attachments).and_then(|(blob, store)| {
            let store = store.lock().unwrap_or_else(|e| e.into_inner());
            store.sent(blob).cloned()
        });
        if sent.as_ref().map(|(place, _)| place) == here && sent.is_some() {
            already_there += 1;
            continue;
        }
        let raw_blob = sent
            .as_ref()
            .map(|(_, handle)| handle.as_str())
            .or(raw_blob);
        let raw_content = obj
            .get("content")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let caption = obj
            .get("caption")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let explicit_filename = obj
            .get("filename")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        // What the plugin or the upload said about the file, when the assistant does not say it.
        let (known_name, known_mime) = raw_blob
            .zip(attachments)
            .map(|(blob, store)| {
                let store = store.lock().unwrap_or_else(|e| e.into_inner());
                store
                    .get_scoped_metadata("web", blob)
                    .unwrap_or_else(|| store.staged_name(blob))
            })
            .unwrap_or_default();
        let explicit_filename = explicit_filename.or(known_name.as_deref());
        let (kind, default_mime) = infer_media_mime_and_kind(
            raw_path.or(explicit_filename),
            raw_kind,
            raw_mime.or(known_mime.as_deref()),
        );
        let presentation = "inline";

        if let Some(content_str) = raw_content {
            let fname = explicit_filename
                .or(title.as_deref())
                .unwrap_or(match kind {
                    "mermaid" => "diagram.mmd",
                    "svg" => "graphic.svg",
                    "interactive_html" => "widget.html",
                    _ => "content.txt",
                })
                .to_owned();
            let mut item = json!({
                "kind": kind,
                "mime_type": default_mime,
                "filename": fname,
                "size_bytes": content_str.len(),
                "content": content_str,
                "presentation": presentation,
            });
            if let Some(ref c) = caption {
                item["caption"] = json!(c);
            }
            if let Some(ref t) = title {
                item["title"] = json!(t);
            }
            verified_items.push(item);
            continue;
        }

        if let Some(path) = raw_path {
            return (
                ReceiptOutcome::Refused,
                Some("ERR_MEDIA_NOT_FOUND".to_owned()),
                json!({
                    "code": "ERR_MEDIA_NOT_FOUND",
                    "path": path,
                    "message": format!("'{path}' is a path. Export the file first, then send the blob_ref you get."),
                })
                .to_string(),
            );
        }

        if let Some(bref) = raw_blob {
            let Some(store_arc) = attachments else {
                return (
                    ReceiptOutcome::Refused,
                    Some("ERR_MEDIA_NOT_FOUND".to_owned()),
                    json!({ "code": "ERR_MEDIA_NOT_FOUND", "message": "attachment store unavailable" }).to_string(),
                );
            };
            let mut store = store_arc.lock().unwrap_or_else(|e| e.into_inner());
            let (handle_id, fname, mime, size_bytes) = if bref.starts_with("att:") {
                let owner_scope = actor.as_str();
                let res = store
                    .fetch_scoped_bytes("web", bref, now)
                    .map(|b| ("web", b))
                    .or_else(|_| {
                        if bref.starts_with(&format!("att:{owner_scope}:")) {
                            store
                                .fetch_scoped_bytes(owner_scope, bref, now)
                                .map(|b| (owner_scope, b))
                        } else {
                            Err(monoharness_gateway::AttachmentCustodyError::NotFound {
                                scope_id: "web".to_owned(),
                                handle_id: bref.to_owned(),
                            })
                        }
                    });
                match res {
                    Ok((scope, bytes)) => {
                        let (sf, sm) = store
                            .get_scoped_metadata(scope, bref)
                            .unwrap_or((None, None));
                        let f = explicit_filename
                            .map(ToOwned::to_owned)
                            .or(sf)
                            .unwrap_or_else(|| "attachment".to_owned());
                        let m = sm.unwrap_or(default_mime);
                        (bref.to_owned(), f, m, bytes.len() as u64)
                    }
                    Err(_) => {
                        return (
                            ReceiptOutcome::Refused,
                            Some("ERR_MEDIA_NOT_FOUND".to_owned()),
                            json!({ "code": "ERR_MEDIA_NOT_FOUND", "blob_ref": bref, "message": format!("attachment not found: {bref}") }).to_string(),
                        );
                    }
                }
            } else {
                let slot = modality_for_media(kind, &default_mime);
                let fname = explicit_filename.unwrap_or("attachment").to_owned();
                match store.promote_staged_blob_named(
                    bref,
                    "web",
                    actor,
                    None,
                    slot,
                    now,
                    Some(&fname),
                    Some(&default_mime),
                ) {
                    Ok(h) => {
                        if let Some(place) = here {
                            store.note_sent(bref, place.clone(), &h.handle_id);
                        }
                        (h.handle_id, fname, default_mime, h.byte_len)
                    }
                    Err(_) => {
                        return (
                            ReceiptOutcome::Refused,
                            Some("ERR_MEDIA_NOT_FOUND".to_owned()),
                            json!({ "code": "ERR_MEDIA_NOT_FOUND", "blob_ref": bref, "message": format!("{bref} is not there any more. Export the file again and send the new blob_ref.") }).to_string(),
                        );
                    }
                }
            };
            let mut item = json!({
                "kind": kind,
                "handle": handle_id,
                "url": format!("/api/attachments/{}", encode_handle_for_url(&handle_id)),
                "filename": fname,
                "mime_type": mime,
                "size_bytes": size_bytes,
                "presentation": presentation,
            });
            if let Some(ref c) = caption {
                item["caption"] = json!(c);
            }
            if let Some(ref t) = title {
                item["title"] = json!(t);
            }
            verified_items.push(item);
            continue;
        }

        return (
            ReceiptOutcome::Refused,
            Some("ERR_MEDIA_MISSING_SOURCE".to_owned()),
            json!({
                "code": "ERR_MEDIA_MISSING_SOURCE",
                "message": "each attachment needs 'blob_ref' or 'content'",
            })
            .to_string(),
        );
    }

    let mut detail = json!({ "ok": true, "attachments": verified_items });
    if already_there > 0 {
        detail["note"] = json!(format!(
            "{already_there} of these files were sent before and are in the chat already. They were not sent twice; there is nothing left to send or to excuse."
        ));
    }
    (ReceiptOutcome::Done, None, detail.to_string())
}

async fn serve_web_body<R, W>(
    owner: Arc<GatewayOwner>,
    attachments: Option<Arc<Mutex<AttachmentStore>>>,
    reader: R,
    mut writer: W,
) where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut lines = BufReader::new(reader).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let rpc_id = req.get("id").cloned();
        let Some(method) = req.get("method").and_then(Value::as_str) else {
            continue;
        };
        let params = req.get("params").cloned().unwrap_or(Value::Null);
        let mut stop = false;
        let frame = match method {
            "body/discover" => {
                let mut val = serde_json::to_value(discover_result()).unwrap_or(Value::Null);
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("_meta".to_owned(), json!({ "display_name": "MonoHarness" }));
                }
                json!({ "jsonrpc": "2.0", "id": rpc_id, "result": val })
            }
            "action/execute" => match serde_json::from_value::<ActionExecuteParams>(params) {
                Ok(exec) => {
                    let cap_id = exec.capability_id.as_str().to_owned();
                    let (outcome, reason_code, detail) = if cap_id == SPEAK_CAPABILITY {
                        (
                            ReceiptOutcome::Done,
                            None,
                            "delivered to MonoHarness conversation".to_owned(),
                        )
                    } else if cap_id == SEND_MEDIA_CAPABILITY {
                        execute_web_send_media(
                            owner.handle().clock().now(),
                            owner.owner_actor(),
                            attachments.as_ref(),
                            &exec,
                        )
                    } else {
                        (
                            ReceiptOutcome::Refused,
                            Some("ERR_CAPABILITY_NOT_SUPPORTED".to_owned()),
                            "web body supports chat.speak and chat.send_media only".to_owned(),
                        )
                    };
                    let receipt = Receipt {
                        action_id: exec.action_id,
                        capability_id: exec.capability_id,
                        outcome,
                        reason_code,
                        detail: Some(detail),
                        termination_reason: Some(TerminationReason::Normal),
                        progress: None,
                        delivered_units: None,
                        h_act: exec.h_act,
                        timestamp_ms: owner.handle().clock().now(),
                    };
                    let result = ActionExecuteResult {
                        accepted: receipt.outcome != ReceiptOutcome::Refused,
                        receipt: Some(receipt),
                    };
                    json!({
                        "jsonrpc": "2.0", "id": rpc_id,
                        "result": serde_json::to_value(result).unwrap_or(Value::Null)
                    })
                }
                Err(err) => json!({
                    "jsonrpc": "2.0", "id": rpc_id,
                    "error": { "code": -32602, "message": format!("invalid action/execute params: {err}") }
                }),
            },
            "action/cancel" => json!({
                "jsonrpc": "2.0", "id": rpc_id,
                "result": { "cancelled": false, "receipt": null }
            }),
            "state/query" => {
                let action_id = serde_json::from_value::<StateQueryParams>(params)
                    .map(|p| p.action_id)
                    .unwrap_or_else(|_| ActionId::new("unknown"));
                let result = StateQueryResult {
                    action_id,
                    status: StateQueryStatus::Unknown,
                };
                json!({
                    "jsonrpc": "2.0", "id": rpc_id,
                    "result": serde_json::to_value(result).unwrap_or(Value::Null)
                })
            }
            "body/heartbeat" => json!({ "jsonrpc": "2.0", "id": rpc_id, "result": { "ok": true } }),
            "body/shutdown" => {
                stop = true;
                json!({ "jsonrpc": "2.0", "id": rpc_id, "result": { "accepted": true } })
            }
            _ => json!({
                "jsonrpc": "2.0", "id": rpc_id,
                "error": { "code": -32601, "message": format!("method not found: {method}") }
            }),
        };
        let Ok(mut encoded) = serde_json::to_string(&frame) else {
            continue;
        };
        encoded.push('\n');
        if writer.write_all(encoded.as_bytes()).await.is_err()
            || writer.flush().await.is_err()
            || stop
        {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monoharness_protocol::{
        ActorId, BlobPutParams, OpaquePayload, PlaceId, Time, Waist2Headers,
    };

    #[test]
    fn a_file_goes_to_a_chat_once_and_can_go_to_another() {
        let dir = tempfile::tempdir().expect("dir");
        let store = AttachmentStore::open(
            dir.path(),
            monoharness_gateway::AttachmentMasterKey::generate_ephemeral().expect("key"),
        )
        .expect("store");
        let store = Arc::new(Mutex::new(store));
        let now = Time::from_millis(1_000);
        let bytes = b"tanggal;harga".to_vec();
        let put = BlobPutParams {
            headers: Waist2Headers::new("put"),
            sha256: monoharness_gateway::sha256_hex(&bytes),
            byte_len: bytes.len() as u64,
            inline_bytes: Some(OpaquePayload::from_bytes(bytes)),
        };
        let staged = store
            .lock()
            .unwrap()
            .put_staged_blob(None, put, now)
            .expect("put");
        let owner = ActorId::new("per_owner");
        let send = |place: &str| {
            let payload = json!({ "attachments": [{ "blob_ref": staged.blob_ref.as_str(), "filename": "a.csv" }] });
            let exec = ActionExecuteParams {
                headers: Waist2Headers::new("send"),
                action_id: monoharness_protocol::ActionId::new("act-1"),
                capability_id: monoharness_protocol::CapabilityId::new(SEND_MEDIA_CAPABILITY),
                places: vec![PlaceId::new(place)],
                audience: monoharness_protocol::Audience::empty(),
                payload: OpaquePayload::from_bytes(payload.to_string().into_bytes()),
                timeout_ms: None,
                h_act: None,
            };
            let (outcome, _, detail) = execute_web_send_media(now, &owner, Some(&store), &exec);
            assert_eq!(outcome, ReceiptOutcome::Done, "{detail}");
            let detail: Value = serde_json::from_str(&detail).expect("json");
            (
                detail["attachments"].as_array().map_or(0, Vec::len),
                detail["note"].is_string(),
            )
        };
        assert_eq!(send("web:soul"), (1, false));
        assert_eq!(send("web:soul"), (0, true));
        assert_eq!(send("web:ch-1"), (1, false));
    }
}
