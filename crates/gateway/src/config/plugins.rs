//! `[plugins.<id>]` and legacy `[[bodies]]` TOML section parsers.

use toml_edit::{Table, TableLike};

use super::*;

pub(super) fn parse_plugins_and_bodies_sections(
    root: &Table,
    cfg: &mut GatewayConfig,
) -> Result<(), ConfigError> {
    if let Some(bodies_item) = root.get("bodies") {
        let arr = bodies_item
            .as_array_of_tables()
            .ok_or(ConfigError::InvalidType {
                key: "bodies".to_owned(),
                expected: "array of tables [[bodies]]",
            })?;
        for (idx, tbl) in arr.iter().enumerate() {
            let prefix = format!("bodies[{idx}]");
            let id = get_opt_str(tbl, "id", &format!("{prefix}.id"))?.ok_or_else(|| {
                ConfigError::MissingField {
                    key: format!("{prefix}.id"),
                }
            })?;
            if id.trim().is_empty() {
                return Err(ConfigError::InvalidValue {
                    key: format!("{prefix}.id"),
                    value: id,
                    expected: "non-empty body id",
                });
            }
            let transport = parse_transport_table(tbl, &prefix, false)?;
            cfg.bodies.push(BodyPluginConfig { id, transport });
        }
    }

    if let Some(plugins_tbl) = get_opt_table(root, "plugins")? {
        for (plugin_id, item) in plugins_tbl.iter() {
            let trimmed_id = plugin_id.trim();
            if trimmed_id.is_empty() {
                return Err(ConfigError::InvalidValue {
                    key: "plugins".to_owned(),
                    value: plugin_id.to_owned(),
                    expected: "non-empty plugin id",
                });
            }
            let prefix = format!("plugins.{trimmed_id}");
            let tbl = item
                .as_table_like()
                .ok_or_else(|| ConfigError::InvalidType {
                    key: prefix.clone(),
                    expected: "table [plugins.<id>]",
                })?;
            let enabled =
                get_opt_bool(tbl, "enabled", &format!("{prefix}.enabled"))?.unwrap_or(true);
            let display_name = get_opt_str(tbl, "display_name", &format!("{prefix}.display_name"))?
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let kind = match get_opt_str(tbl, "kind", &format!("{prefix}.kind"))? {
                Some(raw_kind) => {
                    PluginKind::parse(&raw_kind).ok_or_else(|| ConfigError::InvalidValue {
                        key: format!("{prefix}.kind"),
                        value: raw_kind,
                        expected: "'adapter' or 'capability'",
                    })?
                }
                None => PluginKind::Adapter,
            };
            let transport = parse_transport_table(tbl, &prefix, true)?;
            let dependencies =
                get_opt_str_array(tbl, "dependencies", &format!("{prefix}.dependencies"))?;
            let optional_dependencies = get_opt_str_array(
                tbl,
                "optional_dependencies",
                &format!("{prefix}.optional_dependencies"),
            )?;
            let sandbox =
                get_opt_bool(tbl, "sandbox", &format!("{prefix}.sandbox"))?.unwrap_or(false);
            let managed =
                get_opt_bool(tbl, "managed", &format!("{prefix}.managed"))?.unwrap_or(false);
            let runtime_managed_lifecycle = get_opt_bool(
                tbl,
                "runtime_managed_lifecycle",
                &format!("{prefix}.runtime_managed_lifecycle"),
            )?
            .unwrap_or(false);
            cfg.plugins.push(PluginConfig {
                id: trimmed_id.to_owned(),
                display_name,
                enabled,
                kind,
                transport,
                dependencies,
                optional_dependencies,
                sandbox,
                managed,
                runtime_managed_lifecycle,
            });
        }
    }

    Ok(())
}

fn parse_transport_table(
    tbl: &dyn TableLike,
    prefix: &str,
    infer_transport: bool,
) -> Result<BodyTransportConfig, ConfigError> {
    let explicit_transport = get_opt_str(tbl, "transport", &format!("{prefix}.transport"))?;
    let has_command = tbl.get("command").is_some_and(|i| !i.is_none());
    let has_socket = tbl.get("socket_path").is_some_and(|i| !i.is_none());

    let transport_kind = match explicit_transport {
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
                return Err(ConfigError::MissingField {
                    key: format!("{prefix}.command"),
                });
            }
        }
        None => "stdio".to_owned(),
    };

    match transport_kind.trim() {
        "stdio" => {
            let command =
                get_opt_str(tbl, "command", &format!("{prefix}.command"))?.ok_or_else(|| {
                    ConfigError::MissingField {
                        key: format!("{prefix}.command"),
                    }
                })?;
            let args = get_opt_str_array(tbl, "args", &format!("{prefix}.args"))?;
            Ok(BodyTransportConfig::Stdio { command, args })
        }
        "unix" | "unix_socket" => {
            let socket_path = get_opt_str(tbl, "socket_path", &format!("{prefix}.socket_path"))?
                .ok_or_else(|| ConfigError::MissingField {
                    key: format!("{prefix}.socket_path"),
                })?;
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
