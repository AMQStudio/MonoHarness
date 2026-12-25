//! `[plugins.<id>]` and `[[bodies]]` sections.

use super::*;

/// How a body or plugin process is reached. Only the fields its transport uses are read.
#[derive(Deserialize)]
#[serde(expecting = "a table")]
pub(super) struct RawTransport {
    transport: Option<String>,
    command: Option<Lazy<String>>,
    args: Option<Lazy<Vec<String>>>,
    socket_path: Option<Lazy<String>>,
}

#[derive(Deserialize)]
#[serde(expecting = "a table")]
pub(super) struct RawBody {
    id: Option<String>,
    #[serde(flatten)]
    transport: RawTransport,
}

#[derive(Deserialize)]
#[serde(expecting = "a table")]
pub(super) struct RawPlugin {
    enabled: Option<bool>,
    display_name: Option<String>,
    kind: Option<String>,
    dependencies: Option<Vec<String>>,
    optional_dependencies: Option<Vec<String>>,
    sandbox: Option<bool>,
    managed: Option<bool>,
    runtime_managed_lifecycle: Option<bool>,
    #[serde(flatten)]
    transport: RawTransport,
}

pub(super) fn validate_bodies_and_plugins(
    bodies: Option<Vec<RawBody>>,
    plugins: Option<Entries<RawPlugin>>,
    root: &Table,
    cfg: &mut GatewayConfig,
) -> Result<(), ConfigError> {
    if let Some(bodies) = bodies {
        // Only the `[[bodies]]` form is accepted; serde cannot see the form.
        if !root.get("bodies").is_some_and(Item::is_array_of_tables) {
            return Err(ConfigError::InvalidType {
                key: "bodies".to_owned(),
                expected: "array of tables [[bodies]]",
            });
        }
        for (idx, body) in bodies.into_iter().enumerate() {
            let prefix = format!("bodies[{idx}]");
            let id = body.id.ok_or_else(|| ConfigError::MissingField {
                key: format!("{prefix}.id"),
            })?;
            if id.trim().is_empty() {
                return Err(ConfigError::InvalidValue {
                    key: format!("{prefix}.id"),
                    value: id,
                    expected: "non-empty body id",
                });
            }
            let transport = validate_transport(body.transport, &prefix, false)?;
            cfg.bodies.push(BodyPluginConfig { id, transport });
        }
    }

    for (plugin_id, plugin) in plugins.map(|p| p.0).unwrap_or_default() {
        let trimmed_id = plugin_id.trim();
        if trimmed_id.is_empty() {
            return Err(ConfigError::InvalidValue {
                key: "plugins".to_owned(),
                value: plugin_id,
                expected: "non-empty plugin id",
            });
        }
        let prefix = format!("plugins.{trimmed_id}");
        let kind = match plugin.kind {
            Some(raw_kind) => {
                PluginKind::parse(&raw_kind).ok_or_else(|| ConfigError::InvalidValue {
                    key: format!("{prefix}.kind"),
                    value: raw_kind,
                    expected: "'adapter' or 'capability'",
                })?
            }
            None => PluginKind::Adapter,
        };
        let transport = validate_transport(plugin.transport, &prefix, true)?;
        cfg.plugins.push(PluginConfig {
            id: trimmed_id.to_owned(),
            display_name: plugin
                .display_name
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            enabled: plugin.enabled.unwrap_or(true),
            kind,
            transport,
            dependencies: plugin.dependencies.unwrap_or_default(),
            optional_dependencies: plugin.optional_dependencies.unwrap_or_default(),
            sandbox: plugin.sandbox.unwrap_or(false),
            managed: plugin.managed.unwrap_or(false),
            runtime_managed_lifecycle: plugin.runtime_managed_lifecycle.unwrap_or(false),
            builtin: false,
        });
    }

    Ok(())
}

fn validate_transport(
    raw: RawTransport,
    prefix: &str,
    infer_transport: bool,
) -> Result<BodyTransportConfig, ConfigError> {
    let has_command = raw.command.is_some();
    let has_socket = raw.socket_path.is_some();
    let missing = |field: &str| ConfigError::MissingField {
        key: format!("{prefix}.{field}"),
    };

    let transport_kind = match raw.transport {
        Some(t) => t,
        None if infer_transport => {
            if has_socket && !has_command {
                "unix_socket".to_owned()
            } else if has_command && !has_socket {
                "stdio".to_owned()
            } else if has_command && has_socket {
                return Err(ConfigError::InvalidValue {
                    key: format!("{prefix}.transport"),
                    value: "ambiguous".to_owned(),
                    expected: "explicit 'stdio' or 'unix_socket' when both command and socket_path are set",
                });
            } else {
                return Err(missing("command"));
            }
        }
        None => "stdio".to_owned(),
    };

    match transport_kind.trim() {
        "stdio" => {
            let command = raw
                .command
                .ok_or_else(|| missing("command"))?
                .read(format!("{prefix}.command"), "string")?;
            let args = match raw.args {
                Some(args) => args.read(format!("{prefix}.args"), "array of strings")?,
                None => Vec::new(),
            };
            Ok(BodyTransportConfig::Stdio { command, args })
        }
        "unix" | "unix_socket" => {
            let socket_path = raw
                .socket_path
                .ok_or_else(|| missing("socket_path"))?
                .read(format!("{prefix}.socket_path"), "string")?;
            Ok(BodyTransportConfig::UnixSocket {
                path: PathBuf::from(socket_path),
            })
        }
        other => Err(ConfigError::InvalidValue {
            key: format!("{prefix}.transport"),
            value: other.to_owned(),
            expected: "'stdio' or 'unix_socket'",
        }),
    }
}
