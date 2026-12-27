//! `system.config_inspect` and `system.status_diagnose`: read-only config and status views.
use super::*;
use crate::config::GatewayConfig;

pub(super) fn handle_config_inspect(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_optional_json_object(payload) {
        Ok(m) => m,
        Err(msg) => return invalid_params(&msg),
    };

    let section_filter = args
        .get("section")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let key_filter = args
        .get("key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let include_advanced = args
        .get("include_advanced")
        .and_then(Value::as_bool)
        .unwrap_or(key_filter.is_some() || section_filter.is_some());

    let cfg = owner.config_snapshot();
    let schema = config_schema();
    let presence = secret_presence_map(owner.secrets_path());

    if let Some(sec) = section_filter
        && !schema.sections.iter().any(|s| s.id == sec)
    {
        let valid: Vec<&str> = schema.sections.iter().map(|s| s.id.as_str()).collect();
        return refuse(
            "UNKNOWN_SECTION",
            json!({
                "code": "UNKNOWN_SECTION",
                "section": sec,
                "valid_sections": valid,
                "message": format!("unknown config section '{sec}'"),
            }),
        );
    }

    let mut items: Vec<Value> = Vec::new();

    // If caller passed a specific concrete key, resolve it directly (even for template descriptors).
    if let Some(concrete_key) = key_filter {
        if let Some(desc) = find_setting(concrete_key) {
            if section_filter.is_none_or(|s| s == desc.section) {
                items.push(render_inspected_setting(
                    &desc,
                    concrete_key,
                    &cfg,
                    &presence,
                    owner.secrets_path(),
                ));
            }
        } else {
            // Also allow prefix matching (e.g. "valve." or "model.output_limits")
            for desc in &schema.settings {
                if section_filter.is_some_and(|s| s != desc.section) {
                    continue;
                }
                if !include_advanced && desc.tier == SettingTier::Advanced {
                    continue;
                }
                if desc.key == concrete_key
                    || desc.key.starts_with(&format!("{concrete_key}."))
                    || desc.key.starts_with(concrete_key)
                {
                    items.push(render_inspected_setting(
                        desc,
                        &desc.key,
                        &cfg,
                        &presence,
                        owner.secrets_path(),
                    ));
                }
            }
            if items.is_empty() {
                return refuse(
                    "UNKNOWN_CONFIG_KEY",
                    json!({
                        "code": "UNKNOWN_CONFIG_KEY",
                        "key": concrete_key,
                        "message": format!("unknown configuration key '{concrete_key}'"),
                    }),
                );
            }
        }
    } else {
        for desc in &schema.settings {
            if section_filter.is_some_and(|s| s != desc.section) {
                continue;
            }
            if !include_advanced && desc.tier == SettingTier::Advanced {
                continue;
            }
            items.push(render_inspected_setting(
                desc,
                &desc.key,
                &cfg,
                &presence,
                owner.secrets_path(),
            ));
        }
    }

    let sections_meta: Vec<Value> = schema
        .sections
        .iter()
        .filter(|s| section_filter.is_none_or(|f| f == s.id))
        .map(|s| {
            json!({
                "id": s.id,
                "label": s.label,
                "description": s.description,
            })
        })
        .collect();

    done(json!({
        "ok": true,
        "schema_version": schema.version,
        "section": section_filter,
        "key": key_filter,
        "include_advanced": include_advanced,
        "sections": sections_meta,
        "settings": items,
    }))
}

fn render_inspected_setting(
    desc: &SettingDescriptor,
    effective_key: &str,
    cfg: &GatewayConfig,
    presence: &BTreeMap<String, SecretPresence>,
    secrets_path: &Path,
) -> Value {
    let mut obj = Map::new();
    obj.insert("key".to_owned(), json!(effective_key));
    obj.insert("label".to_owned(), json!(desc.label));
    obj.insert("description".to_owned(), json!(desc.description));
    obj.insert("section".to_owned(), json!(desc.section));
    if !desc.subsection.eq_ignore_ascii_case(&desc.section) {
        obj.insert("subsection".to_owned(), json!(desc.subsection));
    }
    obj.insert(
        "kind".to_owned(),
        serde_json::to_value(&desc.kind).unwrap_or(Value::Null),
    );
    obj.insert(
        "tier".to_owned(),
        serde_json::to_value(desc.tier).unwrap_or(Value::Null),
    );
    obj.insert(
        "apply_mode".to_owned(),
        serde_json::to_value(desc.apply_mode).unwrap_or(Value::Null),
    );
    obj.insert("apply_badge".to_owned(), json!(desc.apply_mode.badge()));
    obj.insert(
        "security_sensitive".to_owned(),
        json!(desc.security_sensitive),
    );

    match &desc.kind {
        SettingKind::Secret { .. } => {
            // Strict zero-secret guarantee: NEVER read or return plaintext values, ONLY `configured` + `source`.
            if effective_key.contains('<') {
                let mut entries = Vec::new();
                if effective_key == "providers.<id>.api_key" {
                    for (k, p) in presence {
                        if k.starts_with("providers.") && k.ends_with(".api_key") && p.configured {
                            entries.push(json!({
                                "key": k,
                                "configured": p.configured,
                                "source": p.source,
                            }));
                        }
                    }
                } else if effective_key == "env.<NAME>" {
                    let mut env_names: BTreeSet<String> = presence
                        .keys()
                        .filter_map(|k| k.strip_prefix("env.").map(str::to_owned))
                        .collect();
                    for plugin in cfg.effective_plugins() {
                        if let BodyTransportConfig::Stdio { args, .. } = &plugin.transport {
                            for name in env_names_from_args(args) {
                                env_names.insert(name);
                            }
                        }
                    }
                    for name in env_names {
                        let p = env_secret_presence(secrets_path, &name);
                        entries.push(json!({
                            "key": format!("env.{name}"),
                            "configured": p.configured,
                            "source": p.source,
                        }));
                    }
                }
                let any_configured = entries.iter().any(|e| {
                    e.get("configured")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                });
                obj.insert("configured".to_owned(), json!(any_configured));
                obj.insert("entries".to_owned(), Value::Array(entries));
            } else {
                let p = if let Some(env_name) = effective_key.strip_prefix("env.") {
                    env_secret_presence(secrets_path, env_name)
                } else {
                    presence
                        .get(effective_key)
                        .cloned()
                        .unwrap_or(SecretPresence {
                            configured: false,
                            source: "none".to_owned(),
                        })
                };
                obj.insert("configured".to_owned(), json!(p.configured));
                obj.insert("source".to_owned(), json!(p.source));
            }
        }
        _ => {
            let val = extract_config_value(cfg, effective_key)
                .or_else(|| desc.default_value.clone())
                .unwrap_or(Value::Null);
            obj.insert("value".to_owned(), val);
        }
    }

    Value::Object(obj)
}

fn extract_config_value(cfg: &GatewayConfig, key: &str) -> Option<Value> {
    if let Some(val) = crate::config_schema::json_value_at_key(&cfg.to_json_tree(), key) {
        return Some(val.clone());
    }
    if key.starts_with("model.extra_headers.") {
        return Some(Value::Null);
    }
    if let Some(rest) = key.strip_prefix("plugins.")
        && let Some((pid, field)) = rest.split_once('.')
        && let Some(plugin) = cfg.effective_plugins().into_iter().find(|p| p.id == pid)
    {
        return match field {
            "display_name" => Some(json!(plugin.display_name)),
            "enabled" => Some(json!(plugin.enabled)),
            "kind" => Some(json!(plugin.kind.as_str())),
            "dependencies" => Some(json!(plugin.dependencies)),
            "optional_dependencies" => Some(json!(plugin.optional_dependencies)),
            "transport" => Some(json!(match plugin.transport {
                BodyTransportConfig::Stdio { .. } => "stdio",
                BodyTransportConfig::UnixSocket { .. } => "unix_socket",
            })),
            "command" => match plugin.transport {
                BodyTransportConfig::Stdio { command, .. } => Some(json!(command)),
                BodyTransportConfig::UnixSocket { .. } => Some(Value::Null),
            },
            "args" => match plugin.transport {
                BodyTransportConfig::Stdio { args, .. } => Some(json!(args)),
                BodyTransportConfig::UnixSocket { .. } => Some(Value::Null),
            },
            "socket_path" => match plugin.transport {
                BodyTransportConfig::UnixSocket { path } => Some(json!(path.display().to_string())),
                BodyTransportConfig::Stdio { .. } => Some(Value::Null),
            },
            _ => None,
        };
    }
    if let Some(cap) = key.strip_prefix("permission_bases.")
        && !cap.contains('<')
    {
        let tier = cfg.rbac.as_ref().and_then(|r| {
            r.permission_bases.get(cap).map(|opt| match opt {
                None => "owner-only",
                Some(t) => t.as_str(),
            })
        });
        return Some(json!(tier));
    }
    None
}

pub(super) async fn handle_status_diagnose(
    owner: &GatewayOwner,
) -> (ReceiptOutcome, Option<String>, Value) {
    let cfg = owner.config_snapshot();
    // A plugin that several assistants have is told by the one that runs, if there is one.
    let mut sup_map: BTreeMap<String, (crate::supervisor::PluginInfo, crate::PluginSupervisor)> =
        BTreeMap::new();
    for supervisor in owner.handle().all_supervisors() {
        for info in supervisor.list() {
            let known = sup_map.get(&info.id);
            if known.is_none_or(|(known, _)| {
                known.state != PluginState::Running && info.state == PluginState::Running
                    || !known.enabled && info.enabled
            }) {
                sup_map.insert(info.id.clone(), (info, supervisor.clone()));
            }
        }
    }

    let mut plugins_out = Vec::new();
    for plugin in cfg.effective_plugins() {
        let (info, supervisor) = sup_map.get(&plugin.id).map_or_else(
            || (None, owner.supervisor()),
            |(info, supervisor)| (Some(info), supervisor),
        );
        let state = info.map_or(PluginState::Stopped, |i| i.state);
        let mut needs = info.map_or_else(Vec::new, |i| i.needs.clone());
        let mut reason = info.and_then(|i| i.reason.clone());
        let ready = if state == PluginState::Running {
            true
        } else if let Some(r) = supervisor.readiness(&plugin.id).await {
            if !r.ready {
                needs = r.needs.clone();
                if reason.is_none() {
                    reason = Some(r.reason());
                }
            }
            r.ready
        } else {
            needs.is_empty() && state != PluginState::NeedsSetup
        };

        let guidance = if !ready || state == PluginState::NeedsSetup {
            plugin_setup_guidance(&plugin.id, &needs)
        } else if state == PluginState::Failed {
            vec![format!(
                "Inspect logs or open `/settings` -> Plugins -> {} to review plugin configuration.",
                plugin.id
            )]
        } else {
            Vec::new()
        };

        plugins_out.push(json!({
            "id": plugin.id,
            "kind": plugin.kind.as_str(),
            "enabled": plugin.enabled,
            "state": state.as_str(),
            "reason": reason,
            "body_id": info.and_then(|i| i.body_id.as_deref()),
            "readiness": {
                "ready": ready,
                "needs": needs,
                "guidance": guidance,
            },
        }));
    }

    let toggles = cfg.valve.rule_toggles();
    let (used, limit) = owner
        .handle()
        .budget()
        .snapshot(owner.handle().clock().now());

    let synthetic_guest = ActorId::new("__guest_probe__");
    let guest_can_converse = monoharness_valve::agent_converse_permitted(
        cfg.rbac.as_ref(),
        Some(owner.owner_actor()),
        &synthetic_guest,
        None,
        false,
        cfg.valve.answer_everyone,
    );
    let registry_loaded = owner.registry_view().is_some();
    let model_configured = registry_loaded && !cfg.model.model.trim().is_empty();
    let role_names: Vec<String> = cfg
        .rbac
        .as_ref()
        .map(|r| r.roles.keys().cloned().collect())
        .unwrap_or_default();

    done(json!({
        "ok": true,
        "plugins": plugins_out,
        "valve": {
            "mode": cfg.valve.mode,
            "answer_everyone": cfg.valve.answer_everyone,
            "never_answer": cfg.valve.never_answer,
            "always_answer": cfg.valve.always_answer,
            "guest_in": cfg.valve.guest_in,
            "max_chain_wakes": cfg.valve.max_chain_wakes,
            "owner_takeover_minutes": cfg.valve.owner_takeover_minutes,
            "quiet_hours_enabled": cfg.valve.quiet_hours,
            "quiet_hours_start": cfg.valve.quiet_hours_start,
            "quiet_hours_end": cfg.valve.quiet_hours_end,
            "rule_toggles": {
                "cedar_abac": toggles.cedar_abac,
                "line2_scope": toggles.line2_scope,
                "taint_blocking": toggles.taint_blocking,
                "pending_approval": toggles.pending_approval,
                "budget_guard": toggles.budget_guard,
                "chain_brake": toggles.chain_brake,
                "quiet_hours": toggles.quiet_hours,
                "proactive_cap": toggles.proactive_cap,
            },
        },
        "budget": {
            "daily_tokens_used": used,
            "daily_token_limit": limit,
            "remaining": limit.map(|l| l.saturating_sub(used)),
        },
        "rbac": {
            "enabled": cfg.rbac.is_some(),
            "fallback_role": cfg.rbac.as_ref().and_then(|r| r.fallback_role.as_deref()),
            "guest_can_converse": guest_can_converse,
            "roles": role_names,
            "person_count": cfg.persons.len(),
        },
        "soul": {
            "name": cfg.soul.name,
            "language": cfg.soul.language,
            "timezone": cfg.soul.timezone,
        },
        "model": {
            "alias": cfg.model.model,
            "registry_loaded": registry_loaded,
            "configured": model_configured,
            "message": if model_configured {
                Value::Null
            } else {
                json!("No model configured yet. Add a provider and model in Settings -> Models or models.toml.")
            },
        },
    }))
}

pub(super) fn plugin_setup_guidance(plugin_id: &str, needs: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in needs {
        if item == "pairing" {
            out.push(format!(
                "Complete device pairing with `monoharness pair {plugin_id}` or open `/settings` -> Plugins -> {plugin_id}."
            ));
        } else if let Some(env_name) = item.strip_prefix("secret:") {
            out.push(format!(
                "Configure the required secret with `monoharness secret set --env {env_name}` or open `/settings` -> Providers & Secrets."
            ));
        } else {
            out.push(format!(
                "Resolve `{item}` via `/settings` -> Plugins -> {plugin_id}."
            ));
        }
    }
    if out.is_empty() {
        out.push(format!(
            "Open `/settings` -> Plugins -> {plugin_id} to complete setup."
        ));
    }
    out
}
