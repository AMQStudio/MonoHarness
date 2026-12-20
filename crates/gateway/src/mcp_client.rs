//! Direct Model Context Protocol (MCP) client and in-process `builtin-mcp` Waist-2 body.
//! Connects to `[mcp_servers.*]` entries (`stdio` / `streamable_http`) on boot and config reload,
//! registers discovered tools as `mcp.<server_id>.<tool_name>` capabilities (failing closed on
//! unreachable servers), and executes `tools/call` through the normal Core -> Valve -> Receipt
//! path so every call obeys allow/ask/deny, approval cards, and `Taint::Untrusted` receipts.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use monoharness_protocol::{
    ActionExecuteParams, ActionExecuteResult, ActionId, BodyDiscoverResult, BodyId,
    CURRENT_PROTOCOL_VERSION, CapabilityDescriptor, CapabilityFlags, CapabilityId,
    CapabilitySchemaHash, JSONRPC_VERSION, PlaceId, Receipt, ReceiptOutcome, StateQueryParams,
    StateQueryResult, StateQueryStatus, TerminationReason, Waist2Response,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as AsyncBufReader};
use tokio::sync::watch;

use crate::config::{McpServerConfig, McpTransport};
use crate::owner::GatewayOwner;

/// Fixed [`BodyId`] for the in-process direct MCP client body.
pub const MCP_BODY_ID: &str = "builtin-mcp";
/// Fixed [`PlaceId`] bound to the in-process direct MCP client body.
pub const MCP_PLACE_ID: &str = "system:mcp";

/// Formats the canonical capability id for an MCP tool: `mcp.<server_id>.<tool_name>`.
#[must_use]
pub fn mcp_capability_id(server_id: &str, tool_name: &str) -> String {
    format!("mcp.{server_id}.{tool_name}")
}

/// Optional MCP Apps inline UI metadata (`_meta.ui.resourceUri`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpAppMeta {
    pub resource_uri: String,
}

/// Tool descriptor discovered from `tools/list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpToolDescriptor {
    pub server_id: String,
    pub name: String,
    pub capability_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default = "default_object")]
    pub input_schema: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_ui: Option<McpAppMeta>,
}

/// Resource descriptor discovered from `resources/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpResourceDescriptor {
    pub server_id: String,
    pub uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

/// Live connection status reported by `GET /api/mcp-servers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerStatus {
    pub id: String,
    pub enabled: bool,
    pub connected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub tools: Vec<String>,
}

/// Errors produced by [`McpClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpClientError {
    Disabled(String),
    Transport { server_id: String, detail: String },
    Protocol { server_id: String, detail: String },
}

impl std::fmt::Display for McpClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disabled(id) => write!(f, "mcp server '{id}' is disabled"),
            Self::Transport { server_id, detail } => {
                write!(f, "mcp server '{server_id}' transport error: {detail}")
            }
            Self::Protocol { server_id, detail } => {
                write!(f, "mcp server '{server_id}' protocol error: {detail}")
            }
        }
    }
}

impl std::error::Error for McpClientError {}

fn default_object() -> Value {
    json!({ "type": "object" })
}

fn extract_app_ui(v: &Value) -> Option<McpAppMeta> {
    let uri = v
        .pointer("/_meta/ui/resourceUri")
        .or_else(|| v.pointer("/ui/resourceUri"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(McpAppMeta {
        resource_uri: uri.to_owned(),
    })
}

/// Minimal direct MCP client bound to one [`McpServerConfig`].
#[derive(Debug, Clone)]
pub struct McpClient {
    config: McpServerConfig,
}

impl McpClient {
    #[must_use]
    pub const fn new(config: McpServerConfig) -> Self {
        Self { config }
    }

    pub fn list_tools(&self) -> Result<Vec<McpToolDescriptor>, McpClientError> {
        let result = self.rpc("tools/list", json!({}))?;
        let tools = result
            .get("tools")
            .and_then(Value::as_array)
            .ok_or_else(|| McpClientError::Protocol {
                server_id: self.config.id.clone(),
                detail: "tools/list response missing 'tools' array".to_owned(),
            })?;
        Ok(tools
            .iter()
            .filter_map(|t| {
                let name = t.get("name")?.as_str()?.trim();
                (!name.is_empty()).then(|| McpToolDescriptor {
                    server_id: self.config.id.clone(),
                    capability_id: mcp_capability_id(&self.config.id, name),
                    name: name.to_owned(),
                    description: t
                        .get("description")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    input_schema: t.get("inputSchema").cloned().unwrap_or_else(default_object),
                    app_ui: extract_app_ui(t),
                })
            })
            .collect())
    }

    pub fn list_resources(&self) -> Result<Vec<McpResourceDescriptor>, McpClientError> {
        let result = self.rpc("resources/list", json!({}))?;
        let resources = result
            .get("resources")
            .and_then(Value::as_array)
            .ok_or_else(|| McpClientError::Protocol {
                server_id: self.config.id.clone(),
                detail: "resources/list response missing 'resources' array".to_owned(),
            })?;
        Ok(resources
            .iter()
            .filter_map(|r| {
                let uri = r.get("uri")?.as_str()?.trim();
                (!uri.is_empty()).then(|| McpResourceDescriptor {
                    server_id: self.config.id.clone(),
                    uri: uri.to_owned(),
                    name: r.get("name").and_then(Value::as_str).map(ToOwned::to_owned),
                    mime_type: r
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                })
            })
            .collect())
    }

    pub fn read_resource(&self, uri: &str) -> Result<Value, McpClientError> {
        self.rpc("resources/read", json!({ "uri": uri }))
    }

    /// Calls `tools/call` on the MCP server (callers must gate through Valve first).
    pub fn call_tool(&self, tool_name: &str, arguments: Value) -> Result<Value, McpClientError> {
        self.rpc(
            "tools/call",
            json!({ "name": tool_name, "arguments": arguments }),
        )
    }

    fn rpc(&self, method: &str, params: Value) -> Result<Value, McpClientError> {
        if !self.config.enabled {
            return Err(McpClientError::Disabled(self.config.id.clone()));
        }
        let req =
            json!({ "jsonrpc": JSONRPC_VERSION, "id": 1, "method": method, "params": params });
        let raw = match self.config.transport {
            McpTransport::Stdio => self.rpc_stdio(&req)?,
            McpTransport::StreamableHttp => self.rpc_http(&req)?,
        };
        let resp: Waist2Response<Value> =
            serde_json::from_value(raw).map_err(|e| McpClientError::Protocol {
                server_id: self.config.id.clone(),
                detail: format!("invalid JSON-RPC envelope: {e}"),
            })?;
        if let Some(err) = resp.error {
            return Err(McpClientError::Protocol {
                server_id: self.config.id.clone(),
                detail: format!("{}: {}", err.code, err.message),
            });
        }
        resp.result.ok_or_else(|| McpClientError::Protocol {
            server_id: self.config.id.clone(),
            detail: "JSON-RPC response missing 'result'".to_owned(),
        })
    }

    fn rpc_stdio(&self, req: &Value) -> Result<Value, McpClientError> {
        let cmd = self
            .config
            .command
            .as_deref()
            .ok_or_else(|| McpClientError::Transport {
                server_id: self.config.id.clone(),
                detail: "missing stdio command".to_owned(),
            })?;
        let mut child = Command::new(cmd)
            .args(&self.config.args)
            .envs(&self.config.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| McpClientError::Transport {
                server_id: self.config.id.clone(),
                detail: format!("failed to spawn '{cmd}': {e}"),
            })?;
        let payload = serde_json::to_string(req).map_err(|e| McpClientError::Transport {
            server_id: self.config.id.clone(),
            detail: e.to_string(),
        })?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| McpClientError::Transport {
                server_id: self.config.id.clone(),
                detail: "missing child stdin".to_owned(),
            })?;
        let write_res = writeln!(stdin, "{payload}");
        drop(stdin);
        write_res.map_err(|e| McpClientError::Transport {
            server_id: self.config.id.clone(),
            detail: format!("write failed: {e}"),
        })?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| McpClientError::Transport {
                server_id: self.config.id.clone(),
                detail: "missing child stdout".to_owned(),
            })?;
        let mut line = String::new();
        BufReader::new(stdout)
            .read_line(&mut line)
            .map_err(|e| McpClientError::Transport {
                server_id: self.config.id.clone(),
                detail: format!("read failed: {e}"),
            })?;
        let _ = child.wait();
        serde_json::from_str(&line).map_err(|e| McpClientError::Protocol {
            server_id: self.config.id.clone(),
            detail: format!("invalid JSON-RPC response: {e}"),
        })
    }

    fn rpc_http(&self, req: &Value) -> Result<Value, McpClientError> {
        let url = self
            .config
            .url
            .as_deref()
            .ok_or_else(|| McpClientError::Transport {
                server_id: self.config.id.clone(),
                detail: "missing streamable_http url".to_owned(),
            })?;
        let mut request = reqwest::blocking::Client::new()
            .post(url)
            .header("content-type", "application/json");
        for (k, v) in &self.config.headers {
            request = request.header(k, v);
        }
        request
            .json(req)
            .send()
            .map_err(|e| McpClientError::Transport {
                server_id: self.config.id.clone(),
                detail: format!("HTTP request failed: {e}"),
            })?
            .json::<Value>()
            .map_err(|e| McpClientError::Protocol {
                server_id: self.config.id.clone(),
                detail: format!("invalid JSON-RPC HTTP response: {e}"),
            })
    }
}

#[derive(Default)]
struct McpState {
    statuses: Vec<McpServerStatus>,
    tools: BTreeMap<String, (McpServerConfig, McpToolDescriptor)>,
    shutdown_tx: Option<watch::Sender<bool>>,
}

/// Shared runtime registry holding live MCP server statuses and discovered tools.
#[derive(Clone, Default)]
pub struct McpRegistry {
    inner: Arc<Mutex<McpState>>,
}

impl McpRegistry {
    #[must_use]
    pub fn statuses(&self) -> Vec<McpServerStatus> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .statuses
            .clone()
    }

    fn lookup_tool(&self, cap_id: &str) -> Option<(McpServerConfig, McpToolDescriptor)> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tools
            .get(cap_id)
            .cloned()
    }

    fn replace(
        &self,
        statuses: Vec<McpServerStatus>,
        tools: BTreeMap<String, (McpServerConfig, McpToolDescriptor)>,
        next_shutdown: watch::Sender<bool>,
    ) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = st.shutdown_tx.replace(next_shutdown) {
            let _ = prev.send(true);
        }
        st.statuses = statuses;
        st.tools = tools;
    }
}

fn to_capability_descriptor(tool: &McpToolDescriptor) -> CapabilityDescriptor {
    let schema = serde_json::to_string(&tool.input_schema).unwrap_or_else(|_| "{}".to_owned());
    let base = tool.description.as_deref().unwrap_or("MCP tool");
    let description = format!("{base} Schema: {schema}");
    let digest = blake3::hash(format!("{}:{description}", tool.capability_id).as_bytes());
    CapabilityDescriptor {
        id: CapabilityId::new(&tool.capability_id),
        description,
        places: vec![PlaceId::new(MCP_PLACE_ID)],
        flags: CapabilityFlags {
            communicative: false,
            identity_changing: false,
            irreversible: false,
            pin_static_core: false,
            gateway_internal: false,
            ..CapabilityFlags::default()
        },
        typical_latency_ms: 250,
        capability_schema_hash: CapabilitySchemaHash::new(digest.to_hex().as_str()),
        sensed_effect: None,
    }
}

/// Discovers tools for every enabled `[mcp_servers.*]` entry and registers (or refreshes)
/// the in-process `builtin-mcp` Waist-2 body. Failing servers report `connected = false`
/// with an error and expose zero tools (fail closed).
pub async fn sync_mcp_servers(owner: &GatewayOwner, configs: &[McpServerConfig]) {
    let mut statuses = Vec::with_capacity(configs.len());
    let mut tool_map = BTreeMap::new();
    let mut descriptors = Vec::new();

    for cfg in configs {
        if !cfg.enabled {
            statuses.push(McpServerStatus {
                id: cfg.id.clone(),
                enabled: false,
                connected: false,
                error: None,
                tools: Vec::new(),
            });
            continue;
        }
        let cfg_clone = cfg.clone();
        let res = tokio::task::spawn_blocking(move || McpClient::new(cfg_clone).list_tools())
            .await
            .unwrap_or_else(|e| {
                Err(McpClientError::Transport {
                    server_id: cfg.id.clone(),
                    detail: format!("task join error: {e}"),
                })
            });
        match res {
            Ok(tools) => {
                let ids: Vec<String> = tools.iter().map(|t| t.capability_id.clone()).collect();
                for tool in tools {
                    descriptors.push(to_capability_descriptor(&tool));
                    tool_map.insert(tool.capability_id.clone(), (cfg.clone(), tool));
                }
                statuses.push(McpServerStatus {
                    id: cfg.id.clone(),
                    enabled: true,
                    connected: true,
                    error: None,
                    tools: ids,
                });
            }
            Err(err) => {
                statuses.push(McpServerStatus {
                    id: cfg.id.clone(),
                    enabled: true,
                    connected: false,
                    error: Some(err.to_string()),
                    tools: Vec::new(),
                });
            }
        }
    }

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    owner
        .mcp_registry()
        .replace(statuses, tool_map, shutdown_tx);

    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, mut body_write) = tokio::io::split(body_stream);
    let body_owner = owner.clone_without_guard();
    let discover = BodyDiscoverResult {
        body_id: BodyId::new(MCP_BODY_ID),
        protocol_version: CURRENT_PROTOCOL_VERSION,
        capabilities: descriptors,
        places: vec![PlaceId::new(MCP_PLACE_ID)],
    };
    let discover_val = serde_json::to_value(&discover).expect("BodyDiscoverResult serializes");

    tokio::spawn(async move {
        let mut reader = AsyncBufReader::new(body_read);
        let mut line = String::new();
        loop {
            line.clear();
            let n = tokio::select! {
                biased;
                _ = shutdown_rx.changed() => break,
                res = reader.read_line(&mut line) => match res { Ok(n) => n, Err(_) => break },
            };
            if n == 0 {
                break;
            }
            let Ok(req) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            let rpc_id = req.get("id").cloned();
            let Some(method) = req.get("method").and_then(Value::as_str) else {
                continue;
            };
            let params = req.get("params").cloned().unwrap_or(Value::Null);
            let (resp_res, stop) = match method {
                "body/discover" => (Ok(discover_val.clone()), false),
                "action/execute" => {
                    let out = match serde_json::from_value::<ActionExecuteParams>(params) {
                        Ok(p) => {
                            let (outcome, reason_code, detail) =
                                exec_mcp_action(&body_owner, &p).await;
                            let receipt = Receipt {
                                action_id: p.action_id,
                                capability_id: p.capability_id,
                                outcome,
                                reason_code,
                                detail: Some(detail),
                                termination_reason: Some(TerminationReason::Normal),
                                progress: None,
                                delivered_units: None,
                                h_act: p.h_act,
                                timestamp_ms: body_owner.handle().clock().now(),
                            };
                            Ok(serde_json::to_value(ActionExecuteResult {
                                accepted: true,
                                receipt: Some(receipt),
                            })
                            .expect("ActionExecuteResult serializes"))
                        }
                        Err(e) => Err((-32602, format!("invalid action/execute params: {e}"))),
                    };
                    (out, false)
                }
                "state/query" => {
                    let action_id = serde_json::from_value::<StateQueryParams>(params)
                        .map(|p| p.action_id)
                        .unwrap_or_else(|_| ActionId::new("unknown"));
                    (
                        Ok(json!(StateQueryResult {
                            action_id,
                            status: StateQueryStatus::Unknown,
                        })),
                        false,
                    )
                }
                "body/heartbeat" => (Ok(json!({ "ok": true })), false),
                "body/shutdown" => (Ok(json!({ "accepted": true })), true),
                _ => (Err((-32601, format!("method not found: {method}"))), false),
            };
            if let Some(id) = rpc_id {
                let frame = match resp_res {
                    Ok(result) => json!({ "jsonrpc": JSONRPC_VERSION, "id": id, "result": result }),
                    Err((code, message)) => {
                        json!({ "jsonrpc": JSONRPC_VERSION, "id": id, "error": { "code": code, "message": message } })
                    }
                };
                if let Ok(mut s) = serde_json::to_string(&frame) {
                    s.push('\n');
                    if body_write.write_all(s.as_bytes()).await.is_err()
                        || body_write.flush().await.is_err()
                    {
                        break;
                    }
                }
            }
            if stop {
                break;
            }
        }
    });

    owner.handle().router().register_inprocess_ndjson_body(
        gw_read,
        gw_write,
        discover,
        Some("MCP Servers".to_owned()),
    );
}

async fn exec_mcp_action(
    owner: &GatewayOwner,
    params: &ActionExecuteParams,
) -> (ReceiptOutcome, Option<String>, String) {
    let Some((cfg, tool)) = owner
        .mcp_registry()
        .lookup_tool(params.capability_id.as_str())
    else {
        return (
            ReceiptOutcome::Failed,
            Some("mcp_unknown_tool".to_owned()),
            format!("unknown MCP capability '{}'", params.capability_id.as_str()),
        );
    };
    let args: Value =
        serde_json::from_slice(params.payload.as_bytes()).unwrap_or_else(|_| json!({}));
    let name = tool.name;
    let res = tokio::task::spawn_blocking(move || McpClient::new(cfg).call_tool(&name, args))
        .await
        .unwrap_or_else(|e| {
            Err(McpClientError::Transport {
                server_id: tool.server_id,
                detail: format!("task join error: {e}"),
            })
        });
    match res {
        Ok(val) => (ReceiptOutcome::Done, None, val.to_string()),
        Err(err) => (
            ReceiptOutcome::Failed,
            Some("mcp_error".to_owned()),
            err.to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stdio_echo_server(response_json: &str) -> McpServerConfig {
        McpServerConfig {
            id: "notes".to_owned(),
            enabled: true,
            transport: McpTransport::Stdio,
            command: Some("sh".to_owned()),
            args: vec![
                "-c".to_owned(),
                format!("read _line; printf '%s\\n' '{response_json}'"),
            ],
            url: None,
            env: BTreeMap::new(),
            headers: BTreeMap::new(),
            assistant_scope: None,
        }
    }

    #[test]
    fn list_tools_namespaces_and_extracts_mcp_app_ui_meta() {
        let resp = r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[{"name":"search","description":"Search notes","inputSchema":{"type":"object"},"_meta":{"ui":{"resourceUri":"ui://notes/viewer"}}}]}}"#;
        let tools = McpClient::new(stdio_echo_server(resp))
            .list_tools()
            .expect("tools/list");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].capability_id, "mcp.notes.search");
        assert_eq!(
            tools[0].app_ui,
            Some(McpAppMeta {
                resource_uri: "ui://notes/viewer".to_owned()
            })
        );
    }

    #[test]
    fn list_and_read_resources() {
        let list_resp = r#"{"jsonrpc":"2.0","id":1,"result":{"resources":[{"uri":"ui://notes/viewer","name":"Viewer","mimeType":"text/html"}]}}"#;
        let resources = McpClient::new(stdio_echo_server(list_resp))
            .list_resources()
            .expect("resources/list");
        assert_eq!(resources[0].uri, "ui://notes/viewer");
        let read_resp = r#"{"jsonrpc":"2.0","id":1,"result":{"contents":[{"uri":"ui://notes/viewer","text":"<p>hi</p>"}]}}"#;
        let body = McpClient::new(stdio_echo_server(read_resp))
            .read_resource("ui://notes/viewer")
            .expect("resources/read");
        assert_eq!(body["contents"][0]["text"], "<p>hi</p>");
    }
}
