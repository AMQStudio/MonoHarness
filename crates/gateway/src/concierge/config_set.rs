//! `system.config_set`: owner-approved config patches through the shared config schema.
use super::*;

fn is_secret_key_for_concierge(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    lower.starts_with("secrets.")
        || lower.starts_with("env.")
        || matches!(
            lower.as_str(),
            "embed_api_key"
                | "attachment_master_key"
                | "attestation_key"
                | "model_api_key"
                | "approval_attestation_key"
        )
        || lower.ends_with(".api_key")
        || lower.ends_with(".secret")
        || lower.ends_with(".token")
        || lower.ends_with(".password")
        || crate::secrets::is_forbidden_secret_key(&lower)
}

fn secret_write_refusal(key: &str) -> (ReceiptOutcome, Option<String>, Value) {
    // STRICT SECRET SAFETY: never echo the supplied secret value anywhere!
    refuse(
        "SECRET_WRITE_FORBIDDEN",
        json!({
            "code": "SECRET_WRITE_FORBIDDEN",
            "key": key,
            "message": format!(
                "Refused to write secret key '{key}' through system.config_set. Secrets are strictly isolated from the agent."
            ),
            "remediation": {
                "tui": ["Run `/login` for provider API keys", "Open `/settings` -> Providers & Secrets"],
                "cli": ["Run `monoharness secret set --provider <id>` or `monoharness secret set --env <NAME>`"],
            },
        }),
    )
}

/// The settings a call names, each by its full name.
fn wanted_settings(
    payload: &[u8],
) -> Result<std::collections::BTreeMap<String, Value>, &'static str> {
    let mut flattened = flatten_config_patch_keys(payload)?;
    // Agents often send the hours of rest without their section.
    for (bare, canonical) in [
        ("quiet_hours", "valve.quiet_hours"),
        ("quiet_hours_start", "valve.quiet_hours_start"),
        ("quiet_hours_end", "valve.quiet_hours_end"),
        ("owner_takeover_minutes", "valve.owner_takeover_minutes"),
    ] {
        if let Some(v) = flattened.remove(bare) {
            flattened.entry(canonical.to_owned()).or_insert(v);
        }
    }
    for (key, value) in &mut flattened {
        if let Some(setting) = find_setting(key).filter(|_| !value.is_null()) {
            // What does not fit is refused below, with the values that the setting takes.
            let _ = crate::arguments::fit_value(&setting.kind.schema(), value, key);
        }
    }
    Ok(flattened)
}

fn is_person_config_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    lower == "person" || lower.starts_with("person.")
}

/// Why this call cannot work, known before the owner is asked: a setting that does not exist,
/// or a `person` key that must go through `system.people_manage`.
pub(crate) fn unknown_setting(action: &monoharness_protocol::Action) -> Option<String> {
    if action.capability_id.as_str() != CAP_CONFIG_SET {
        return None;
    }
    let wanted = wanted_settings(action.payload.as_bytes()).ok()?;
    if let Some(key) = wanted.keys().find(|k| is_person_config_key(k)) {
        return Some(format!(
            "cannot edit '{key}' via system.config_set; use system.people_manage instead"
        ));
    }
    let unknown = (wanted.keys())
        .find(|key| find_setting(key).is_none() && !is_secret_key_for_concierge(key))?;
    Some(format!("unknown configuration key '{unknown}'"))
}

pub(super) async fn handle_config_set(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let flattened = match wanted_settings(payload) {
        Ok(map) => map,
        Err(reason) => {
            return refuse(
                "INVALID_PATCH",
                json!({
                    "code": "INVALID_PATCH",
                    "message": format!("failed to parse config patch: {reason}"),
                }),
            );
        }
    };

    if flattened.is_empty() {
        return refuse(
            "EMPTY_PATCH",
            json!({
                "code": "EMPTY_PATCH",
                "message": "configuration patch must specify at least one key",
            }),
        );
    }

    // Fail-closed validation pass BEFORE touching disk.
    for (key, val) in &flattened {
        if is_secret_key_for_concierge(key) {
            return secret_write_refusal(key);
        }
        if is_person_config_key(key) {
            return refuse(
                "PERSON_CONFIG_FORBIDDEN",
                json!({
                    "code": "PERSON_CONFIG_FORBIDDEN",
                    "key": key,
                    "message": format!(
                        "cannot edit '{key}' via system.config_set; use system.people_manage instead"
                    ),
                }),
            );
        }

        let Some(desc) = find_setting(key) else {
            return refuse(
                "UNKNOWN_CONFIG_KEY",
                json!({
                    "code": "UNKNOWN_CONFIG_KEY",
                    "key": key,
                    "message": format!("unknown configuration key '{key}'"),
                }),
            );
        };

        if matches!(desc.kind, SettingKind::Secret { .. }) {
            return secret_write_refusal(key);
        }

        if let Err(err_val) = validate_setting_value(&desc, key, val) {
            return refuse("INVALID_CONFIG_VALUE", err_val);
        }
    }

    let nested_patch = unflatten_dotted_patch(&flattened);
    let applied_keys: Vec<String> = flattened.keys().cloned().collect();

    match owner.config_apply(&nested_patch).await {
        Ok(report) => {
            let mut answer = json!({
                "ok": true,
                "applied_keys": applied_keys,
                "reloaded": {
                    "valve": report.valve,
                    "provider": report.provider,
                    "plugins": report.plugins,
                },
                "restart_required": report.restart_required,
            });
            let is_about_answers =
                |key: &String| key.starts_with("valve.") && key.contains("answer");
            if applied_keys.iter().any(is_about_answers) {
                answer["who_is_answered"] = json!(owner.who_is_answered());
            }
            if applied_keys.iter().any(|k| k == "model.daily_token_budget") {
                let now = owner.handle().clock().now();
                let (used, limit) = owner.handle().budget().snapshot(now);
                answer["daily_token_budget"] = json!({ "used": used, "limit": limit });
                if let Some(limit) = limit
                    && used >= limit
                {
                    let tz = owner.config_snapshot().soul.timezone;
                    let (reset_at, reset_local) =
                        crate::notices::format_budget_reset(now.as_millis(), &tz);
                    answer["warning"] = json!(format!(
                        "Daily usage ({used}) already meets or exceeds the new limit ({limit}); replies pause until {reset_local} (reset_at {reset_at}) unless you raise model.daily_token_budget."
                    ));
                }
            }
            done(answer)
        }
        Err(err) => refuse(
            "CONFIG_APPLY_FAILED",
            json!({
                "code": "CONFIG_APPLY_FAILED",
                "applied_keys": [],
                "message": err.message,
            }),
        ),
    }
}

/// Why the setting `key` cannot have `value`; `None` when it can, or is not set in this way.
pub(super) fn not_valid(key: &str, value: &Value) -> Option<String> {
    if is_person_config_key(key) {
        return Some(format!(
            "cannot edit '{key}' via config; use system.people_manage instead"
        ));
    }
    let setting = find_setting(key).filter(|s| !matches!(s.kind, SettingKind::Secret { .. }))?;
    let fault = validate_setting_value(&setting, key, value).err()?;
    Some(
        fault["message"]
            .as_str()
            .map_or_else(|| fault.to_string(), ToOwned::to_owned),
    )
}

fn validate_setting_value(desc: &SettingDescriptor, key: &str, val: &Value) -> Result<(), Value> {
    // Invariant-locked settings
    if key == "version" {
        return Err(json!({
            "code": "INVARIANT_LOCKED",
            "key": key,
            "message": "config schema version cannot be changed",
        }));
    }
    if key == "identity.heuristic_merge_enabled" && val == &Value::Bool(true) {
        return Err(json!({
            "code": "INVARIANT_LOCKED",
            "key": key,
            "message": "identity.heuristic_merge_enabled is invariant-locked to false",
        }));
    }
    if key == "identity.owner_escalation_guard" && val == &Value::Bool(false) {
        return Err(json!({
            "code": "INVARIANT_LOCKED",
            "key": key,
            "message": "identity.owner_escalation_guard is invariant-locked to true",
        }));
    }

    if val.is_null() {
        if desc.optional || desc.key.contains('<') {
            return Ok(());
        }
        return Err(json!({
            "code": "INVALID_CONFIG_VALUE",
            "key": key,
            "message": format!("key '{key}' is required and cannot be set to null"),
        }));
    }

    match &desc.kind {
        SettingKind::Bool => {
            if !val.is_boolean() {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "expected": "boolean",
                    "message": format!("key '{key}' expects a boolean"),
                }));
            }
        }
        SettingKind::Enum { options } => {
            let Some(s) = val.as_str() else {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "expected": options.iter().map(|o| o.value.as_str()).collect::<Vec<_>>(),
                    "message": format!("key '{key}' expects a string enum value"),
                }));
            };
            if !options.iter().any(|o| o.value == s) {
                let allowed: Vec<&str> = options.iter().map(|o| o.value.as_str()).collect();
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "allowed": allowed,
                    "message": format!(
                        "invalid value '{s}' for '{key}'; allowed values: [{}]",
                        allowed.join(", ")
                    ),
                }));
            }
        }
        SettingKind::Number { min, max, is_float } => {
            let Some(num) = val.as_f64() else {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "min": min,
                    "max": max,
                    "message": format!("key '{key}' expects a number in [{min}, {max}]"),
                }));
            };
            if !num.is_finite() {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "message": format!("key '{key}' must be a finite number"),
                }));
            }
            if !is_float && !(val.is_i64() || val.is_u64()) {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "min": min,
                    "max": max,
                    "message": format!("key '{key}' expects an integer in [{min}, {max}]"),
                }));
            }
            if num < *min || num > *max {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "min": min,
                    "max": max,
                    "message": format!("value {num} for '{key}' is out of bounds [{min}, {max}]"),
                }));
            }
        }
        SettingKind::Text => {
            let Some(s) = val.as_str() else {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "expected": "string",
                    "message": format!("key '{key}' expects a string"),
                }));
            };
            if !desc.optional && s.trim().is_empty() {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "message": format!("key '{key}' must not be empty"),
                }));
            }
            if matches!(key, "valve.quiet_hours_start" | "valve.quiet_hours_end")
                && !s.trim().is_empty()
                && let Err(reason) = crate::config::parse_quiet_time(s)
            {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "message": reason,
                }));
            }
        }
        SettingKind::Path { must_exist } => {
            let Some(s) = val.as_str() else {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "expected": "path string",
                    "message": format!("key '{key}' expects a filesystem path string"),
                }));
            };
            if !desc.optional && s.trim().is_empty() {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "message": format!("key '{key}' path must not be empty"),
                }));
            }
            if *must_exist && !s.trim().is_empty() && !Path::new(s).exists() {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "message": format!("path '{s}' for '{key}' does not exist"),
                }));
            }
        }
        SettingKind::List => {
            let Some(arr) = val.as_array() else {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "expected": "array",
                    "message": format!("key '{key}' expects a JSON array"),
                }));
            };
            if !arr.iter().all(Value::is_string) {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "expected": "array of strings",
                    "message": format!("key '{key}' expects an array of strings"),
                }));
            }
        }
        SettingKind::Map => {
            if !desc.key.contains('<') && !val.is_object() {
                return Err(json!({
                    "code": "INVALID_CONFIG_VALUE",
                    "key": key,
                    "expected": "object",
                    "message": format!("key '{key}' expects a JSON object"),
                }));
            }
        }
        SettingKind::Secret { .. } => {
            return Err(json!({
                "code": "SECRET_WRITE_FORBIDDEN",
                "key": key,
                "message": "secret keys cannot be written via system.config_set",
            }));
        }
    }

    Ok(())
}

fn unflatten_dotted_patch(flat: &BTreeMap<String, Value>) -> Value {
    let mut root = Map::new();
    for (key, val) in flat {
        let segments = split_config_key_segments(key);
        insert_nested(&mut root, &segments, val.clone());
    }
    Value::Object(root)
}

/// Splits a canonical dotted config key into TOML table path segments while preserving dots
/// inside keys whose table names legitimately contain dots (e.g. `permission_bases.chat.speak`,
/// `places.tg:123.allow`, `model.prices.openai/gpt-4o.input_per_mtok`).
fn split_config_key_segments(key: &str) -> Vec<String> {
    if let Some(cap) = key.strip_prefix("permission_bases.")
        && !cap.is_empty()
    {
        return vec!["permission_bases".to_owned(), cap.to_owned()];
    }
    if let Some(rest) = key.strip_prefix("places.")
        && let Some((place, field)) = rest.rsplit_once('.')
        && matches!(field, "allow" | "deny")
        && !place.is_empty()
    {
        return vec!["places".to_owned(), place.to_owned(), field.to_owned()];
    }
    if let Some(rest) = key.strip_prefix("model.prices.")
        && let Some((id, field)) = rest.rsplit_once('.')
        && matches!(field, "input_per_mtok" | "output_per_mtok")
        && !id.is_empty()
    {
        return vec![
            "model".to_owned(),
            "prices".to_owned(),
            id.to_owned(),
            field.to_owned(),
        ];
    }
    key.split('.').map(str::to_owned).collect()
}

fn insert_nested(map: &mut Map<String, Value>, segments: &[String], val: Value) {
    let Some((first, rest)) = segments.split_first() else {
        return;
    };
    if rest.is_empty() {
        map.insert(first.clone(), val);
        return;
    }
    let child = map
        .entry(first.clone())
        .or_insert_with(|| Value::Object(Map::new()));
    if !child.is_object() {
        *child = Value::Object(Map::new());
    }
    if let Some(child_map) = child.as_object_mut() {
        insert_nested(child_map, rest, val);
    }
}
