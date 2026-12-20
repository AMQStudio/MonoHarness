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

/// Default HTTP timeout for a single provider `/models` discovery request.
pub const DEFAULT_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);

/// Per-model metadata extracted from a provider's `/models` response.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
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

/// In-memory cache of provider `/models` discovery results, keyed by provider id.
///
/// Cleared on registry reload so updated provider URLs, keys, or upstream catalogs
/// are picked up on the next listing.
#[derive(Debug)]
pub struct DiscoveryCache {
    client: reqwest::Client,
    entries: RwLock<BTreeMap<String, BTreeMap<String, DiscoveredModel>>>,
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

    /// Returns cached discovery results for `provider_id`, or fetches
    /// `GET {base_url}/models` once and caches the parsed result.
    ///
    /// Network errors, non-2xx responses, and unknown response shapes are cached as
    /// an empty map so repeated picker loads do not stall on unsupported endpoints.
    pub async fn get_or_fetch(
        &self,
        provider_id: &str,
        base_url: &str,
        api_key: Option<&str>,
    ) -> BTreeMap<String, DiscoveredModel> {
        if let Some(cached) = self.entries.read().await.get(provider_id) {
            return cached.clone();
        }
        let fetched = fetch_models(&self.client, base_url, api_key).await;
        let mut guard = self.entries.write().await;
        guard.insert(provider_id.to_owned(), fetched.clone());
        fetched
    }

    /// Synchronously returns a previously cached model entry without blocking.
    #[must_use]
    pub fn get_cached(&self, provider_id: &str, model_id: &str) -> Option<DiscoveredModel> {
        let guard = self.entries.try_read().ok()?;
        guard.get(provider_id)?.get(model_id).cloned()
    }

    /// Clears all cached provider discovery entries (called on registry reload).
    pub async fn clear(&self) {
        self.entries.write().await.clear();
    }
}

async fn fetch_models(
    client: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
) -> BTreeMap<String, DiscoveredModel> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return BTreeMap::new();
    }
    let url = format!("{trimmed}/models");
    let mut req = client.get(&url);
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        req = req.bearer_auth(key);
    }
    let Ok(resp) = req.send().await else {
        return BTreeMap::new();
    };
    if !resp.status().is_success() {
        return BTreeMap::new();
    }
    let Ok(body) = resp.text().await else {
        return BTreeMap::new();
    };
    parse_models_response(&body)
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
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return BTreeMap::new();
    };
    let Some(items) = value.get("data").and_then(Value::as_array) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for item in items {
        let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let mut efforts = extract_string_list(item.get("reasoning_efforts")).or_else(|| {
            extract_string_list(
                item.get("capabilities")
                    .and_then(|c| c.get("reasoning_efforts")),
            )
        });
        let cap_reasoning = item
            .get("capabilities")
            .and_then(|c| c.get("reasoning"))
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

        out.insert(
            id.to_owned(),
            DiscoveredModel {
                id: id.to_owned(),
                efforts,
                supports_reasoning,
                default_max_output_tokens,
                max_output_tokens,
            },
        );
    }
    out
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
