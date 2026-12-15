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

use std::sync::Arc;

use monoharness_gateway::GatewayOwner;
use monoharness_protocol::{
    ActionExecuteParams, ActionExecuteResult, ActionId, BodyDiscoverResult, BodyId,
    CURRENT_PROTOCOL_VERSION, CapabilityDescriptor, CapabilityFlags, CapabilityId,
    CapabilitySchemaHash, PlaceId, Receipt, ReceiptOutcome, StateQueryParams, StateQueryResult,
    StateQueryStatus, TerminationReason,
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

fn speak_descriptor() -> CapabilityDescriptor {
    let mut hasher = Sha256::new();
    hasher.update(b"monoharness.web.cap.v1|chat.speak|Speak");
    let hash = hasher.finalize();
    CapabilityDescriptor {
        id: CapabilityId::new(SPEAK_CAPABILITY),
        description: "Speak a reply into an App Mono conversation place (web:*). \
                      App Mono renders replies from the event log."
            .to_owned(),
        places: vec![PlaceId::new(WEB_PLACE_ID)],
        flags: CapabilityFlags {
            communicative: true,
            identity_changing: false,
            irreversible: false,
            pin_static_core: true,
            gateway_internal: false,
        },
        typical_latency_ms: 10,
        capability_schema_hash: CapabilitySchemaHash::new(
            hash.iter().map(|b| format!("{b:02x}")).collect::<String>(),
        ),
        sensed_effect: None,
    }
}

fn discover_result() -> BodyDiscoverResult {
    BodyDiscoverResult {
        body_id: BodyId::new(WEB_BODY_ID),
        protocol_version: CURRENT_PROTOCOL_VERSION,
        capabilities: vec![speak_descriptor()],
        places: vec![PlaceId::new(WEB_PLACE_ID)],
    }
}

/// Registers the virtual web body on `owner` (once) and spawns its
/// serving loop. Registration is synchronous (capability disclosure is
/// enqueued before return); without a Tokio runtime there is nothing to
/// serve executions on, so registration is skipped.
pub fn register_web_body(owner: Arc<GatewayOwner>) {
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
        serve_web_body(loop_owner, body_read, body_write).await;
    });
    owner.register_inprocess_ndjson_body(
        gw_read,
        gw_write,
        discover_result(),
        Some("App Mono".to_owned()),
    );
}

async fn serve_web_body<R, W>(owner: Arc<GatewayOwner>, reader: R, mut writer: W)
where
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
                    obj.insert("_meta".to_owned(), json!({ "display_name": "App Mono" }));
                }
                json!({ "jsonrpc": "2.0", "id": rpc_id, "result": val })
            }
            "action/execute" => match serde_json::from_value::<ActionExecuteParams>(params) {
                Ok(exec) => {
                    let is_speak = exec.capability_id.as_str() == SPEAK_CAPABILITY;
                    let receipt = Receipt {
                        action_id: exec.action_id,
                        capability_id: exec.capability_id,
                        outcome: if is_speak {
                            ReceiptOutcome::Done
                        } else {
                            ReceiptOutcome::Refused
                        },
                        reason_code: if is_speak {
                            None
                        } else {
                            Some("ERR_CAPABILITY_NOT_SUPPORTED".to_owned())
                        },
                        detail: Some(if is_speak {
                            "delivered to App Mono conversation".to_owned()
                        } else {
                            "web body only delivers chat.speak".to_owned()
                        }),
                        termination_reason: Some(TerminationReason::Normal),
                        progress: None,
                        delivered_units: None,
                        h_act: exec.h_act,
                        timestamp_ms: owner.handle().clock().now(),
                    };
                    let result = ActionExecuteResult {
                        accepted: true,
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
