//! Direct Model Context Protocol server configuration (`[mcp_servers.<id>]`).
//! Kept strictly separate from `[plugins.<id>]` so MCP servers are never wrapped as Waist-2 plugins.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{ConfigError, Entries, GatewayConfig};

/// Transport kind for a direct MCP server declared under `[mcp_servers.<id>]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTransport {
    #[default]
    Stdio,
    StreamableHttp,
}

impl McpTransport {
    /// Canonical string identifier stored in `monoharness.toml`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::StreamableHttp => "streamable_http",
        }
    }

    /// Parses `"stdio"` or `"streamable_http"` (also accepts `"http"`).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let norm = raw.trim();
        if norm.eq_ignore_ascii_case("stdio") {
            Some(Self::Stdio)
        } else if norm.eq_ignore_ascii_case("streamable_http")
            || norm.eq_ignore_ascii_case("http")
        {
            Some(Self::StreamableHttp)
        } else {
            None
        }
    }
}

fn default_true() -> bool {
    true
}

/// Direct MCP server entry parsed from `[mcp_servers.<id>]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub transport: McpTransport,
    /// Executable command for `stdio` transport.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Arguments for `stdio` transport.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Endpoint URL for `streamable_http` transport.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Extra environment variables for `stdio` transport.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Optional HTTP headers for `streamable_http` transport.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Optional soul scope restriction (`None` means global).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant_scope: Option<String>,
}

#[derive(Deserialize)]
#[serde(expecting = "a table")]
pub(super) struct RawMcpServer {
    enabled: Option<bool>,
    transport: Option<String>,
    command: Option<String>,
    args: Option<Vec<String>>,
    url: Option<String>,
    env: Option<BTreeMap<String, String>>,
    headers: Option<BTreeMap<String, String>>,
    assistant_scope: Option<String>,
}

pub(super) fn validate_mcp_servers(
    raw: Option<Entries<RawMcpServer>>,
    cfg: &mut GatewayConfig,
) -> Result<(), ConfigError> {
    let Some(table) = raw else {
        return Ok(());
    };
    for (id, entry) in table.0 {
        let id = id.trim().to_owned();
        if id.is_empty() || id.contains('.') {
            return Err(ConfigError::InvalidValue {
                key: format!("mcp_servers.{id}"),
                value: id,
                expected: "non-empty server id without '.'",
            });
        }
        let transport = match entry.transport {
            Some(ref raw_t) => {
                McpTransport::parse(raw_t).ok_or_else(|| ConfigError::InvalidValue {
                    key: format!("mcp_servers.{id}.transport"),
                    value: raw_t.clone(),
                    expected: "'stdio' or 'streamable_http'",
                })?
            }
            None if entry.url.is_some() && entry.command.is_none() => McpTransport::StreamableHttp,
            None => McpTransport::Stdio,
        };
        let command = entry.command.map(|c| c.trim().to_owned());
        let url = entry.url.map(|u| u.trim().to_owned());
        match transport {
            McpTransport::Stdio => {
                if command.as_deref().is_none_or(str::is_empty) {
                    return Err(ConfigError::InvalidValue {
                        key: format!("mcp_servers.{id}.command"),
                        value: command.unwrap_or_default(),
                        expected: "non-empty command for stdio transport",
                    });
                }
            }
            McpTransport::StreamableHttp => {
                if url.as_deref().is_none_or(str::is_empty) {
                    return Err(ConfigError::InvalidValue {
                        key: format!("mcp_servers.{id}.url"),
                        value: url.unwrap_or_default(),
                        expected: "non-empty URL for streamable_http transport",
                    });
                }
            }
        }
        cfg.mcp_servers.push(McpServerConfig {
            id,
            enabled: entry.enabled.unwrap_or(true),
            transport,
            command,
            args: entry.args.unwrap_or_default(),
            url,
            env: entry.env.unwrap_or_default(),
            headers: entry.headers.unwrap_or_default(),
            assistant_scope: entry
                .assistant_scope
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
        });
    }
    Ok(())
}
