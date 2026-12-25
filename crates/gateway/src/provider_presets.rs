//! Provider presets as data: [`provider_presets`] loads the embedded
//! `provider_presets.toml`, and the `add_*` / `set_*` helpers edit a registry
//! document with `toml_edit` so existing content and comments survive.
//! No provider-specific logic lives here; a preset is only field values.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Deserialize;
use toml_edit::{DocumentMut, Item, Table, value};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Writes `content` to `path` atomically: a temp file in the same directory is
/// synced and then renamed over `path`, so a crash mid-write never leaves a
/// truncated registry. The temp file is removed on failure; an existing
/// file's permissions are carried over.
pub fn write_file_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("registry.toml");
    let tmp = path.with_file_name(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        drop(file);
        if let Ok(metadata) = std::fs::metadata(path) {
            let _ = std::fs::set_permissions(&tmp, metadata.permissions());
        }
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

const PRESETS_TOML: &str = include_str!("provider_presets.toml");

/// Retry policy written into a preset's `[providers.<id>.retry]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetRetry {
    pub max_retries: u32,
    pub backoff_base_ms: u64,
    pub honor_x_should_retry: bool,
    pub honor_retry_after: bool,
}

/// One provider preset: everything a `[providers.<id>]` table needs, plus
/// preset-only fields (`display_name`, `discovery`, `key_header`,
/// `extra_headers`, `discovery_url`, `model_id_prefix`, `recommended_models`,
/// `local`, `key_url`)
/// that are never written to the registry. `api_key_env: None` means the
/// provider is keyless (`keyless = true` in the registry).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderPreset {
    pub id: String,
    pub display_name: String,
    pub dialect: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key_env: Option<String>,
    pub nested_reasoning: bool,
    pub response_format: bool,
    pub named_tool_choice: bool,
    pub parallel_tool_calls: bool,
    #[serde(default)]
    pub output_limit_param: Option<String>,
    #[serde(default)]
    pub omit_output_limit_for_reasoning: bool,
    pub retry: PresetRetry,
    #[serde(default)]
    pub discovery: Option<String>,
    #[serde(default)]
    pub key_header: Option<String>,
    #[serde(default)]
    pub extra_headers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub discovery_url: Option<String>,
    #[serde(default)]
    pub model_id_prefix: Option<String>,
    /// Models the connect step tries first, in order.
    #[serde(default)]
    pub recommended_models: Vec<String>,
    /// A server on this computer that setup may look for on its loopback address.
    #[serde(default)]
    pub local: bool,
    /// Page where a person creates a key.
    #[serde(default)]
    pub key_url: Option<String>,
}

impl ProviderPreset {
    /// `true` when the provider needs no API key.
    #[must_use]
    pub const fn keyless(&self) -> bool {
        self.api_key_env.is_none()
    }
}

#[derive(Deserialize)]
struct PresetsFile {
    preset: Vec<ProviderPreset>,
}

/// Every embedded preset, in file order.
#[must_use]
pub fn provider_presets() -> Vec<ProviderPreset> {
    toml_edit::de::from_str::<PresetsFile>(PRESETS_TOML)
        .expect("embedded provider presets.toml must parse")
        .preset
}

/// The preset for `id`, when one exists.
#[must_use]
pub fn find_provider_preset(id: &str) -> Option<ProviderPreset> {
    provider_presets().into_iter().find(|p| p.id == id)
}

/// `[providers.<id>]` table for `preset` (without `display_name`).
#[must_use]
pub fn preset_table(preset: &ProviderPreset) -> Table {
    let mut t = Table::new();
    if preset.display_name != preset.id {
        t.insert("display_name", value(preset.display_name.as_str()));
    }
    t.insert("dialect", value(preset.dialect.as_str()));
    t.insert("base_url", value(preset.base_url.as_str()));
    match &preset.api_key_env {
        Some(env) => {
            t.insert("api_key_env", value(env.as_str()));
        }
        None => {
            t.insert("keyless", value(true));
        }
    }
    t.insert("nested_reasoning", value(preset.nested_reasoning));
    t.insert("response_format", value(preset.response_format));
    t.insert("named_tool_choice", value(preset.named_tool_choice));
    t.insert("parallel_tool_calls", value(preset.parallel_tool_calls));
    if let Some(param) = &preset.output_limit_param {
        t.insert("output_limit_param", value(param.as_str()));
    }
    if preset.omit_output_limit_for_reasoning {
        t.insert("omit_output_limit_for_reasoning", value(true));
    }
    let mut retry = Table::new();
    retry.insert("max_retries", value(i64::from(preset.retry.max_retries)));
    retry.insert(
        "backoff_base_ms",
        value(i64::try_from(preset.retry.backoff_base_ms).unwrap_or(i64::MAX)),
    );
    retry.insert(
        "honor_x_should_retry",
        value(preset.retry.honor_x_should_retry),
    );
    retry.insert("honor_retry_after", value(preset.retry.honor_retry_after));
    t.insert("retry", Item::Table(retry));
    t
}

/// Inserts `[providers.<id>]` for `preset` into `doc`, keeping everything else.
/// Errs when the provider already exists in `doc`.
pub fn add_preset_to_document(
    doc: &mut DocumentMut,
    preset: &ProviderPreset,
) -> Result<(), String> {
    if !doc.get("providers").is_some_and(Item::is_table_like) {
        let mut providers = Table::new();
        providers.set_implicit(true);
        doc.insert("providers", Item::Table(providers));
    }
    let providers = doc
        .get_mut("providers")
        .and_then(Item::as_table_like_mut)
        .ok_or("registry providers is not a table")?;
    if providers.get(preset.id.as_str()).is_some() {
        return Err(format!("provider '{}' already exists", preset.id));
    }
    providers.insert(preset.id.as_str(), Item::Table(preset_table(preset)));
    Ok(())
}

/// Sets `enabled` on `[providers.<id>]` in `doc`. Errs when the provider table
/// is absent or not a table.
pub fn set_provider_enabled_in_document(
    doc: &mut DocumentMut,
    provider_id: &str,
    enabled: bool,
) -> Result<(), String> {
    let table = doc
        .get_mut("providers")
        .and_then(Item::as_table_like_mut)
        .and_then(|providers| providers.get_mut(provider_id))
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| format!("unknown provider '{provider_id}'"))?;
    table.insert("enabled", value(enabled));
    Ok(())
}

/// Derives a valid, deterministic alias for `(provider_id, model_id)`.
#[must_use]
pub fn derive_model_alias(provider_id: &str, model_id: &str) -> String {
    let slug = |raw: &str| {
        let mut out = String::with_capacity(raw.len());
        let mut last_dash = false;
        for ch in raw.chars() {
            let low = ch.to_ascii_lowercase();
            if low.is_ascii_lowercase() || low.is_ascii_digit() || matches!(low, '.' | '_') {
                out.push(low);
                last_dash = false;
            } else if !last_dash && !out.is_empty() {
                out.push('-');
                last_dash = true;
            }
        }
        out.trim_matches(['-', '.', '_']).to_owned()
    };
    let p = slug(provider_id);
    let m = slug(model_id);
    let p = if p.is_empty() { "provider" } else { p.as_str() };
    let m = if m.is_empty() { "model" } else { m.as_str() };
    format!("{p}.{m}")
}

/// Inserts a new immutable `[models."<alias>"]` entry into `doc`, keeping everything else.
/// Errs when the provider is missing or the alias already exists.
pub fn add_model_alias_to_document(
    doc: &mut DocumentMut,
    alias: &str,
    display_name: &str,
    provider_id: &str,
    upstream_model: &str,
    efforts: Option<&[String]>,
    meta: &monoharness_reason::DiscoveredModel,
) -> Result<(), String> {
    let provider_exists = doc
        .get("providers")
        .and_then(Item::as_table_like)
        .and_then(|providers| providers.get(provider_id))
        .is_some();
    if !provider_exists {
        return Err(format!("unknown provider '{provider_id}'"));
    }
    if !doc.get("models").is_some_and(Item::is_table_like) {
        let mut models = Table::new();
        models.set_implicit(true);
        doc.insert("models", Item::Table(models));
    }
    let models = doc
        .get_mut("models")
        .and_then(Item::as_table_like_mut)
        .ok_or("registry models is not a table")?;
    if models.get(alias).is_some() {
        return Err(format!("model alias '{alias}' already exists"));
    }
    let mut table = Table::new();
    table.insert("display_name", value(display_name));
    let mut route = toml_edit::InlineTable::new();
    route.insert("provider", provider_id.into());
    route.insert("model", upstream_model.into());
    let mut routes = toml_edit::Array::new();
    routes.push(route);
    table.insert("routes", value(routes));
    if let Some(levels) = efforts.filter(|e| !e.is_empty()) {
        let mut arr = toml_edit::Array::new();
        for level in levels {
            arr.push(level.as_str());
        }
        table.insert("efforts", value(arr));
    }
    if let Some(max_out) = meta.effective_max_output_tokens() {
        table.insert("max_output", value(i64::from(max_out)));
    }
    if let Some(window) = meta.context_window.and_then(|w| i64::try_from(w).ok()) {
        table.insert("context_window", value(window));
    }
    if let Some(price) = meta.price {
        let mut costs = toml_edit::InlineTable::new();
        costs.insert("input", price.input.into());
        if let Some(cached) = price.cached_input {
            costs.insert("cached_input", cached.into());
        }
        costs.insert("output", price.output.into());
        table.insert("price", value(costs));
    }
    if let Some(reasoning) = meta.supports_reasoning {
        let mut caps = toml_edit::InlineTable::new();
        caps.insert("reasoning", reasoning.into());
        table.insert("capabilities", value(caps));
    }
    models.insert(alias, Item::Table(table));
    Ok(())
}

/// Retires or re-activates `[models."<alias>"]` in `doc` without deleting it
/// (preserving alias immutability with `models.lock`).
pub fn set_model_retired_in_document(
    doc: &mut DocumentMut,
    alias: &str,
    retired: bool,
    message: Option<&str>,
) -> Result<(), String> {
    let table = doc
        .get_mut("models")
        .and_then(Item::as_table_like_mut)
        .and_then(|models| models.get_mut(alias))
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| format!("unknown model alias '{alias}'"))?;
    if retired {
        table.insert("retired", value(true));
        table.insert(
            "retired_message",
            value(message.unwrap_or("Disabled in settings")),
        );
    } else {
        table.remove("retired");
        table.remove("retired_message");
    }
    Ok(())
}

/// A user-supplied custom provider (`POST /api/providers` `{custom}`).
/// Behaviour flags default to `false`; the retry policy is the preset default.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomProvider {
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    pub dialect: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub nested_reasoning: bool,
    #[serde(default)]
    pub response_format: bool,
    #[serde(default)]
    pub named_tool_choice: bool,
    #[serde(default)]
    pub parallel_tool_calls: bool,
    #[serde(default)]
    pub output_limit_param: Option<String>,
    #[serde(default)]
    pub omit_output_limit_for_reasoning: bool,
}

/// `https://` anywhere, or `http://` only for loopback hosts. A URL with
/// userinfo (`user@host`) is refused, so `http://127.0.0.1@other` cannot pass.
fn base_url_ok(url: &str) -> bool {
    if url.trim() != url || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    let hostport = rest.split(['/', '?', '#']).next().unwrap_or("");
    if hostport.contains('@') {
        return false;
    }
    let host = if hostport.starts_with('[') {
        match hostport.find(']') {
            Some(end) => &hostport[1..end],
            None => return false,
        }
    } else {
        hostport.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return false;
    }
    match scheme {
        "https" => true,
        "http" => matches!(
            host.to_ascii_lowercase().as_str(),
            "127.0.0.1" | "localhost" | "::1"
        ),
        _ => false,
    }
}

/// Validates a custom provider and turns it into the preset table the add
/// path writes. The key rule matches `secrets.set` and is checked here,
/// before anything is written.
pub fn validate_custom_provider(spec: &CustomProvider) -> Result<ProviderPreset, String> {
    if spec.id.is_empty()
        || !spec
            .id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(format!(
            "invalid provider id '{}': use lowercase letters, digits and '-'",
            spec.id
        ));
    }
    if !matches!(
        spec.dialect.as_str(),
        "openai_chat" | "messages_api" | "generate_content_api"
    ) {
        return Err(format!(
            "invalid dialect '{}': expected openai_chat, messages_api or generate_content_api",
            spec.dialect
        ));
    }
    if !base_url_ok(&spec.base_url) {
        return Err(format!(
            "invalid base_url '{}': use https:// (http:// only for loopback 127.0.0.1, localhost or ::1)",
            spec.base_url
        ));
    }
    let api_key_env = spec
        .api_key_env
        .as_deref()
        .map(str::trim)
        .filter(|env| !env.is_empty());
    if let Some(env) = spec.api_key_env.as_deref()
        && (env.trim().is_empty() || env.chars().any(|c| c.is_control() || c.is_whitespace()))
    {
        return Err("api_key_env must be a non-empty single token".to_owned());
    }
    if let Some(key) = &spec.api_key {
        let key = key.trim();
        if key.is_empty() || key.chars().any(char::is_control) {
            return Err("api_key must be a non-empty single line".to_owned());
        }
        if api_key_env.is_none() {
            return Err("api_key requires api_key_env".to_owned());
        }
    }
    let display_name = spec
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(spec.id.as_str())
        .to_owned();
    Ok(ProviderPreset {
        id: spec.id.clone(),
        display_name,
        dialect: spec.dialect.clone(),
        base_url: spec.base_url.clone(),
        api_key_env: api_key_env.map(ToOwned::to_owned),
        nested_reasoning: spec.nested_reasoning,
        response_format: spec.response_format,
        named_tool_choice: spec.named_tool_choice,
        parallel_tool_calls: spec.parallel_tool_calls,
        output_limit_param: spec.output_limit_param.clone(),
        omit_output_limit_for_reasoning: spec.omit_output_limit_for_reasoning,
        retry: PresetRetry {
            max_retries: 2,
            backoff_base_ms: 500,
            honor_x_should_retry: true,
            honor_retry_after: true,
        },
        discovery: None,
        key_header: None,
        extra_headers: None,
        discovery_url: None,
        model_id_prefix: None,
        recommended_models: Vec::new(),
        local: false,
        key_url: None,
    })
}
