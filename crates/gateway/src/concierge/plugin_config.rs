//! `system.plugin_config`: generic per-plugin TOML config.
use super::*;

pub(super) async fn handle_plugin_config(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_concierge_args(payload) {
        Ok(m) => m,
        Err(r) => return r,
    };
    let action = extract_action_str(&args).unwrap_or("inspect");
    let Some(pid) = extract_plugin_id_arg(&args) else {
        return refuse(
            "MISSING_PLUGIN_ID",
            json!({ "code": "MISSING_PLUGIN_ID", "message": "plugin_id is required" }),
        );
    };
    if !is_valid_plugin_slug(pid) {
        return refuse(
            "INVALID_PLUGIN_ID",
            json!({ "code": "INVALID_PLUGIN_ID", "plugin_id": pid, "message": "invalid plugin_id" }),
        );
    }

    let env_ctx = owner.plugin_env_context();
    let cfg_dir = env_ctx
        .config_dir
        .clone()
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let cfg_file = cfg_dir.join("plugins").join(format!("{pid}.toml"));

    match action {
        "inspect" => {
            let mut values = serde_json::Map::new();
            let cfg_file_read = cfg_file.clone();
            let (exists, raw_opt) = tokio::task::spawn_blocking(move || {
                let exists = cfg_file_read.exists();
                let raw = if exists {
                    std::fs::read_to_string(&cfg_file_read).ok()
                } else {
                    None
                };
                (exists, raw)
            })
            .await
            .unwrap_or((false, None));
            if let Some(raw) = raw_opt
                && let Ok(doc) = raw.parse::<toml_edit::DocumentMut>()
            {
                for (k, item) in doc.iter() {
                    if is_secret_like_plugin_key(k) {
                        values.insert(k.to_owned(), json!("[REDACTED]"));
                    } else {
                        values.insert(k.to_owned(), toml_item_to_json(item));
                    }
                }
            }
            let config_schema = if let Some(pcfg) = owner
                .config_snapshot()
                .effective_plugins()
                .into_iter()
                .find(|p| p.id == pid)
            {
                crate::readiness::probe_plugin_setup(&pcfg, &env_ctx)
                    .await
                    .config_schema
            } else {
                None
            };
            done(json!({
                "ok": true,
                "action": "inspect",
                "plugin_id": pid,
                "exists": exists,
                "path": cfg_file.display().to_string(),
                "config": Value::Object(values),
                "config_schema": config_schema,
            }))
        }
        "set" => {
            let patch_obj = match args.get("patch").and_then(Value::as_object) {
                Some(m) if !m.is_empty() => m.clone(),
                _ => {
                    let mut m = serde_json::Map::new();
                    if let (Some(k), Some(v)) =
                        (args.get("key").and_then(Value::as_str), args.get("value"))
                    {
                        m.insert(k.to_owned(), v.clone());
                    }
                    m
                }
            };
            if patch_obj.is_empty() {
                return refuse(
                    "EMPTY_PATCH",
                    json!({
                        "code": "EMPTY_PATCH",
                        "plugin_id": pid,
                        "message": "provide non-empty 'patch' object or 'key'/'value'",
                    }),
                );
            }
            for k in patch_obj.keys() {
                if is_secret_like_plugin_key(k) {
                    return refuse(
                        "SECRET_KEY_FORBIDDEN",
                        json!({
                            "code": "SECRET_KEY_FORBIDDEN",
                            "plugin_id": pid,
                            "key": k,
                            "message": format!("refusing to write secret-like key '{k}' to plaintext plugins/{pid}.toml; use system.interaction_request with kind='secret_input' instead"),
                        }),
                    );
                }
            }
            let cfg_file_write = cfg_file.clone();
            let patch_for_write = patch_obj.clone();
            let write_res = tokio::task::spawn_blocking(move || -> Result<Vec<String>, String> {
                if let Some(parent) = cfg_file_write.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("failed to create plugins dir: {e}"))?;
                }
                let existing = std::fs::read_to_string(&cfg_file_write).unwrap_or_default();
                let mut doc = existing
                    .parse::<toml_edit::DocumentMut>()
                    .unwrap_or_else(|_| toml_edit::DocumentMut::new());
                let mut applied_keys = Vec::new();
                for (k, v) in &patch_for_write {
                    match json_to_toml_item(v) {
                        Some(item) => {
                            doc[k.as_str()] = item;
                            applied_keys.push(k.clone());
                        }
                        None => {
                            doc.remove(k.as_str());
                            applied_keys.push(k.clone());
                        }
                    }
                }
                if cfg_file_write.exists() {
                    let bak = cfg_file_write.with_extension("toml.bak");
                    let _ = std::fs::copy(&cfg_file_write, bak);
                }
                std::fs::write(&cfg_file_write, doc.to_string())
                    .map_err(|e| format!("failed to write plugin config: {e}"))?;
                Ok(applied_keys)
            })
            .await
            .map_err(|e| format!("plugin config task failed: {e}"))
            .and_then(|r| r);
            let applied_keys = match write_res {
                Ok(keys) => keys,
                Err(msg) => return failed("IO_ERROR", msg),
            };
            let restarted = if args
                .get("restart")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                owner.plugins_restart(pid).await.is_ok()
            } else {
                false
            };
            done(json!({
                "ok": true,
                "action": "set",
                "plugin_id": pid,
                "applied_keys": applied_keys,
                "restarted": restarted,
            }))
        }
        other => refuse(
            "INVALID_ACTION",
            json!({
                "code": "INVALID_ACTION",
                "action": other,
                "allowed": ["inspect", "set"],
                "message": format!("unknown plugin_config action '{other}'"),
            }),
        ),
    }
}

fn toml_item_to_json(item: &toml_edit::Item) -> Value {
    match item {
        toml_edit::Item::Value(v) => toml_value_to_json(v),
        toml_edit::Item::Table(t) => {
            let mut map = serde_json::Map::new();
            for (k, v) in t.iter() {
                if is_secret_like_plugin_key(k) {
                    map.insert(k.to_owned(), json!("[REDACTED]"));
                } else {
                    map.insert(k.to_owned(), toml_item_to_json(v));
                }
            }
            Value::Object(map)
        }
        toml_edit::Item::ArrayOfTables(arr) => Value::Array(
            arr.iter()
                .map(|t| toml_item_to_json(&toml_edit::Item::Table(t.clone())))
                .collect(),
        ),
        toml_edit::Item::None => Value::Null,
    }
}

fn toml_value_to_json(v: &toml_edit::Value) -> Value {
    match v {
        toml_edit::Value::String(s) => Value::String(s.value().clone()),
        toml_edit::Value::Integer(i) => json!(*i.value()),
        toml_edit::Value::Float(f) => json!(*f.value()),
        toml_edit::Value::Boolean(b) => Value::Bool(*b.value()),
        toml_edit::Value::Datetime(d) => Value::String(d.value().to_string()),
        toml_edit::Value::Array(arr) => Value::Array(arr.iter().map(toml_value_to_json).collect()),
        toml_edit::Value::InlineTable(t) => {
            let mut map = serde_json::Map::new();
            for (k, val) in t.iter() {
                if is_secret_like_plugin_key(k) {
                    map.insert(k.to_owned(), json!("[REDACTED]"));
                } else {
                    map.insert(k.to_owned(), toml_value_to_json(val));
                }
            }
            Value::Object(map)
        }
    }
}

fn json_to_toml_item(v: &Value) -> Option<toml_edit::Item> {
    match v {
        Value::Null => None,
        Value::Bool(b) => Some(toml_edit::value(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(toml_edit::value(i))
            } else {
                n.as_f64().map(toml_edit::value)
            }
        }
        Value::String(s) => Some(toml_edit::value(s.as_str())),
        Value::Array(arr) => {
            let mut out = toml_edit::Array::new();
            for elem in arr {
                match elem {
                    Value::Bool(b) => out.push(*b),
                    Value::Number(n) => {
                        if let Some(i) = n.as_i64() {
                            out.push(i);
                        } else if let Some(f) = n.as_f64() {
                            out.push(f);
                        }
                    }
                    Value::String(s) => out.push(s.as_str()),
                    _ => {}
                }
            }
            Some(toml_edit::value(out))
        }
        Value::Object(map) => {
            let mut tbl = toml_edit::Table::new();
            for (k, val) in map {
                if let Some(item) = json_to_toml_item(val) {
                    tbl.insert(k, item);
                }
            }
            Some(toml_edit::Item::Table(tbl))
        }
    }
}
