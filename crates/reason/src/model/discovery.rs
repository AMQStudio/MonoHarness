//! OpenAI-compatible `/models` discovery with in-memory caching.
//!
//! Fetches `GET {base_url}/models` once per provider and caches the parsed per-model
//! effort lists and reasoning capabilities in memory until invalidated on registry reload.
//! Unknown response shapes or transport errors yield an empty map so callers fall back
//! cleanly to family/registry defaults.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::RwLock;
use tokio::time::Instant;

use super::registry::{Dialect, Price, ProviderDef};

/// Default HTTP timeout for a single provider `/models` discovery request.
pub const DEFAULT_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);

/// Per-model metadata extracted from a provider's `/models` response.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DiscoveredModel {
    pub id: String,
    /// Per-model reasoning effort levels advertised by the provider, when present.
    pub efforts: Option<Vec<String>>,
    /// Whether the provider advertised reasoning support, when present.
    pub supports_reasoning: Option<bool>,
    /// Provider-reported default max output tokens, when present.
    pub default_max_output_tokens: Option<u32>,
    /// Provider-reported maximum output tokens, when present.
    pub max_output_tokens: Option<u32>,
    /// How many tokens fit into one request, when present.
    pub context_window: Option<u64>,
    /// What it costs, when present.
    pub price: Option<Price>,
}

impl DiscoveredModel {
    /// Returns the preferred output-token limit advertised by the provider.
    ///
    /// Uses `default_max_output_tokens` when present (clamped to `max_output_tokens`
    /// if both are advertised), otherwise falls back to `max_output_tokens`.
    #[must_use]
    pub const fn effective_max_output_tokens(&self) -> Option<u32> {
        match (self.default_max_output_tokens, self.max_output_tokens) {
            (Some(d), Some(m)) => Some(if d <= m { d } else { m }),
            (Some(d), None) => Some(d),
            (None, Some(m)) => Some(m),
            (None, None) => None,
        }
    }
}

/// How long a listing counts as new. A provider that could not be read is asked again sooner.
const FRESH: Duration = Duration::from_secs(600);
const RETRY_AFTER: Duration = Duration::from_secs(30);

#[derive(Debug)]
struct Listing {
    ask_again: Instant,
    models: BTreeMap<String, DiscoveredModel>,
}

/// What each provider lists under `/models`, by provider id.
///
/// Cleared on registry reload, so that a new address or key counts at once.
#[derive(Debug)]
pub struct DiscoveryCache {
    client: reqwest::Client,
    entries: RwLock<BTreeMap<String, Listing>>,
}

impl Default for DiscoveryCache {
    fn default() -> Self {
        Self::new()
    }
}

impl DiscoveryCache {
    /// Creates an empty discovery cache with [`DEFAULT_DISCOVERY_TIMEOUT`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_timeout(DEFAULT_DISCOVERY_TIMEOUT)
    }

    /// Creates an empty discovery cache with a custom per-request timeout.
    #[must_use]
    pub fn with_timeout(timeout: Duration) -> Self {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            entries: RwLock::new(BTreeMap::new()),
        }
    }

    /// The models of a provider: those known when they are fresh, else asked for now. When the
    /// provider cannot be read, the ones known before stay, and it is left alone for a moment.
    pub async fn get_or_fetch(
        &self,
        provider: &ProviderDef,
        api_key: Option<&str>,
    ) -> BTreeMap<String, DiscoveredModel> {
        if let Some(known) = self.entries.read().await.get(&provider.id)
            && Instant::now() < known.ask_again
        {
            return known.models.clone();
        }
        let listed = list_models(
            &self.client,
            provider.dialect,
            &provider.base_url,
            api_key,
            &BTreeMap::new(),
        )
        .await
        .map(by_id)
        .unwrap_or_default();
        let mut entries = self.entries.write().await;
        let listing = if listed.is_empty() {
            Listing {
                ask_again: Instant::now() + RETRY_AFTER,
                models: entries
                    .remove(&provider.id)
                    .map(|known| known.models)
                    .unwrap_or_default(),
            }
        } else {
            Listing {
                ask_again: Instant::now() + FRESH,
                models: listed,
            }
        };
        let models = listing.models.clone();
        entries.insert(provider.id.clone(), listing);
        models
    }

    /// Synchronously returns a previously cached model entry without blocking.
    #[must_use]
    pub fn get_cached(&self, provider_id: &str, model_id: &str) -> Option<DiscoveredModel> {
        let guard = self.entries.try_read().ok()?;
        guard.get(provider_id)?.models.get(model_id).cloned()
    }

    /// Clears all cached provider discovery entries (called on registry reload).
    pub async fn clear(&self) {
        self.entries.write().await.clear();
    }
}

/// Why a provider's model listing could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelListError {
    /// The provider answered with a non-success HTTP status.
    Status { code: u16, body: String },
    /// No answer arrived in time.
    Timeout,
    /// The address could not be reached.
    Unreachable,
}

/// Asks a provider for its models, in the provider's own order. The key travels only in a
/// header; `extra_headers` come from the provider preset. An answer without a model list yields an empty vector.
///
/// # Errors
/// [`ModelListError`] when the provider refuses, times out or cannot be reached.
pub async fn list_models(
    client: &reqwest::Client,
    dialect: Dialect,
    base_url: &str,
    api_key: Option<&str>,
    extra_headers: &BTreeMap<String, String>,
) -> Result<Vec<DiscoveredModel>, ModelListError> {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(ModelListError::Unreachable);
    }
    // Without a size these two list only the first page.
    let page = match dialect {
        Dialect::OpenAiChat => "",
        Dialect::MessagesApi => "?limit=1000",
        Dialect::GenerateContentApi => "?pageSize=1000",
    };
    let mut req = client.get(format!("{base}/models{page}"));
    for (name, value) in extra_headers {
        req = req.header(name, value);
    }
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        req = match dialect {
            Dialect::OpenAiChat => req.bearer_auth(key),
            Dialect::MessagesApi => req.header("x-api-key", key),
            Dialect::GenerateContentApi => req.header("x-goog-api-key", key),
        };
    }
    let transport = |e: reqwest::Error| {
        if e.is_timeout() {
            ModelListError::Timeout
        } else {
            ModelListError::Unreachable
        }
    };
    let resp = req.send().await.map_err(transport)?;
    let status = resp.status();
    let body = resp.text().await.map_err(transport)?;
    if !status.is_success() {
        return Err(ModelListError::Status {
            code: status.as_u16(),
            body,
        });
    }
    Ok(parse_model_list(&body))
}

fn by_id(models: Vec<DiscoveredModel>) -> BTreeMap<String, DiscoveredModel> {
    models.into_iter().map(|m| (m.id.clone(), m)).collect()
}

/// Parses an OpenAI-compatible `/models` JSON body into a map keyed by model id.
///
/// Recognizes:
/// - `reasoning_efforts` (top-level or under `capabilities.reasoning_efforts`)
/// - `capabilities.reasoning`
/// - `supported_parameters` containing `"reasoning"` or `"reasoning_effort"`
///
/// Unknown JSON shapes return an empty map so callers fall back to family/registry defaults.
#[must_use]
pub fn parse_models_response(body: &str) -> BTreeMap<String, DiscoveredModel> {
    by_id(parse_model_list(body))
}

/// Like [`parse_models_response`], keeping the provider's order. Also reads the
/// `{"models": [{"name": "models/<id>"}]}` shape of the generate-content dialect.
fn parse_model_list(body: &str) -> Vec<DiscoveredModel> {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let Some(items) = value
        .get("data")
        .or_else(|| value.get("models"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(id) = item
            .get("id")
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
            .map(|id| id.strip_prefix("models/").unwrap_or(id))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        // The generate-content dialect also lists models that cannot chat.
        if item
            .get("supportedGenerationMethods")
            .and_then(Value::as_array)
            .is_some_and(|can| !can.iter().any(|m| m == "generateContent"))
        {
            continue;
        }
        let mut efforts = extract_string_list(item.get("reasoning_efforts"))
            .or_else(|| {
                extract_string_list(
                    item.get("capabilities")
                        .and_then(|c| c.get("reasoning_efforts")),
                )
            })
            .or_else(|| supported_efforts(item));
        let cap_reasoning = item
            .get("capabilities")
            .and_then(|c| c.get("reasoning"))
            .or_else(|| item.pointer("/capabilities/thinking/supported"))
            .or_else(|| item.get("thinking"))
            .and_then(Value::as_bool);

        let supports_reasoning = if let Some(params) =
            item.get("supported_parameters").and_then(Value::as_array)
        {
            let has_reasoning = params.iter().filter_map(Value::as_str).any(|p| {
                p.eq_ignore_ascii_case("reasoning") || p.eq_ignore_ascii_case("reasoning_effort")
            });
            if efforts.is_none() && has_reasoning {
                efforts = Some(vec![
                    "off".to_owned(),
                    "low".to_owned(),
                    "medium".to_owned(),
                    "high".to_owned(),
                ]);
            }
            cap_reasoning.or(Some(has_reasoning))
        } else {
            cap_reasoning.or_else(|| efforts.as_ref().map(|e| !e.is_empty()))
        };

        let default_max_output_tokens = extract_positive_u32(item.get("default_max_output_tokens"))
            .or_else(|| {
                extract_positive_u32(
                    item.get("capabilities")
                        .and_then(|c| c.get("default_max_output_tokens")),
                )
            });
        let max_output_tokens = extract_positive_u32(item.get("max_output_tokens"))
            .or_else(|| extract_positive_u32(item.get("outputTokenLimit")))
            .or_else(|| {
                item.pointer("/capabilities/effort")
                    .and_then(|_| extract_positive_u32(item.get("max_tokens")))
            })
            .or_else(|| {
                extract_positive_u32(
                    item.get("top_provider")
                        .and_then(|tp| tp.get("max_completion_tokens")),
                )
            })
            .or_else(|| {
                extract_positive_u32(
                    item.get("capabilities")
                        .and_then(|c| c.get("max_output_tokens")),
                )
            });

        out.push(DiscoveredModel {
            id: id.to_owned(),
            efforts,
            supports_reasoning,
            default_max_output_tokens,
            max_output_tokens,
            context_window: [
                "context_window",
                "context_length",
                "max_input_tokens",
                "inputTokenLimit",
                "max_model_len",
            ]
            .iter()
            .find_map(|key| item.get(key).and_then(Value::as_u64).filter(|&n| n > 0)),
            price: listed_price(item),
        });
    }
    out
}

/// The price of a listed model: per million tokens (`input_per_1m_usd`) or per token (`prompt`),
/// as a number or as text.
fn listed_price(item: &Value) -> Option<Price> {
    let listed = item.get("pricing")?;
    let read = |key: &str, factor: f64| {
        let value = listed.get(key)?;
        let number = value
            .as_f64()
            .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))?;
        (number.is_finite() && number >= 0.0).then_some(number * factor)
    };
    let of = |input: &str, cached: &str, output: &str, factor| {
        Some(Price {
            input: read(input, factor)?,
            cached_input: read(cached, factor),
            output: read(output, factor)?,
        })
    };
    of(
        "input_per_1m_usd",
        "cached_input_per_1m_usd",
        "output_per_1m_usd",
        1.0,
    )
    .or_else(|| of("prompt", "input_cache_read", "completion", 1e6))
}

/// Levels from the `capabilities.effort.<level>.supported` shape of the messages dialect.
fn supported_efforts(item: &Value) -> Option<Vec<String>> {
    let supported = |path: &str| item.pointer(path).and_then(Value::as_bool) == Some(true);
    let mut levels: Vec<String> = ["low", "medium", "high", "xhigh", "max"]
        .into_iter()
        .filter(|level| supported(&format!("/capabilities/effort/{level}/supported")))
        .map(ToOwned::to_owned)
        .collect();
    if !levels.is_empty() && supported("/capabilities/thinking/types/disabled/supported") {
        levels.insert(0, "off".to_owned());
    }
    (!levels.is_empty()).then_some(levels)
}

fn extract_positive_u32(value: Option<&Value>) -> Option<u32> {
    value?
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| v > 0)
}

fn extract_string_list(value: Option<&Value>) -> Option<Vec<String>> {
    let arr = value?.as_array()?;
    let list: Vec<String> = arr
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    (!list.is_empty()).then_some(list)
}
