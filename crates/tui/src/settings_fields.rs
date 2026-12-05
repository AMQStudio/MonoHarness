//! Schema-driven typed field editors for `/settings`: enum options, numeric ranges, path rules,
//! optionality, and `config.apply` / `tui.toml` patch generation backed directly by
//! [`monoagens_gateway::ConfigSchema`] and [`crate::config::tui_settings_schema`].

use std::path::Path;

use monoagens_gateway::{
    ConfigSchema, ExcludedSetting, GatewayConfig, SettingDescriptor, SettingKind, config_schema,
};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::config::{TuiPreferences, tui_settings_schema};
use crate::list_editor::NumberSpec;
use crate::selector::SelectOption;

/// Everything select options may depend on.
pub struct SelectCtx<'a> {
    pub prefs: &'a TuiPreferences,
    pub cfg: &'a GatewayConfig,
    /// `(id, label)` of the catalog providers.
    pub providers: &'a [(String, String)],
    /// Optional raw TOML snapshot for dynamically registered schema keys.
    pub config_raw: Option<&'a toml::Value>,
}

/// The result of one field edit.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    Toggle(bool),
    Select(String),
    Text(String),
    Number(String),
    Path(String),
    List(Vec<String>),
    /// `old` is needed to null out removed keys (a merge patch cannot replace a table).
    Map {
        old: Vec<(String, String)>,
        new: Vec<(String, String)>,
    },
}

fn matches_key_template(template: &str, key: &str) -> bool {
    let mut t_parts = template.split('.');
    let mut k_parts = key.split('.');
    loop {
        match (t_parts.next(), k_parts.next()) {
            (Some(t), Some(k)) => {
                if t.starts_with('<') && t.ends_with('>') {
                    if k.is_empty() {
                        return false;
                    }
                } else if t != k {
                    return false;
                }
            }
            (None, None) => return true,
            _ => return false,
        }
    }
}

/// Finds a [`SettingDescriptor`] by key across `schema` (Gateway) and `tui_settings_schema()` (TUI).
#[must_use]
pub fn find_descriptor(schema: &ConfigSchema, key: &str) -> Option<SettingDescriptor> {
    if let Some(exact) = schema.settings.iter().find(|d| d.key == key) {
        return Some(exact.clone());
    }
    let tui_schema = tui_settings_schema();
    if let Some(exact) = tui_schema.into_iter().find(|d| d.key == key) {
        return Some(exact);
    }
    schema
        .settings
        .iter()
        .find(|d| d.key.contains('<') && matches_key_template(&d.key, key))
        .cloned()
}

/// Description of a valve toggle sourced directly from `config.schema`.
#[must_use]
pub fn valve_toggle_description(key: &str) -> String {
    let canonical = if key.starts_with("valve.") {
        key.to_owned()
    } else {
        format!("valve.{key}")
    };
    monoagens_gateway::find_setting(&canonical)
        .map(|d| d.description)
        .unwrap_or_default()
}

/// Human-friendly `Friendly Label (tech.id)` for a valve toggle key.
#[must_use]
pub fn valve_toggle_label(key: &str) -> crate::core::labels::FriendlyLabel {
    crate::core::labels::friendly_valve_toggle(key)
}

fn serde_str<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Reads a dotted key from a [`toml::Value`] tree (`a.b.c`).
#[must_use]
pub fn toml_value_at_key<'a>(root: &'a toml::Value, key: &str) -> Option<&'a toml::Value> {
    let mut cur = root;
    for seg in key.split('.') {
        cur = cur.get(seg)?;
    }
    Some(cur)
}

fn current_enum_value(id: &str, desc: &SettingDescriptor, ctx: &SelectCtx<'_>) -> String {
    let p = ctx.prefs;
    match id {
        "tui.theme" => serde_str(&p.theme),
        "tui.message_layout" => serde_str(&p.message_layout),
        "tui.sidebar" => serde_str(&p.sidebar),
        "tui.motion" => serde_str(&p.motion),
        "tui.shimmer" => serde_str(&p.shimmer),
        "tui.icons" => serde_str(&p.icons),
        "tui.conv.notifications" => serde_str(&p.conv.notifications),
        "embed.backend" => ctx.cfg.embed.backend.as_str().to_owned(),
        "soul.language" => ctx.cfg.soul.language.clone(),
        "valve.mode" => ctx.cfg.valve.mode.clone(),
        "model.output_limit_param" => ctx.cfg.model.output_limit_param.clone(),
        _ => ctx
            .config_raw
            .and_then(|root| toml_value_at_key(root, id))
            .and_then(toml::Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                desc.default_value
                    .as_ref()
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_default(),
    }
}

/// Options and current value of an enum row driven by `schema`, or `None` when `id` is not an enum.
#[must_use]
pub fn select_spec_from_schema(
    schema: &ConfigSchema,
    id: &str,
    ctx: &SelectCtx<'_>,
) -> Option<(Vec<SelectOption>, String)> {
    if let Some(purpose) = id
        .strip_prefix("model.purposes.")
        .and_then(|r| r.strip_suffix(".provider"))
    {
        let mut opts = vec![SelectOption::plain("", "Use the main provider")];
        opts.extend(ctx.providers.iter().map(|(pid, label)| SelectOption {
            value: pid.clone(),
            label: label.clone(),
            description: pid.clone(),
        }));
        let cur = ctx
            .cfg
            .model
            .purposes
            .get(purpose)
            .and_then(|pm| pm.catalog_provider.clone())
            .unwrap_or_default();
        return Some((opts, cur));
    }

    let desc = find_descriptor(schema, id)?;
    let SettingKind::Enum { options } = &desc.kind else {
        return None;
    };
    let opts = options
        .iter()
        .map(|o| SelectOption {
            value: o.value.clone(),
            label: o.label.clone(),
            description: o.description.clone(),
        })
        .collect();
    let cur = current_enum_value(id, &desc, ctx);
    Some((opts, cur))
}

/// Compatibility wrapper using the compiled-in [`config_schema`].
#[must_use]
pub fn select_spec(id: &str, ctx: &SelectCtx<'_>) -> Option<(Vec<SelectOption>, String)> {
    select_spec_from_schema(&config_schema(), id, ctx)
}

/// Allowed numeric range of `id` driven directly by `schema`.
#[must_use]
pub fn number_spec_from_schema(schema: &ConfigSchema, id: &str) -> Option<NumberSpec> {
    let desc = find_descriptor(schema, id)?;
    match desc.kind {
        SettingKind::Number { min, max, is_float } => {
            if is_float {
                Some(NumberSpec::float(min, max))
            } else {
                let lo = min.clamp(i64::MIN as f64, i64::MAX as f64) as i64;
                let hi = if max >= i64::MAX as f64 {
                    i64::MAX
                } else {
                    max.clamp(i64::MIN as f64, i64::MAX as f64) as i64
                };
                Some(NumberSpec::int(lo, hi))
            }
        }
        _ => None,
    }
}

/// Compatibility wrapper using the compiled-in [`config_schema`].
#[must_use]
pub fn number_spec(id: &str) -> Option<NumberSpec> {
    number_spec_from_schema(&config_schema(), id)
}

/// Path validation rule driven directly by `schema`: `Some(true)` when the path must exist,
/// `Some(false)` when only its parent directory must exist.
#[must_use]
pub fn path_rule_from_schema(schema: &ConfigSchema, id: &str) -> Option<bool> {
    let desc = find_descriptor(schema, id)?;
    match desc.kind {
        SettingKind::Path { must_exist } => Some(must_exist),
        _ => None,
    }
}

/// Compatibility wrapper using the compiled-in [`config_schema`].
#[must_use]
pub fn path_rule(id: &str) -> Option<bool> {
    path_rule_from_schema(&config_schema(), id)
}

/// Whether clearing `id` to an empty string removes the key (`Value::Null`), driven by `schema`.
#[must_use]
pub fn is_optional_from_schema(schema: &ConfigSchema, id: &str) -> bool {
    find_descriptor(schema, id).is_some_and(|d| d.optional)
}

/// Compatibility wrapper using the compiled-in [`config_schema`].
#[must_use]
pub fn is_optional(id: &str) -> bool {
    is_optional_from_schema(&config_schema(), id)
}

/// Builds `{"a":{"b":value}}` from `["a","b"]`.
#[must_use]
pub fn nested(path: &[&str], value: Value) -> Value {
    path.iter().rev().fold(value, |acc, seg| {
        let mut m = Map::new();
        m.insert((*seg).to_owned(), acc);
        Value::Object(m)
    })
}

/// Checks a path against `must_exist`.
pub fn check_path(raw: &str, must_exist: bool) -> Result<(), String> {
    let p = Path::new(raw);
    if must_exist {
        if !p.exists() {
            return Err(format!("path does not exist: {raw}"));
        }
    } else if let Some(parent) = p.parent().filter(|d| !d.as_os_str().is_empty())
        && !parent.exists()
    {
        return Err(format!(
            "parent directory does not exist: {}",
            parent.display()
        ));
    }
    Ok(())
}

fn num_json(spec: NumberSpec, v: f64) -> Value {
    if spec.integer {
        json!(v as i64)
    } else {
        // Two decimals are plenty for sampling parameters and avoid f32 noise.
        json!((v * 100.0).round() / 100.0)
    }
}

/// Builds a `config.apply` merge patch for `id` validated against `schema`.
pub fn config_patch_with_schema(
    schema: &ConfigSchema,
    id: &str,
    edit: &Edit,
) -> Result<Value, String> {
    let path: Vec<&str> = id.split('.').collect();
    let optional = is_optional_from_schema(schema, id);
    let value = match edit {
        Edit::Toggle(b) => json!(b),
        Edit::Select(v) => {
            if v.is_empty() && optional {
                Value::Null
            } else {
                json!(v)
            }
        }
        Edit::Text(t) | Edit::Path(t) => {
            let t = t.trim();
            if let Edit::Path(_) = edit
                && !t.is_empty()
                && let Some(must) = path_rule_from_schema(schema, id)
            {
                check_path(t, must)?;
            }
            if t.is_empty() {
                if optional {
                    Value::Null
                } else {
                    return Err("value must not be empty".to_owned());
                }
            } else {
                json!(t)
            }
        }
        Edit::Number(raw) => {
            if raw.trim().is_empty() && optional {
                Value::Null
            } else {
                let spec = number_spec_from_schema(schema, id)
                    .ok_or_else(|| format!("'{id}' is not a number field"))?;
                num_json(spec, spec.validate(raw)?)
            }
        }
        Edit::List(items) => json!(items),
        Edit::Map { old, new } => return map_patch(id, old, new),
    };
    Ok(nested(&path, value))
}

/// The `config.apply` patch for editing config row `id` using the compiled-in [`config_schema`].
pub fn config_patch(id: &str, edit: &Edit) -> Result<Value, String> {
    config_patch_with_schema(&config_schema(), id, edit)
}

fn map_patch(
    id: &str,
    old: &[(String, String)],
    new: &[(String, String)],
) -> Result<Value, String> {
    let mut table = Map::new();
    for (k, _) in old {
        if !new.iter().any(|(nk, _)| nk == k) {
            table.insert(k.clone(), Value::Null);
        }
    }
    for (k, v) in new {
        let val = match id {
            "model.prices" => {
                let (i, o) = v.split_once(',').ok_or_else(|| {
                    format!("price for '{k}' must be 'input,output' (USD per million tokens)")
                })?;
                let parse = |s: &str| {
                    s.trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|n| n.is_finite() && *n >= 0.0)
                        .ok_or_else(|| {
                            format!("price '{}' for '{k}' must be a number >= 0", s.trim())
                        })
                };
                json!({ "input_per_mtok": parse(i)?, "output_per_mtok": parse(o)? })
            }
            _ => json!(v),
        };
        table.insert(k.clone(), val);
    }
    let path: Vec<&str> = id.split('.').collect();
    Ok(nested(&path, Value::Object(table)))
}

/// Applies a `tui.*` edit to a copy of `prefs` through its serde form (so the editor can never
/// write a value `tui.toml` would refuse to read).
pub fn apply_pref(prefs: &TuiPreferences, id: &str, edit: &Edit) -> Result<TuiPreferences, String> {
    let key = id
        .strip_prefix("tui.")
        .ok_or_else(|| format!("'{id}' is not a tui.toml key"))?;
    let mut table = toml::Table::try_from(prefs).map_err(|e| e.to_string())?;
    let new = match edit {
        Edit::Toggle(b) => toml::Value::Boolean(*b),
        Edit::Select(s) | Edit::Text(s) => toml::Value::String(s.clone()),
        Edit::Number(raw) => {
            let spec = number_spec(id).ok_or_else(|| format!("'{id}' is not a number field"))?;
            toml::Value::Integer(spec.validate(raw)? as i64)
        }
        _ => return Err(format!("'{id}' cannot take this kind of edit")),
    };
    // `tui.conv.<key>` lives in the `[conv]` table of tui.toml.
    match key.split_once('.') {
        Some((section, leaf)) => {
            let sub = table
                .entry(section.to_owned())
                .or_insert_with(|| toml::Value::Table(toml::Table::new()))
                .as_table_mut()
                .ok_or_else(|| format!("'{id}' is not a tui.toml key"))?;
            sub.insert(leaf.to_owned(), new);
        }
        None => {
            table.insert(key.to_owned(), new);
        }
    }
    toml::Value::Table(table)
        .try_into::<TuiPreferences>()
        .map_err(|e| format!("invalid value for {id}: {e}"))
}

/// Keys of `tui.toml`, from the serialised defaults (the `[conv]` table is flattened to
/// `tui.conv.<key>`).
#[must_use]
pub fn tui_keys() -> Vec<String> {
    let Ok(table) = toml::Table::try_from(TuiPreferences::default()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (k, v) in &table {
        match v.as_table() {
            Some(sub) => out.extend(sub.keys().map(|sk| format!("tui.{k}.{sk}"))),
            None => out.push(format!("tui.{k}")),
        }
    }
    out
}

/// Documented configuration exclusions sourced directly from `schema`.
#[must_use]
pub fn schema_exclusions(schema: &ConfigSchema) -> &[ExcludedSetting] {
    &schema.exclusions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemePreset;
    use monoagens_gateway::{ApplyMode, EnumOption, SettingTier};

    #[test]
    fn config_patch_shapes() {
        assert_eq!(
            config_patch("valve.cedar_abac", &Edit::Toggle(false)).unwrap(),
            json!({"valve": {"cedar_abac": false}})
        );
        assert_eq!(
            config_patch(
                "model.output_limit_param",
                &Edit::Select("max_completion_tokens".into())
            )
            .unwrap(),
            json!({"model": {"output_limit_param": "max_completion_tokens"}})
        );
        assert_eq!(
            config_patch("model.temperature", &Edit::Number("0.755".into())).unwrap(),
            json!({"model": {"temperature": 0.76}})
        );
        assert!(
            config_patch("runtime.hook_timeout_ms", &Edit::Number("70000".into()))
                .unwrap_err()
                .contains("1..=60000")
        );
        assert_eq!(
            config_patch("embed.args", &Edit::List(vec!["--a".into(), "--b".into()])).unwrap(),
            json!({"embed": {"args": ["--a", "--b"]}})
        );
        assert_eq!(
            config_patch("embed.endpoint_url", &Edit::Text(String::new())).unwrap(),
            json!({"embed": {"endpoint_url": null}})
        );
        assert!(config_patch("soul.name", &Edit::Text(String::new())).is_err());
    }

    #[test]
    fn map_patch_nulls_removed_keys() {
        let old = vec![
            ("A".to_owned(), "1".to_owned()),
            ("B".to_owned(), "2".to_owned()),
        ];
        let new = vec![("B".to_owned(), "3".to_owned())];
        assert_eq!(
            config_patch("model.extra_headers", &Edit::Map { old, new }).unwrap(),
            json!({"model": {"extra_headers": {"A": null, "B": "3"}}})
        );
        let price = config_patch(
            "model.prices",
            &Edit::Map {
                old: vec![],
                new: vec![("groq/x".into(), "0.5, 1.5".into())],
            },
        )
        .unwrap();
        assert_eq!(
            price["model"]["prices"]["groq/x"]["output_per_mtok"],
            json!(1.5)
        );
        assert!(
            config_patch(
                "model.prices",
                &Edit::Map {
                    old: vec![],
                    new: vec![("k".into(), "1".into())]
                }
            )
            .is_err()
        );
    }

    #[test]
    fn path_rule_checks_existence() {
        assert!(
            config_patch(
                "soul.model_path",
                &Edit::Path("/definitely/not/here.safetensors".into())
            )
            .is_err()
        );
        assert!(config_patch("soul.model_path", &Edit::Path(String::new())).is_ok());
    }

    #[test]
    fn prefs_roundtrip_through_serde() {
        let p = TuiPreferences::default();
        let q = apply_pref(&p, "tui.theme", &Edit::Select("slate".into())).unwrap();
        assert_eq!(q.theme, ThemePreset::Slate);
        assert!(apply_pref(&p, "tui.theme", &Edit::Select("nope".into())).is_err());
        let q = apply_pref(&p, "tui.autocomplete_limit", &Edit::Number("4".into())).unwrap();
        assert_eq!(q.autocomplete_limit, 4);
        assert!(apply_pref(&p, "tui.autocomplete_limit", &Edit::Number("40".into())).is_err());
    }

    #[test]
    fn custom_schema_descriptor_drives_editors_without_tui_boilerplate() {
        let mut schema = config_schema();
        schema.settings.push(SettingDescriptor {
            key: "soul.custom_ratio".to_owned(),
            label: "Custom Ratio".to_owned(),
            description: "Dynamically registered numeric knob.".to_owned(),
            section: "soul".to_owned(),
            subsection: "Soul Identity".to_owned(),
            kind: SettingKind::Number {
                min: 0.0,
                max: 1.0,
                is_float: true,
            },
            tier: SettingTier::Primary,
            apply_mode: ApplyMode::Live,
            default_value: Some(json!(0.5)),
            optional: false,
            managed_by_view: None,
            security_sensitive: false,
        });
        schema.settings.push(SettingDescriptor {
            key: "soul.custom_mode".to_owned(),
            label: "Custom Mode".to_owned(),
            description: "Dynamically registered enum knob.".to_owned(),
            section: "soul".to_owned(),
            subsection: "Soul Identity".to_owned(),
            kind: SettingKind::Enum {
                options: vec![
                    EnumOption {
                        value: "fast".to_owned(),
                        label: "Fast".to_owned(),
                        description: "Fast mode".to_owned(),
                    },
                    EnumOption {
                        value: "careful".to_owned(),
                        label: "Careful".to_owned(),
                        description: "Careful mode".to_owned(),
                    },
                ],
            },
            tier: SettingTier::Primary,
            apply_mode: ApplyMode::RestartRequired,
            default_value: Some(json!("fast")),
            optional: false,
            managed_by_view: None,
            security_sensitive: false,
        });

        let patch =
            config_patch_with_schema(&schema, "soul.custom_ratio", &Edit::Number("0.42".into()))
                .expect("valid custom float");
        assert_eq!(patch, json!({"soul": {"custom_ratio": 0.42}}));
        assert!(
            config_patch_with_schema(&schema, "soul.custom_ratio", &Edit::Number("2.5".into()))
                .is_err()
        );

        let prefs = TuiPreferences::default();
        let cfg = GatewayConfig::default();
        let ctx = SelectCtx {
            prefs: &prefs,
            cfg: &cfg,
            providers: &[],
            config_raw: None,
        };
        let (opts, cur) = select_spec_from_schema(&schema, "soul.custom_mode", &ctx)
            .expect("custom enum options");
        assert_eq!(opts.len(), 2);
        assert_eq!(cur, "fast");
    }
}
