//! `system.plugin_manage`: owner-approved plugin install, enable, start/stop and removal.
use super::*;

fn not_installed_refusal(
    owner: &GatewayOwner,
    pid: &str,
    action: &str,
) -> (ReceiptOutcome, Option<String>, Value) {
    let catalog_repo = owner
        .load_plugin_catalog()
        .ok()
        .and_then(|loaded| loaded.catalog.find_entry(pid).map(|e| e.repo.clone()));
    let install_hint = match &catalog_repo {
        Some(repo) => format!(
            "Install '{pid}' first with `monoharness plugin install {repo}` or `marketplace.install`."
        ),
        None => format!(
            "Install '{pid}' first with `monoharness plugin install <owner/repo>` or register a local binary path."
        ),
    };
    refuse(
        "NOT_INSTALLED",
        json!({
            "code": "NOT_INSTALLED",
            "plugin_id": pid,
            "action": action,
            "catalog_repo": catalog_repo,
            "install_hint": install_hint,
            "message": format!("plugin '{pid}' is not installed. {install_hint}"),
        }),
    )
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

    let configured = owner.effective_plugins();

    match action {
        "discover" => {
            let env_ctx = owner.plugin_env_context();
            let mut rows = Vec::new();
            let mut seen = std::collections::BTreeSet::new();
            for p in &configured {
                seen.insert(p.id.clone());
                let r = crate::readiness::probe_plugin_setup(p, &env_ctx).await;
                let steps = r.effective_setup_steps(&p.id);
                let mut status_row =
                    build_plugin_status_row(owner, &p.id, p.kind.as_str(), p.enabled).await;
                if let Some(obj) = status_row.as_object_mut() {
                    obj.insert("installed".to_owned(), json!(true));
                    obj.insert("setup_steps".to_owned(), json!(steps));
                    if let Some(schema) = r.config_schema {
                        obj.insert("config_schema".to_owned(), schema);
                    }
                }
                rows.push(status_row);
            }
            if let Ok(loaded) = owner.load_plugin_catalog() {
                let locale = owner.config_snapshot().soul.language.clone();
                let locale_opt = (!locale.trim().is_empty()).then_some(locale.as_str());
                for entry in &loaded.catalog.entries {
                    if seen.contains(&entry.id) {
                        continue;
                    }
                    rows.push(json!({
                        "id": entry.id,
                        "display_name": crate::marketplace::resolve_localized_text(&entry.display_name, locale_opt),
                        "description": crate::marketplace::resolve_localized_text(&entry.summary, locale_opt),
                        "kind": entry.kind.as_str(),
                        "repo": entry.repo,
                        "installed": false,
                        "enabled": false,
                    }));
                }
            }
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
            let plugin_entry = if let Some(socket_path) =
                args.get("socket_path").and_then(Value::as_str)
            {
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
                return refuse(
                    "MISSING_TRANSPORT",
                    json!({
                        "code": "MISSING_TRANSPORT",
                        "plugin_id": pid,
                        "message": format!("provide 'command' (and optional 'args') or 'socket_path' to register plugin '{pid}', or install from owner/repo"),
                    }),
                );
            };
            let patch = json!({
                "plugins": {
                    pid: plugin_entry
                }
            });
            match owner.config_apply(&patch).await {
                Ok(report) => {
                    let env_ctx = owner.plugin_env_context();
                    let (ready, setup_steps) = if let Some(pcfg) =
                        owner.effective_plugins().into_iter().find(|p| p.id == pid)
                    {
                        let r = crate::readiness::probe_plugin_setup(&pcfg, &env_ctx).await;
                        let steps = r.effective_setup_steps(pid);
                        (r.ready, steps)
                    } else {
                        (true, Vec::new())
                    };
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
                return not_installed_refusal(owner, pid, action);
            };
            let env_ctx = owner.plugin_env_context();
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
                .unwrap_or(p.enabled)
                .then(|| pid.to_owned());

            match step.kind.as_str() {
                "secret_input" => {
                    let key = step
                        .secret_env
                        .clone()
                        .unwrap_or_else(|| format!("{}_TOKEN", pid.to_ascii_uppercase()));
                    let session = owner.interactions().create(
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
                    let crate::config::BodyTransportConfig::Stdio { command, .. } = &p.transport
                    else {
                        return refuse(
                            "UNSUPPORTED_SETUP_TRANSPORT",
                            json!({
                                "code": "UNSUPPORTED_SETUP_TRANSPORT",
                                "plugin_id": pid,
                                "message": "subprocess_stream setup requires a stdio plugin binary",
                            }),
                        );
                    };
                    let mut cmd_args = step.command_args.clone();
                    if let Some(Value::Object(param_map)) = args.get("params") {
                        for (k, v) in param_map {
                            if !is_valid_plugin_slug(k) {
                                continue;
                            }
                            if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                                cmd_args.push(format!("--{k}"));
                                cmd_args.push(s.to_owned());
                            }
                        }
                    }
                    let session = owner.interactions().create(
                        step.title,
                        if step.description.is_empty() {
                            format!("Running interactive setup for '{pid}'")
                        } else {
                            step.description
                        },
                        Some(pid.to_owned()),
                        crate::interactions::InteractionKind::LiveStatus {
                            message: format!("Starting setup for '{pid}'…"),
                            progress_pct: None,
                            can_confirm: false,
                        },
                        auto_start.clone(),
                        now_ms,
                    );
                    let envs = crate::plugins::build_plugin_env(pid, &env_ctx);
                    let mgr = owner.interactions().clone();
                    let ix_id = session.id.clone();
                    let supervisor = owner.supervisor().clone();
                    let start_pid = auto_start;
                    crate::interactions::spawn_setup_subprocess(
                        mgr,
                        ix_id,
                        command.clone(),
                        cmd_args,
                        envs,
                        move || async move {
                            if let Some(pid_to_start) = start_pid {
                                let _ = supervisor.start(&pid_to_start).await;
                            }
                        },
                    );
                    done(json!({
                        "ok": true,
                        "action": action,
                        "plugin_id": pid,
                        "step_id": step.id,
                        "interaction_id": session.id,
                        "interaction": session,
                        "status": "streaming",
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
                rows.push(build_plugin_status_row(owner, &p.id, p.kind.as_str(), p.enabled).await);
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
                let row = build_plugin_status_row(owner, &p.id, p.kind.as_str(), p.enabled).await;
                done(json!({ "ok": true, "action": "status", "plugin": row }))
            } else {
                let mut rows = Vec::new();
                for p in &configured {
                    rows.push(
                        build_plugin_status_row(owner, &p.id, p.kind.as_str(), p.enabled).await,
                    );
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
                    return not_installed_refusal(owner, pid, action);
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

            let soul_id = args
                .get("soul_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());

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
                && let Some(r) = owner.supervisor().readiness(pid).await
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
                                    build_plugin_status_row(owner, pid, p.kind.as_str(), true)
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
                                    build_plugin_status_row(owner, pid, p.kind.as_str(), false)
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
                "start" => match owner.plugins_start(pid).await {
                    Ok(()) => {
                        let row =
                            build_plugin_status_row(owner, pid, p.kind.as_str(), p.enabled).await;
                        done(json!({
                            "ok": true,
                            "action": "start",
                            "plugin_id": pid,
                            "plugin": row,
                        }))
                    }
                    Err(err) => plugin_lifecycle_error(owner, pid, "start", err),
                },
                "stop" => match owner.plugins_stop(pid).await {
                    Ok(()) => {
                        let row =
                            build_plugin_status_row(owner, pid, p.kind.as_str(), p.enabled).await;
                        done(json!({
                            "ok": true,
                            "action": "stop",
                            "plugin_id": pid,
                            "plugin": row,
                        }))
                    }
                    Err(err) => failed("PLUGIN_STOP_FAILED", err.message),
                },
                "restart" => match owner.plugins_restart(pid).await {
                    Ok(()) => {
                        let row =
                            build_plugin_status_row(owner, pid, p.kind.as_str(), p.enabled).await;
                        done(json!({
                            "ok": true,
                            "action": "restart",
                            "plugin_id": pid,
                            "plugin": row,
                        }))
                    }
                    Err(err) => plugin_lifecycle_error(owner, pid, "restart", err),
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

pub(super) fn is_secret_like_plugin_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("secret")
        || lower.contains("token")
        || lower.contains("password")
        || lower.contains("api_key")
        || lower.contains("private_key")
        || lower.ends_with("_key")
}
