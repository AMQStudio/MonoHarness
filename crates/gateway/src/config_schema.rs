//! Compile-time `schemars` auto-discovered configuration schema registry for `monoharness.toml`
//! and `secrets.toml`, consumed by Gateway (`config.schema` RPC + `ReloadReport::restart_required`),
//! Concierge (`system.config_inspect` / `system.config_set`), and TUI (`/settings`).

use std::collections::BTreeMap;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::config::{
    EmbedConfig, GatewayConfig, IdentityConfig, RuntimeConfig, SoulConfig, ValveSectionConfig,
    WebConfig,
};
use crate::plugin_presets::{PluginPreset, all_plugin_presets};

/// Wire schema version returned by `config.schema`.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// Complete versioned configuration schema payload exposed by `config.schema`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigSchema {
    pub version: u32,
    pub sections: Vec<SectionDescriptor>,
    pub settings: Vec<SettingDescriptor>,
    pub exclusions: Vec<ExcludedSetting>,
    pub plugin_presets: Vec<PluginPreset>,
}

/// Top-level logical section metadata and canonical ordering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SectionDescriptor {
    pub id: String,
    pub label: String,
    pub description: String,
}

/// Single enum option for [`SettingKind::Enum`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnumOption {
    pub value: String,
    pub label: String,
    pub description: String,
}

/// Value type and validation metadata for a configuration key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SettingKind {
    Bool,
    Enum {
        options: Vec<EnumOption>,
    },
    Number {
        min: f64,
        max: f64,
        is_float: bool,
    },
    Text,
    Path {
        #[serde(default)]
        must_exist: bool,
    },
    List,
    Map,
    Secret {
        section: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env_hint: Option<String>,
    },
}

/// UX visibility tier for `/settings` and configuration explorers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingTier {
    /// Everyday user-facing control visible by default.
    Primary,
    /// Technical/tuning knob hidden behind "Show Advanced" or search.
    Advanced,
}

/// Whether modifying a setting takes effect immediately or requires a gateway restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyMode {
    Live,
    RestartRequired,
}

impl ApplyMode {
    /// Human-readable badge string rendered in UI rows and contextual footers.
    #[must_use]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Live => "[Live]",
            Self::RestartRequired => "[Restart required]",
        }
    }

    /// Returns `true` when changes require restarting the gateway process.
    #[must_use]
    pub const fn is_restart_required(self) -> bool {
        matches!(self, Self::RestartRequired)
    }
}

/// Declarative descriptor for one configuration or secret key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingDescriptor {
    pub key: String,
    pub label: String,
    pub description: String,
    pub section: String,
    pub subsection: String,
    pub kind: SettingKind,
    pub tier: SettingTier,
    pub apply_mode: ApplyMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<Value>,
    #[serde(default)]
    pub optional: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_by_view: Option<String>,
    /// Whether changing this setting via the agent concierge requires mandatory out-of-band
    /// Owner Approval (`PendingApproval`) in Valve.
    #[serde(default)]
    pub security_sensitive: bool,
}

/// Configuration or secret key intentionally excluded from generic settings editing, with rationale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcludedSetting {
    pub key: String,
    pub reason: String,
}

/// Options customizing [`descriptors_from_json_schema`] auto-discovery.
#[derive(Debug, Clone)]
pub struct SchemaWalkOptions {
    /// Optional prefix prepended to every emitted key (e.g. `"tui"` for `TuiPreferences`).
    pub key_prefix: Option<String>,
    /// Default section ID when a field omits `x-section`.
    pub default_section: Option<String>,
    /// Default subsection label when a field omits `x-subsection`.
    pub default_subsection: String,
    /// Default [`SettingTier`] when a field omits `x-tier` (fail-safe: `Advanced`).
    pub default_tier: SettingTier,
    /// Default [`ApplyMode`] when a field omits `x-apply` (fail-safe: `RestartRequired`).
    pub default_apply_mode: ApplyMode,
    /// Whether to compute `security_sensitive` via `monoharness_valve::is_security_sensitive_config_key`.
    pub compute_security_sensitive: bool,
}

impl Default for SchemaWalkOptions {
    fn default() -> Self {
        Self {
            key_prefix: None,
            default_section: None,
            default_subsection: "General".to_owned(),
            default_tier: SettingTier::Advanced,
            default_apply_mode: ApplyMode::RestartRequired,
            compute_security_sensitive: true,
        }
    }
}

/// Reads a value at a dotted key path (`"a.b.c"`) inside a JSON value tree.
#[must_use]
pub fn json_value_at_key<'a>(root: &'a Value, key: &str) -> Option<&'a Value> {
    let mut cur = root;
    for seg in key.split('.') {
        cur = cur.get(seg)?;
    }
    Some(cur)
}

/// Auto-discovers [`SettingDescriptor`] entries by walking a `schemars` JSON Schema document
/// generated from a Rust `#[derive(Serialize, JsonSchema)]` struct.
#[must_use]
pub fn descriptors_from_json_schema(
    root_schema: &schemars::Schema,
    default_json: &Value,
    opts: &SchemaWalkOptions,
) -> Vec<SettingDescriptor> {
    let root_val = serde_json::to_value(root_schema).unwrap_or(Value::Null);
    let defs = root_val
        .get("$defs")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    let prefix = opts.key_prefix.as_deref().unwrap_or("");
    walk_object_props(&root_val, &defs, default_json, opts, prefix, &mut out);
    out
}

fn resolve_ref<'a>(schema: &'a Value, defs: &'a Map<String, Value>) -> &'a Value {
    if let Some(r) = schema.get("$ref").and_then(Value::as_str)
        && let Some(name) = r.strip_prefix("#/$defs/")
        && let Some(target) = defs.get(name)
    {
        return target;
    }
    schema
}

/// Unwraps `Option<T>` schemas (`type: [T, "null"]` or `anyOf`/`oneOf` with `{"type": "null"}`).
fn unwrap_nullable<'a>(schema: &'a Value, defs: &'a Map<String, Value>) -> (&'a Value, bool) {
    if let Some(types) = schema.get("type").and_then(Value::as_array)
        && types.iter().any(|t| t.as_str() == Some("null"))
    {
        return (schema, true);
    }
    for comb in ["anyOf", "oneOf"] {
        if let Some(arr) = schema.get(comb).and_then(Value::as_array) {
            let has_null = arr
                .iter()
                .any(|v| v.get("type").and_then(Value::as_str) == Some("null"));
            if has_null
                && let Some(inner) = arr
                    .iter()
                    .find(|v| v.get("type").and_then(Value::as_str) != Some("null"))
            {
                return (resolve_ref(inner, defs), true);
            }
        }
    }
    (resolve_ref(schema, defs), false)
}

fn humanize_key(key: &str) -> String {
    let leaf = key.rsplit('.').next().unwrap_or(key);
    leaf.split('_')
        .filter(|s| !s.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_enum_options(prop: &Value, inner: &Value) -> Option<Vec<EnumOption>> {
    if let Some(arr) = prop.get("x-enum").and_then(Value::as_array) {
        let opts: Vec<EnumOption> = arr
            .iter()
            .filter_map(|v| {
                let value = v.get("value")?.as_str()?.to_owned();
                let label = v
                    .get("label")
                    .and_then(Value::as_str)
                    .map_or_else(|| humanize_key(&value), str::to_owned);
                let description = v
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                Some(EnumOption {
                    value,
                    label,
                    description,
                })
            })
            .collect();
        if !opts.is_empty() {
            return Some(opts);
        }
    }
    if let Some(arr) = inner.get("oneOf").and_then(Value::as_array) {
        let opts: Vec<EnumOption> = arr
            .iter()
            .filter_map(|v| {
                let value = v
                    .get("const")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        v.get("enum")
                            .and_then(Value::as_array)
                            .and_then(|e| e.first())
                            .and_then(Value::as_str)
                    })?
                    .to_owned();
                let label = v
                    .get("title")
                    .and_then(Value::as_str)
                    .map_or_else(|| humanize_key(&value), str::to_owned);
                let description = v
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                Some(EnumOption {
                    value,
                    label,
                    description,
                })
            })
            .collect();
        if !opts.is_empty() {
            return Some(opts);
        }
    }
    if let Some(arr) = inner.get("enum").and_then(Value::as_array) {
        let opts: Vec<EnumOption> = arr
            .iter()
            .filter_map(Value::as_str)
            .map(|s| EnumOption {
                value: s.to_owned(),
                label: humanize_key(s),
                description: String::new(),
            })
            .collect();
        if !opts.is_empty() {
            return Some(opts);
        }
    }
    None
}

fn primary_json_type(schema: &Value) -> Option<&str> {
    if let Some(t) = schema.get("type").and_then(Value::as_str) {
        return Some(t);
    }
    schema
        .get("type")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(Value::as_str)
        .find(|t| *t != "null")
}

fn infer_setting_kind(prop: &Value, inner: &Value) -> SettingKind {
    if prop.get("x-kind").and_then(Value::as_str) == Some("map") {
        return SettingKind::Map;
    }
    if let Some(path_mode) = prop.get("x-path").and_then(Value::as_str) {
        return SettingKind::Path {
            must_exist: path_mode == "exists",
        };
    }
    if let Some(options) = parse_enum_options(prop, inner) {
        return SettingKind::Enum { options };
    }
    match primary_json_type(inner) {
        Some("boolean") => SettingKind::Bool,
        Some("integer") => SettingKind::Number {
            min: prop
                .get("minimum")
                .or_else(|| inner.get("minimum"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
            max: prop
                .get("maximum")
                .or_else(|| inner.get("maximum"))
                .and_then(Value::as_f64)
                .unwrap_or(i64::MAX as f64),
            is_float: false,
        },
        Some("number") => SettingKind::Number {
            min: prop
                .get("minimum")
                .or_else(|| inner.get("minimum"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
            max: prop
                .get("maximum")
                .or_else(|| inner.get("maximum"))
                .and_then(Value::as_f64)
                .unwrap_or(1_000_000.0),
            is_float: true,
        },
        Some("array") => SettingKind::List,
        Some("object") => SettingKind::Map,
        _ => SettingKind::Text,
    }
}

fn walk_object_props(
    obj_schema: &Value,
    defs: &Map<String, Value>,
    default_json: &Value,
    opts: &SchemaWalkOptions,
    prefix: &str,
    out: &mut Vec<SettingDescriptor>,
) {
    let resolved = resolve_ref(obj_schema, defs);
    let Some(props) = resolved.get("properties").and_then(Value::as_object) else {
        return;
    };
    for (field_name, prop) in props {
        let base_key = if prefix.is_empty() {
            field_name.clone()
        } else {
            format!("{prefix}.{field_name}")
        };
        let (inner, is_nullable) = unwrap_nullable(prop, defs);

        // Template map with object values (`BTreeMap<String, SubStruct>` + `x-map-key`):
        // recurse with `<placeholder>` appended unless explicitly marked as leaf `x-kind = "map"`.
        if let Some(map_placeholder) = prop.get("x-map-key").and_then(Value::as_str) {
            let template_key = format!("{base_key}.{map_placeholder}");
            if prop.get("x-kind").and_then(Value::as_str) != Some("map")
                && let Some(add_props) = inner.get("additionalProperties")
            {
                let val_resolved = resolve_ref(add_props, defs);
                if val_resolved
                    .get("properties")
                    .and_then(Value::as_object)
                    .is_some()
                {
                    walk_object_props(val_resolved, defs, default_json, opts, &template_key, out);
                    continue;
                }
            }
            emit_leaf(
                prop,
                inner,
                is_nullable,
                &template_key,
                default_json,
                opts,
                out,
            );
            continue;
        }

        // Nested struct (has `properties` and is not a leaf `Map`).
        if prop.get("x-kind").and_then(Value::as_str) != Some("map")
            && inner.get("properties").and_then(Value::as_object).is_some()
        {
            walk_object_props(inner, defs, default_json, opts, &base_key, out);
            continue;
        }

        emit_leaf(prop, inner, is_nullable, &base_key, default_json, opts, out);
    }
}

fn emit_leaf(
    prop: &Value,
    inner: &Value,
    is_nullable: bool,
    key: &str,
    default_json: &Value,
    opts: &SchemaWalkOptions,
    out: &mut Vec<SettingDescriptor>,
) {
    let kind = infer_setting_kind(prop, inner);
    let section = prop
        .get("x-section")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| opts.default_section.clone())
        .unwrap_or_else(|| key.split('.').next().unwrap_or("general").to_owned());
    let subsection = prop
        .get("x-subsection")
        .and_then(Value::as_str)
        .map_or_else(|| opts.default_subsection.clone(), str::to_owned);
    let tier = match prop.get("x-tier").and_then(Value::as_str) {
        Some("primary") => SettingTier::Primary,
        Some("advanced") => SettingTier::Advanced,
        _ => opts.default_tier,
    };
    let apply_mode = match prop.get("x-apply").and_then(Value::as_str) {
        Some("live") => ApplyMode::Live,
        Some("restart_required") => ApplyMode::RestartRequired,
        _ => opts.default_apply_mode,
    };
    let label = prop
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map_or_else(|| humanize_key(key), str::to_owned);
    let description = prop
        .get("description")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map_or_else(
            || format!("Configuration setting for {key}."),
            str::to_owned,
        );
    let optional = prop
        .get("x-optional")
        .and_then(Value::as_bool)
        .unwrap_or(is_nullable);
    let managed_by_view = prop
        .get("x-view")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let default_value = if matches!(kind, SettingKind::Secret { .. }) {
        None
    } else if let Some(explicit) = prop.get("x-default") {
        if explicit.is_null() {
            None
        } else {
            Some(explicit.clone())
        }
    } else {
        let lookup_key = opts
            .key_prefix
            .as_deref()
            .and_then(|p| key.strip_prefix(&format!("{p}.")))
            .unwrap_or(key);
        json_value_at_key(default_json, lookup_key)
            .or_else(|| json_value_at_key(default_json, key))
            .filter(|v| !v.is_null())
            .cloned()
    };
    let security_sensitive = if opts.compute_security_sensitive {
        monoharness_valve::is_security_sensitive_config_key(key)
    } else {
        false
    };

    out.push(SettingDescriptor {
        key: key.to_owned(),
        label,
        description,
        section,
        subsection,
        kind,
        tier,
        apply_mode,
        default_value,
        optional,
        managed_by_view,
        security_sensitive,
    });
}

// ============================================================================
// Declarative `monoharness.toml` Schema Projection (compile-time `JsonSchema`)
// ============================================================================

#[allow(dead_code)]
mod projection {
    use super::*;

    #[derive(JsonSchema)]
    struct ModelProviderOptionsSchema {
        /// # Base URL Override
        /// Overrides the active provider's base URL (empty restores the provider default).
        #[schemars(extend("x-subsection" = "Provider & Model", "x-apply" = "live"))]
        base_url: Option<String>,
    }

    #[derive(JsonSchema)]
    struct OutputLimitsSchema {
        /// # Classify Token Limit
        /// Maximum output tokens for Classify model calls.
        #[schemars(range(min = 1, max = 1_000_000), extend("x-subsection" = "Output Limits", "x-apply" = "live"))]
        classify: u32,
        /// # Reason Token Limit
        /// Maximum output tokens for Reason model calls.
        #[schemars(range(min = 1, max = 1_000_000), extend("x-subsection" = "Output Limits", "x-apply" = "live"))]
        reason: u32,
        /// # Consolidate Token Limit
        /// Maximum output tokens for Consolidate model calls.
        #[schemars(range(min = 1, max = 1_000_000), extend("x-subsection" = "Output Limits", "x-apply" = "live"))]
        consolidate: u32,
    }

    #[derive(JsonSchema)]
    struct UsagePathsSchema {
        /// # Usage Input Tokens Path
        /// JSON path of the input token counter in the provider's usage object.
        #[schemars(extend("x-subsection" = "Usage Paths & Prices", "x-apply" = "live"))]
        input_tokens: String,
        /// # Usage Output Tokens Path
        /// JSON path of the output token counter in the provider's usage object.
        #[schemars(extend("x-subsection" = "Usage Paths & Prices", "x-apply" = "live"))]
        output_tokens: String,
        /// # Usage Cached Tokens Path
        /// JSON path of the cached token counter in the provider's usage object.
        #[schemars(extend("x-subsection" = "Usage Paths & Prices", "x-apply" = "live"))]
        cached_tokens: String,
        /// # Usage Reasoning Tokens Path
        /// JSON path of the reasoning token counter in the provider's usage object.
        #[schemars(extend("x-subsection" = "Usage Paths & Prices", "x-apply" = "live"))]
        reasoning_tokens: String,
        /// # Usage Total Tokens Path
        /// JSON path of the total token counter in the provider's usage object.
        #[schemars(extend("x-subsection" = "Usage Paths & Prices", "x-apply" = "live"))]
        total_tokens: String,
        /// # Usage Cost Path
        /// Optional JSON path of the provider-reported request cost.
        #[schemars(extend("x-subsection" = "Usage Paths & Prices", "x-apply" = "live"))]
        cost: Option<String>,
    }

    #[derive(JsonSchema)]
    struct PriceEntrySchema {
        /// # Input Token Price (USD/MTok)
        /// User-configured input token price in USD per million tokens for cost estimates.
        #[schemars(range(min = 0.0, max = 10_000.0), extend("x-subsection" = "Usage Paths & Prices", "x-apply" = "live", "x-view" = "model.prices"))]
        input_per_mtok: f64,
        /// # Output Token Price (USD/MTok)
        /// User-configured output token price in USD per million tokens for cost estimates.
        #[schemars(range(min = 0.0, max = 10_000.0), extend("x-subsection" = "Usage Paths & Prices", "x-apply" = "live", "x-view" = "model.prices"))]
        output_per_mtok: f64,
    }

    #[derive(JsonSchema)]
    struct PurposeOverrideSchema {
        /// # Purpose Model Override
        /// Optional model ID overriding the primary model for this purpose.
        #[schemars(extend("x-subsection" = "Per-purpose Models", "x-apply" = "live"))]
        model: Option<String>,
        /// # Purpose Provider Override
        /// Optional catalog provider ID overriding the primary provider for this purpose.
        #[schemars(extend("x-subsection" = "Per-purpose Models", "x-apply" = "live"))]
        provider: Option<String>,
    }

    #[derive(JsonSchema)]
    struct PurposesSchema {
        reason: PurposeOverrideSchema,
        classify: PurposeOverrideSchema,
        consolidate: PurposeOverrideSchema,
    }

    #[derive(JsonSchema)]
    struct ModelFallbackSchema {
        /// # Fallback Targets
        /// Ordered "provider:model" fallback targets tried on transient primary failures.
        #[schemars(extend("x-subsection" = "Fallback", "x-apply" = "live", "x-default" = []))]
        targets: Vec<String>,
        /// # Circuit Failure Threshold
        /// Consecutive transient failures required to open a provider circuit.
        #[schemars(range(min = 1, max = 100), extend("x-subsection" = "Fallback", "x-apply" = "live"))]
        failure_threshold: u32,
        /// # Circuit Cooldown (s)
        /// Cooldown seconds before an open circuit allows a half-open probe.
        #[schemars(range(min = 1, max = 86_400), extend("x-subsection" = "Fallback", "x-apply" = "live"))]
        cooldown_secs: u64,
        /// # Backoff Base (ms)
        /// Exponential backoff base in milliseconds for transient retries (0 disables sleep).
        #[schemars(range(min = 0, max = 60_000), extend("x-subsection" = "Fallback", "x-apply" = "live"))]
        backoff_base_ms: u64,
        /// # Fallback Max Retries
        /// Per-target transient retry count before failing over to the next target.
        #[schemars(range(min = 0, max = 10), extend("x-subsection" = "Fallback", "x-apply" = "live"))]
        max_retries: u32,
    }

    #[derive(JsonSchema)]
    struct ModelSchemaRoot {
        /// # Provider
        /// Active model provider catalog ID (or scripted for testing).
        #[schemars(extend("x-subsection" = "Provider & Model", "x-tier" = "primary", "x-apply" = "live"))]
        provider: String,
        /// # Model
        /// Primary model identifier used for reasoning turns.
        #[schemars(extend("x-subsection" = "Provider & Model", "x-tier" = "primary", "x-apply" = "live"))]
        model: String,
        /// # Daily Token Budget
        /// UTC-day token budget cap enforced by Valve.
        #[schemars(range(min = 1, max = 100_000_000), extend("x-subsection" = "Budget & Headers", "x-tier" = "primary", "x-apply" = "live"))]
        daily_token_budget: u64,
        provider_options: ModelProviderOptionsSchema,
        /// # Reasoning Effort
        /// Reasoning effort override (auto uses the provider default; or choose a level supported by the active model).
        #[schemars(extend(
            "x-subsection" = "Provider & Model",
            "x-tier" = "primary",
            "x-apply" = "live",
            "x-default" = "auto",
            "x-enum" = [
                {"value": "auto", "label": "Auto", "description": "Use the provider default reasoning effort"},
                {"value": "off", "label": "Off", "description": "Disable reasoning / thinking"},
                {"value": "minimal", "label": "Minimal", "description": "Minimal reasoning tokens"},
                {"value": "low", "label": "Low", "description": "Fast responses with light reasoning"},
                {"value": "medium", "label": "Medium", "description": "Balanced reasoning depth and latency"},
                {"value": "high", "label": "High", "description": "Deep reasoning for complex tasks"},
                {"value": "xhigh", "label": "XHigh", "description": "Extra-high reasoning depth"},
                {"value": "max", "label": "Max", "description": "Maximum reasoning budget"}
            ]
        ))]
        reasoning_effort: Option<String>,
        /// # Temperature
        /// Sampling temperature (0.0..=2.0; empty uses the provider default).
        #[schemars(range(min = 0.0, max = 2.0), extend("x-subsection" = "Provider & Model", "x-apply" = "live"))]
        temperature: Option<f32>,
        /// # Max Output Tokens
        /// Hard cap on output tokens for every purpose (empty means no global override).
        #[schemars(range(min = 1, max = 1_000_000), extend("x-subsection" = "Output Limits", "x-apply" = "live"))]
        max_output_tokens: Option<u32>,
        output_limits: OutputLimitsSchema,
        /// # Output Limit Wire Key
        /// Wire JSON key for max output tokens (max_tokens or max_completion_tokens).
        #[schemars(extend(
            "x-subsection" = "Budget & Headers",
            "x-apply" = "live",
            "x-enum" = [
                {"value": "max_tokens", "label": "max_tokens", "description": "Standard max_tokens field"},
                {"value": "max_completion_tokens", "label": "max_completion_tokens", "description": "Reasoning-model max_completion_tokens field"}
            ]
        ))]
        output_limit_param: String,
        /// # Extra HTTP Headers
        /// Additional HTTP headers sent with every model request.
        #[schemars(extend("x-subsection" = "Budget & Headers", "x-apply" = "live", "x-map-key" = "<name>", "x-kind" = "map", "x-default" = {}, "x-view" = "model.extra_headers"))]
        extra_headers: BTreeMap<String, String>,
        usage_paths: UsagePathsSchema,
        #[schemars(extend("x-map-key" = "<id>"))]
        prices: BTreeMap<String, PriceEntrySchema>,
        purposes: PurposesSchema,
        fallback: ModelFallbackSchema,
    }

    #[derive(JsonSchema)]
    struct RoleEntrySchema {
        /// # Role Base Tier
        /// Base privilege tier inherited by this role.
        #[schemars(extend(
            "x-section" = "rbac", "x-subsection" = "Fallback & Roles", "x-tier" = "primary", "x-apply" = "live", "x-view" = "rbac",
            "x-enum" = [
                {"value": "guest", "label": "Guest", "description": "Lowest privilege tier"},
                {"value": "member", "label": "Member", "description": "Standard registered member tier"},
                {"value": "trusted", "label": "Trusted", "description": "Trusted collaborator tier"},
                {"value": "admin", "label": "Admin", "description": "Administrator tier"},
                {"value": "owner", "label": "Owner", "description": "Full owner privilege tier"}
            ]
        ))]
        base: String,
        /// # Role Allow Patterns
        /// Capability patterns explicitly allowed for this role.
        #[schemars(extend("x-section" = "rbac", "x-subsection" = "Fallback & Roles", "x-tier" = "primary", "x-apply" = "live", "x-default" = [], "x-view" = "rbac"))]
        allow: Vec<String>,
        /// # Role Deny Patterns
        /// Capability patterns explicitly denied for this role.
        #[schemars(extend("x-section" = "rbac", "x-subsection" = "Fallback & Roles", "x-tier" = "primary", "x-apply" = "live", "x-default" = [], "x-view" = "rbac"))]
        deny: Vec<String>,
        /// # Role Approval Mode
        /// Approval policy override for this role (yolo, auto, default, request, or strict).
        #[schemars(extend(
            "x-section" = "rbac", "x-subsection" = "Fallback & Roles", "x-tier" = "primary", "x-apply" = "live", "x-view" = "rbac",
            "x-enum" = [
                {"value": "yolo", "label": "Yolo", "description": "Minimize approval prompts for allowed capabilities"},
                {"value": "auto", "label": "Auto", "description": "Standard Valve approval rules (alias of default)"},
                {"value": "default", "label": "Default", "description": "Standard Valve approval rules"},
                {"value": "request", "label": "Request", "description": "Require owner approval for every action (alias of strict)"},
                {"value": "strict", "label": "Strict", "description": "Require owner approval for every action"}
            ]
        ))]
        approval: Option<String>,
        /// # Role Display Label
        /// Optional human-readable label for this role shown in prompts.
        #[schemars(extend("x-section" = "rbac", "x-subsection" = "Fallback & Roles", "x-apply" = "live", "x-view" = "rbac"))]
        label: Option<String>,
        /// # Role Prompt Context
        /// Optional short context note projected into prompts for actors in this role.
        #[schemars(extend("x-section" = "rbac", "x-subsection" = "Fallback & Roles", "x-apply" = "live", "x-view" = "rbac"))]
        context: Option<String>,
        /// # Role Custom Settings
        /// Arbitrary key/value settings scoped to this role.
        #[schemars(extend("x-section" = "rbac", "x-subsection" = "Fallback & Roles", "x-apply" = "live", "x-map-key" = "<key>", "x-kind" = "map", "x-optional" = true, "x-view" = "rbac"))]
        settings: BTreeMap<String, Value>,
    }

    #[derive(JsonSchema)]
    struct PlaceEntrySchema {
        /// # Place Allow Patterns
        /// Capability patterns permitted inside a specific place.
        #[schemars(extend("x-section" = "rbac", "x-subsection" = "Places & Bases", "x-apply" = "live", "x-default" = [], "x-view" = "rbac"))]
        allow: Vec<String>,
        /// # Place Deny Patterns
        /// Capability patterns denied inside a specific place.
        #[schemars(extend("x-section" = "rbac", "x-subsection" = "Places & Bases", "x-apply" = "live", "x-default" = [], "x-view" = "rbac"))]
        deny: Vec<String>,
    }

    #[derive(JsonSchema)]
    struct PersonSchema {
        /// # Person Actor ID
        /// Canonical actor identifier for a configured person entry.
        #[schemars(extend("x-section" = "people", "x-subsection" = "People", "x-tier" = "primary", "x-apply" = "live", "x-view" = "people"))]
        actor_id: String,
        /// # Person Display Name
        /// Optional friendly name shown for this person in prompts and UI.
        #[schemars(extend("x-section" = "people", "x-subsection" = "People", "x-tier" = "primary", "x-apply" = "live", "x-view" = "people"))]
        name: Option<String>,
        /// # Owner Flag
        /// Marks this person as the gateway owner.
        #[schemars(extend("x-section" = "people", "x-subsection" = "People", "x-tier" = "primary", "x-apply" = "live", "x-default" = false, "x-view" = "people"))]
        owner: bool,
        /// # Person Roles
        /// RBAC roles assigned to this person.
        #[schemars(extend("x-section" = "people", "x-subsection" = "People", "x-tier" = "primary", "x-apply" = "live", "x-default" = [], "x-view" = "people"))]
        roles: Vec<String>,
        /// # Linked Accounts
        /// Platform (body_id, account_id) accounts linked to this person.
        #[schemars(extend("x-section" = "people", "x-subsection" = "People", "x-tier" = "primary", "x-apply" = "live", "x-default" = [], "x-view" = "people"))]
        accounts: Vec<String>,
        /// # Single Account Body ID
        /// Body identifier for a single-account person mapping.
        #[schemars(extend("x-section" = "people", "x-subsection" = "People", "x-apply" = "live", "x-view" = "people"))]
        body_id: Option<String>,
        /// # Single Account ID
        /// Platform account identifier for a single-account person mapping.
        #[schemars(extend("x-section" = "people", "x-subsection" = "People", "x-apply" = "live", "x-view" = "people"))]
        account_id: Option<String>,
    }

    #[derive(JsonSchema)]
    struct CustomProviderSchema {
        /// # Custom Provider Base URL
        /// Base API URL for a custom model provider.
        #[schemars(extend("x-section" = "providers", "x-subsection" = "Providers", "x-apply" = "live", "x-view" = "providers"))]
        base_url: String,
        /// # Custom Provider API Dialect
        /// Wire protocol dialect for a custom provider.
        #[schemars(extend(
            "x-section" = "providers", "x-subsection" = "Providers", "x-apply" = "live", "x-default" = "openai_chat", "x-view" = "providers",
            "x-enum" = [
                {"value": "openai_chat", "label": "OpenAI Chat", "description": "OpenAI Chat Completions API"},
                {"value": "messages_api", "label": "Messages API", "description": "Messages-wire HTTP API (/v1/messages)"},
                {"value": "generate_content_api", "label": "GenerateContent API", "description": "GenerateContent-wire HTTP API (:generateContent)"}
            ]
        ))]
        dialect: String,
        /// # Custom Provider Keyless
        /// Whether a custom local provider requires no API key.
        #[schemars(extend("x-section" = "providers", "x-subsection" = "Providers", "x-apply" = "live", "x-default" = false, "x-view" = "providers"))]
        keyless: bool,
        /// # Custom Provider Enabled
        /// Enable or disable this custom provider.
        #[schemars(extend("x-section" = "providers", "x-subsection" = "Providers", "x-apply" = "live", "x-view" = "providers"))]
        enabled: Option<bool>,
        /// # Custom Provider Managed Lock
        /// Managed lock preventing user edits or deletion.
        #[schemars(extend("x-section" = "providers", "x-subsection" = "Providers", "x-apply" = "live", "x-default" = false, "x-view" = "providers"))]
        managed: bool,
        /// # Custom Provider Display Name
        /// Display name shown in App Mono.
        #[schemars(extend("x-section" = "providers", "x-subsection" = "Providers", "x-apply" = "live", "x-view" = "providers"))]
        display_name: Option<String>,
    }

    #[derive(JsonSchema)]
    struct ModelPrefEntrySchema {
        /// # Show Model in Selector
        /// Whether this model appears in the App Mono chat model selector.
        #[schemars(extend("x-section" = "model", "x-subsection" = "Preferences", "x-apply" = "live", "x-default" = true, "x-view" = "model.preferences"))]
        enabled_in_selector: bool,
        /// # Model Default Thinking Effort
        /// Default reasoning effort applied when this model is selected.
        #[schemars(extend("x-section" = "model", "x-subsection" = "Preferences", "x-apply" = "live", "x-view" = "model.preferences"))]
        default_effort: Option<String>,
    }

    #[derive(JsonSchema)]
    struct ModelsSchemaRoot {
        #[schemars(extend("x-map-key" = "<id>"))]
        preferences: BTreeMap<String, ModelPrefEntrySchema>,
    }

    #[derive(JsonSchema)]
    struct ProvidersSchemaRoot {
        /// # Enabled Local Providers
        /// Keyless local model providers enabled for discovery and selection.
        #[schemars(extend("x-section" = "providers", "x-subsection" = "Providers", "x-tier" = "primary", "x-apply" = "live", "x-default" = [], "x-view" = "providers"))]
        enabled: Vec<String>,
        #[schemars(extend("x-map-key" = "<name>"))]
        custom: BTreeMap<String, CustomProviderSchema>,
    }

    #[derive(JsonSchema)]
    struct PluginEntrySchema {
        /// # Plugin Display Name
        /// Optional human-readable display name for this plugin.
        #[schemars(extend("x-section" = "plugins", "x-subsection" = "Configured & Catalog", "x-apply" = "live", "x-view" = "plugins"))]
        display_name: Option<String>,
        /// # Enable on Startup
        /// Start this plugin automatically when the gateway starts.
        #[schemars(extend("x-section" = "plugins", "x-subsection" = "Configured & Catalog", "x-tier" = "primary", "x-apply" = "live", "x-default" = true, "x-view" = "plugins"))]
        enabled: bool,
        /// # Plugin Kind
        /// Whether the plugin connects a chat platform/device (adapter) or provides tools (capability).
        #[schemars(extend(
            "x-section" = "plugins", "x-subsection" = "Configured & Catalog", "x-apply" = "live", "x-default" = "adapter", "x-view" = "plugins",
            "x-enum" = [
                {"value": "adapter", "label": "Adapter", "description": "Messaging or embodied platform body"},
                {"value": "capability", "label": "Capability", "description": "Tool/skill plugin serving actions"}
            ]
        ))]
        kind: String,
        /// # Plugin Transport
        /// IPC transport used to communicate with the plugin.
        #[schemars(extend(
            "x-section" = "plugins", "x-subsection" = "Configured & Catalog", "x-apply" = "live", "x-default" = "stdio", "x-view" = "plugins",
            "x-enum" = [
                {"value": "stdio", "label": "Stdio", "description": "Launch plugin executable over stdin/stdout NDJSON"},
                {"value": "unix_socket", "label": "Unix Socket", "description": "Connect to plugin over a Unix domain socket"}
            ]
        ))]
        transport: String,
        /// # Plugin Command
        /// Executable path launched by the supervisor for stdio plugins.
        #[schemars(extend("x-section" = "plugins", "x-subsection" = "Configured & Catalog", "x-path" = "any", "x-apply" = "live", "x-view" = "plugins"))]
        command: Option<PathBuf>,
        /// # Plugin Arguments
        /// Command-line arguments passed to the plugin process.
        #[schemars(extend("x-section" = "plugins", "x-subsection" = "Configured & Catalog", "x-apply" = "live", "x-default" = [], "x-view" = "plugins"))]
        args: Vec<String>,
        /// # Plugin Socket Path
        /// Unix domain socket path for an externally hosted plugin.
        #[schemars(extend("x-section" = "plugins", "x-subsection" = "Configured & Catalog", "x-path" = "any", "x-apply" = "live", "x-view" = "plugins"))]
        socket_path: Option<PathBuf>,
        /// # Plugin Dependencies
        /// Plugins that must be running before this plugin starts.
        #[schemars(extend("x-section" = "plugins", "x-subsection" = "Configured & Catalog", "x-apply" = "live", "x-default" = [], "x-view" = "plugins"))]
        dependencies: Vec<String>,
        /// # Plugin Optional Dependencies
        /// Plugins started before this plugin when they are configured.
        #[schemars(extend("x-section" = "plugins", "x-subsection" = "Configured & Catalog", "x-apply" = "live", "x-default" = [], "x-view" = "plugins"))]
        optional_dependencies: Vec<String>,
        /// # Plugin Sandbox
        /// Run this plugin under Landlock mediation (writes confined to its
        /// state dir, network denied); spawn fails closed when unavailable.
        #[schemars(extend("x-section" = "plugins", "x-subsection" = "Configured & Catalog", "x-tier" = "primary", "x-apply" = "live", "x-default" = false, "x-view" = "plugins"))]
        sandbox: bool,
        /// # Managed Plugin Lock
        /// Locks lifecycle mutations (remove, uninstall, disable, stop, restart) while allowing config edits.
        #[schemars(extend("x-section" = "plugins", "x-subsection" = "Configured & Catalog", "x-apply" = "live", "x-default" = false, "x-view" = "plugins"))]
        managed: bool,
        /// # Runtime-Managed Lifecycle
        /// Indicates the plugin process lifecycle is managed externally by the runtime host.
        #[schemars(extend("x-section" = "plugins", "x-subsection" = "Configured & Catalog", "x-apply" = "live", "x-default" = false, "x-view" = "plugins"))]
        runtime_managed_lifecycle: bool,
    }

    #[derive(JsonSchema)]
    pub(super) struct GatewaySchemaRoot {
        soul: SoulConfig,
        model: ModelSchemaRoot,
        models: ModelsSchemaRoot,
        valve: ValveSectionConfig,
        #[schemars(extend("x-map-key" = "<name>"))]
        roles: BTreeMap<String, RoleEntrySchema>,
        #[schemars(extend("x-map-key" = "<place>"))]
        places: BTreeMap<String, PlaceEntrySchema>,
        /// # Capability Minimum Tier
        /// Minimum role tier (or owner-only) required to invoke a capability.
        #[schemars(extend(
            "x-section" = "rbac", "x-subsection" = "Places & Bases", "x-apply" = "live", "x-map-key" = "<capability>", "x-optional" = true, "x-view" = "rbac",
            "x-enum" = [
                {"value": "guest", "label": "Guest", "description": "Minimum tier: guest"},
                {"value": "member", "label": "Member", "description": "Minimum tier: member"},
                {"value": "trusted", "label": "Trusted", "description": "Minimum tier: trusted"},
                {"value": "admin", "label": "Admin", "description": "Minimum tier: admin"},
                {"value": "owner", "label": "Owner", "description": "Owner-only capability"}
            ]
        ))]
        permission_bases: BTreeMap<String, String>,
        person: PersonSchema,
        providers: ProvidersSchemaRoot,
        #[schemars(extend("x-map-key" = "<id>"))]
        plugins: BTreeMap<String, PluginEntrySchema>,
        /// # Data Directory
        /// Directory storing the event log, logs, and sockets (empty uses the XDG/default path).
        #[schemars(extend("x-section" = "runtime", "x-subsection" = "Storage", "x-path" = "any"))]
        data_dir: Option<PathBuf>,
        runtime: RuntimeConfig,
        embed: EmbedConfig,
        identity: IdentityConfig,
        web: WebConfig,
    }
}

fn sec(id: &str, label: &str, description: &str) -> SectionDescriptor {
    SectionDescriptor {
        id: id.to_owned(),
        label: label.to_owned(),
        description: description.to_owned(),
    }
}

fn excl(key: &str, reason: &str) -> ExcludedSetting {
    ExcludedSetting {
        key: key.to_owned(),
        reason: reason.to_owned(),
    }
}

#[allow(clippy::too_many_arguments)]
fn secret_setting(
    key: &str,
    label: &str,
    description: &str,
    subsection: &str,
    secret_section: &str,
    env_hint: Option<&str>,
    tier: SettingTier,
    apply_mode: ApplyMode,
    managed_by_view: Option<&str>,
) -> SettingDescriptor {
    SettingDescriptor {
        key: key.to_owned(),
        label: label.to_owned(),
        description: description.to_owned(),
        section: "providers".to_owned(),
        subsection: subsection.to_owned(),
        kind: SettingKind::Secret {
            section: secret_section.to_owned(),
            env_hint: env_hint.map(str::to_owned),
        },
        tier,
        apply_mode,
        default_value: None,
        optional: true,
        managed_by_view: managed_by_view.map(str::to_owned),
        security_sensitive: monoharness_valve::is_security_sensitive_config_key(key),
    }
}

/// Builds the complete canonical Gateway configuration schema via compile-time `schemars`
/// reflection on `GatewayConfig` structs plus isolated `secrets.toml` metadata and exclusions.
#[must_use]
pub fn config_schema() -> ConfigSchema {
    let sections = vec![
        sec(
            "soul",
            "Soul & Brain",
            "Soul identity, notice language, timezone, and core settings.",
        ),
        sec(
            "model",
            "Model",
            "Active provider, model selection, daily token budget, and sampling/usage options.",
        ),
        sec(
            "valve",
            "Valve",
            "Safety enforcement mode, guest access, and per-rule Valve toggles.",
        ),
        sec(
            "rbac",
            "RBAC",
            "Fallback role, role definitions, per-place narrowing, and capability permission tiers.",
        ),
        sec(
            "people",
            "People",
            "Known people, owner identity, role assignments, and linked platform accounts.",
        ),
        sec(
            "providers",
            "Providers & Secrets",
            "Model provider accounts, custom provider endpoints, and isolated secrets.",
        ),
        sec(
            "plugins",
            "Plugins",
            "Supervised adapter and capability plugins.",
        ),
        sec(
            "runtime",
            "Runtime",
            "Hook, action, and model timeouts, lifecycle cues, burst batching, and storage.",
        ),
        sec(
            "embeddings",
            "Embeddings",
            "Pre-queue embedding backend, model version, dimensions, and sidecar parameters.",
        ),
        sec(
            "identity",
            "Identity Linking",
            "Cross-body account-link challenge lifetime and attempt limits.",
        ),
        sec("web", "Web", "Web UI feature switches."),
    ];

    let default_json = GatewayConfig::default().to_json_tree();
    let root_schema = schemars::schema_for!(projection::GatewaySchemaRoot);
    let mut settings =
        descriptors_from_json_schema(&root_schema, &default_json, &SchemaWalkOptions::default());

    // `roles.fallback` shares the `[roles]` table with dynamic `[roles.<name>]` entries.
    settings.push(SettingDescriptor {
        key: "roles.fallback".to_owned(),
        label: "Fallback Role".to_owned(),
        description: "Default role assigned to actors without an explicit role assignment."
            .to_owned(),
        section: "rbac".to_owned(),
        subsection: "Fallback & Roles".to_owned(),
        kind: SettingKind::Text,
        tier: SettingTier::Primary,
        apply_mode: ApplyMode::Live,
        default_value: None,
        optional: true,
        managed_by_view: Some("rbac".to_owned()),
        security_sensitive: monoharness_valve::is_security_sensitive_config_key("roles.fallback"),
    });

    // Isolated `secrets.toml` keys (never stored on `GatewayConfig`, never carry defaults).
    settings.extend([
        secret_setting(
            "providers.<id>.api_key",
            "Provider API Key",
            "API key stored in secrets.toml [providers.<id>] (masked, never logged).",
            "Providers",
            "providers",
            None,
            SettingTier::Primary,
            ApplyMode::Live,
            Some("providers"),
        ),
        secret_setting(
            "embed_api_key",
            "Embeddings API Key",
            "API key for a remote embeddings backend stored in secrets.toml (masked).",
            "Embeddings Key",
            "top",
            Some("MONOHARNESS_EMBED_API_KEY"),
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            None,
        ),
        secret_setting(
            "env.<NAME>",
            "Plugin Environment Secret",
            "Plugin environment variable secret stored in secrets.toml [env] (mode 0600).",
            "Plugin [env] Secrets",
            "env",
            None,
            SettingTier::Primary,
            ApplyMode::Live,
            Some("providers"),
        ),
    ]);

    // Deterministic section ordering matching `sections`.
    let section_rank = |id: &str| {
        sections
            .iter()
            .position(|s| s.id == id)
            .unwrap_or(sections.len())
    };
    settings.sort_by_key(|s| section_rank(&s.section));

    let exclusions = vec![
        excl(
            "version",
            "Schema version; changing it would make monoharness.toml unreadable.",
        ),
        excl(
            "bodies",
            "Legacy [[bodies]] alias of [plugins.<id>]; plugins are managed on the Plugins tab.",
        ),
        excl(
            "identity.heuristic_merge_enabled",
            "Invariant-locked to false (identity merges are never heuristic).",
        ),
        excl(
            "identity.owner_escalation_guard",
            "Invariant-locked to true (Absolute Line 1 guard against silent owner escalation).",
        ),
        excl(
            "identity.retroactive_merge",
            "Unwired: recall does not yet filter by historical link timestamps.",
        ),
        excl(
            "person.id",
            "Legacy alias of person.actor_id; People and RBAC write actor_id.",
        ),
        excl(
            "person.is_owner",
            "Legacy alias of person.owner; owner identity is managed via [[person]].",
        ),
        excl(
            "attachment_master_key",
            "Generated encryption key; rotating it orphans stored attachments (set MONOHARNESS_ATTACHMENT_MASTER_KEY).",
        ),
        excl(
            "attestation_key",
            "Generated signing key; rotating it invalidates pending approvals (set MONOHARNESS_APPROVAL_ATTESTATION_KEY).",
        ),
        excl(
            "providers.custom.<name>.send_reasoning_body",
            "Technical wire-shape flag for custom OpenAI-chat reasoning providers; set in monoharness.toml.",
        ),
        excl(
            "providers.custom.<name>.omit_output_limit_for_reasoning",
            "Technical output-budget flag for custom reasoning providers; set in monoharness.toml.",
        ),
        excl(
            "providers.custom.<name>.omit_response_format",
            "Technical flag for custom providers that reject response_format; set in monoharness.toml.",
        ),
        excl(
            "providers.custom.<name>.output_limit_param",
            "Technical output-limit parameter name for custom providers; set in monoharness.toml.",
        ),
    ];

    ConfigSchema {
        version: CONFIG_SCHEMA_VERSION,
        sections,
        settings,
        exclusions,
        plugin_presets: all_plugin_presets(),
    }
}

/// Checks whether a concrete dotted key matches a schema template key containing `<...>` wildcards.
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

/// Finds a [`SettingDescriptor`] by exact key or `<placeholder>` pattern match.
#[must_use]
pub fn find_setting(key: &str) -> Option<SettingDescriptor> {
    let schema = config_schema();
    if let Some(exact) = schema.settings.iter().find(|s| s.key == key) {
        return Some(exact.clone());
    }
    schema
        .settings
        .into_iter()
        .find(|s| s.key.contains('<') && matches_key_template(&s.key, key))
}

/// Returns the [`ApplyMode`] for `key`, if registered in [`config_schema`].
#[must_use]
pub fn apply_mode_for_key(key: &str) -> Option<ApplyMode> {
    find_setting(key).map(|s| s.apply_mode)
}

/// Computes the ordered list of changed configuration keys that require a gateway restart,
/// derived generically from [`ApplyMode::RestartRequired`] in [`config_schema`] by comparing
/// [`GatewayConfig::to_json_tree`] values at each dotted key path.
#[must_use]
pub fn restart_required_keys(old: &GatewayConfig, new_cfg: &GatewayConfig) -> Vec<String> {
    let old_json = old.to_json_tree();
    let new_json = new_cfg.to_json_tree();
    config_schema()
        .settings
        .into_iter()
        .filter(|d| {
            d.apply_mode == ApplyMode::RestartRequired
                && !matches!(d.kind, SettingKind::Secret { .. })
        })
        .filter(|d| json_value_at_key(&old_json, &d.key) != json_value_at_key(&new_json, &d.key))
        .map(|d| d.key)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::EmbedBackendKind;
    use serde_json::json;
    use std::collections::BTreeSet;

    #[test]
    fn config_schema_json_roundtrip_is_deterministic() {
        let schema = config_schema();
        assert_eq!(schema.version, CONFIG_SCHEMA_VERSION);
        assert!(!schema.sections.is_empty());
        assert!(!schema.settings.is_empty());
        assert!(!schema.exclusions.is_empty());
        assert_eq!(schema.plugin_presets, all_plugin_presets());

        let encoded = serde_json::to_string(&schema).expect("serialize schema");
        let decoded: ConfigSchema = serde_json::from_str(&encoded).expect("deserialize schema");
        assert_eq!(decoded, schema);
    }

    #[test]
    fn schema_has_unique_keys_valid_sections_and_nonempty_metadata() {
        let schema = config_schema();
        let section_ids: BTreeSet<&str> = schema.sections.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(section_ids.len(), schema.sections.len());

        let mut seen_keys = BTreeSet::new();
        for desc in &schema.settings {
            assert!(
                seen_keys.insert(desc.key.as_str()),
                "duplicate setting key '{}'",
                desc.key
            );
            assert!(
                section_ids.contains(desc.section.as_str()),
                "setting '{}' references unknown section '{}'",
                desc.key,
                desc.section
            );
            assert!(!desc.label.trim().is_empty(), "empty label on {}", desc.key);
            assert!(
                !desc.description.trim().is_empty(),
                "empty description on {}",
                desc.key
            );
            assert!(
                !desc.subsection.trim().is_empty(),
                "empty subsection on {}",
                desc.key
            );
            if let SettingKind::Enum { options } = &desc.kind {
                assert!(!options.is_empty(), "empty enum options on {}", desc.key);
            }
            if let SettingKind::Number { min, max, .. } = &desc.kind {
                assert!(min <= max, "invalid range on {}: {min}..={max}", desc.key);
            }
        }

        for ex in &schema.exclusions {
            assert!(
                seen_keys.insert(ex.key.as_str()),
                "key '{}' appears in both settings and exclusions (or twice in exclusions)",
                ex.key
            );
            assert!(
                !ex.reason.trim().is_empty(),
                "exclusion '{}' must have a non-empty reason",
                ex.key
            );
        }
    }

    #[test]
    fn secret_descriptors_never_carry_plaintext_defaults() {
        let schema = config_schema();
        let secrets: Vec<&SettingDescriptor> = schema
            .settings
            .iter()
            .filter(|s| matches!(s.kind, SettingKind::Secret { .. }))
            .collect();
        assert!(secrets.len() >= 3);
        for s in secrets {
            assert!(
                s.default_value.is_none(),
                "secret descriptor '{}' must never carry a default_value",
                s.key
            );
        }
    }

    #[test]
    fn every_restart_required_descriptor_exists_in_json_tree() {
        let schema = config_schema();
        let json_tree = GatewayConfig::default().to_json_tree();
        for desc in &schema.settings {
            if desc.apply_mode == ApplyMode::RestartRequired
                && !matches!(desc.kind, SettingKind::Secret { .. })
            {
                assert!(
                    json_value_at_key(&json_tree, &desc.key).is_some(),
                    "RestartRequired descriptor '{}' is missing from GatewayConfig::to_json_tree()",
                    desc.key
                );
            }
        }
    }

    #[test]
    fn restart_required_keys_matches_apply_mode_parity() {
        let old = GatewayConfig::default();

        let mut live_only = old.clone();
        live_only.soul.name = "Nova".to_owned();
        live_only.soul.language = "id".to_owned();
        live_only.soul.timezone = "Asia/Jakarta".to_owned();
        live_only.model.model = "gpt-5".to_owned();
        live_only.model.daily_token_budget = 250_000;
        live_only.valve.mode = "partial".to_owned();
        live_only.valve.quiet_hours = true;
        live_only.valve.quiet_hours_start = Some("22:00".to_owned());
        live_only.valve.quiet_hours_end = Some("06:00".to_owned());
        assert_eq!(live_only.valve.quiet_start_hour(), Some(22));
        assert_eq!(live_only.valve.quiet_end_hour(), Some(6));
        assert!(restart_required_keys(&old, &live_only).is_empty());
        for key in ["valve.quiet_hours_start", "valve.quiet_hours_end"] {
            let desc = find_setting(key).unwrap_or_else(|| panic!("missing '{key}'"));
            assert_eq!(desc.apply_mode, ApplyMode::Live);
            assert!(!desc.security_sensitive);
        }

        let mut restart_cfg = old.clone();
        restart_cfg.soul.seed = 42;
        restart_cfg.runtime.action_timeout_ms = 45_000;
        restart_cfg.embed.backend = EmbedBackendKind::None;
        restart_cfg.identity.link_challenge_ttl_s = 300;
        assert_eq!(
            restart_required_keys(&old, &restart_cfg),
            vec![
                "soul.seed",
                "runtime.action_timeout_ms",
                "embed.backend",
                "identity.link_challenge_ttl_s",
            ]
        );
    }

    #[test]
    fn primary_vs_advanced_tiers_and_template_lookup() {
        let schema = config_schema();
        let flat_primary: Vec<&str> = schema
            .settings
            .iter()
            .filter(|s| s.tier == SettingTier::Primary && s.managed_by_view.is_none())
            .map(|s| s.key.as_str())
            .collect();
        assert!(
            (15..=20).contains(&flat_primary.len()),
            "expected ~15-20 everyday Primary controls, got {}: {flat_primary:?}",
            flat_primary.len()
        );
        for key in [
            "soul.name",
            "soul.language",
            "soul.timezone",
            "model.provider",
            "model.model",
            "model.daily_token_budget",
            "valve.mode",
            "valve.guest_access",
            "valve.quiet_hours",
        ] {
            let desc = find_setting(key).unwrap_or_else(|| panic!("missing '{key}'"));
            assert_eq!(desc.tier, SettingTier::Primary, "'{key}' must be Primary");
            assert_eq!(desc.apply_mode, ApplyMode::Live, "'{key}' must be Live");
        }
        for key in [
            "soul.seed",
            "model.output_limit_param",
            "model.usage_paths.input_tokens",
            "model.extra_headers.X-Custom",
            "embed.backend",
            "runtime.action_timeout_ms",
            "identity.link_challenge_ttl_s",
        ] {
            let desc = find_setting(key).unwrap_or_else(|| panic!("missing '{key}'"));
            assert_eq!(desc.tier, SettingTier::Advanced, "'{key}' must be Advanced");
        }
        assert_eq!(
            apply_mode_for_key("plugins.telegram.enabled"),
            Some(ApplyMode::Live)
        );
        assert_eq!(
            apply_mode_for_key("runtime.action_timeout_ms"),
            Some(ApplyMode::RestartRequired)
        );
    }

    #[test]
    fn every_setting_descriptor_matches_valve_security_sensitivity_classification() {
        let schema = config_schema();
        assert!(!schema.settings.is_empty());

        for desc in &schema.settings {
            assert_eq!(
                desc.security_sensitive,
                monoharness_valve::is_security_sensitive_config_key(&desc.key),
                "SettingDescriptor.security_sensitive drift on '{}'",
                desc.key
            );
            if matches!(desc.kind, SettingKind::Secret { .. }) {
                assert!(
                    desc.security_sensitive,
                    "Secret setting '{}' MUST be marked security_sensitive",
                    desc.key
                );
            }
        }
    }

    #[test]
    fn synthetic_json_schema_struct_is_autodiscovered_without_manual_registration() {
        #[derive(Serialize, JsonSchema)]
        #[serde(rename_all = "snake_case")]
        #[allow(dead_code)]
        enum SampleMode {
            /// # Fast
            /// Prioritize low latency.
            Fast,
            /// # Accurate
            /// Prioritize thoroughness.
            Accurate,
        }

        #[derive(Serialize, JsonSchema)]
        struct SampleConfig {
            /// # Auto Mode
            /// Controls synthetic execution mode.
            #[schemars(extend("x-tier" = "primary", "x-apply" = "live"))]
            mode: SampleMode,
            /// # Retry Count
            /// Bounded retry count.
            #[schemars(range(min = 1, max = 5))]
            retries: u32,
            /// # Optional Note
            /// Optional user note.
            note: Option<String>,
        }

        let defaults = serde_json::to_value(SampleConfig {
            mode: SampleMode::Fast,
            retries: 3,
            note: None,
        })
        .expect("serialize sample");
        let descs = descriptors_from_json_schema(
            &schemars::schema_for!(SampleConfig),
            &defaults,
            &SchemaWalkOptions {
                key_prefix: Some("sample".to_owned()),
                default_section: Some("sample".to_owned()),
                compute_security_sensitive: false,
                ..SchemaWalkOptions::default()
            },
        );
        assert_eq!(descs.len(), 3);
        let mode = descs.iter().find(|d| d.key == "sample.mode").expect("mode");
        assert_eq!(mode.label, "Auto Mode");
        assert_eq!(mode.tier, SettingTier::Primary);
        assert_eq!(mode.apply_mode, ApplyMode::Live);
        assert_eq!(mode.default_value, Some(json!("fast")));
        assert!(matches!(mode.kind, SettingKind::Enum { ref options } if options.len() == 2));

        let retries = descs
            .iter()
            .find(|d| d.key == "sample.retries")
            .expect("retries");
        // Fail-safe defaults when x-tier / x-apply are omitted:
        assert_eq!(retries.tier, SettingTier::Advanced);
        assert_eq!(retries.apply_mode, ApplyMode::RestartRequired);
        assert_eq!(
            retries.kind,
            SettingKind::Number {
                min: 1.0,
                max: 5.0,
                is_float: false,
            }
        );

        let note = descs.iter().find(|d| d.key == "sample.note").expect("note");
        assert!(note.optional);
        assert_eq!(note.default_value, None);
    }
}
