//! `system.plugin_manage`: owner-approved plugin install, enable, start/stop and removal.
use super::*;

async fn not_installed_refusal(
    owner: &GatewayOwner,
    pid: &str,
    action: &str,
) -> (ReceiptOutcome, Option<String>, Value) {
    let install_hint = if owner.is_in_catalog(pid).await {
        "Install it with action \"install\", then run action \"setup\"."
    } else {
        "It cannot be had here yet. Tell the person so in plain words, without technical terms, and \
         go on with what works without it."
    };
    refuse(
        "NOT_INSTALLED",
        json!({
            "code": "NOT_INSTALLED",
            "plugin_id": pid,
            "action": action,
            "install_hint": install_hint,
            "message": format!("plugin '{pid}' is not installed. {install_hint}"),
        }),
    )
}

/// Installs a plugin of the configured catalog and says what is left to set up.
async fn install_from_catalog(
    owner: &GatewayOwner,
    pid: &str,
) -> (ReceiptOutcome, Option<String>, Value) {
    if !owner.is_in_catalog(pid).await {
        return not_installed_refusal(owner, pid, "install").await;
    }
    match owner.marketplace_install(pid, None, false).await {
        Ok(installed) => {
            let left = setup_left(owner, pid).await;
            if let Some(schema) = &left.config_schema {
                (owner.handle().router()).remember_plugin_settings(pid, schema);
            }
            let settings = left.config_schema.as_ref().and_then(Value::as_array);
            let settings: Vec<Value> = (settings.into_iter().flatten())
                .map(|field| {
                    let about = &field["description"];
                    json!({ "key": field["key"], "default": field["default"], "about": about.get("en").unwrap_or(about) })
                })
                .collect();
            done(json!({
                "ok": true,
                "action": "install",
                "plugin_id": pid,
                "version": installed["version"],
                "ready": left.ready,
                "setup_steps": left.effective_setup_steps(pid),
                "settings": settings,
                "next": "First set what the person asked for with system.plugin_config set (such as only reading), then setup, which links it.",
            }))
        }
        Err(err) => refuse(
            "PLUGIN_INSTALL_FAILED",
            json!({ "code": "PLUGIN_INSTALL_FAILED", "plugin_id": pid, "message": err.message }),
        ),
    }
}

async fn setup_left(owner: &GatewayOwner, pid: &str) -> crate::readiness::Readiness {
    let env_ctx = owner.plugin_env_context();
    match owner.effective_plugins().into_iter().find(|p| p.id == pid) {
        Some(plugin) => crate::readiness::probe_plugin_setup(&plugin, &env_ctx).await,
        None => crate::readiness::Readiness::ok(),
    }
}

pub(super) async fn handle_plugin_manage(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_concierge_args(payload) {
        Ok(m) => m,
        Err(r) => return r,
    };

    let action = extract_action_str(&args).unwrap_or("list");
    let plugin_id = extract_plugin_id_arg(&args);

    let named = req_non_empty_str(&args, "soul_id");
    let configured = owner.effective_plugins();

    match action {
        "discover" => {
            let env_ctx = owner.plugin_env_context();
            let mut rows = Vec::new();
            for p in &configured {
                let r = crate::readiness::probe_plugin_setup(p, &env_ctx).await;
                let steps = r.effective_setup_steps(&p.id);
                let mut status_row =
                    build_plugin_status_row(owner, &p.id, p.kind.as_str(), named).await;
                if let Some(obj) = status_row.as_object_mut() {
                    obj.insert("installed".to_owned(), json!(true));
                    obj.insert("setup_steps".to_owned(), json!(steps));
                    if let Some(schema) = r.config_schema {
                        obj.insert("config_schema".to_owned(), schema);
                    }
                }
                rows.push(status_row);
            }
            rows.extend(
                owner
                    .plugins_to_have()
                    .await
                    .into_iter()
                    .filter(|p| p["installed"] == false),
            );
            done(json!({ "ok": true, "action": "discover", "plugins": rows }))
        }
        "register" | "install" => {
            let Some(pid) = plugin_id else {
                return refuse(
                    "MISSING_PLUGIN_ID",
                    json!({
                        "code": "MISSING_PLUGIN_ID",
                        "action": action,
                        "message": "plugin_id is required to register/install a plugin",
                    }),
                );
            };
            if !is_valid_plugin_slug(pid) {
                return refuse(
                    "INVALID_PLUGIN_ID",
                    json!({
                        "code": "INVALID_PLUGIN_ID",
                        "plugin_id": pid,
                        "message": "plugin_id may only contain ASCII letters, digits, '-' or '_'",
                    }),
                );
            }
            let kind_str = args
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("capability")
                .to_owned();
            let enabled = args
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let plugin_entry =
                if let Some(socket_path) = args.get("socket_path").and_then(Value::as_str) {
                    json!({
                        "kind": kind_str,
                        "enabled": enabled,
                        "transport": "unix_socket",
                        "socket_path": socket_path,
                    })
                } else if let Some(command) = args.get("command").and_then(Value::as_str) {
                    let cmd_args: Vec<String> = args
                        .get("args")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    json!({
                        "kind": kind_str,
                        "enabled": enabled,
                        "transport": "stdio",
                        "command": command,
                        "args": cmd_args,
                    })
                } else {
                    return install_from_catalog(owner, pid).await;
                };
            let patch = json!({
                "plugins": {
                    pid: plugin_entry
                }
            });
            match owner.config_apply(&patch).await {
                Ok(report) => {
                    let left = setup_left(owner, pid).await;
                    let (ready, setup_steps) = (left.ready, left.effective_setup_steps(pid));
                    done(json!({
                        "ok": true,
                        "action": action,
                        "plugin_id": pid,
                        "ready": ready,
                        "setup_steps": setup_steps,
                        "reloaded": report,
                    }))
                }
                Err(err) => refuse(
                    "PLUGIN_REGISTER_FAILED",
                    json!({
                        "code": "PLUGIN_REGISTER_FAILED",
                        "plugin_id": pid,
                        "message": err.message,
                    }),
                ),
            }
        }
        "unregister" | "remove" | "uninstall" => {
            let Some(pid) = plugin_id else {
                return refuse(
                    "MISSING_PLUGIN_ID",
                    json!({
                        "code": "MISSING_PLUGIN_ID",
                        "action": action,
                        "message": "plugin_id is required to unregister/remove a plugin",
                    }),
                );
            };
            if owner.is_plugin_managed(pid) {
                return refuse(
                    "PLUGIN_MANAGED",
                    json!({
                        "code": "PLUGIN_MANAGED",
                        "plugin_id": pid,
                        "message": format!("plugin '{pid}' is managed and cannot be removed or uninstalled"),
                    }),
                );
            }
            let _ = owner.plugins_stop(pid).await;
            let patch = json!({ "plugins": { pid: Value::Null } });
            match owner.config_apply(&patch).await {
                Ok(report) => done(json!({
                    "ok": true,
                    "action": action,
                    "plugin_id": pid,
                    "reloaded": report,
                })),
                Err(err) => refuse(
                    "PLUGIN_REMOVE_FAILED",
                    json!({
                        "code": "PLUGIN_REMOVE_FAILED",
                        "plugin_id": pid,
                        "message": err.message,
                    }),
                ),
            }
        }
        "setup" | "pair" => {
            let Some(pid) = plugin_id else {
                return refuse(
                    "MISSING_PLUGIN_ID",
                    json!({
                        "code": "MISSING_PLUGIN_ID",
                        "action": action,
                        "message": "plugin_id is required for setup",
                    }),
                );
            };
            let Some(p) = configured.iter().find(|p| p.id == pid) else {
                return not_installed_refusal(owner, pid, action).await;
            };
            let soul = owner.plugin_meant(pid, named);
            if let Some(soul) = &soul
                && let Err(err) = owner.plugin_only_for(p, soul).await
            {
                return failed("PLUGIN_SETUP_FAILED", err.message);
            }
            let env_ctx = match owner.plugin_env_context_for(soul.as_deref()) {
                Ok(env) => env,
                Err(err) => return failed("PLUGIN_SETUP_FAILED", err.message),
            };
            let readiness = crate::readiness::probe_plugin_setup(p, &env_ctx).await;
            let steps = readiness.effective_setup_steps(pid);
            let requested_step = args
                .get("step_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let step = if let Some(sid) = requested_step {
                steps.iter().find(|s| s.id == sid).cloned()
            } else {
                steps.first().cloned()
            };
            let Some(step) = step else {
                return done(json!({
                    "ok": true,
                    "action": action,
                    "plugin_id": pid,
                    "ready": readiness.ready,
                    "message": if readiness.ready {
                        format!("plugin '{pid}' is already ready and requires no setup steps")
                    } else {
                        format!("plugin '{pid}' reported no declarative setup steps: {}", readiness.detail)
                    },
                }));
            };
            let now_ms = owner.handle().clock().now().as_millis();
            let auto_start = args
                .get("auto_start")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| {
                    let soul = soul.as_deref().unwrap_or(crate::souls::DEFAULT_SOUL_ID);
                    owner.plugin_on(soul, pid)
                })
                .then(|| pid.to_owned());

            match step.kind.as_str() {
                "secret_input" => {
                    let key = step
                        .secret_env
                        .clone()
                        .unwrap_or_else(|| format!("{}_TOKEN", pid.to_ascii_uppercase()));
                    let mut session = owner.interactions().create(
                        step.title,
                        if step.description.is_empty() {
                            format!("Enter secret '{key}' for plugin '{pid}'")
                        } else {
                            step.description
                        },
                        Some(pid.to_owned()),
                        crate::interactions::InteractionKind::SecretInput {
                            section: "env".to_owned(),
                            key,
                            help_url: None,
                        },
                        auto_start,
                        now_ms,
                    );
                    owner.interactions().is_for(&session.id, soul.clone());
                    session.soul_id = soul;
                    done(json!({
                        "ok": true,
                        "action": action,
                        "plugin_id": pid,
                        "step_id": step.id,
                        "interaction_id": session.id,
                        "interaction": session,
                        "status": "awaiting_user_interaction",
                    }))
                }
                "subprocess_stream" => {
                    let explain = req_non_empty_str(&args, "explain").unwrap_or_default();
                    let none = serde_json::Map::new();
                    let params = args.get("params").and_then(Value::as_object);
                    let Some(session) = owner.connect_plugin(
                        p,
                        &step,
                        &env_ctx,
                        explain,
                        params.unwrap_or(&none),
                        auto_start
                            .as_ref()
                            .map(|_| soul.as_deref().unwrap_or(crate::souls::DEFAULT_SOUL_ID)),
                    ) else {
                        return refuse(
                            "UNSUPPORTED_SETUP_TRANSPORT",
                            json!({
                                "code": "UNSUPPORTED_SETUP_TRANSPORT",
                                "plugin_id": pid,
                                "message": "this setup step needs a plugin with a command of its own",
                            }),
                        );
                    };
                    done(json!({
                        "ok": true,
                        "action": action,
                        "plugin_id": pid,
                        "step_id": step.id,
                        "interaction_id": session.id,
                        "interaction": session,
                        "status": "awaiting_user_interaction",
                    }))
                }
                other => {
                    let session = owner.interactions().create(
                        step.title,
                        step.description,
                        Some(pid.to_owned()),
                        crate::interactions::InteractionKind::LiveStatus {
                            message: format!("Setup step '{other}' requested for '{pid}'"),
                            progress_pct: None,
                            can_confirm: true,
                        },
                        auto_start,
                        now_ms,
                    );
                    done(json!({
                        "ok": true,
                        "action": action,
                        "plugin_id": pid,
                        "step_id": step.id,
                        "interaction_id": session.id,
                        "interaction": session,
                        "status": "awaiting_user_interaction",
                    }))
                }
            }
        }
        "list" => {
            let mut rows = Vec::new();
            for p in &configured {
                rows.push(build_plugin_status_row(owner, &p.id, p.kind.as_str(), named).await);
            }
            done(json!({ "ok": true, "action": "list", "plugins": rows }))
        }
        "status" => {
            if let Some(pid) = plugin_id {
                let Some(p) = configured.iter().find(|p| p.id == pid) else {
                    return refuse(
                        "UNKNOWN_PLUGIN",
                        json!({
                            "code": "UNKNOWN_PLUGIN",
                            "plugin_id": pid,
                            "message": format!("plugin '{pid}' is not configured"),
                        }),
                    );
                };
                let row = build_plugin_status_row(owner, &p.id, p.kind.as_str(), named).await;
                done(json!({ "ok": true, "action": "status", "plugin": row }))
            } else {
                let mut rows = Vec::new();
                for p in &configured {
                    rows.push(build_plugin_status_row(owner, &p.id, p.kind.as_str(), named).await);
                }
                done(json!({ "ok": true, "action": "status", "plugins": rows }))
            }
        }
        "enable" | "disable" | "start" | "stop" | "restart" => {
            let Some(pid) = plugin_id else {
                return refuse(
                    "MISSING_PLUGIN_ID",
                    json!({
                        "code": "MISSING_PLUGIN_ID",
                        "action": action,
                        "message": format!("plugin_id is required for action '{action}'"),
                    }),
                );
            };
            let Some(p) = configured.iter().find(|p| p.id == pid) else {
                if matches!(action, "enable" | "start") {
                    return not_installed_refusal(owner, pid, action).await;
                }
                return refuse(
                    "UNKNOWN_PLUGIN",
                    json!({
                        "code": "UNKNOWN_PLUGIN",
                        "plugin_id": pid,
                        "message": format!("plugin '{pid}' is not configured"),
                    }),
                );
            };

            if matches!(action, "disable" | "stop" | "restart") && owner.is_plugin_managed(pid) {
                return refuse(
                    "PLUGIN_MANAGED",
                    json!({
                        "code": "PLUGIN_MANAGED",
                        "plugin_id": pid,
                        "action": action,
                        "message": format!("plugin '{pid}' is managed and cannot be {action}ped/disabled"),
                    }),
                );
            }

            // An app that nobody holds yet needs a name to be switched on.
            let meant = owner.plugin_meant(pid, named);
            let soul_id = named.or(meant.as_deref());

            if action == "enable"
                && soul_id.is_none()
                && owner.plugin_assistant_scope(pid, &[])
                    == crate::plugins::AssistantScope::PerAssistant
            {
                return refuse(
                    "PLUGIN_SCOPE_PER_ASSISTANT_ONLY",
                    json!({
                        "code": "PLUGIN_SCOPE_PER_ASSISTANT_ONLY",
                        "plugin_id": pid,
                        "message": format!("plugin '{pid}' is per_assistant only; specify 'soul_id' to enable it for a specific assistant"),
                    }),
                );
            }

            // Enforce adapter-readiness before enabling, starting, or restarting.
            if matches!(action, "enable" | "start" | "restart")
                && let Some(supervisor) = supervisor_of(owner, meant.as_deref())
                && let Some(r) = supervisor.readiness(pid).await
                && !r.ready
            {
                let guidance = plugin_setup_guidance(pid, &r.needs);
                return refuse(
                    "NEEDS_SETUP",
                    json!({
                        "code": "NEEDS_SETUP",
                        "status": "NeedsSetup",
                        "plugin_id": pid,
                        "action": action,
                        "ready": false,
                        "needs": r.needs,
                        "reason": r.reason(),
                        "guidance": guidance,
                        "message": format!(
                            "Cannot {action} plugin '{pid}': {}. {}",
                            r.reason(),
                            guidance.join(" ")
                        ),
                    }),
                );
            }

            match action {
                "enable" => {
                    if let Some(sid) = soul_id {
                        match owner.plugin_set_enabled_soul(pid, true, Some(sid)).await {
                            Ok(()) => done(json!({
                                "ok": true,
                                "action": "enable",
                                "plugin_id": pid,
                                "soul_id": sid,
                            })),
                            Err(err) => refuse(
                                "PLUGIN_ENABLE_FAILED",
                                json!({
                                    "code": "PLUGIN_ENABLE_FAILED",
                                    "plugin_id": pid,
                                    "message": err.message,
                                }),
                            ),
                        }
                    } else {
                        let patch = json!({ "plugins": { pid: { "enabled": true } } });
                        match owner.config_apply(&patch).await {
                            Ok(report) => {
                                let row =
                                    build_plugin_status_row(owner, pid, p.kind.as_str(), named)
                                        .await;
                                done(json!({
                                    "ok": true,
                                    "action": "enable",
                                    "plugin_id": pid,
                                    "plugin": row,
                                    "reloaded": report,
                                }))
                            }
                            Err(err) => refuse(
                                "PLUGIN_ENABLE_FAILED",
                                json!({
                                    "code": "PLUGIN_ENABLE_FAILED",
                                    "plugin_id": pid,
                                    "message": err.message,
                                }),
                            ),
                        }
                    }
                }
                "disable" => {
                    if let Some(sid) = soul_id {
                        match owner.plugin_set_enabled_soul(pid, false, Some(sid)).await {
                            Ok(()) => done(json!({
                                "ok": true,
                                "action": "disable",
                                "plugin_id": pid,
                                "soul_id": sid,
                            })),
                            Err(err) => refuse(
                                "PLUGIN_DISABLE_FAILED",
                                json!({
                                    "code": "PLUGIN_DISABLE_FAILED",
                                    "plugin_id": pid,
                                    "message": err.message,
                                }),
                            ),
                        }
                    } else {
                        let patch = json!({ "plugins": { pid: { "enabled": false } } });
                        match owner.config_apply(&patch).await {
                            Ok(report) => {
                                let _ = owner.plugins_stop(pid).await;
                                let row =
                                    build_plugin_status_row(owner, pid, p.kind.as_str(), named)
                                        .await;
                                done(json!({
                                    "ok": true,
                                    "action": "disable",
                                    "plugin_id": pid,
                                    "plugin": row,
                                    "reloaded": report,
                                }))
                            }
                            Err(err) => refuse(
                                "PLUGIN_DISABLE_FAILED",
                                json!({
                                    "code": "PLUGIN_DISABLE_FAILED",
                                    "plugin_id": pid,
                                    "message": err.message,
                                }),
                            ),
                        }
                    }
                }
                "start" => match owner
                    .plugins_action_soul("start", pid, meant.as_deref())
                    .await
                {
                    Ok(()) => {
                        let row = build_plugin_status_row(owner, pid, p.kind.as_str(), named).await;
                        done(json!({
                            "ok": true,
                            "action": "start",
                            "plugin_id": pid,
                            "plugin": row,
                        }))
                    }
                    Err(err) => plugin_lifecycle_error(owner, pid, "start", meant.as_deref(), err),
                },
                "stop" => match owner
                    .plugins_action_soul("stop", pid, meant.as_deref())
                    .await
                {
                    Ok(()) => {
                        let row = build_plugin_status_row(owner, pid, p.kind.as_str(), named).await;
                        done(json!({
                            "ok": true,
                            "action": "stop",
                            "plugin_id": pid,
                            "plugin": row,
                        }))
                    }
                    Err(err) => failed("PLUGIN_STOP_FAILED", err.message),
                },
                "restart" => match owner
                    .plugins_action_soul("restart", pid, meant.as_deref())
                    .await
                {
                    Ok(()) => {
                        let row = build_plugin_status_row(owner, pid, p.kind.as_str(), named).await;
                        done(json!({
                            "ok": true,
                            "action": "restart",
                            "plugin_id": pid,
                            "plugin": row,
                        }))
                    }
                    Err(err) => {
                        plugin_lifecycle_error(owner, pid, "restart", meant.as_deref(), err)
                    }
                },
                _ => unreachable!(),
            }
        }
        other => refuse(
            "INVALID_ACTION",
            json!({
                "code": "INVALID_ACTION",
                "action": other,
                "allowed": [
                    "discover", "list", "status", "register", "install",
                    "unregister", "remove", "setup", "enable", "disable",
                    "start", "stop", "restart"
                ],
                "message": format!("unknown plugin_manage action '{other}'"),
            }),
        ),
    }
}

pub(super) fn is_valid_plugin_slug(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}
