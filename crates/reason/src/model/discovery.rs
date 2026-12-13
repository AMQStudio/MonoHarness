//! Blocking model discovery per provider, with a per-provider JSON cache.
//!
//! Modes are named by mechanism (see [`DiscoveryMode`]); header names, URLs and id prefixes
//! come from the catalog entry.

use core::fmt;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::blocking::{Client, RequestBuilder};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::catalog::{CatalogEntry, DiscoveryMode};
use crate::secrets::{SecretString, redact_secrets};

/// Whole-request timeout for discovery calls.
pub const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);

const MAX_PAGES: usize = 10;

/// One discovered model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u64>,
    /// USD per million input tokens, when the provider lists prices (when listed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_in_per_mtok: Option<f64>,
    /// USD per million output tokens, when the provider lists prices (when listed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_out_per_mtok: Option<f64>,
    /// Explicit reasoning effort levels advertised by the provider `/models` payload, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supported_efforts: Option<Vec<String>>,
    /// Whether the provider `/models` payload explicitly indicates reasoning/thinking support.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_reasoning: Option<bool>,
}

impl ModelInfo {
    fn bare(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            display_name: None,
            context_length: None,
            price_in_per_mtok: None,
            price_out_per_mtok: None,
            supported_efforts: None,
            supports_reasoning: None,
        }
    }
}

/// A model list plus when it was fetched.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelList {
    pub models: Vec<ModelInfo>,
    /// Unix epoch milliseconds of the successful fetch that produced `models`.
    pub fetched_at_ms: u64,
    /// `true` when this came from the cache because a refresh failed.
    #[serde(default)]
    pub stale: bool,
}

/// Discovery failure (never contains the API key).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryError {
    /// The entry has `discovery = "none"`.
    Unsupported,
    /// A key is required but none was supplied.
    MissingKey,
    /// The entry has no base URL (e.g. `custom` without an override).
    NoBaseUrl,
    /// Transport failure (connect, timeout, ...).
    Network(String),
    /// Non-success HTTP status.
    Http { status: u16, detail: String },
    /// Body was not the expected JSON shape.
    Parse(String),
}

impl fmt::Display for DiscoveryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => f.write_str("provider does not support model discovery"),
            Self::MissingKey => f.write_str("an API key is required to list models"),
            Self::NoBaseUrl => f.write_str("no base URL configured"),
            Self::Network(d) => write!(f, "network error: {d}"),
            Self::Http { status, detail } => write!(f, "HTTP {status}: {detail}"),
            Self::Parse(d) => write!(f, "unexpected model list: {d}"),
        }
    }
}

impl std::error::Error for DiscoveryError {}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn scrub(text: &str, key: Option<&SecretString>) -> String {
    let secrets: Vec<&SecretString> = key.into_iter().collect();
    redact_secrets(text, &secrets)
}

fn send(req: RequestBuilder, key: Option<&SecretString>) -> Result<(u16, String), DiscoveryError> {
    let resp = req.send().map_err(|e| {
        // `without_url` keeps a query-string key out of the message.
        DiscoveryError::Network(scrub(&e.without_url().to_string(), key))
    })?;
    let status = resp.status().as_u16();
    let body = resp
        .text()
        .map_err(|e| DiscoveryError::Network(scrub(&e.without_url().to_string(), key)))?;
    if !(200..300).contains(&status) {
        let mut detail = scrub(&body, key);
        detail.truncate(
            detail
                .char_indices()
                .nth(300)
                .map_or(detail.len(), |(i, _)| i),
        );
        return Err(DiscoveryError::Http { status, detail });
    }
    Ok((status, body))
}

fn json_f64(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn parse_openai_models(body: &str) -> Result<Vec<ModelInfo>, DiscoveryError> {
    let root: Value =
        serde_json::from_str(body).map_err(|e| DiscoveryError::Parse(e.to_string()))?;
    let data = root
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| root.as_array())
        .ok_or_else(|| DiscoveryError::Parse("missing 'data' array".to_owned()))?;
    let mut out = Vec::with_capacity(data.len());
    for item in data {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        let mut info = ModelInfo::bare(id);
        info.display_name = item
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| *n != id)
            .map(str::to_owned);
        info.context_length = item.get("context_length").and_then(Value::as_u64);
        if let Some(p) = item.get("pricing") {
            // Listed prices are USD per token (strings); store per million tokens.
            info.price_in_per_mtok = json_f64(p.get("prompt")).map(|v| v * 1_000_000.0);
            info.price_out_per_mtok = json_f64(p.get("completion")).map(|v| v * 1_000_000.0);
        }
        // Extract explicit effort levels or reasoning capability flags if advertised by /models.
        if let Some(opts) = item.get("reasoning_options").and_then(Value::as_array) {
            let levels = extract_reasoning_options_efforts(opts);
            if !levels.is_empty() {
                info.supported_efforts = Some(levels);
                info.supports_reasoning = Some(true);
            }
        }
        if info.supported_efforts.is_none() {
            for key in [
                "supported_reasoning_efforts",
                "reasoning_efforts",
                "effort_levels",
            ] {
                if let Some(arr) = item.get(key).and_then(Value::as_array) {
                    let levels =
                        normalize_effort_strings(arr.iter().filter_map(Value::as_str), false);
                    if !levels.is_empty() {
                        info.supported_efforts = Some(levels);
                        info.supports_reasoning = Some(true);
                        break;
                    }
                }
            }
        }
        if info.supports_reasoning.is_none() {
            if let Some(b) = item
                .get("reasoning")
                .or_else(|| item.get("thinking"))
                .and_then(Value::as_bool)
            {
                info.supports_reasoning = Some(b);
            } else if let Some(params) = item.get("supported_parameters").and_then(Value::as_array)
            {
                let has_r = params.iter().any(|p| {
                    matches!(
                        p.as_str(),
                        Some("reasoning" | "reasoning_effort" | "include_reasoning")
                    )
                });
                info.supports_reasoning = Some(has_r);
            }
        }
        out.push(info);
    }
    Ok(out)
}

fn base_for(entry: &CatalogEntry, base_override: Option<&str>) -> Result<String, DiscoveryError> {
    let base = entry.effective_base_url(base_override);
    if base.is_empty() {
        return Err(DiscoveryError::NoBaseUrl);
    }
    Ok(base)
}

fn require_key<'a>(
    entry: &CatalogEntry,
    key: Option<&'a SecretString>,
) -> Result<Option<&'a SecretString>, DiscoveryError> {
    match key {
        Some(k) if !k.is_empty() => Ok(Some(k)),
        _ if entry.keyless => Ok(None),
        _ => Err(DiscoveryError::MissingKey),
    }
}

/// Lists models for `entry` over the network (blocking, 10 s timeout).
///
/// `base_url_override` replaces the catalog base URL (as in `[model.provider_options]`).
pub fn list_models(
    entry: &CatalogEntry,
    key: Option<&SecretString>,
    base_url_override: Option<&str>,
) -> Result<Vec<ModelInfo>, DiscoveryError> {
    let client = Client::builder()
        .timeout(DISCOVERY_TIMEOUT)
        .build()
        .map_err(|e| DiscoveryError::Network(e.to_string()))?;
    match entry.discovery {
        DiscoveryMode::None => Err(DiscoveryError::Unsupported),
        DiscoveryMode::ModelsList => {
            let base = base_for(entry, base_url_override)?;
            // Keyless local servers and public lists (when listed) work without a key.
            let key = key.filter(|k| !k.is_empty());
            let mut req = client.get(format!("{base}/models"));
            if let Some(k) = key {
                let clean = k.expose().trim();
                if !clean.is_empty() {
                    req = req.bearer_auth(clean);
                }
            }
            let (_, body) = send(req, key)?;
            parse_openai_models(&body)
        }
        DiscoveryMode::ModelsListHeaderKey => {
            let base = base_for(entry, base_url_override)?;
            let key = require_key(entry, key)?;
            let mut out: Vec<ModelInfo> = Vec::new();
            let mut after: Option<String> = None;
            for _ in 0..MAX_PAGES {
                let mut url = format!("{base}/models?limit=1000");
                if let Some(a) = &after {
                    url.push_str("&after_id=");
                    url.push_str(a);
                }
                let mut req = client.get(url);
                for (hk, hv) in &entry.extra_headers {
                    req = req.header(hk.as_str(), hv.as_str());
                }
                if let (Some(k), Some(h)) = (key, entry.key_header.as_deref()) {
                    req = req.header(h, k.expose());
                }
                let (_, body) = send(req, key)?;
                let root: Value = serde_json::from_str(&body)
                    .map_err(|e| DiscoveryError::Parse(e.to_string()))?;
                let data = root
                    .get("data")
                    .and_then(Value::as_array)
                    .ok_or_else(|| DiscoveryError::Parse("missing 'data' array".to_owned()))?;
                for item in data {
                    let Some(id) = item.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let mut info = ModelInfo::bare(id);
                    info.display_name = item
                        .get("display_name")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    info.context_length = item.get("max_input_tokens").and_then(Value::as_u64);
                    out.push(info);
                }
                let more = root
                    .get("has_more")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                after = root
                    .get("last_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if !more || after.is_none() {
                    break;
                }
            }
            Ok(out)
        }
        DiscoveryMode::NativeModelsListQueryKey => {
            let key = require_key(entry, key)?;
            // The catalog base is the compat path; the native list lives one level up.
            let override_base = entry.effective_base_url(base_url_override);
            let base = if base_url_override.is_some_and(|b| !b.trim().is_empty()) {
                override_base
                    .strip_suffix("/openai")
                    .unwrap_or(&override_base)
                    .to_owned()
            } else {
                entry
                    .discovery_url
                    .as_deref()
                    .map_or(override_base, |u| u.trim_end_matches('/').to_owned())
            };
            if base.is_empty() {
                return Err(DiscoveryError::NoBaseUrl);
            }
            let mut out: Vec<ModelInfo> = Vec::new();
            let mut token: Option<String> = None;
            for _ in 0..MAX_PAGES {
                let mut url = reqwest::Url::parse(&format!("{base}/models"))
                    .map_err(|e| DiscoveryError::Parse(format!("invalid base URL: {e}")))?;
                {
                    let mut q = url.query_pairs_mut();
                    q.append_pair("pageSize", "1000");
                    if let Some(k) = key {
                        q.append_pair("key", k.expose());
                    }
                    if let Some(t) = &token {
                        q.append_pair("pageToken", t);
                    }
                }
                let req = client.get(url);
                let (_, body) = send(req, key)?;
                let root: Value = serde_json::from_str(&body)
                    .map_err(|e| DiscoveryError::Parse(e.to_string()))?;
                let data = root
                    .get("models")
                    .and_then(Value::as_array)
                    .ok_or_else(|| DiscoveryError::Parse("missing 'models' array".to_owned()))?;
                for item in data {
                    let Some(name) = item.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    // Keep chat-capable models only when the method list is present.
                    if let Some(methods) = item
                        .get("supportedGenerationMethods")
                        .and_then(Value::as_array)
                        && !methods
                            .iter()
                            .any(|m| m.as_str() == Some("generateContent"))
                    {
                        continue;
                    }
                    let id = entry
                        .model_id_prefix
                        .as_deref()
                        .and_then(|p| name.strip_prefix(p))
                        .unwrap_or(name);
                    let mut info = ModelInfo::bare(id);
                    info.display_name = item
                        .get("displayName")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    info.context_length = item.get("inputTokenLimit").and_then(Value::as_u64);
                    if let Some(thinking) = item.get("thinking").and_then(Value::as_bool) {
                        info.supports_reasoning = Some(thinking);
                    }
                    out.push(info);
                }
                token = root
                    .get("nextPageToken")
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned);
                if token.is_none() {
                    break;
                }
            }
            Ok(out)
        }
    }
}

fn cache_path(dir: &Path, provider_id: &str) -> PathBuf {
    let safe: String = provider_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    dir.join(format!("{safe}.json"))
}

/// Reads the cached list for `provider_id` from `cache_dir`, if any (`stale` is always `false`).
#[must_use]
pub fn read_cache(cache_dir: &Path, provider_id: &str) -> Option<ModelList> {
    let raw = std::fs::read_to_string(cache_path(cache_dir, provider_id)).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_cache(cache_dir: &Path, provider_id: &str, list: &ModelList) {
    if std::fs::create_dir_all(cache_dir).is_err() {
        return;
    }
    if let Ok(raw) = serde_json::to_string(list) {
        let _ = std::fs::write(cache_path(cache_dir, provider_id), raw);
    }
}

/// Public live model-capabilities registry URL (used for auto-discovering model reasoning
/// effort levels when a provider's `/models` endpoint omits them).
pub const MODELS_DEV_URL: &str = "https://models.dev/api.json";

/// Cache TTL for the compact extracted effort registry (`24 hours`).
pub const MODELS_DEV_CACHE_TTL_MS: u64 = 24 * 60 * 60 * 1_000;

/// Compact per-model reasoning/effort capability record extracted from `models.dev/api.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelEffortMeta {
    pub supports_reasoning: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
}

/// Compact local cache of auto-discovered model reasoning efforts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffortRegistry {
    pub fetched_at_ms: u64,
    /// Exact `"{provider_id}/{normalized_model_id}"` entries.
    #[serde(default)]
    pub by_provider_model: BTreeMap<String, ModelEffortMeta>,
    /// Consensus entries keyed by normalized bare model id (for custom/proxy providers).
    #[serde(default)]
    pub by_model: BTreeMap<String, ModelEffortMeta>,
}

fn normalize_effort_strings<'a>(
    raw: impl IntoIterator<Item = &'a str>,
    include_toggle_off: bool,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push_unique = |buf: &mut Vec<String>, s: &str| {
        if !buf.iter().any(|x| x == s) {
            buf.push(s.to_owned());
        }
    };
    if include_toggle_off {
        push_unique(&mut out, "off");
    }
    for s in raw {
        let low = s.trim().to_ascii_lowercase();
        let canonical = match low.as_str() {
            "none" | "off" => Some("off"),
            "minimal" => Some("minimal"),
            "low" => Some("low"),
            "medium" => Some("medium"),
            "high" => Some("high"),
            "xhigh" | "x-high" | "extra_high" => Some("xhigh"),
            "max" => Some("max"),
            // `default` is represented by MonoHarness's built-in `auto` choice.
            _ => None,
        };
        if let Some(c) = canonical {
            push_unique(&mut out, c);
        }
    }
    // Canonical low-to-high display order.
    let order = |s: &str| -> u8 {
        match s {
            "off" => 0,
            "minimal" => 1,
            "low" => 2,
            "medium" => 3,
            "high" => 4,
            "xhigh" => 5,
            "max" => 6,
            _ => 7,
        }
    };
    out.sort_by_key(|s| order(s));
    out
}

fn extract_reasoning_options_efforts(opts: &[Value]) -> Vec<String> {
    let mut has_toggle = false;
    let mut raw_vals: Vec<&str> = Vec::new();
    for item in opts {
        let Some(kind) = item.get("type").and_then(Value::as_str) else {
            continue;
        };
        if kind == "toggle" {
            has_toggle = true;
        } else if kind == "effort"
            && let Some(vals) = item.get("values").and_then(Value::as_array)
        {
            for v in vals {
                if let Some(s) = v.as_str() {
                    raw_vals.push(s);
                }
            }
        }
    }
    if raw_vals.is_empty() && has_toggle {
        return vec!["off".to_owned(), "high".to_owned()];
    }
    normalize_effort_strings(raw_vals, has_toggle)
}

fn normalize_bare_model_id(raw: &str) -> String {
    let low = raw.trim().to_ascii_lowercase();
    let no_org = low.rsplit('/').next().unwrap_or(&low);
    let no_prefix = no_org.strip_prefix("hf:").unwrap_or(no_org);
    no_prefix.split(':').next().unwrap_or(no_prefix).to_owned()
}

fn strip_date_or_build_suffix(bare: &str) -> Option<&str> {
    let (head, tail) = bare.rsplit_once('-')?;
    if !head.is_empty()
        && (tail.len() == 4 || tail.len() == 8)
        && tail.chars().all(|c| c.is_ascii_digit())
    {
        Some(head)
    } else {
        None
    }
}

/// Parses a `models.dev/api.json` payload into a compact [`EffortRegistry`].
pub fn parse_models_dev_registry(
    body: &str,
    fetched_at_ms: u64,
) -> Result<EffortRegistry, DiscoveryError> {
    let root: Value =
        serde_json::from_str(body).map_err(|e| DiscoveryError::Parse(e.to_string()))?;
    let Some(providers_obj) = root.as_object() else {
        return Err(DiscoveryError::Parse(
            "expected top-level JSON object".to_owned(),
        ));
    };

    #[derive(Default)]
    struct EffortVoteTally {
        efforts: BTreeMap<Vec<String>, u32>,
        reasoning_yes: u32,
        reasoning_no: u32,
    }

    let mut by_provider_model: BTreeMap<String, ModelEffortMeta> = BTreeMap::new();
    let mut votes: BTreeMap<String, EffortVoteTally> = BTreeMap::new();

    for (pid, pval) in providers_obj {
        let Some(models_obj) = pval.get("models").and_then(Value::as_object) else {
            continue;
        };
        let pid_low = pid.trim().to_ascii_lowercase();
        for (mid, mval) in models_obj {
            let reasoning = mval.get("reasoning").and_then(Value::as_bool);
            let efforts = mval
                .get("reasoning_options")
                .and_then(Value::as_array)
                .map(|opts| extract_reasoning_options_efforts(opts))
                .unwrap_or_default();
            if reasoning.is_none() && efforts.is_empty() {
                continue;
            }
            let supports_reasoning = reasoning.unwrap_or(!efforts.is_empty());
            let bare = normalize_bare_model_id(mid);
            if bare.is_empty() {
                continue;
            }
            let meta = ModelEffortMeta {
                supports_reasoning,
                efforts: efforts.clone(),
            };
            by_provider_model.insert(format!("{pid_low}/{bare}"), meta);

            let entry = votes.entry(bare).or_default();
            if supports_reasoning {
                entry.reasoning_yes = entry.reasoning_yes.saturating_add(1);
            } else {
                entry.reasoning_no = entry.reasoning_no.saturating_add(1);
            }
            if !efforts.is_empty() {
                *entry.efforts.entry(efforts).or_insert(0) += 1;
            }
        }
    }

    let mut by_model: BTreeMap<String, ModelEffortMeta> = BTreeMap::new();
    for (bare, tally) in votes {
        let best_efforts = tally
            .efforts
            .into_iter()
            .max_by(|(e1, c1), (e2, c2)| c1.cmp(c2).then_with(|| e1.len().cmp(&e2.len())))
            .map(|(e, _)| e)
            .unwrap_or_default();
        let supports_reasoning =
            !best_efforts.is_empty() || tally.reasoning_yes >= tally.reasoning_no;
        by_model.insert(
            bare,
            ModelEffortMeta {
                supports_reasoning,
                efforts: best_efforts,
            },
        );
    }

    Ok(EffortRegistry {
        fetched_at_ms,
        by_provider_model,
        by_model,
    })
}

/// Looks up auto-discovered effort metadata for `(provider_id, model_id)` in `registry`.
#[must_use]
pub fn lookup_in_registry<'a>(
    registry: &'a EffortRegistry,
    provider_id: Option<&str>,
    model_id: &str,
) -> Option<&'a ModelEffortMeta> {
    let bare = normalize_bare_model_id(model_id);
    if bare.is_empty() {
        return None;
    }
    if let Some(pid) = provider_id {
        let pid_low = pid.trim().to_ascii_lowercase();
        if let Some(meta) = registry.by_provider_model.get(&format!("{pid_low}/{bare}"))
            && (!meta.efforts.is_empty() || !meta.supports_reasoning)
        {
            return Some(meta);
        }
    }
    if let Some(meta) = registry.by_model.get(&bare) {
        if !meta.efforts.is_empty() || !meta.supports_reasoning {
            return Some(meta);
        }
        // If exact id had `reasoning: true` without `reasoning_options`, try stripped date suffix.
        if let Some(base) = strip_date_or_build_suffix(&bare)
            && let Some(base_meta) = registry.by_model.get(base)
            && !base_meta.efforts.is_empty()
        {
            return Some(base_meta);
        }
        return Some(meta);
    }
    if let Some(base) = strip_date_or_build_suffix(&bare) {
        return registry.by_model.get(base);
    }
    None
}

fn effort_registry_cache_path(cache_dir: &Path) -> PathBuf {
    cache_dir.join("models_dev_efforts.json")
}

/// Reads the cached [`EffortRegistry`] from `cache_dir` (0 ms, no network).
#[must_use]
pub fn read_effort_registry_cache(cache_dir: &Path) -> Option<EffortRegistry> {
    let raw = std::fs::read_to_string(effort_registry_cache_path(cache_dir)).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Returns a fresh [`EffortRegistry`], fetching `https://models.dev/api.json` at most once per
/// 24 hours (unless `MONOHARNESS_DISABLE_MODELS_DEV=1`) and saving a compact extracted cache.
/// On network error, returns the previous cached registry if available.
#[must_use]
pub fn refresh_effort_registry_if_stale(cache_dir: &Path) -> Option<EffortRegistry> {
    let now = now_ms();
    let cached = read_effort_registry_cache(cache_dir);
    if let Some(ref reg) = cached
        && now.saturating_sub(reg.fetched_at_ms) < MODELS_DEV_CACHE_TTL_MS
    {
        return cached;
    }
    if std::env::var("MONOHARNESS_DISABLE_MODELS_DEV")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        return cached;
    }
    let client = Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .ok()?;
    let Ok(resp) = client.get(MODELS_DEV_URL).send() else {
        return cached;
    };
    if !resp.status().is_success() {
        return cached;
    }
    let Ok(body) = resp.text() else {
        return cached;
    };
    let Ok(reg) = parse_models_dev_registry(&body, now) else {
        return cached;
    };
    if std::fs::create_dir_all(cache_dir).is_ok()
        && let Ok(serialized) = serde_json::to_string(&reg)
    {
        let _ = std::fs::write(effort_registry_cache_path(cache_dir), serialized);
    }
    Some(reg)
}

fn is_loopback_base(url: &str) -> bool {
    let low = url.trim().to_ascii_lowercase();
    low.starts_with("http://127.0.0.1")
        || low.starts_with("http://localhost")
        || low.starts_with("http://[::1]")
}

fn enrich_models_from_registry(
    models: &mut [ModelInfo],
    provider_id: &str,
    registry: &EffortRegistry,
) {
    for m in models {
        if m.supported_efforts.is_some() {
            continue;
        }
        if let Some(meta) = lookup_in_registry(registry, Some(provider_id), &m.id) {
            if !meta.efforts.is_empty() {
                m.supported_efforts = Some(meta.efforts.clone());
            }
            if m.supports_reasoning.is_none() {
                m.supports_reasoning = Some(meta.supports_reasoning);
            }
        }
    }
}

/// Fetches the model list and refreshes the cache; on failure returns the cached list
/// (marked `stale`) together with the error. With no cache the list is empty.
pub fn list_models_cached(
    entry: &CatalogEntry,
    key: Option<&SecretString>,
    base_url_override: Option<&str>,
    cache_dir: &Path,
) -> (ModelList, Option<DiscoveryError>) {
    match list_models(entry, key, base_url_override) {
        Ok(mut models) => {
            let eff_base = entry.effective_base_url(base_url_override);
            let reg = if is_loopback_base(&eff_base) {
                read_effort_registry_cache(cache_dir)
            } else {
                refresh_effort_registry_if_stale(cache_dir)
            };
            if let Some(ref registry) = reg {
                enrich_models_from_registry(&mut models, &entry.id, registry);
            }
            let list = ModelList {
                models,
                fetched_at_ms: now_ms(),
                stale: false,
            };
            write_cache(cache_dir, &entry.id, &list);
            (list, None)
        }
        Err(err) => {
            let mut list = read_cache(cache_dir, &entry.id).unwrap_or(ModelList {
                models: Vec::new(),
                fetched_at_ms: 0,
                stale: true,
            });
            list.stale = true;
            (list, Some(err))
        }
    }
}
