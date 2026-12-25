//! `system.interaction_request`: the universal interactive card request.
use super::*;

pub(super) async fn handle_skill_read(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_optional_json_object(payload) {
        Ok(m) => m,
        Err(msg) => return invalid_params(&msg),
    };
    let Some(slug) = args
        .get("slug")
        .or_else(|| args.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return refuse(
            "INVALID_PARAMS",
            json!({ "code": "INVALID_PARAMS", "message": "missing string param 'slug'" }),
        );
    };
    let soul_id = args.get("soul_id").and_then(Value::as_str);
    match owner.skills_read(slug, soul_id).await {
        Ok(skill) => done(json!({
            "ok": true,
            "skill": skill,
        })),
        Err(err) => refuse(
            "SKILL_NOT_FOUND",
            json!({
                "code": err.code,
                "message": err.message,
                "slug": slug,
            }),
        ),
    }
}

fn interaction_option_strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| match item {
                    Value::String(s) => Some(s.trim().to_owned()).filter(|s| !s.is_empty()),
                    Value::Object(obj) => obj
                        .get("label")
                        .or_else(|| obj.get("value"))
                        .or_else(|| obj.get("title"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Parses form fields tolerantly: accepts `fields` with aliases (`key`/`id`/`name`,
/// `label`/`title`/`question`, `options`/`choices`/`enum`) and falls back to a single
/// question field built from top-level `options`/`choices`.
fn parse_interaction_fields(
    args: &serde_json::Map<String, Value>,
) -> Vec<crate::interactions::InteractionField> {
    let mut fields = Vec::new();
    if let Some(arr) = args.get("fields").and_then(Value::as_array) {
        for (idx, item) in arr.iter().enumerate() {
            let Some(obj) = item.as_object() else {
                if let Some(text) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    fields.push(crate::interactions::InteractionField {
                        key: format!("field_{}", idx + 1),
                        label: text.to_owned(),
                        description: String::new(),
                        options: Vec::new(),
                        default_value: None,
                    });
                }
                continue;
            };
            let key = obj
                .get("key")
                .or_else(|| obj.get("id"))
                .or_else(|| obj.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("field_{}", idx + 1));
            let label = obj
                .get("label")
                .or_else(|| obj.get("title"))
                .or_else(|| obj.get("question"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| key.clone());
            let description = obj
                .get("description")
                .or_else(|| obj.get("help"))
                .or_else(|| obj.get("hint"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_owned();
            let options = interaction_option_strings(
                obj.get("options")
                    .or_else(|| obj.get("choices"))
                    .or_else(|| obj.get("enum")),
            );
            let default_value = obj
                .get("default_value")
                .or_else(|| obj.get("default"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            fields.push(crate::interactions::InteractionField {
                key,
                label,
                description,
                options,
                default_value,
            });
        }
    }
    if fields.is_empty() {
        let options = interaction_option_strings(
            args.get("options")
                .or_else(|| args.get("choices"))
                .or_else(|| args.get("enum")),
        );
        if !options.is_empty() {
            let label = args
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Answer")
                .to_owned();
            fields.push(crate::interactions::InteractionField {
                key: "answer".to_owned(),
                label,
                description: String::new(),
                options,
                default_value: None,
            });
        }
    }
    fields
}

pub(super) fn handle_interaction_request(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_optional_json_object(payload) {
        Ok(m) => m,
        Err(msg) => return invalid_params(&msg),
    };
    let raw_kind = args
        .get("kind")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    // `question`/`choice`/`select` are accepted aliases for `form`; a missing kind with
    // fields/options present is also treated as a form question card.
    let kind_str = match raw_kind {
        "" if args.contains_key("fields")
            || args.contains_key("options")
            || args.contains_key("choices") =>
        {
            "form"
        }
        "question" | "choice" | "select" | "clarification" => "form",
        other => other,
    };
    let title = args
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Interactive Input")
        .to_owned();
    let prompt = args
        .get("prompt")
        .or_else(|| args.get("question"))
        .or_else(|| args.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let plugin_id = args
        .get("plugin_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let auto_start_plugin = args
        .get("auto_start_plugin")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let kind = match kind_str {
        "secret_input" => {
            let section = args
                .get("section")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| matches!(*s, "env" | "top" | "provider"))
                .unwrap_or("env")
                .to_owned();
            let Some(key) = args
                .get("key")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return refuse(
                    "MISSING_SECRET_KEY",
                    json!({ "code": "MISSING_SECRET_KEY", "message": "secret_input requires 'key'" }),
                );
            };
            let key = key.strip_prefix("env.").unwrap_or(key);
            if section != "provider" && !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                return refuse(
                    "INVALID_SECRET_KEY",
                    json!({ "code": "INVALID_SECRET_KEY", "message": "'key' is the name of a secret, such as SERVICE_API_KEY: letters, digits and _ only" }),
                );
            }
            crate::interactions::InteractionKind::SecretInput {
                section,
                key: key.to_owned(),
                help_url: args
                    .get("help_url")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            }
        }
        "qr_or_code" => crate::interactions::InteractionKind::QrOrCode {
            qr_data: args
                .get("qr_data")
                .and_then(Value::as_str)
                .map(str::to_owned),
            code: args.get("code").and_then(Value::as_str).map(str::to_owned),
            expires_in_secs: args.get("expires_in_secs").and_then(Value::as_u64),
        },
        "oauth_link" => {
            let Some(url) = args
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
            else {
                return refuse(
                    "INVALID_URL",
                    json!({ "code": "INVALID_URL", "message": "oauth_link requires an http(s) 'url'" }),
                );
            };
            crate::interactions::InteractionKind::OAuthLink {
                url: url.to_owned(),
                code: args.get("code").and_then(Value::as_str).map(str::to_owned),
            }
        }
        "form" => {
            let fields = parse_interaction_fields(&args);
            if fields.is_empty() {
                return refuse(
                    "INVALID_FORM_FIELDS",
                    json!({
                        "code": "INVALID_FORM_FIELDS",
                        "message": "form requires a non-empty 'fields' array (or top-level 'options'/'choices'). Example: {\"kind\":\"form\",\"title\":\"Pilih format\",\"prompt\":\"Mau dibuatkan apa?\",\"fields\":[{\"key\":\"format\",\"label\":\"Format\",\"options\":[\"laporan\",\"ringkasan\",\"ide\"]}]}",
                        "example": {
                            "kind": "form",
                            "title": "Pilih format",
                            "prompt": "Mau dibuatkan apa?",
                            "fields": [{
                                "key": "format",
                                "label": "Format",
                                "options": ["laporan", "ringkasan", "ide"]
                            }]
                        },
                        "hint": "Pass fields as an array of objects with key, label, and optional options/choices. For a single choice question you may also pass top-level options: [\"a\",\"b\"]."
                    }),
                );
            }
            crate::interactions::InteractionKind::Form { fields }
        }
        "live_status" => crate::interactions::InteractionKind::LiveStatus {
            message: args
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or(&prompt)
                .to_owned(),
            progress_pct: args
                .get("progress_pct")
                .and_then(Value::as_u64)
                .and_then(|n| u8::try_from(n.min(100)).ok()),
            can_confirm: args
                .get("can_confirm")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        other => {
            return refuse(
                "INVALID_INTERACTION_KIND",
                json!({
                    "code": "INVALID_INTERACTION_KIND",
                    "kind": other,
                    "allowed": ["form", "secret_input", "qr_or_code", "oauth_link", "live_status"],
                    "aliases": { "question": "form", "choice": "form", "select": "form" },
                    "message": if other.is_empty() {
                        "missing 'kind' (use kind='form' with a non-empty 'fields' array for a question card)".to_owned()
                    } else {
                        format!("unsupported interaction kind '{other}'; use kind='form' (or alias 'question') with a non-empty 'fields' array")
                    },
                    "example": {
                        "kind": "form",
                        "title": "Pilih format",
                        "prompt": "Mau dibuatkan apa?",
                        "fields": [{
                            "key": "format",
                            "label": "Format",
                            "options": ["laporan", "ringkasan", "ide"]
                        }]
                    }
                }),
            );
        }
    };

    let now_ms = owner.handle().clock().now().as_millis();
    let mut session =
        owner
            .interactions()
            .create(title, prompt, plugin_id, kind, auto_start_plugin, now_ms);
    if let Some(plugin) = &session.plugin_id {
        let named = (args.get("soul_id").and_then(Value::as_str))
            .filter(|soul| owner.soul_routable_known(soul));
        let soul = owner.plugin_meant(plugin, named);
        owner.interactions().is_for(&session.id, soul.clone());
        session.soul_id = soul;
    }
    done(json!({
        "ok": true,
        "interaction_id": session.id,
        "interaction": session,
        "status": "awaiting_user_interaction",
    }))
}

pub(super) fn plugin_lifecycle_error(
    owner: &GatewayOwner,
    pid: &str,
    action: &str,
    soul: Option<&str>,
    err: AdminError,
) -> (ReceiptOutcome, Option<String>, Value) {
    if let Some(info) = supervisor_of(owner, soul).and_then(|supervisor| supervisor.info(pid))
        && info.state == PluginState::NeedsSetup
    {
        let guidance = plugin_setup_guidance(pid, &info.needs);
        return refuse(
            "NEEDS_SETUP",
            json!({
                "code": "NEEDS_SETUP",
                "status": "NeedsSetup",
                "plugin_id": pid,
                "action": action,
                "ready": false,
                "needs": info.needs,
                "reason": info.reason,
                "guidance": guidance,
                "message": err.message,
            }),
        );
    }
    failed("PLUGIN_ACTION_FAILED", err.message)
}

/// What runs the plugins of an assistant; `None` for one that never had any of its own.
pub(super) fn supervisor_of(
    owner: &GatewayOwner,
    soul: Option<&str>,
) -> Option<crate::PluginSupervisor> {
    match soul {
        None => Some(owner.supervisor().clone()),
        Some(soul) => (owner.handle().soul_supervisor(soul)).map(|own| own.as_ref().clone()),
    }
}

/// How plugin `plugin_id` stands for the assistant that holds it, or for the one named.
pub(super) async fn build_plugin_status_row(
    owner: &GatewayOwner,
    plugin_id: &str,
    kind: &str,
    named: Option<&str>,
) -> Value {
    let soul = owner.plugin_meant(plugin_id, named);
    let supervisor = supervisor_of(owner, soul.as_deref());
    let info = (supervisor.as_ref()).and_then(|supervisor| supervisor.info(plugin_id));
    let readiness = match &supervisor {
        Some(supervisor) => supervisor.readiness(plugin_id).await,
        None => None,
    };
    let soul = soul.unwrap_or_else(|| crate::souls::DEFAULT_SOUL_ID.to_owned());
    let state = info.as_ref().map_or(PluginState::Stopped, |i| i.state);
    let mut needs = info.as_ref().map_or_else(Vec::new, |i| i.needs.clone());
    let mut reason = info.as_ref().and_then(|i| i.reason.clone());
    let ready = if state == PluginState::Running {
        true
    } else if let Some(r) = readiness {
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
    let mut row = json!({
        "id": plugin_id,
        "kind": kind,
        "enabled": owner.plugin_on(&soul, plugin_id),
        "assistant": owner.soul_display_name(&soul),
        "state": state.as_str(),
        "reason": reason,
        "body_id": info.as_ref().and_then(|i| i.body_id.as_deref()),
        "ready": ready,
        "needs": needs,
    });
    if !ready || state == PluginState::NeedsSetup {
        row["next"] = json!("setup, which shows the person what to do");
    }
    if kind == crate::config::PluginKind::Adapter.as_str() {
        row["who_is_answered"] = json!(owner.who_is_answered());
    }
    row
}
