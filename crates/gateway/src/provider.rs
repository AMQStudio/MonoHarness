//! Model provider wiring (`scripted` / stateless OpenAI-compatible HTTP `store: false`),
//! daily token budget tracking, and bounded async execution over `crates/reason`.

use crate::sync_util::{UnpoisonedMutexExt, UnpoisonedRwLockExt, try_send_bounded};
use core::fmt;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use monoharness_core::{ContextPlan, Input, ModelPurpose, Store};
use monoharness_protocol::{ActorId, AttachmentHandle, BodyId, EventId, PlaceId, Time};
use monoharness_reason::model::catalog::{self, Dialect};
use monoharness_reason::model::{MessagePart, MessageRole};
use monoharness_reason::{
    ActorRenderMeta, AttachmentAccessContext, AttachmentBlobStore, CallOutcome, GenAiDialect,
    GenAiModelConfig, GenAiModelProvider, ModelCallFailure, ModelCallRecord, ModelCallSuccess,
    ModelOutput, ModelProvider, ProviderFailureClass, ProviderSecrets, RenderExtras,
    RuntimePluginStatus, RuntimeRenderSnapshot, ScriptedModelProvider,
    build_model_request_from_plan,
};

use tokio::sync::mpsc;

use crate::clock::{Clock, run_with_clock_timeout};
use crate::config::{GatewayConfig, ModelProviderKind, PersonMappingConfig};
use crate::cues::{CueRecorder, spawn_wait_cue_monitor};
use crate::logging::{DiagnosticSink, LogLevel};
use crate::runtime::IngressQueue;

/// Persisted token usage payload stored on [`monoharness_core::EventKind::ModelCall`] events.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PersistedModelUsage {
    pub timestamp_ms: u64,
    pub purpose: String,
    pub provider: String,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u64>,
    pub total_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soul_id: Option<String>,
}

pub(crate) type UsageSink = mpsc::Sender<PersistedModelUsage>;

pub(crate) fn emit_persisted_usage(
    sink: Option<&UsageSink>,
    soul_id: Option<&str>,
    now: Time,
    purpose: ModelPurpose,
    provider: &str,
    model: &str,
    usage: Option<monoharness_reason::TokenUsage>,
) {
    let Some(tx) = sink else {
        return;
    };
    let u = usage.unwrap_or(monoharness_reason::TokenUsage {
        input_tokens: 0,
        output_tokens: 0,
        cached_tokens: None,
        reasoning_tokens: None,
        total_tokens: 0,
    });
    let _ = try_send_bounded(
        tx,
        PersistedModelUsage {
            timestamp_ms: now.as_millis(),
            purpose: purpose_name(purpose).to_owned(),
            provider: provider.to_owned(),
            model: model.to_owned(),
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
            cached_tokens: u.cached_tokens,
            total_tokens: u.total_tokens,
            soul_id: soul_id.map(ToOwned::to_owned),
        },
        "gateway.usage",
    );
}

/// Errors constructing a [`ModelProvider`] from Gateway configuration and secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderInitError {
    pub detail: String,
}

impl fmt::Display for ProviderInitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "provider initialization failed: {}", self.detail)
    }
}

impl std::error::Error for ProviderInitError {}

/// UTC-day token budget tracker keyed by `clock.now()`.
#[derive(Debug, Clone)]
pub struct DailyBudgetTracker {
    state: Arc<Mutex<DailyBudgetState>>,
}

#[derive(Debug, Clone)]
struct DailyBudgetState {
    utc_day: u64,
    used_tokens: u64,
    daily_limit: u64,
    usage: BTreeMap<(&'static str, String, String), UsageCounts>,
}

/// Calls and tokens of one `(purpose, provider, model)` today.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageCounts {
    pub calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// One row of [`DailyBudgetTracker::usage_snapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRow {
    pub purpose: &'static str,
    /// Catalog provider id (or the legacy provider kind).
    pub provider: String,
    pub model: String,
    pub counts: UsageCounts,
}

/// Snake-case name of a [`ModelPurpose`] (the `[model.purposes.<name>]` key).
#[must_use]
pub const fn purpose_name(purpose: ModelPurpose) -> &'static str {
    match purpose {
        ModelPurpose::Reason => "reason",
        ModelPurpose::Classify => "classify",
        ModelPurpose::Consolidate => "consolidate",
    }
}

impl DailyBudgetTracker {
    /// Creates a new tracker for `daily_limit` starting at `now`.
    #[must_use]
    pub fn new(now: Time, daily_limit: u64) -> Self {
        Self {
            state: Arc::new(Mutex::new(DailyBudgetState {
                utc_day: utc_day_of(now),
                used_tokens: 0,
                daily_limit: daily_limit.max(1),
                usage: BTreeMap::new(),
            })),
        }
    }

    /// Records `tokens` at `now`, rolling over cleanly at UTC midnight, and returns `(used, limit)`.
    pub fn record_tokens(&self, now: Time, tokens: u64) -> (u64, u64) {
        let mut st = self.state.lock_unpoisoned("daily budget lock");
        let day = utc_day_of(now);
        if day != st.utc_day {
            st.utc_day = day;
            st.used_tokens = 0;
            st.usage.clear();
        }
        st.used_tokens = st.used_tokens.saturating_add(tokens);
        (st.used_tokens, st.daily_limit)
    }

    /// Records one completed model call (tokens toward the daily budget plus the per-purpose
    /// counters shown by `/usage`) and returns `(used, limit)`.
    pub fn record_call(
        &self,
        now: Time,
        purpose: ModelPurpose,
        provider: &str,
        model: &str,
        usage: Option<monoharness_reason::TokenUsage>,
    ) -> (u64, u64) {
        let out = self.record_tokens(now, usage.map_or(0, |u| u.total_tokens));
        let mut st = self.state.lock_unpoisoned("daily budget lock");
        let c = st
            .usage
            .entry((purpose_name(purpose), provider.to_owned(), model.to_owned()))
            .or_default();
        c.calls += 1;
        if let Some(u) = usage {
            c.input_tokens = c.input_tokens.saturating_add(u.input_tokens);
            c.output_tokens = c.output_tokens.saturating_add(u.output_tokens);
        }
        out
    }

    /// Updates the UTC daily token limit without discarding today's recorded usage.
    pub fn set_limit(&self, daily_limit: u64) {
        let mut st = self.state.lock_unpoisoned("daily budget lock");
        st.daily_limit = daily_limit.max(1);
    }

    /// Today's usage per `(purpose, provider, model)`.
    #[must_use]
    pub fn usage_snapshot(&self, now: Time) -> Vec<UsageRow> {
        let mut st = self.state.lock_unpoisoned("daily budget lock");
        let day = utc_day_of(now);
        if day != st.utc_day {
            st.utc_day = day;
            st.used_tokens = 0;
            st.usage.clear();
        }
        st.usage
            .iter()
            .map(|((purpose, provider, model), counts)| UsageRow {
                purpose,
                provider: provider.clone(),
                model: model.clone(),
                counts: *counts,
            })
            .collect()
    }

    /// Returns current `(used_tokens, daily_limit)` at `now`.
    #[must_use]
    pub fn snapshot(&self, now: Time) -> (u64, u64) {
        let mut st = self.state.lock_unpoisoned("daily budget lock");
        let day = utc_day_of(now);
        if day != st.utc_day {
            st.utc_day = day;
            st.used_tokens = 0;
            st.usage.clear();
        }
        (st.used_tokens, st.daily_limit)
    }
}

const fn utc_day_of(time: Time) -> u64 {
    time.as_millis() / 86_400_000
}

/// Builds a unified [`GenAiModelProvider`] for catalog entry `id`: dialect, base URL
/// (catalog default or `[model.provider_options] base_url`), and key (secrets, then env names;
/// never another provider's key).
fn build_catalog_provider(
    config: &GatewayConfig,
    secrets: &ProviderSecrets,
    id: &str,
) -> Result<Arc<dyn ModelProvider>, ProviderInitError> {
    let entry = catalog::find(id).ok_or_else(|| ProviderInitError {
        detail: format!("unknown catalog provider '{id}'"),
    })?;
    let base = config.model.provider_base_url.as_deref();
    let effective_base = entry.effective_base_url(base);
    if effective_base.is_empty() {
        return Err(ProviderInitError {
            detail: format!(
                "provider '{id}' needs [model.provider_options] base_url (no catalog default)"
            ),
        });
    }
    let key = secrets.api_key_for(entry, |n| std::env::var(n).ok());
    let dialect = match entry.dialect {
        Dialect::OpenAiChat => GenAiDialect::OpenAiChat,
        Dialect::MessagesApi => GenAiDialect::MessagesApi,
        Dialect::GenerateContentApi => GenAiDialect::GenerateContentApi,
    };

    let mut cfg = GenAiModelConfig::new(dialect, effective_base, key);
    cfg.key_header = entry.key_header.clone();
    cfg.send_reasoning_body = entry.send_reasoning_body;
    cfg.omit_output_limit_for_reasoning = entry.omit_output_limit_for_reasoning;
    cfg.omit_response_format = entry.omit_response_format;
    cfg.default_timeout_ms = config.runtime.model_timeout_ms.max(1);
    cfg.max_retries = config.runtime.model_max_retries;
    cfg.output_limits = config.model.output_limits.clone();
    cfg.output_limit_param = config.model.output_limit_param.clone();
    if entry.dialect == Dialect::OpenAiChat
        && let Some(param) = &entry.output_limit_param
        && config.model.output_limit_param == monoharness_reason::DEFAULT_OUTPUT_LIMIT_PARAM
    {
        cfg.output_limit_param = param.clone();
    }
    cfg.profile_name = Some(config.model.model.clone());

    let mut headers: Vec<(String, monoharness_reason::ExtraHeaderValue)> = entry
        .extra_headers
        .iter()
        .map(|(k, v)| (k.clone(), monoharness_reason::ExtraHeaderValue::parse(v)))
        .collect();
    for (k, v) in &config.model.extra_headers {
        if let Some(existing) = headers
            .iter_mut()
            .find(|(ek, _)| ek.eq_ignore_ascii_case(k))
        {
            *existing = (k.clone(), monoharness_reason::ExtraHeaderValue::parse(v));
        } else {
            headers.push((k.clone(), monoharness_reason::ExtraHeaderValue::parse(v)));
        }
    }
    cfg.extra_headers = headers;

    let provider = GenAiModelProvider::new(cfg).map_err(|detail| ProviderInitError { detail })?;
    Ok(Arc::new(provider))
}

/// Builds the configured [`ModelProvider`] (`scripted` or a genai-backed `GenAiModelProvider`).
///
/// For `scripted`, an empty [`ScriptedModelProvider`] is returned when callers don't inject one
/// directly via [`GatewayModelExecutor::with_provider`].
pub fn build_provider_from_config(
    config: &GatewayConfig,
    secrets: &ProviderSecrets,
) -> Result<Arc<dyn ModelProvider>, ProviderInitError> {
    match config.model.provider {
        ModelProviderKind::Scripted => Ok(Arc::new(ScriptedModelProvider::new())),
        ModelProviderKind::OpenAiCompatible => {
            if let Some(id) = config.model.catalog_provider.as_deref() {
                return build_catalog_provider(config, secrets, id);
            }
            Err(ProviderInitError {
                detail: "no model provider configured: pick one with /provider and /model \
                         (the legacy openai_compatible endpoint was migrated on load)"
                    .to_owned(),
            })
        }
    }
}

/// Async-safe builder running `reqwest::blocking::Client` construction on `spawn_blocking`
/// so it never creates/drops an inner blocking runtime on an async worker thread.
pub async fn build_provider_from_config_async(
    config: &GatewayConfig,
    secrets: &ProviderSecrets,
) -> Result<Arc<dyn ModelProvider>, ProviderInitError> {
    if config.model.provider == ModelProviderKind::Scripted {
        return Ok(Arc::new(ScriptedModelProvider::new()));
    }
    let cfg = config.clone();
    let sec = secrets.clone();
    tokio::task::spawn_blocking(move || build_provider_from_config(&cfg, &sec))
        .await
        .map_err(|e| ProviderInitError {
            detail: format!("provider builder task panicked: {e}"),
        })?
}

/// Provider and model name for the main `[model]` pair, each `[model.purposes.*]`
/// override, and optional `[model.fallback]` targets. Built from config, swapped live into
/// a [`LiveModel`] by `config.apply`.
#[derive(Clone)]
pub struct ModelRoutes {
    main: RouteSpec,
    purposes: HashMap<ModelPurpose, RouteSpec>,
    fallback_targets: Vec<RouteSpec>,
    fallback_policy: crate::config::ModelFallbackConfig,
}

/// Provider, model name and provider label (catalog id) of one route.
#[derive(Clone)]
struct RouteSpec {
    provider: Arc<dyn ModelProvider>,
    model: String,
    label: String,
}

/// Label of the main provider: catalog id, else the legacy provider kind.
fn main_label(config: &GatewayConfig) -> String {
    config
        .model
        .catalog_provider
        .clone()
        .unwrap_or_else(|| config.model.provider.as_str().to_owned())
}

impl ModelRoutes {
    /// Routes where every purpose uses `provider` and the configured main model (unless
    /// `[model.purposes.<purpose>]` names another model on the same provider).
    #[must_use]
    pub fn single(provider: Arc<dyn ModelProvider>, config: &GatewayConfig) -> Self {
        let mut purposes = HashMap::new();
        for (name, p) in &config.model.purposes {
            if p.catalog_provider.is_none()
                && let Some(purpose) = purpose_from_name(name)
            {
                purposes.insert(
                    purpose,
                    RouteSpec {
                        provider: Arc::clone(&provider),
                        model: p.model.clone(),
                        label: main_label(config),
                    },
                );
            }
        }
        Self {
            main: RouteSpec {
                provider,
                model: config.model.model.clone(),
                label: main_label(config),
            },
            purposes,
            fallback_targets: Vec::new(),
            fallback_policy: config.model.fallback.clone(),
        }
    }

    /// Attaches ordered fallback `(provider_label, model, provider)` routes and policy.
    #[must_use]
    pub fn with_fallback(
        mut self,
        targets: Vec<(String, String, Arc<dyn ModelProvider>)>,
        policy: crate::config::ModelFallbackConfig,
    ) -> Self {
        self.fallback_targets = targets
            .into_iter()
            .map(|(label, model, provider)| RouteSpec {
                provider,
                model,
                label,
            })
            .collect();
        self.fallback_policy = policy;
        self
    }
}

/// Maps a `[model.purposes.<name>]` key to the Core's [`ModelPurpose`].
#[must_use]
pub fn purpose_from_name(name: &str) -> Option<ModelPurpose> {
    match name {
        "reason" => Some(ModelPurpose::Reason),
        "classify" => Some(ModelPurpose::Classify),
        "consolidate" => Some(ModelPurpose::Consolidate),
        _ => None,
    }
}

/// Builds the main provider (or reuses `main`) and one provider per distinct
/// `[model.purposes.<purpose>] provider`. Blocking: call from `spawn_blocking`.
pub fn build_model_routes(
    config: &GatewayConfig,
    secrets: &ProviderSecrets,
    main: Option<Arc<dyn ModelProvider>>,
) -> Result<ModelRoutes, ProviderInitError> {
    let main = match main {
        Some(p) => p,
        None => build_provider_from_config(config, secrets)?,
    };
    let mut routes = ModelRoutes::single(main, config);
    for (name, p) in &config.model.purposes {
        let (Some(purpose), Some(id)) = (purpose_from_name(name), p.catalog_provider.as_deref())
        else {
            continue;
        };
        let mut sub = config.clone();
        sub.model.model.clone_from(&p.model);
        sub.model.provider_base_url = None;
        let provider = build_catalog_provider(&sub, secrets, id)?;
        routes.purposes.insert(
            purpose,
            RouteSpec {
                provider,
                model: p.model.clone(),
                label: id.to_owned(),
            },
        );
    }
    for target in &config.model.fallback.targets {
        let Some((prov_raw, model_raw)) = target.split_once(':') else {
            continue;
        };
        let prov = prov_raw.trim();
        let model = model_raw.trim();
        if prov.is_empty() || model.is_empty() {
            continue;
        }
        let provider = if prov == "scripted" {
            Arc::new(ScriptedModelProvider::new()) as Arc<dyn ModelProvider>
        } else {
            let mut sub = config.clone();
            sub.model.model = model.to_owned();
            sub.model.provider_base_url = None;
            build_catalog_provider(&sub, secrets, prov)?
        };
        routes.fallback_targets.push(RouteSpec {
            provider,
            model: model.to_owned(),
            label: prov.to_owned(),
        });
    }
    Ok(routes)
}

/// Async-safe [`build_model_routes`] (blocking client construction on `spawn_blocking`).
pub async fn build_model_routes_async(
    config: &GatewayConfig,
    secrets: &ProviderSecrets,
    main: Option<Arc<dyn ModelProvider>>,
) -> Result<ModelRoutes, ProviderInitError> {
    let cfg = config.clone();
    let sec = secrets.clone();
    tokio::task::spawn_blocking(move || build_model_routes(&cfg, &sec, main))
        .await
        .map_err(|e| ProviderInitError {
            detail: format!("provider builder task panicked: {e}"),
        })?
}

#[derive(Clone)]
struct Route {
    provider: BlockingSafeProvider,
    model: String,
    label: String,
}

#[derive(Clone)]
struct LiveRoutes {
    main: Route,
    soul_routes: std::collections::BTreeMap<String, LiveRoutes>,
    purposes: HashMap<ModelPurpose, Route>,
    fallback_targets: Vec<Route>,
    fallback_policy: crate::config::ModelFallbackConfig,
}

impl LiveRoutes {
    fn from_routes(r: ModelRoutes) -> Self {
        let wrap = |r: RouteSpec| Route {
            provider: BlockingSafeProvider(Arc::new(ProviderSlot(Some(r.provider)))),
            model: r.model,
            label: r.label,
        };
        Self {
            main: wrap(r.main),
            purposes: r.purposes.into_iter().map(|(k, v)| (k, wrap(v))).collect(),
            soul_routes: std::collections::BTreeMap::new(),
            fallback_targets: r.fallback_targets.into_iter().map(wrap).collect(),
            fallback_policy: r.fallback_policy,
        }
    }

    fn route(&self, purpose: ModelPurpose) -> &Route {
        self.purposes.get(&purpose).unwrap_or(&self.main)
    }
}

/// Circuit-breaker state for one `(provider_id, model_id)` endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitState {
    Closed,
    Open { opened_at: Time },
    HalfOpen,
}

/// Pre-call evaluation result from [`CircuitBreakerRegistry::before_call`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitCheck {
    Allowed,
    HalfOpenProbe { transitioned: bool },
    OpenBlocked,
}

#[derive(Debug, Clone, Copy)]
struct CircuitEntry {
    state: CircuitState,
    consecutive_failures: u32,
}

/// Thread-safe circuit-breaker registry keyed by `(provider_id, model_id)`.
#[derive(Debug, Clone, Default)]
pub struct CircuitBreakerRegistry {
    entries: Arc<Mutex<BTreeMap<(String, String), CircuitEntry>>>,
}

impl CircuitBreakerRegistry {
    /// Creates an empty [`CircuitBreakerRegistry`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` when `class` is a transient provider/transport failure eligible for
    /// backoff retry, circuit breaking, and fallback (`RateLimit`, `Timeout`, `Server`).
    /// Non-transient errors (`Authentication`, `InvalidOutput`) fail closed.
    #[must_use]
    pub const fn is_transient_failure(class: ProviderFailureClass) -> bool {
        matches!(
            class,
            ProviderFailureClass::RateLimit
                | ProviderFailureClass::Timeout
                | ProviderFailureClass::Server
        )
    }

    /// Computes bounded exponential backoff with deterministic `blake3` jitter.
    #[must_use]
    pub fn deterministic_backoff_ms(
        backoff_base_ms: u64,
        attempt: u32,
        request_id: EventId,
        target_index: usize,
    ) -> u64 {
        if backoff_base_ms == 0 {
            return 0;
        }
        let mult = 1_u64.checked_shl(attempt.min(10)).unwrap_or(1024);
        let exp = backoff_base_ms.saturating_mul(mult).min(30_000);
        let jitter_bound = (backoff_base_ms / 4).max(1);
        let mut hasher = blake3::Hasher::new();
        hasher.update(&request_id.as_u64().to_le_bytes());
        hasher.update(&attempt.to_le_bytes());
        hasher.update(&(target_index as u64).to_le_bytes());
        let hash = hasher.finalize();
        let raw_jitter = u64::from_le_bytes(hash.as_bytes()[..8].try_into().expect("8 bytes"));
        let jitter = raw_jitter % jitter_bound;
        exp.saturating_add(jitter).min(30_000)
    }

    /// Current [`CircuitState`] for `(provider_id, model_id)` (`Closed` when unseen).
    #[must_use]
    pub fn state(&self, provider_id: &str, model_id: &str) -> CircuitState {
        let guard = self.entries.lock_unpoisoned("circuit breaker lock");
        guard
            .get(&(provider_id.to_owned(), model_id.to_owned()))
            .map_or(CircuitState::Closed, |e| e.state)
    }

    /// Snapshot of all tracked circuits keyed by `(provider_id, model_id)`.
    #[must_use]
    pub fn snapshot(&self) -> BTreeMap<(String, String), CircuitState> {
        let guard = self.entries.lock_unpoisoned("circuit breaker lock");
        guard.iter().map(|(k, v)| (k.clone(), v.state)).collect()
    }

    /// Resets a circuit back to `Closed` with zero failures.
    pub fn reset(&self, provider_id: &str, model_id: &str) {
        let mut guard = self.entries.lock_unpoisoned("circuit breaker lock");
        guard.remove(&(provider_id.to_owned(), model_id.to_owned()));
    }

    /// Evaluates whether `(provider_id, model_id)` may be called at `now`, transitioning
    /// `Open -> HalfOpen` once `cooldown_secs` has elapsed.
    pub fn before_call(
        &self,
        provider_id: &str,
        model_id: &str,
        now: Time,
        cooldown_secs: u64,
    ) -> CircuitCheck {
        let mut guard = self.entries.lock_unpoisoned("circuit breaker lock");
        let key = (provider_id.to_owned(), model_id.to_owned());
        let Some(entry) = guard.get_mut(&key) else {
            return CircuitCheck::Allowed;
        };
        match entry.state {
            CircuitState::Closed => CircuitCheck::Allowed,
            CircuitState::HalfOpen => CircuitCheck::HalfOpenProbe {
                transitioned: false,
            },
            CircuitState::Open { opened_at } => {
                let cooldown_ms = cooldown_secs.saturating_mul(1_000);
                if now.saturating_sub_ms(opened_at) >= cooldown_ms {
                    entry.state = CircuitState::HalfOpen;
                    CircuitCheck::HalfOpenProbe { transitioned: true }
                } else {
                    CircuitCheck::OpenBlocked
                }
            }
        }
    }

    /// Records a successful call, closing the circuit and resetting `consecutive_failures`.
    /// Returns `true` if the circuit recovered from `Open` or `HalfOpen` back to `Closed`.
    pub fn record_success(&self, provider_id: &str, model_id: &str) -> bool {
        let mut guard = self.entries.lock_unpoisoned("circuit breaker lock");
        let key = (provider_id.to_owned(), model_id.to_owned());
        let Some(entry) = guard.get_mut(&key) else {
            return false;
        };
        let was_degraded = !matches!(entry.state, CircuitState::Closed);
        entry.state = CircuitState::Closed;
        entry.consecutive_failures = 0;
        was_degraded
    }

    /// Records a transient failure (`RateLimit`, `Timeout`, `Server`), opening the circuit
    /// when `HalfOpen` or when `consecutive_failures >= failure_threshold`.
    /// Returns `true` when the call transitioned the circuit into `Open`.
    pub fn record_transient_failure(
        &self,
        provider_id: &str,
        model_id: &str,
        now: Time,
        failure_threshold: u32,
    ) -> bool {
        let mut guard = self.entries.lock_unpoisoned("circuit breaker lock");
        let key = (provider_id.to_owned(), model_id.to_owned());
        let entry = guard.entry(key).or_insert(CircuitEntry {
            state: CircuitState::Closed,
            consecutive_failures: 0,
        });
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        let threshold = failure_threshold.max(1);
        let should_open = matches!(entry.state, CircuitState::HalfOpen)
            || entry.consecutive_failures >= threshold;
        if should_open {
            let newly_opened = !matches!(entry.state, CircuitState::Open { .. });
            entry.state = CircuitState::Open { opened_at: now };
            newly_opened
        } else {
            false
        }
    }
}

/// The swappable provider routes shared by the model executor and the gateway handle.
/// `config.apply` replaces them in place; the next model request uses the new ones.
#[derive(Clone)]
pub struct LiveModel {
    routes: Arc<Mutex<Arc<LiveRoutes>>>,
}

impl LiveModel {
    /// Creates a live model holding `routes`.
    #[must_use]
    pub fn new(routes: ModelRoutes) -> Self {
        Self {
            routes: Arc::new(Mutex::new(Arc::new(LiveRoutes::from_routes(routes)))),
        }
    }

    /// Swaps in new default routes and evicts stale per-soul routes; in-flight calls keep
    /// the provider they started with. Callers rebuilding a full gateway config with live souls
    /// should use [`Self::replace_with_souls`].
    pub fn replace(&self, routes: ModelRoutes) {
        let next = LiveRoutes::from_routes(routes);
        *self.routes.lock_unpoisoned("live model lock") = Arc::new(next);
    }

    /// Atomically swaps in new default routes and freshly derived per-soul routes (evicting
    /// any soul whose route was not re-derived).
    pub fn replace_with_souls(
        &self,
        routes: ModelRoutes,
        soul_routes: std::collections::BTreeMap<String, ModelRoutes>,
    ) {
        let mut next = LiveRoutes::from_routes(routes);
        for (sid, sr) in soul_routes {
            next.soul_routes.insert(sid, LiveRoutes::from_routes(sr));
        }
        *self.routes.lock_unpoisoned("live model lock") = Arc::new(next);
    }

    /// Returns the non-default soul IDs currently registered in `soul_routes`.
    #[must_use]
    pub fn soul_route_ids(&self) -> Vec<String> {
        self.snapshot().soul_routes.keys().cloned().collect()
    }

    /// Evicts any registered per-soul routes for `soul_id`.
    pub fn remove_soul_routes(&self, soul_id: &str) {
        let mut guard = self.routes.lock_unpoisoned("live routes lock");
        if guard.soul_routes.contains_key(soul_id) {
            let mut next = (**guard).clone();
            next.soul_routes.remove(soul_id);
            *guard = Arc::new(next);
        }
    }

    fn snapshot(&self) -> Arc<LiveRoutes> {
        Arc::clone(&self.routes.lock_unpoisoned("live model lock"))
    }

    /// Provider label (catalog id) currently used for `purpose`.
    #[must_use]
    pub fn label_for(&self, purpose: ModelPurpose) -> String {
        self.snapshot().route(purpose).label.clone()
    }

    /// Clones the current default routes as `soul_id`'s own routes when `soul_id` inherits
    /// the gateway default model/provider.
    pub fn register_soul_from_default(&self, soul_id: &str) {
        let mut guard = self.routes.lock_unpoisoned("live routes lock");
        let mut next = (**guard).clone();
        if next.soul_routes.contains_key(soul_id) {
            return;
        }
        let mut soul = next.clone();
        soul.soul_routes.clear();
        next.soul_routes.insert(soul_id.to_owned(), soul);
        *guard = Arc::new(next);
    }

    /// Registers or replaces `soul_id`'s own routes (keyed by `soul_id`).
    pub fn set_soul_routes(&self, soul_id: &str, routes: ModelRoutes) {
        let mut guard = self.routes.lock_unpoisoned("live routes lock");
        let mut next = (**guard).clone();
        next.soul_routes
            .insert(soul_id.to_owned(), LiveRoutes::from_routes(routes));
        *guard = Arc::new(next);
    }

    fn route_for_soul(&self, soul_id: &str, purpose: ModelPurpose) -> Option<Route> {
        let snap = Arc::clone(&self.routes.lock_unpoisoned("live routes lock"));
        if soul_id == crate::souls::DEFAULT_SOUL_ID {
            return Some(snap.route(purpose).clone());
        }
        snap.soul_routes
            .get(soul_id)
            .map(|lr| lr.route(purpose).clone())
    }

    #[must_use]
    pub fn route_for(&self, purpose: ModelPurpose) -> (Arc<dyn ModelProvider>, String) {
        let snap = self.snapshot();
        let r = snap.route(purpose);
        (
            Arc::clone(
                r.provider
                    .0
                    .0
                    .as_ref()
                    .expect("provider present before drop"),
            ),
            r.model.clone(),
        )
    }

    /// Metered provider and model name for `purpose` (used by out-of-band callers such as the
    /// TUI titler so `Classify` calls are accounted in [`DailyBudgetTracker`] and persisted).
    pub(crate) fn metered_route_for(
        &self,
        purpose: ModelPurpose,
        budget: DailyBudgetTracker,
        diagnostics: DiagnosticSink,
        clock: Arc<dyn Clock>,
        usage_tx: Option<UsageSink>,
    ) -> (Arc<dyn ModelProvider>, String) {
        self.metered_route_for_soul(
            crate::souls::DEFAULT_SOUL_ID,
            purpose,
            budget,
            diagnostics,
            clock,
            usage_tx,
        )
        .expect("default soul metered route always resolves")
    }

    /// Fail-closed metered route for `soul_id` (`None` when a non-default soul has no
    /// registered route).
    pub(crate) fn metered_route_for_soul(
        &self,
        soul_id: &str,
        purpose: ModelPurpose,
        budget: DailyBudgetTracker,
        diagnostics: DiagnosticSink,
        clock: Arc<dyn Clock>,
        usage_tx: Option<UsageSink>,
    ) -> Option<(Arc<dyn ModelProvider>, String)> {
        let r = self.route_for_soul(soul_id, purpose)?;
        let inner = Arc::clone(
            r.provider
                .0
                .0
                .as_ref()
                .expect("provider present before drop"),
        );
        let metered: Arc<dyn ModelProvider> = Arc::new(MeteredModelProvider {
            inner,
            route_label: r.label.clone(),
            budget,
            diagnostics,
            clock,
            usage_tx,
        });
        Some((metered, r.model))
    }
}

struct MeteredModelProvider {
    inner: Arc<dyn ModelProvider>,
    route_label: String,
    budget: DailyBudgetTracker,
    diagnostics: DiagnosticSink,
    clock: Arc<dyn Clock>,
    usage_tx: Option<UsageSink>,
}

impl MeteredModelProvider {
    fn record_outcome(
        &self,
        request: &monoharness_reason::ModelRequest,
        res: &Result<ModelCallSuccess, ModelCallFailure>,
    ) {
        let now = self.clock.now();
        match res {
            Ok(success) => {
                let _ = self.budget.record_call(
                    now,
                    request.purpose,
                    &self.route_label,
                    &request.model,
                    success.record.usage,
                );
                emit_persisted_usage(
                    self.usage_tx.as_ref(),
                    None,
                    now,
                    request.purpose,
                    &self.route_label,
                    &request.model,
                    success.record.usage,
                );
                self.diagnostics.record_model_call(success.record.clone());
            }
            Err(failure) => {
                if failure.record.usage.is_some() {
                    let _ = self.budget.record_call(
                        now,
                        request.purpose,
                        &self.route_label,
                        &request.model,
                        failure.record.usage,
                    );
                    emit_persisted_usage(
                        self.usage_tx.as_ref(),
                        None,
                        now,
                        request.purpose,
                        &self.route_label,
                        &request.model,
                        failure.record.usage,
                    );
                }
                let mut record = *failure.record.clone();
                record.model = self.diagnostics.redact(&record.model);
                self.diagnostics.record_model_call(record);
            }
        }
    }
}

impl ModelProvider for MeteredModelProvider {
    fn provider_name(&self) -> &str {
        self.inner.provider_name()
    }

    fn is_live_remote(&self) -> bool {
        self.inner.is_live_remote()
    }

    fn supports_native_tools(&self) -> bool {
        self.inner.supports_native_tools()
    }

    fn invoke(
        &self,
        request: &monoharness_reason::ModelRequest,
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        let res = self.inner.invoke(request);
        self.record_outcome(request, &res);
        res
    }

    fn invoke_streaming(
        &self,
        request: &monoharness_reason::ModelRequest,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        let res = self.inner.invoke_streaming(request, on_delta);
        self.record_outcome(request, &res);
        res
    }

    fn invoke_streaming_with_reasoning(
        &self,
        request: &monoharness_reason::ModelRequest,
        on_delta: &mut dyn FnMut(&str),
        on_reasoning: &mut dyn FnMut(&str),
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        let res = self
            .inner
            .invoke_streaming_with_reasoning(request, on_delta, on_reasoning);
        self.record_outcome(request, &res);
        res
    }

    fn invoke_streaming_with_activity(
        &self,
        request: &monoharness_reason::ModelRequest,
        on_delta: &mut dyn FnMut(&str),
        on_reasoning: &mut dyn FnMut(&str),
        on_activity: &mut dyn FnMut(),
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        let res =
            self.inner
                .invoke_streaming_with_activity(request, on_delta, on_reasoning, on_activity);
        self.record_outcome(request, &res);
        res
    }
}

/// Reason code recorded in `Input::ModelFailure` when the owner cancels an in-flight turn.
pub const CANCELLED_BY_OWNER: &str = "cancelled_by_owner";

/// One in-flight model call. Exactly one of {result, cancel, timeout} may *claim* it and
/// submit an `Input` for its request id (atomic compare-and-set).
#[derive(Debug)]
struct InFlightCall {
    request_id: EventId,
    purpose: ModelPurpose,
    claimed: AtomicBool,
    cancelled: tokio::sync::Notify,
    /// Origin soul for owner-cancel routing (internal tag, never from wire).
    soul_id: Option<String>,
}

impl InFlightCall {
    fn is_claimed(&self) -> bool {
        self.claimed.load(Ordering::Acquire)
    }

    fn try_claim(&self) -> bool {
        self.claimed
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
}

/// Registry of in-flight model calls, shared by the executor and the owner-facing handle.
#[derive(Debug, Clone, Default)]
pub struct TurnRegistry {
    calls: Arc<Mutex<BTreeMap<u64, Arc<InFlightCall>>>>,
    next_key: Arc<AtomicU64>,
}

struct InFlightGuard {
    registry: TurnRegistry,
    key: u64,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.registry
            .calls
            .lock_unpoisoned("turn registry lock")
            .remove(&self.key);
    }
}

impl TurnRegistry {
    fn register(
        &self,
        request_id: EventId,
        purpose: ModelPurpose,
        soul_id: Option<String>,
    ) -> (Arc<InFlightCall>, InFlightGuard) {
        let key = self.next_key.fetch_add(1, Ordering::Relaxed);
        let call = Arc::new(InFlightCall {
            request_id,
            purpose,
            claimed: AtomicBool::new(false),
            cancelled: tokio::sync::Notify::new(),
            soul_id,
        });
        self.calls
            .lock_unpoisoned("turn registry lock")
            .insert(key, Arc::clone(&call));
        (
            call,
            InFlightGuard {
                registry: self.clone(),
                key,
            },
        )
    }

    /// Number of model calls currently in flight.
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.calls.lock_unpoisoned("turn registry lock").len()
    }

    /// Number of in-flight calls for one soul (`None`/default matches calls
    /// registered without a soul tag or for the default soul).
    #[must_use]
    pub fn in_flight_for_soul(&self, soul_id: Option<&str>) -> usize {
        let matches = |stored: &Option<String>| match soul_id {
            None => stored.is_none() || stored.as_deref() == Some(crate::souls::DEFAULT_SOUL_ID),
            Some(sid) if sid == crate::souls::DEFAULT_SOUL_ID => {
                stored.is_none() || stored.as_deref() == Some(sid)
            }
            Some(sid) => stored.as_deref() == Some(sid),
        };
        self.calls
            .lock_unpoisoned("turn registry lock")
            .values()
            .filter(|c| matches(&c.soul_id))
            .count()
    }

    /// Cancels every in-flight `Reason` model call (optionally filtered to `soul_id`) that has
    /// not been settled yet: each one wins its claim, gets
    /// `Input::ModelFailure { reason: "cancelled_by_owner" }` submitted into `ingress`, and
    /// stops being awaited. Returns the cancelled request ids.
    pub fn cancel_reasoning(
        &self,
        ingress: &IngressQueue,
        diagnostics: &DiagnosticSink,
        now: Time,
    ) -> Vec<EventId> {
        self.cancel_reasoning_for_soul(None, ingress, diagnostics, now)
    }

    /// Cancels in-flight `Reason` calls belonging to `soul_id` (`None` cancels all souls).
    pub fn cancel_reasoning_for_soul(
        &self,
        soul_id: Option<&str>,
        ingress: &IngressQueue,
        diagnostics: &DiagnosticSink,
        now: Time,
    ) -> Vec<EventId> {
        let candidates: Vec<Arc<InFlightCall>> = self
            .calls
            .lock_unpoisoned("turn registry lock")
            .values()
            .filter(|c| c.purpose == ModelPurpose::Reason)
            .filter(|c| match soul_id {
                None => true,
                Some(sid) if sid == crate::souls::DEFAULT_SOUL_ID => {
                    c.soul_id.is_none() || c.soul_id.as_deref() == Some(sid)
                }
                Some(sid) => c.soul_id.as_deref() == Some(sid),
            })
            .cloned()
            .collect();
        let mut cancelled = Vec::new();
        for call in candidates {
            if !call.try_claim() {
                continue;
            }
            match ingress.try_submit_for_soul(
                call.soul_id.clone(),
                Input::ModelFailure {
                    request_id: call.request_id,
                    reason: CANCELLED_BY_OWNER.to_owned(),
                },
                None,
            ) {
                Ok(_) => {
                    diagnostics.log(
                        now,
                        LogLevel::Info,
                        "gateway.model",
                        &format!("model call {} cancelled by owner", call.request_id),
                    );
                    cancelled.push(call.request_id);
                }
                Err(err) => {
                    diagnostics.log(
                        now,
                        LogLevel::Error,
                        "gateway.model",
                        &format!("failed to enqueue cancel for {}: {err}", call.request_id),
                    );
                }
            }
            call.cancelled.notify_one();
        }
        cancelled
    }
}

/// Guard ensuring any underlying blocking HTTP client (e.g. `reqwest::blocking::Client`)
/// is never dropped directly inside a Tokio async runtime context.
#[derive(Clone)]
struct BlockingSafeProvider(Arc<ProviderSlot>);

struct ProviderSlot(Option<Arc<dyn ModelProvider>>);

impl Drop for ProviderSlot {
    fn drop(&mut self) {
        if let Some(provider) = self.0.take()
            && tokio::runtime::Handle::try_current().is_ok()
        {
            std::thread::spawn(move || drop(provider));
        }
    }
}

/// Snapshot of the most recent reasoning wake's context budget & cache telemetry (for `/context`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastWakeContextStats {
    pub timestamp_ms: u64,
    pub place: Option<PlaceId>,
    pub bytes_used: usize,
    pub bytes_budget: usize,
    pub recalled_count: usize,
    pub dropped_count: usize,
    pub static_prefix_digest_hex: String,
    pub model_id: String,
    pub provider_id: String,
}

/// Live configuration subset needed to populate [`RenderExtras`] and `/status`.
#[derive(Debug, Clone)]
pub(crate) struct RenderRuntimeConfig {
    pub soul_name: String,
    pub soul_language: String,
    pub soul_timezone: String,
    pub persons: Vec<PersonMappingConfig>,
    pub rbac: Option<monoharness_valve::RbacConfig>,
    pub plugin_display_names: BTreeMap<String, String>,
    pub plugin_kinds: BTreeMap<String, String>,
    pub plugins: Vec<crate::config::PluginConfig>,
    pub valve_mode: String,
    pub valve_guest_access: bool,
    pub valve_toggles: BTreeMap<String, bool>,
    pub model_cache_dir: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub reasoning_effort: Option<monoharness_reason::ReasoningEffort>,
    pub temperature: Option<f32>,
    pub max_output_tokens: Option<u32>,
    pub output_limits: monoharness_reason::OutputLimitProfile,
    /// Test-seam override: free-text soul instructions injected on Reason wakes.
    pub soul_instructions: Option<String>,
    /// Test-seam override: per-soul concurrent reasoning cap.
    pub soul_max_concurrent_turns: Option<u32>,
}

impl RenderRuntimeConfig {
    pub(crate) fn from_config(config: &GatewayConfig) -> Self {
        let mut plugin_display_names = BTreeMap::new();
        let mut plugin_kinds = BTreeMap::new();
        for p in &config.plugins {
            if let Some(name) = p
                .display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                plugin_display_names.insert(p.id.clone(), name.to_owned());
            }
            plugin_kinds.insert(p.id.clone(), p.kind.as_str().to_owned());
        }
        let mut valve_toggles = BTreeMap::new();
        valve_toggles.insert("budget_guard".to_owned(), config.valve.budget_guard);
        valve_toggles.insert("cedar_abac".to_owned(), config.valve.cedar_abac);
        valve_toggles.insert("chain_brake".to_owned(), config.valve.chain_brake);
        valve_toggles.insert("line2_scope".to_owned(), config.valve.line2_scope);
        valve_toggles.insert("pending_approval".to_owned(), config.valve.pending_approval);
        valve_toggles.insert("proactive_cap".to_owned(), config.valve.proactive_cap);
        valve_toggles.insert("quiet_hours".to_owned(), config.valve.quiet_hours);
        valve_toggles.insert("taint_blocking".to_owned(), config.valve.taint_blocking);
        let model_cache_dir = config
            .data_dir
            .as_ref()
            .map(|d| d.join("cache").join("models"));
        Self {
            soul_name: config.soul.name.clone(),
            soul_language: config.soul.language.clone(),
            soul_timezone: config.soul.timezone.clone(),
            persons: config.persons.clone(),
            rbac: config.rbac.clone(),
            plugin_display_names,
            plugin_kinds,
            plugins: config.plugins.clone(),
            valve_mode: config.valve.mode.clone(),
            valve_guest_access: config.valve.guest_access,
            valve_toggles,
            model_cache_dir,
            data_dir: config.data_dir.clone(),
            reasoning_effort: config.model.reasoning_effort,
            temperature: config.model.temperature,
            max_output_tokens: config.model.max_output_tokens,
            output_limits: config.model.output_limits.clone(),
            soul_instructions: config.soul.instructions.clone(),
            soul_max_concurrent_turns: None,
        }
    }

    pub(crate) fn owner_actor_id(&self) -> ActorId {
        self.persons
            .iter()
            .find(|p| p.is_owner)
            .map_or_else(|| ActorId::new("per_owner"), |p| p.actor_id.clone())
    }
}

/// Per-blob cap for multimodal provider pass-through.
const MAX_PASSTHROUGH_ATTACHMENT_BYTES: u64 = 5 * 1024 * 1024;
/// Per-request attachment count cap for multimodal pass-through.
const MAX_PASSTHROUGH_ATTACHMENTS: usize = 8;
/// Per-request total attachment byte cap for multimodal pass-through.
const MAX_PASSTHROUGH_TOTAL_BYTES: u64 = 20 * 1024 * 1024;

/// Resolves a data-driven display label for `body_id` strictly from plugin-declared
/// `_meta.display_name`, `[plugins.<id>].display_name`, or generic `friendly_plugin_label`
/// (zero hardcoded platform tables).
pub(crate) fn resolve_body_display_label(
    body_id: &BodyId,
    body_display_names: &BTreeMap<BodyId, String>,
    plugin_display_names: &BTreeMap<String, String>,
) -> String {
    if let Some(declared) = body_display_names
        .get(body_id)
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return declared.to_owned();
    }
    let raw = body_id.as_str();
    let stripped = raw.strip_prefix("body-").unwrap_or(raw);
    if let Some(cfg_name) = plugin_display_names
        .get(raw)
        .or_else(|| plugin_display_names.get(stripped))
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return cfg_name.to_owned();
    }
    crate::capabilities::friendly_plugin_label(stripped, None)
}

/// Looks up a discovered `ModelInfo.context_length` from the local on-disk discovery cache
/// without making any network request.
pub(crate) fn lookup_cached_model_context_window(
    cache_dir: Option<&Path>,
    provider_label: &str,
    model_id: &str,
) -> Option<u64> {
    let dir = cache_dir?;
    let list = monoharness_reason::model::discovery::read_cache(dir, provider_label)?;
    list.models
        .iter()
        .find(|m| m.id == model_id)
        .and_then(|m| m.context_length)
}

/// Whether cached discovery explicitly says `(provider_label, model_id)` supports reasoning.
/// True only on an explicit `supports_reasoning == true` in the per-provider cache or in the
/// models.dev effort registry; any miss or error is false (never publish raw reasoning
/// for an unknown model).
pub(crate) fn cached_model_supports_reasoning(
    cache_dir: Option<&Path>,
    provider_label: &str,
    model_id: &str,
) -> bool {
    let Some(dir) = cache_dir else {
        return false;
    };
    if let Some(list) = monoharness_reason::model::discovery::read_cache(dir, provider_label)
        && let Some(info) = list.models.iter().find(|m| m.id == model_id)
    {
        return info.supports_reasoning == Some(true);
    }
    if let Some(registry) = monoharness_reason::model::discovery::read_effort_registry_cache(dir) {
        if let Some(meta) = monoharness_reason::model::discovery::lookup_in_registry(
            &registry,
            Some(provider_label),
            model_id,
        ) {
            return meta.supports_reasoning;
        }
        // `lookup_in_registry` skips a provider entry that is reasoning-only with no
        // efforts; check the exact maps directly so an explicit true is not lost.
        let bare = model_id.trim().to_ascii_lowercase();
        let pid = provider_label.trim().to_ascii_lowercase();
        if let Some(meta) = registry.by_provider_model.get(&format!("{pid}/{bare}")) {
            return meta.supports_reasoning;
        }
        if let Some(meta) = registry.by_model.get(&bare) {
            return meta.supports_reasoning;
        }
    }
    false
}

fn encode_hex_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

type WaitPlaces =
    Arc<Mutex<std::collections::HashMap<(u64, Option<String>), monoharness_protocol::PlaceId>>>;

/// Executes `Effect::Model` requests on `spawn_blocking` under `model_timeout_ms`, records
/// every call (model, purpose, tokens incl. cached, latency, outcome) and updates daily budget.
#[derive(Clone)]
pub struct GatewayModelExecutor {
    live: LiveModel,
    timeout_ms: u64,
    max_output_tokens: Option<u32>,
    temperature: Option<f32>,
    working_cue_ms: u64,
    progress_note_ms: u64,
    budget: DailyBudgetTracker,
    usage_tx: Option<UsageSink>,
    diagnostics: DiagnosticSink,
    cues: CueRecorder,
    clock: Arc<dyn Clock>,
    turns: TurnRegistry,
    preview: crate::preview::PreviewHub,
    /// Conversation place of each prepared request, so model-wait cues (`working_cue` ->
    /// adapter `chat.typing`) know where the user is waiting.
    wait_places: WaitPlaces,
    render_cfg: Arc<RwLock<RenderRuntimeConfig>>,
    soul_render_cfgs: Arc<RwLock<BTreeMap<String, RenderRuntimeConfig>>>,
    router: Option<crate::waist2::BodyRouter>,
    user_memory: Option<Arc<crate::user_memory::UserMemoryStore>>,
    user_memory_root: Option<std::path::PathBuf>,
    plugin_supervisor: Arc<RwLock<Option<crate::supervisor::PluginSupervisor>>>,
    last_wake_stats: Arc<Mutex<Option<LastWakeContextStats>>>,
    circuit_breakers: CircuitBreakerRegistry,
    attachment_store: Arc<RwLock<Option<Arc<Mutex<crate::attachments::AttachmentStore>>>>>,
}

impl GatewayModelExecutor {
    /// Creates a model executor wrapping `provider`.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn with_provider(
        provider: Arc<dyn ModelProvider>,
        config: &GatewayConfig,
        budget: DailyBudgetTracker,
        diagnostics: DiagnosticSink,
        cues: CueRecorder,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self::with_routes(
            ModelRoutes::single(provider, config),
            config,
            budget,
            diagnostics,
            cues,
            clock,
        )
    }

    /// Creates a model executor over explicit per-purpose `routes`.
    #[must_use]
    pub fn with_routes(
        routes: ModelRoutes,
        config: &GatewayConfig,
        budget: DailyBudgetTracker,
        diagnostics: DiagnosticSink,
        cues: CueRecorder,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            live: LiveModel::new(routes),
            timeout_ms: config.runtime.model_timeout_ms,
            max_output_tokens: config.model.max_output_tokens,
            temperature: config.model.temperature,
            working_cue_ms: config.runtime.working_cue_ms,
            progress_note_ms: config.runtime.progress_note_ms,
            budget,
            usage_tx: None,
            diagnostics,
            cues,
            clock,
            turns: TurnRegistry::default(),
            preview: crate::preview::PreviewHub::default(),
            wait_places: Arc::new(Mutex::new(std::collections::HashMap::new())),
            render_cfg: Arc::new(RwLock::new(RenderRuntimeConfig::from_config(config))),
            soul_render_cfgs: Arc::new(RwLock::new(BTreeMap::new())),
            router: None,
            user_memory: None,
            user_memory_root: None,
            plugin_supervisor: Arc::new(RwLock::new(None)),
            last_wake_stats: Arc::new(Mutex::new(None)),
            circuit_breakers: CircuitBreakerRegistry::new(),
            attachment_store: Arc::new(RwLock::new(None)),
        }
    }

    /// Attaches the shared user-memory store + registry root for wake injection.
    pub(crate) fn attach_user_memory(
        &mut self,
        store: Arc<crate::user_memory::UserMemoryStore>,
        data_root: std::path::PathBuf,
    ) {
        self.user_memory = Some(store);
        self.user_memory_root = Some(data_root);
    }

    /// Attaches the live [`crate::waist2::BodyRouter`] so prompt rendering resolves data-driven
    /// place labels and connected bodies without hardcoded platform tables.
    pub(crate) fn attach_router(&mut self, router: crate::waist2::BodyRouter) {
        self.router = Some(router);
    }

    /// Shared handle to the optional live [`crate::supervisor::PluginSupervisor`] (wired by
    /// [`crate::GatewayOwner::new`] so owner-scoped `[RUNTIME]` reflects live plugin states).
    pub(crate) fn plugin_supervisor_handle(
        &self,
    ) -> Arc<RwLock<Option<crate::supervisor::PluginSupervisor>>> {
        Arc::clone(&self.plugin_supervisor)
    }

    /// Hot-reloads non-secret prompt-rendering metadata (timezone, person names, roles, plugin labels).
    pub(crate) fn reload_render_config(&self, config: &GatewayConfig) {
        let mut next = RenderRuntimeConfig::from_config(config);
        let mut guard = self.render_cfg.write_unpoisoned("render cfg lock");
        if next.model_cache_dir.is_none() {
            next.model_cache_dir = guard.model_cache_dir.clone();
        }
        if next.data_dir.is_none() {
            next.data_dir = guard.data_dir.clone();
        }
        *guard = next;
    }

    /// Registers or updates a non-default soul's prompt-rendering metadata.
    pub(crate) fn set_soul_render_config(&self, soul_id: &str, config: &GatewayConfig) {
        let mut next = RenderRuntimeConfig::from_config(config);
        let base_guard = self.render_cfg.read_unpoisoned("render cfg lock");
        if next.model_cache_dir.is_none() {
            next.model_cache_dir = base_guard.model_cache_dir.clone();
        }
        if next.data_dir.is_none() {
            next.data_dir = base_guard.data_dir.clone();
        }
        drop(base_guard);
        self.soul_render_cfgs
            .write_unpoisoned("soul render cfg lock")
            .insert(soul_id.to_owned(), next);
    }

    /// Evicts a non-default soul's cached prompt-rendering metadata.
    pub(crate) fn remove_soul_render_config(&self, soul_id: &str) {
        self.soul_render_cfgs
            .write_unpoisoned("soul render cfg lock")
            .remove(soul_id);
    }

    /// Attaches the custody store used for multimodal attachment pass-through.
    pub(crate) fn attach_attachment_store(
        &self,
        store: Arc<Mutex<crate::attachments::AttachmentStore>>,
    ) {
        *self
            .attachment_store
            .write_unpoisoned("attachment store lock") = Some(store);
    }

    /// Test-seam override for a soul's free-text instructions (production reads the registry).
    #[allow(dead_code)] // test seam; production resolves from the registry
    pub(crate) fn set_soul_instructions(&self, soul_id: &str, instructions: Option<String>) {
        if soul_id == crate::souls::DEFAULT_SOUL_ID {
            self.render_cfg
                .write_unpoisoned("render cfg lock")
                .soul_instructions = instructions;
        } else {
            let mut map = self
                .soul_render_cfgs
                .write_unpoisoned("soul render cfg lock");
            map.entry(soul_id.to_owned())
                .or_insert_with(|| RenderRuntimeConfig::from_config(&GatewayConfig::default()))
                .soul_instructions = instructions;
        }
    }

    /// Test-seam override for a soul's concurrent-turn cap (production reads the registry).
    #[allow(dead_code)] // test seam; production resolves from the registry
    pub(crate) fn set_soul_max_concurrent_turns(&self, soul_id: &str, limit: Option<u32>) {
        if soul_id == crate::souls::DEFAULT_SOUL_ID {
            self.render_cfg
                .write_unpoisoned("render cfg lock")
                .soul_max_concurrent_turns = limit;
        } else {
            let mut map = self
                .soul_render_cfgs
                .write_unpoisoned("soul render cfg lock");
            map.entry(soul_id.to_owned())
                .or_insert_with(|| RenderRuntimeConfig::from_config(&GatewayConfig::default()))
                .soul_max_concurrent_turns = limit;
        }
    }

    /// Effective soul instructions: explicit override first, then the souls registry
    /// (loaded read-only from the attached data root, mirroring user-memory injection).
    fn soul_instructions_for(&self, soul_id: &str) -> Option<String> {
        let overridden = if soul_id == crate::souls::DEFAULT_SOUL_ID {
            self.render_cfg
                .read_unpoisoned("render cfg lock")
                .soul_instructions
                .clone()
        } else {
            self.soul_render_cfgs
                .read_unpoisoned("soul render cfg lock")
                .get(soul_id)
                .and_then(|c| c.soul_instructions.clone())
        };
        if overridden.is_some() {
            return overridden;
        }
        let root = self.user_memory_root.as_ref()?;
        let reg = crate::souls::SoulRegistry::load_readonly(root);
        reg.soul_record(soul_id)?
            .instructions()
            .filter(|s| !s.is_empty())
    }

    /// Effective per-soul concurrent-turn cap: override first, then registry `limits`.
    fn soul_max_concurrent_turns_for(&self, soul_id: &str) -> Option<u32> {
        let overridden = if soul_id == crate::souls::DEFAULT_SOUL_ID {
            self.render_cfg
                .read_unpoisoned("render cfg lock")
                .soul_max_concurrent_turns
        } else {
            self.soul_render_cfgs
                .read_unpoisoned("soul render cfg lock")
                .get(soul_id)
                .and_then(|c| c.soul_max_concurrent_turns)
        };
        if overridden.is_some() {
            return overridden;
        }
        let root = self.user_memory_root.as_ref()?;
        let reg = crate::souls::SoulRegistry::load_readonly(root);
        reg.soul_record(soul_id)?.soul_limits().max_concurrent_turns
    }

    /// Shared handle to live render config (also consumed by `/status`).
    pub(crate) fn render_cfg_handle(&self) -> Arc<RwLock<RenderRuntimeConfig>> {
        Arc::clone(&self.render_cfg)
    }

    /// Returns the most recent reasoning wake's context stats (for `/context`).
    #[must_use]
    pub fn last_wake_context_stats(&self) -> Option<LastWakeContextStats> {
        self.last_wake_stats
            .lock_unpoisoned("last wake stats lock")
            .clone()
    }

    /// Shared handle to last-wake context stats (exposed on [`crate::GatewayHandle`] and `/context`).
    pub(crate) fn last_wake_stats_handle(&self) -> Arc<Mutex<Option<LastWakeContextStats>>> {
        Arc::clone(&self.last_wake_stats)
    }

    /// Attaches a usage persistence channel so completed/failed calls emit [`PersistedModelUsage`].
    #[must_use]
    pub(crate) fn with_usage_sink(mut self, usage_tx: UsageSink) -> Self {
        self.usage_tx = Some(usage_tx);
        self
    }

    /// The owner-only draft preview hub (see [`crate::preview`]).
    #[must_use]
    pub fn preview(&self) -> &crate::preview::PreviewHub {
        &self.preview
    }

    /// Returns the swappable provider routes (shared with the gateway handle).
    #[must_use]
    pub fn live_model(&self) -> &LiveModel {
        &self.live
    }

    /// Returns the shared [`CircuitBreakerRegistry`] tracking per-`(provider, model)` circuits.
    #[must_use]
    pub fn circuit_breakers(&self) -> &CircuitBreakerRegistry {
        &self.circuit_breakers
    }

    /// Returns the registry of in-flight model calls (used by `turn.cancel`).
    #[must_use]
    pub fn turns(&self) -> &TurnRegistry {
        &self.turns
    }

    /// Returns the owner-configured `[model].reasoning_effort` override (`None` = `auto`).
    #[must_use]
    pub(crate) fn configured_reasoning_effort(
        &self,
    ) -> Option<monoharness_reason::ReasoningEffort> {
        self.render_cfg
            .read_unpoisoned("render cfg lock")
            .reasoning_effort
    }

    /// Renders `plan` synchronously against `store` inside the Core owner task, returning a
    /// self-contained [`monoharness_reason::ModelRequest`] ready to run asynchronously.
    pub fn prepare_request(
        &self,
        purpose: ModelPurpose,
        plan: &ContextPlan,
        store: &dyn Store,
    ) -> monoharness_reason::ModelRequest {
        let route = self
            .live
            .route_for_soul(crate::souls::DEFAULT_SOUL_ID, purpose)
            .expect("default soul route always resolves");
        self.prepare_request_with_route(
            purpose,
            plan,
            store,
            &route,
            None,
            crate::souls::DEFAULT_SOUL_ID,
        )
    }

    pub(crate) fn prepare_request_for_soul(
        &self,
        soul_id: &str,
        purpose: ModelPurpose,
        plan: &ContextPlan,
        store: &dyn Store,
    ) -> Option<monoharness_reason::ModelRequest> {
        let route = self.live.route_for_soul(soul_id, purpose)?;
        let soul_rcfg = if soul_id == crate::souls::DEFAULT_SOUL_ID {
            None
        } else {
            self.soul_render_cfgs
                .read_unpoisoned("soul render cfg lock")
                .get(soul_id)
                .cloned()
        };
        let mut req = self.prepare_request_with_route(
            purpose,
            plan,
            store,
            &route,
            soul_rcfg.as_ref(),
            soul_id,
        );
        // Shared user memory injection (Reason wakes only): facts for the
        // persons visible in this plan, filtered by the soul's registry
        // read categories. Private soul memory is never injected here.
        if purpose == ModelPurpose::Reason
            && let (Some(um), Some(root)) = (&self.user_memory, &self.user_memory_root)
        {
            let mut persons: Vec<String> = Vec::new();
            if let Some(scope) = &plan.visible_scope {
                for m in &scope.audience.members {
                    persons.push(m.as_str().to_owned());
                }
            }
            for card in &plan.sections.source_cards {
                persons.push(card.actor_id.as_str().to_owned());
            }
            persons.sort();
            persons.dedup();
            let reg = crate::souls::SoulRegistry::load_readonly(root);
            let (categories, _) = reg.user_memory_access(soul_id);
            if !categories.is_empty() && !persons.is_empty() {
                let facts = um.facts_for(&persons, &categories);
                if !facts.is_empty() {
                    let msg = monoharness_reason::ModelMessage::text(
                        monoharness_reason::MessageRole::System,
                        crate::user_memory::UserMemoryStore::format_block(&facts),
                    );
                    let at = if req.messages.len() > 1 {
                        1
                    } else {
                        req.messages.len()
                    };
                    req.messages.insert(at, msg);
                }
            }
        }
        Some(req)
    }

    /// Resolves plan-visible attachment handles into provider parts (Reason wakes only).
    /// Runs after the context door gated the plan in the owner task, so the door
    /// decision on surviving segments is Allow; expiry and VisibleScope are still
    /// re-verified by `resolve_authorized_attachment` before any part is attached.
    /// Every failure degrades to a text metadata part; the turn never fails here.
    fn attach_resolved_attachments(
        &self,
        req: &mut monoharness_reason::ModelRequest,
        plan: &ContextPlan,
        store: &dyn Store,
        soul_id: &str,
    ) {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut pending: Vec<(AttachmentHandle, String, Option<EventId>)> = Vec::new();
        for seg in plan
            .sections
            .working_set
            .iter()
            .chain(plan.sections.recalled.iter())
            .chain(plan.sections.place_tail.iter())
            .chain(plan.sections.coalesced_triggers.iter())
            .chain(plan.sections.trigger.iter())
            .chain(
                plan.sections
                    .task
                    .iter()
                    .flat_map(monoharness_core::ModelTask::segments),
            )
        {
            for handle in &seg.attachments {
                if seen.insert(handle.handle_id.clone()) {
                    pending.push((
                        handle.clone(),
                        seg.origin_actor.actor_id().as_str().to_owned(),
                        seg.event_id,
                    ));
                }
            }
        }
        if pending.is_empty() {
            return;
        }
        // Every attach failure below logs its reason (Wave 5.1 vision
        // follow-up): the text note alone was invisible in production logs.
        let Some(custody) = self
            .attachment_store
            .read_unpoisoned("attachment store lock")
            .clone()
        else {
            for (handle, _, _) in &pending {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.attachments",
                    &format!(
                        "attachment {} unavailable: attachment custody store unavailable",
                        handle.handle_id
                    ),
                );
            }
            return;
        };
        let Some(scope) = plan.visible_scope.as_ref() else {
            for (handle, _, _) in &pending {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.attachments",
                    &format!(
                        "attachment {} unavailable: no visible scope in plan",
                        handle.handle_id
                    ),
                );
            }
            return;
        };
        let Some(user_idx) = req
            .messages
            .iter()
            .rposition(|m| m.role == MessageRole::User)
        else {
            for (handle, _, _) in &pending {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.attachments",
                    &format!(
                        "attachment {} unavailable: no user message in request",
                        handle.handle_id
                    ),
                );
            }
            return;
        };
        let now = self.clock.now();
        let door = monoharness_core::DoorDecision::Allow;
        let mut attached = 0usize;
        let mut total: u64 = 0;
        for (handle, origin_actor, event_id) in pending {
            let mut reason: Option<&'static str> = None;
            let mut part: Option<monoharness_reason::ResolvedAttachment> = None;
            let audience = event_id
                .and_then(|eid| store.get(eid).ok().flatten())
                .map(|rec| rec.audience);
            if attached >= MAX_PASSTHROUGH_ATTACHMENTS
                || total >= MAX_PASSTHROUGH_TOTAL_BYTES
                || handle.byte_len > MAX_PASSTHROUGH_ATTACHMENT_BYTES
            {
                reason = Some("size limit");
            } else if now > handle.expires_at_ms {
                reason = Some("expired");
            } else {
                match audience.as_ref() {
                    None => reason = Some("unknown audience"),
                    Some(aud) if !scope.allows(aud, event_id, now) => {
                        reason = Some("scope denied");
                    }
                    Some(_) => {}
                }
            }
            if reason.is_none()
                && let Some(audience) = audience.as_ref()
            {
                let mut scopes = vec![soul_id.to_owned()];
                if origin_actor != soul_id {
                    scopes.push(origin_actor);
                }
                // Wave 5 multimodal follow-through: web uploads live in the `web` custody
                // scope until promotion rewrites the handle; trying that scope last keeps
                // images visible on later turns of the same session even when the promoted
                // actor scope differs from both soul and origin ids.
                if !scopes.iter().any(|s| s == "web") {
                    scopes.push("web".to_owned());
                }
                for sc in &scopes {
                    let reader = crate::attachments::ScopedAttachmentBlobReader::new(
                        Arc::clone(&custody),
                        sc.clone(),
                        now,
                    );
                    let Ok(bytes) = reader.fetch_bytes(&handle) else {
                        continue;
                    };
                    if bytes.len() as u64 > MAX_PASSTHROUGH_ATTACHMENT_BYTES {
                        reason = Some("size limit");
                        break;
                    }
                    let Some(mime) = crate::attachments::sniff_attachment_mime(&bytes) else {
                        if handle.modality_slot == monoharness_protocol::ModalitySlot::SensorBlob {
                            reason = Some(
                                "non_pdf_file; inspect via staged workspace file or workspace tools",
                            );
                        } else {
                            reason = Some("unsupported type");
                        }
                        break;
                    };
                    let Some(slot) = crate::attachments::modality_slot_for_mime(mime) else {
                        reason = Some("unsupported type");
                        break;
                    };
                    let mut normalized = handle.clone();
                    normalized.modality_slot = slot;
                    let access = AttachmentAccessContext {
                        visible_scope: scope,
                        door_decision: &door,
                        item_audience: audience,
                        item_event_id: event_id,
                        now,
                    };
                    if let Ok(resolved) = monoharness_reason::resolve_authorized_attachment(
                        &normalized,
                        access,
                        &reader,
                        Some(mime),
                    ) {
                        total = total.saturating_add(bytes.len() as u64);
                        part = Some(resolved);
                        break;
                    }
                }
                if part.is_none() && reason.is_none() {
                    reason = Some("not in custody for this scope");
                }
            }
            match part {
                Some(resolved) => {
                    req.messages[user_idx]
                        .parts
                        .push(MessagePart::Attachment(resolved));
                    attached += 1;
                }
                None => {
                    let why = reason.unwrap_or("unavailable");
                    self.diagnostics.log(
                        self.clock.now(),
                        LogLevel::Warn,
                        "gateway.attachments",
                        &format!("attachment {} unavailable: {why}", handle.handle_id),
                    );
                    let note = if why.starts_with("non_pdf_file") {
                        format!("[attachment:{} {}]", handle.handle_id, why)
                    } else {
                        format!("[attachment:{} unavailable: {}]", handle.handle_id, why)
                    };
                    req.messages[user_idx].parts.push(MessagePart::Text(note));
                }
            }
        }
    }

    fn prepare_request_with_route(
        &self,
        purpose: ModelPurpose,
        plan: &ContextPlan,
        store: &dyn Store,
        route: &Route,
        rcfg_override: Option<&RenderRuntimeConfig>,
        soul_id: &str,
    ) -> monoharness_reason::ModelRequest {
        let request_id = plan.trigger_event_id.unwrap_or(EventId::new(0));
        let mut extras = RenderExtras::default();
        if let Err(err) = extras.populate_payloads_from_store(plan, store) {
            self.diagnostics.log(
                self.clock.now(),
                LogLevel::Warn,
                "gateway.render",
                &format!("failed to populate ContextPlan payloads for {request_id}: {err}"),
            );
        }
        let model_name = route.model.clone();
        let provider_label = route.label.clone();

        // Populate data-driven RenderExtras strictly within VisibleScope (Δ_NI = 0).
        let rcfg = rcfg_override
            .cloned()
            .unwrap_or_else(|| self.render_cfg.read_unpoisoned("render cfg lock").clone());
        if !rcfg.soul_timezone.trim().is_empty() {
            extras.timezone = Some(rcfg.soul_timezone.clone());
        }

        // 1. Place labels strictly for PlaceIds already present in `plan`.
        if let Some(router) = &self.router {
            let mut plan_places: BTreeSet<PlaceId> = BTreeSet::new();
            if let Some(p) = &plan.place {
                plan_places.insert(p.clone());
            }
            if let Some(p) = plan
                .visible_scope
                .as_ref()
                .and_then(|s| s.target_place.as_ref())
            {
                plan_places.insert(p.clone());
            }
            if let Some(p) = plan
                .sections
                .self_guide_snapshot
                .as_ref()
                .and_then(|g| g.visible_scope_summary.target_place.as_ref())
            {
                plan_places.insert(p.clone());
            }
            for seg in plan
                .sections
                .working_set
                .iter()
                .chain(plan.sections.recalled.iter())
                .chain(plan.sections.place_tail.iter())
                .chain(plan.sections.coalesced_triggers.iter())
                .chain(plan.sections.trigger.iter())
                .chain(
                    plan.sections
                        .task
                        .iter()
                        .flat_map(monoharness_core::ModelTask::segments),
                )
            {
                if let Some(p) = &seg.place {
                    plan_places.insert(p.clone());
                }
            }
            let body_display_names = router.body_display_names();
            for place in plan_places {
                if let Some(bid) = router.body_of_place_or_prefix(&place) {
                    let label = resolve_body_display_label(
                        &bid,
                        &body_display_names,
                        &rcfg.plugin_display_names,
                    );
                    if !label.is_empty() {
                        extras.place_labels.insert(place, label);
                    }
                }
            }
        }

        // 2. Actor display names & RoleDefinition.{label, context} strictly within `plan` (Δ_NI = 0).
        let mut visible_actors: BTreeSet<ActorId> = BTreeSet::new();
        if let Some(scope) = &plan.visible_scope {
            for member in &scope.audience.members {
                visible_actors.insert(member.clone());
            }
        }
        for card in &plan.sections.source_cards {
            visible_actors.insert(card.actor_id.clone());
        }
        for seg in plan
            .sections
            .working_set
            .iter()
            .chain(plan.sections.recalled.iter())
            .chain(plan.sections.place_tail.iter())
            .chain(plan.sections.coalesced_triggers.iter())
            .chain(plan.sections.trigger.iter())
            .chain(
                plan.sections
                    .task
                    .iter()
                    .flat_map(monoharness_core::ModelTask::segments),
            )
        {
            visible_actors.insert(seg.origin_actor.actor_id().clone());
        }

        let owner_actor = rcfg.owner_actor_id();
        for actor_id in &visible_actors {
            let person = rcfg.persons.iter().find(|p| &p.actor_id == actor_id);
            let is_owner = actor_id == &owner_actor || person.is_some_and(|p| p.is_owner);
            let display_name = person.and_then(|p| p.name.clone());

            let (role_label, role_context) = if let Some(rbac) = &rcfg.rbac {
                let defs = rbac.effective_roles(actor_id);
                let label = defs
                    .first()
                    .map(|d| d.label.clone().unwrap_or_else(|| d.name.clone()))
                    .or_else(|| is_owner.then(|| "owner".to_owned()));
                let contexts: Vec<String> = defs
                    .iter()
                    .filter_map(|d| d.context.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                let ctx_str = (!contexts.is_empty()).then(|| contexts.join("; "));
                (label, ctx_str)
            } else if is_owner {
                (Some("owner".to_owned()), None)
            } else if let Some(p) = person
                && !p.roles.is_empty()
            {
                (Some(p.roles.join(", ")), None)
            } else {
                (None, None)
            };

            if display_name.is_some() || role_label.is_some() || role_context.is_some() || is_owner
            {
                extras.actor_labels.insert(
                    actor_id.clone(),
                    ActorRenderMeta {
                        display_name,
                        role_label,
                        role_context,
                        is_owner,
                    },
                );
            }
        }

        // 3. RBAC-scoped RuntimeRenderSnapshot (owner-only topology & budget omitted for non-owners).
        let caller_actor = plan
            .sections
            .trigger
            .as_ref()
            .map(|s| s.origin_actor.actor_id())
            .or_else(|| {
                plan.sections
                    .coalesced_triggers
                    .last()
                    .map(|s| s.origin_actor.actor_id())
            });
        let caller_is_owner = caller_actor.is_some_and(|a| a == &owner_actor);
        let caller_role = if caller_is_owner {
            "owner".to_owned()
        } else if let Some(caller) = caller_actor {
            let registered = rcfg.persons.iter().any(|p| &p.actor_id == caller);
            rcfg.rbac
                .as_ref()
                .and_then(|r| r.effective_roles(caller).first().map(|d| d.name.clone()))
                .unwrap_or_else(|| {
                    if registered {
                        "member".to_owned()
                    } else {
                        "guest".to_owned()
                    }
                })
        } else {
            "system".to_owned()
        };

        let mut rt_snap = RuntimeRenderSnapshot {
            soul_name: Some(rcfg.soul_name.clone()),
            soul_language: Some(rcfg.soul_language.clone()),
            caller_role: Some(caller_role),
            caller_is_owner,
            ..RuntimeRenderSnapshot::default()
        };

        if caller_is_owner {
            if !rcfg.soul_timezone.trim().is_empty() {
                rt_snap.soul_timezone = Some(rcfg.soul_timezone.clone());
            }
            rt_snap.provider_id = Some(provider_label.clone());
            rt_snap.model_id = Some(model_name.clone());
            rt_snap.model_context_window = lookup_cached_model_context_window(
                rcfg.model_cache_dir.as_deref(),
                &provider_label,
                &model_name,
            );
            rt_snap.reasoning_effort = rcfg.reasoning_effort.map(|e| e.as_str().to_owned());
            let (used, limit) = self.budget.snapshot(self.clock.now());
            rt_snap.daily_tokens_used = Some(used);
            rt_snap.daily_token_limit = Some(limit);
            if let Some(router) = &self.router {
                let body_display_names = router.body_display_names();
                let mut labels: BTreeSet<String> = BTreeSet::new();
                for bid in router.connected_bodies() {
                    let label = resolve_body_display_label(
                        &bid,
                        &body_display_names,
                        &rcfg.plugin_display_names,
                    );
                    if !label.is_empty() {
                        labels.insert(label);
                    }
                }
                rt_snap.connected_bodies = labels.into_iter().collect();
            }
            if let Some(sup) = self
                .plugin_supervisor
                .read_unpoisoned("plugin supervisor lock")
                .as_ref()
            {
                rt_snap.plugins = sup
                    .list()
                    .into_iter()
                    .map(|info| {
                        let error_summary = match info.state {
                            crate::supervisor::PluginState::Failed => info.reason.clone(),
                            crate::supervisor::PluginState::NeedsSetup if info.needs.is_empty() => {
                                info.reason.clone()
                            }
                            _ => None,
                        };
                        RuntimePluginStatus {
                            kind: rcfg.plugin_kinds.get(&info.id).cloned(),
                            id: info.id,
                            state: info.state.as_str().to_owned(),
                            needs: info.needs,
                            error_summary,
                        }
                    })
                    .collect();
            }
            rt_snap.valve_mode = Some(rcfg.valve_mode.clone());
            rt_snap.guest_access = Some(rcfg.valve_guest_access);
            rt_snap.valve_toggles = Some(rcfg.valve_toggles.clone());
            rt_snap.rbac_fallback_role = rcfg.rbac.as_ref().and_then(|r| r.fallback_role.clone());
            let synthetic_guest = ActorId::new("__guest_probe__");
            rt_snap.rbac_guest_can_converse = Some(monoharness_valve::agent_converse_permitted(
                rcfg.rbac.as_ref(),
                Some(&owner_actor),
                &synthetic_guest,
                None,
                false,
                rcfg.valve_guest_access,
            ));
            let installed_ids: BTreeSet<String> =
                rt_snap.plugins.iter().map(|p| p.id.clone()).collect();
            let mut catalog_summaries: Vec<String> = Vec::new();
            for preset in crate::plugin_presets::all_plugin_presets() {
                let status = if installed_ids.contains(&preset.id) {
                    "installed"
                } else {
                    "available"
                };
                let dirs = crate::plugins::default_plugin_candidate_dirs(&preset.id);
                let scope = crate::plugins::load_plugin_manifest_from_dirs(&dirs)
                    .map_or(crate::plugins::AssistantScope::AllAssistants, |m| {
                        m.assistant_scope
                    });
                catalog_summaries.push(format!("{}({},{})", preset.id, status, scope.as_str()));
            }
            rt_snap.available_catalog_plugins = catalog_summaries;
        }
        extras.runtime = Some(rt_snap);

        if purpose == ModelPurpose::Reason {
            let stats = LastWakeContextStats {
                timestamp_ms: self.clock.now().as_millis(),
                place: plan.place.clone().or_else(|| {
                    plan.visible_scope
                        .as_ref()
                        .and_then(|s| s.target_place.clone())
                }),
                bytes_used: plan.sections.total_estimated_bytes,
                bytes_budget: plan.sections.budget_bytes,
                recalled_count: plan.sections.recalled.len(),
                dropped_count: plan.dropped_items.len(),
                static_prefix_digest_hex: encode_hex_bytes(&plan.static_prefix_digest),
                model_id: model_name.clone(),
                provider_id: provider_label,
            };
            *self.last_wake_stats.lock_unpoisoned("last wake stats lock") = Some(stats);
        }

        let native_tools = if purpose == ModelPurpose::Reason {
            let provider_supports_native_tools = route
                .provider
                .0
                .0
                .as_ref()
                .is_some_and(|p| p.supports_native_tools());
            if provider_supports_native_tools {
                build_native_tool_defs(plan)
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        extras.native_tool_calling = !native_tools.is_empty();

        let mut req =
            build_model_request_from_plan(plan, &extras, request_id, purpose, &model_name);
        if purpose == ModelPurpose::Reason {
            let mut insert_at = if req.messages.len() > 1 {
                1
            } else {
                req.messages.len()
            };
            if let Some(instructions) = self.soul_instructions_for(soul_id)
                && !instructions.trim().is_empty()
            {
                req.messages.insert(
                    insert_at,
                    monoharness_reason::ModelMessage::text(MessageRole::System, instructions),
                );
                insert_at += 1;
            }
            if let Some(data_dir) = rcfg.data_dir.as_deref()
                && let Some(skills_prompt) =
                    crate::skills::load_active_skills_index_prompt(data_dir, &rcfg.plugins, soul_id)
            {
                req.messages.insert(
                    insert_at,
                    monoharness_reason::ModelMessage::text(MessageRole::System, skills_prompt),
                );
            }
        }
        if purpose == ModelPurpose::Reason {
            self.attach_resolved_attachments(&mut req, plan, store, soul_id);
            req.native_tools = native_tools;
        }
        req.timeout_ms = self.timeout_ms;
        let place_str = plan
            .place
            .as_ref()
            .or_else(|| {
                plan.visible_scope
                    .as_ref()
                    .and_then(|s| s.target_place.as_ref())
            })
            .map(PlaceId::as_str);
        let is_messaging_channel = place_str.is_some_and(|p| {
            p.starts_with("telegram:") || p.starts_with("wa:") || p.starts_with("whatsapp:")
        });
        // Cap messaging replies to 4k tokens only when reasoning is explicitly off;
        // with reasoning active that cap would be consumed entirely by reasoning.
        let reasoning_off = rcfg.reasoning_effort == Some(monoharness_reason::ReasoningEffort::Off);
        let default_limit =
            if purpose == ModelPurpose::Reason && is_messaging_channel && reasoning_off {
                rcfg.output_limits.for_purpose(purpose).min(4_096)
            } else {
                rcfg.output_limits.for_purpose(purpose)
            };
        req.max_output_tokens = Some(
            rcfg.max_output_tokens
                .or(self.max_output_tokens)
                .unwrap_or(default_limit),
        );
        req.conversation_id = plan
            .place
            .as_ref()
            .or_else(|| {
                plan.visible_scope
                    .as_ref()
                    .and_then(|s| s.target_place.as_ref())
            })
            .map(|p| conversation_id_for(p.as_str()));
        req.temperature = rcfg.temperature.or(self.temperature);
        if let Some(place) = plan.place.as_ref().or_else(|| {
            plan.visible_scope
                .as_ref()
                .and_then(|s| s.target_place.as_ref())
        }) && let Ok(mut map) = self.wait_places.lock()
        {
            if map.len() > 1024 {
                map.clear();
            }
            map.insert(
                (request_id.as_u64(), req.conversation_id.clone()),
                place.clone(),
            );
        }
        // A draft preview is offered for a reasoning call triggered at the preview hub's own
        // place or a `web:` place while a listener is present, when cached discovery says the
        // model supports reasoning OR the profile explicitly configures reasoning effort.
        if purpose == ModelPurpose::Reason
            && self.preview.is_active()
            && plan.place.as_ref().is_some_and(|p| {
                p.as_str() == self.preview.place() || p.as_str().starts_with("web:")
            })
            && (cached_model_supports_reasoning(
                rcfg.model_cache_dir.as_deref(),
                route.label.as_str(),
                route.model.as_str(),
            ) || rcfg
                .reasoning_effort
                .is_some_and(|e| e != monoharness_reason::ReasoningEffort::Off))
            && let Some(place) = plan.place.as_ref()
        {
            self.preview.mark_eligible_for(
                request_id.as_u64(),
                req.conversation_id.clone(),
                place.as_str(),
            );
        }
        req
    }

    /// Executes `req` off the Core owner task under `model_timeout_ms` and returns the
    /// resulting Core [`Input`] (`ModelResult`, `ClassifyResult`, or `ModelFailure`).
    ///
    /// If the call is cancelled by the owner meanwhile (see [`TurnRegistry::cancel_reasoning`],
    /// which submits the `ModelFailure` itself) this returns the same cancel failure; callers
    /// that submit the returned input must use [`Self::execute_prepared_cancellable`] instead
    /// to avoid submitting it twice.
    pub async fn execute_prepared(&self, req: monoharness_reason::ModelRequest) -> Input {
        let request_id = req.request_id;
        match self.execute_prepared_cancellable(req).await {
            Some(input) => input,
            None => Input::ModelFailure {
                request_id,
                reason: CANCELLED_BY_OWNER.to_owned(),
            },
        }
    }

    /// Like [`Self::execute_prepared`] but returns `None` when the owner cancelled the call:
    /// the cancel path already submitted `Input::ModelFailure { cancelled_by_owner }`, and a
    /// result that still arrives from the abandoned blocking call is discarded (logged
    /// "late result discarded"). Cancel, completion and timeout race through one atomic
    /// compare-and-set, so exactly one of them submits an input for the request.
    pub async fn execute_prepared_cancellable(
        &self,
        req: monoharness_reason::ModelRequest,
    ) -> Option<Input> {
        self.execute_prepared_inner(req, None).await
    }

    /// Soul-scoped variant: usage is attributed to `soul_id` and the soul's own
    /// registered route provides the provider (fail-closed upstream when absent:
    /// `prepare_request_for_soul` returns `None` before this is reached).
    pub(crate) async fn execute_prepared_cancellable_for_soul(
        &self,
        req: monoharness_reason::ModelRequest,
        soul_id: &str,
    ) -> Option<Input> {
        self.execute_prepared_inner(req, Some(soul_id.to_owned()))
            .await
    }

    async fn execute_prepared_inner(
        &self,
        req: monoharness_reason::ModelRequest,
        soul_id: Option<String>,
    ) -> Option<Input> {
        let request_id = req.request_id;
        let purpose = req.purpose;
        let model = req.model.clone();
        if purpose == ModelPurpose::Reason {
            let sid = soul_id.as_deref().unwrap_or(crate::souls::DEFAULT_SOUL_ID);
            if let Some(limit) = self.soul_max_concurrent_turns_for(sid)
                && self.turns.in_flight_for_soul(soul_id.as_deref()) >= limit as usize
            {
                return Some(Input::ModelFailure {
                    request_id,
                    reason: "soul concurrency limit reached".to_owned(),
                });
            }
        }
        let timeout_ms = req.timeout_ms.max(1);
        let routes = self.live.snapshot();
        let (route, fallback_targets, fallback_policy) = match soul_id.as_deref() {
            Some(s) if s != crate::souls::DEFAULT_SOUL_ID => match routes.soul_routes.get(s) {
                Some(lr) => (
                    lr.route(purpose).clone(),
                    lr.fallback_targets.clone(),
                    lr.fallback_policy.clone(),
                ),
                None => {
                    self.diagnostics.log(
                        self.clock.now(),
                        LogLevel::Error,
                        "gateway.model",
                        &format!(
                            "no model route registered for soul '{s}'; refusing silent fallback to default route"
                        ),
                    );
                    return Some(Input::ModelFailure {
                        request_id,
                        reason: format!("no model route registered for soul '{s}'"),
                    });
                }
            },
            _ => (
                routes.route(purpose).clone(),
                routes.fallback_targets.clone(),
                routes.fallback_policy.clone(),
            ),
        };
        let provider_ref = route
            .provider
            .0
            .0
            .as_ref()
            .expect("provider present before drop");
        let provider_name = provider_ref.provider_name().to_owned();
        let started_at = self.clock.now();
        let used_route_label = route.label.clone();

        let wait_place =
            self.wait_places.lock().ok().and_then(|mut map| {
                map.remove(&(request_id.as_u64(), req.conversation_id.clone()))
            });
        let _cue_guard = spawn_wait_cue_monitor(
            Arc::clone(&self.clock),
            self.cues.clone(),
            format!("model:{request_id}"),
            wait_place.clone(),
            self.working_cue_ms,
            self.progress_note_ms,
        );

        let (call, _in_flight_guard) = self.turns.register(request_id, purpose, soul_id.clone());
        let (res_tx, mut res_rx) = tokio::sync::oneshot::channel::<WorkerOutcome>();
        let call_for_worker = Arc::clone(&call);
        let diagnostics = self.diagnostics.clone();
        let clock = Arc::clone(&self.clock);
        let budget_for_worker = self.budget.clone();
        let usage_tx_for_worker = self.usage_tx.clone();
        let circuit_breakers = self.circuit_breakers.clone();
        // The blocking HTTP call cannot be interrupted; on cancel/timeout it is abandoned and
        // finishes on its own thread, where losing the claim means its result is dropped.
        let preview_place = if purpose == ModelPurpose::Reason {
            self.preview
                .take_eligible_for(request_id.as_u64(), req.conversation_id.clone())
        } else {
            None
        };
        let preview = preview_place
            .as_deref()
            .filter(|_| self.preview.is_active())
            .map(|place| self.preview.publisher_for_place(place));
        let phase_hub = wait_place
            .as_ref()
            .filter(|place| {
                purpose == ModelPurpose::Reason
                    && self.preview.is_active()
                    && (place.as_str() == self.preview.place()
                        || place.as_str().starts_with("web:"))
            })
            .map(|place| self.preview.publisher_for_place(place.as_str()));
        // Place-scoped publisher for the per-call usage event (same eligibility as phases).
        let call_hub = phase_hub.clone();
        let call_effort = req
            .reasoning_effort
            .or_else(|| self.configured_reasoning_effort())
            .map(|e| e.wire_str().to_owned());
        if let Some(hub) = &phase_hub {
            hub.publish(&crate::preview::PreviewEvent::Phase {
                request_id: request_id.as_u64(),
                phase: "waiting_model".to_owned(),
                tool_name: None,
                attempt: None,
                detail: Some(model.clone()),
            });
        }
        let soul_id_for_worker = soul_id.clone();
        let model_for_worker = model.clone();
        let stream_activity = Arc::new(tokio::sync::Notify::new());
        let preview_streaming = preview.is_some();
        let stream_activity_worker = preview_streaming.then(|| Arc::clone(&stream_activity));
        // Reasoning calls can think for minutes between visible chunks; the 45s
        // preview idle deadline must not kill them while the provider is still alive.
        let reasoning_active = purpose == ModelPurpose::Reason
            && req
                .reasoning_effort
                .or_else(|| self.configured_reasoning_effort())
                != Some(monoharness_reason::ReasoningEffort::Off);
        let _detached = tokio::task::spawn_blocking(move || {
            let wall_start = std::time::Instant::now();
            let meter = AttemptMeterCtx {
                purpose,
                clock: &clock,
                budget: &budget_for_worker,
                usage_tx: usage_tx_for_worker.as_ref(),
                soul_id: soul_id_for_worker.as_deref(),
                diagnostics: &diagnostics,
            };

            let worker_outcome = if fallback_targets.is_empty() {
                let provider = Arc::clone(
                    route
                        .provider
                        .0
                        .0
                        .as_ref()
                        .expect("provider present before drop"),
                );
                let (repair_reason, outcome) = invoke_target_with_repair(
                    &provider,
                    &req,
                    preview.as_ref(),
                    phase_hub.as_ref(),
                    stream_activity_worker.as_ref(),
                    preview_place.as_deref().unwrap_or(""),
                    &call_for_worker,
                    wall_start,
                    timeout_ms,
                    &meter,
                    &route.label,
                    &model_for_worker,
                );
                WorkerOutcome {
                    used_provider_label: route.label,
                    used_model: model_for_worker,
                    first_failure_reason: repair_reason,
                    result: outcome,
                }
            } else {
                let mut candidates = Vec::with_capacity(1 + fallback_targets.len());
                candidates.push((route.clone(), true));
                for fb in fallback_targets {
                    candidates.push((fb, false));
                }
                execute_with_failover(
                    &candidates,
                    &fallback_policy,
                    &circuit_breakers,
                    &req,
                    preview.as_ref(),
                    phase_hub.as_ref(),
                    stream_activity_worker.as_ref(),
                    preview_place.as_deref().unwrap_or(""),
                    &call_for_worker,
                    wall_start,
                    timeout_ms,
                    &meter,
                )
            };

            let won = call_for_worker.try_claim();
            if let Some(hub) = &preview {
                let end = match (&worker_outcome.result, won) {
                    (_, false) => crate::preview::PreviewEnd::Cancelled,
                    (Ok(_), true) => crate::preview::PreviewEnd::Completed,
                    (Err(_), true) => crate::preview::PreviewEnd::Failed,
                };
                hub.publish(&crate::preview::PreviewEvent::End {
                    request_id: call_for_worker.request_id.as_u64(),
                    outcome: end,
                });
            }
            if won {
                let _ = res_tx.send(worker_outcome);
            } else {
                // Account for any upstream tokens already spent before timeout/cancel.
                let late_now = clock.now();
                match &worker_outcome.result {
                    Ok(success) => {
                        let _ = budget_for_worker.record_call(
                            late_now,
                            purpose,
                            &worker_outcome.used_provider_label,
                            &worker_outcome.used_model,
                            success.record.usage,
                        );
                        emit_persisted_usage(
                            usage_tx_for_worker.as_ref(),
                            soul_id_for_worker.as_deref(),
                            late_now,
                            purpose,
                            &worker_outcome.used_provider_label,
                            &worker_outcome.used_model,
                            success.record.usage,
                        );
                    }
                    Err(failure) if failure.record.usage.is_some() => {
                        let _ = budget_for_worker.record_call(
                            late_now,
                            purpose,
                            &worker_outcome.used_provider_label,
                            &worker_outcome.used_model,
                            failure.record.usage,
                        );
                        emit_persisted_usage(
                            usage_tx_for_worker.as_ref(),
                            soul_id_for_worker.as_deref(),
                            late_now,
                            purpose,
                            &worker_outcome.used_provider_label,
                            &worker_outcome.used_model,
                            failure.record.usage,
                        );
                    }
                    Err(_) => {}
                }
                diagnostics.log(
                    late_now,
                    LogLevel::Info,
                    "gateway.model",
                    &format!(
                        "late result discarded (request {})",
                        call_for_worker.request_id
                    ),
                );
            }
        });

        let waited = if preview_streaming {
            let total_cap_ms = timeout_ms.saturating_mul(3).clamp(timeout_ms, 600_000);
            let idle_ms = preview_idle_timeout_ms(timeout_ms, total_cap_ms, reasoning_active);
            let hard_deadline = started_at.saturating_add_ms(total_cap_ms);
            let mut deadline = started_at.saturating_add_ms(timeout_ms).min(hard_deadline);
            loop {
                tokio::select! {
                    biased;
                    () = call.cancelled.notified() => return None,
                    res = &mut res_rx => break Ok(res),
                    () = stream_activity.notified() => {
                        deadline = self
                            .clock
                            .now()
                            .saturating_add_ms(idle_ms)
                            .min(hard_deadline);
                    }
                    () = self.clock.sleep_until(deadline) => {
                        let reason = if deadline >= hard_deadline {
                            TimeoutReason::Hard { cap_ms: total_cap_ms }
                        } else {
                            TimeoutReason::Idle { idle_ms }
                        };
                        break Err(reason);
                    }
                }
            }
        } else {
            tokio::select! {
                biased;
                () = call.cancelled.notified() => return None,
                res = run_with_clock_timeout(self.clock.as_ref(), timeout_ms, &mut res_rx) => {
                    res.map_err(|_| TimeoutReason::Deadline { timeout_ms })
                }
            }
        };

        let waited = match waited {
            Err(reason) => {
                if call.try_claim() {
                    let input = self.timeout_failure(
                        request_id,
                        purpose,
                        provider_name,
                        model.clone(),
                        reason,
                        started_at,
                    );
                    publish_model_call(
                        call_hub.as_ref(),
                        &used_route_label,
                        call_effort.as_deref(),
                        &ModelCallRecord {
                            request_id,
                            purpose,
                            provider: String::new(),
                            model,
                            usage: None,
                            latency_ms: self.clock.now().saturating_sub_ms(started_at),
                            outcome: CallOutcome::Failed(ProviderFailureClass::Timeout),
                            strict_schema: true,
                        },
                        false,
                    );
                    return Some(input);
                }
                // Lost the claim: either the owner cancelled, or the worker just delivered.
                tokio::select! {
                    biased;
                    () = call.cancelled.notified() => return None,
                    res = &mut res_rx => res,
                }
            }
            Ok(res) => res,
        };

        match waited {
            Err(_worker_dropped) => {
                if !call.try_claim() {
                    return None;
                }
                let elapsed = self.clock.now().saturating_sub_ms(started_at);
                let record = ModelCallRecord {
                    request_id,
                    purpose,
                    provider: provider_name,
                    model: model.clone(),
                    usage: None,
                    latency_ms: elapsed,
                    outcome: CallOutcome::Failed(ProviderFailureClass::Server),
                    strict_schema: true,
                };
                self.diagnostics.record_model_call(record);
                let msg = "model worker panicked".to_owned();
                self.diagnostics
                    .log(self.clock.now(), LogLevel::Error, "gateway.model", &msg);
                Some(Input::ModelFailure {
                    request_id,
                    reason: self.diagnostics.redact(&msg),
                })
            }
            Ok(worker_outcome) => {
                let used_label = worker_outcome.used_provider_label;
                let used_model = worker_outcome.used_model;
                if let Some(redacted_reason) = worker_outcome.first_failure_reason {
                    self.diagnostics.log(
                        self.clock.now(),
                        LogLevel::Warn,
                        "gateway.model",
                        &format!("schema repair retry after invalid output: {redacted_reason}"),
                    );
                }
                match worker_outcome.result {
                    Ok(success) => {
                        let now = self.clock.now();
                        let tokens = success.record.usage.map_or(0, |u| u.total_tokens);
                        let (_used, _limit) = self.budget.record_call(
                            now,
                            purpose,
                            &used_label,
                            &used_model,
                            success.record.usage,
                        );
                        emit_persisted_usage(
                            self.usage_tx.as_ref(),
                            soul_id.as_deref(),
                            now,
                            purpose,
                            &used_label,
                            &used_model,
                            success.record.usage,
                        );
                        self.diagnostics.record_model_call(success.record.clone());
                        publish_model_call(
                            call_hub.as_ref(),
                            &used_label,
                            call_effort.as_deref(),
                            &success.record,
                            true,
                        );
                        self.diagnostics.log(
                            now,
                            LogLevel::Info,
                            "gateway.model",
                            &format!(
                                "model call ok provider={} model={} purpose={:?} tokens={} cached={:?} latency_ms={}",
                                used_label,
                                used_model,
                                success.record.purpose,
                                tokens,
                                success.record.usage.and_then(|u| u.cached_tokens),
                                success.record.latency_ms
                            ),
                        );
                        Some(match success.output {
                            ModelOutput::ThoughtActs(parsed) => Input::ModelResult {
                                request_id,
                                acts: parsed.acts,
                            },
                            ModelOutput::Verdict(verdict) => Input::ClassifyResult {
                                request_id,
                                verdict,
                            },
                        })
                    }
                    Err(failure) => {
                        let now = self.clock.now();
                        if failure.record.usage.is_some() {
                            let _ = self.budget.record_call(
                                now,
                                purpose,
                                &used_label,
                                &used_model,
                                failure.record.usage,
                            );
                            emit_persisted_usage(
                                self.usage_tx.as_ref(),
                                soul_id.as_deref(),
                                now,
                                purpose,
                                &used_label,
                                &used_model,
                                failure.record.usage,
                            );
                        }
                        let mut record = *failure.record.clone();
                        record.model = self.diagnostics.redact(&record.model);
                        publish_model_call(
                            call_hub.as_ref(),
                            &used_label,
                            call_effort.as_deref(),
                            &record,
                            false,
                        );
                        self.diagnostics.record_model_call(record);
                        let redacted_reason = self.diagnostics.redact(&failure.to_string());
                        self.diagnostics.log(
                            now,
                            LogLevel::Warn,
                            "gateway.model",
                            &redacted_reason,
                        );
                        Some(Input::ModelFailure {
                            request_id,
                            reason: redacted_reason,
                        })
                    }
                }
            }
        }
    }

    fn timeout_failure(
        &self,
        request_id: EventId,
        purpose: ModelPurpose,
        provider_name: String,
        model: String,
        reason: TimeoutReason,
        started_at: Time,
    ) -> Input {
        let elapsed = self.clock.now().saturating_sub_ms(started_at);
        let record = ModelCallRecord {
            request_id,
            purpose,
            provider: provider_name,
            model: model.clone(),
            usage: None,
            latency_ms: elapsed,
            outcome: CallOutcome::Failed(ProviderFailureClass::Timeout),
            strict_schema: true,
        };
        self.diagnostics.record_model_call(record);
        let msg = format_timeout_message(reason, elapsed, &model, purpose);
        self.diagnostics
            .log(self.clock.now(), LogLevel::Warn, "gateway.model", &msg);
        Input::ModelFailure {
            request_id,
            reason: self.diagnostics.redact(&msg),
        }
    }

    /// Returns the shared [`DailyBudgetTracker`].
    #[must_use]
    pub fn budget(&self) -> &DailyBudgetTracker {
        &self.budget
    }
}

/// Publishes the per-call usage event to the place-scoped preview hub (no-op without a listener).
fn publish_model_call(
    hub: Option<&crate::preview::PreviewHub>,
    route: &str,
    effort: Option<&str>,
    record: &ModelCallRecord,
    ok: bool,
) {
    let Some(hub) = hub else {
        return;
    };
    hub.publish(&crate::preview::PreviewEvent::ModelCall {
        request_id: record.request_id.as_u64(),
        provider_route: route.to_owned(),
        model: record.model.clone(),
        effort: effort.map(ToOwned::to_owned),
        latency_ms: record.latency_ms,
        ok,
        usage: record.usage.map(|u| crate::preview::PreviewUsage {
            input_tokens: u.input_tokens,
            cached_tokens: u.cached_tokens,
            output_tokens: u.output_tokens,
            reasoning_tokens: u.reasoning_tokens,
        }),
    });
}

struct WorkerOutcome {
    used_provider_label: String,
    used_model: String,
    first_failure_reason: Option<String>,
    result: Result<ModelCallSuccess, ModelCallFailure>,
}

/// Which deadline actually fired for a model call, so the failure reason is accurate.
#[derive(Debug, Clone, Copy)]
enum TimeoutReason {
    /// No stream activity within `idle_ms` after the last activity.
    Idle { idle_ms: u64 },
    /// The total streaming cap (`timeout_ms * 3`) was reached.
    Hard { cap_ms: u64 },
    /// Non-preview call hit the single model timeout deadline.
    Deadline { timeout_ms: u64 },
}

/// Idle deadline for a preview-streaming call. Reasoning calls may think for minutes
/// between visible chunks, so they get at least the model timeout (>= 120s) instead of
/// the 45s non-reasoning idle window.
fn preview_idle_timeout_ms(timeout_ms: u64, total_cap_ms: u64, reasoning_active: bool) -> u64 {
    if reasoning_active {
        timeout_ms.max(120_000).min(total_cap_ms)
    } else {
        45_000_u64.min(total_cap_ms)
    }
}

fn format_timeout_message(
    reason: TimeoutReason,
    elapsed_ms: u64,
    model: &str,
    purpose: ModelPurpose,
) -> String {
    match reason {
        TimeoutReason::Idle { idle_ms } => format!(
            "model call timed out after {elapsed_ms}ms (idle timeout {idle_ms}ms without stream activity; model '{model}', purpose {purpose:?})"
        ),
        TimeoutReason::Hard { cap_ms } => format!(
            "model call timed out after {elapsed_ms}ms (hard deadline {cap_ms}ms; model '{model}', purpose {purpose:?})"
        ),
        TimeoutReason::Deadline { timeout_ms } => format!(
            "model call timed out after {timeout_ms}ms (model '{model}', purpose {purpose:?})"
        ),
    }
}

struct AttemptMeterCtx<'a> {
    purpose: ModelPurpose,
    clock: &'a Arc<dyn Clock>,
    budget: &'a DailyBudgetTracker,
    usage_tx: Option<&'a UsageSink>,
    soul_id: Option<&'a str>,
    diagnostics: &'a DiagnosticSink,
}

fn meter_failed_repair_attempt(
    meter: &AttemptMeterCtx<'_>,
    route_label: &str,
    model: &str,
    first_err: &ModelCallFailure,
) -> String {
    let attempt1_now = meter.clock.now();
    let _ = meter.budget.record_call(
        attempt1_now,
        meter.purpose,
        route_label,
        model,
        first_err.record.usage,
    );
    emit_persisted_usage(
        meter.usage_tx,
        meter.soul_id,
        attempt1_now,
        meter.purpose,
        route_label,
        model,
        first_err.record.usage,
    );
    let mut record = *first_err.record.clone();
    record.model = meter.diagnostics.redact(&record.model);
    meter.diagnostics.record_model_call(record);
    meter.diagnostics.redact(&first_err.to_string())
}

/// `true` when a Reason step executed only `chat.speak` acts (private
/// `think` acts allowed): no tool/other act ran, so the step alone must not
/// be treated as turn completion when untouched work remains (Wave 5.1
/// speak-only continuation guard).
fn output_is_speak_only(output: &ModelOutput) -> bool {
    let ModelOutput::ThoughtActs(parsed) = output else {
        return false;
    };
    if parsed.fallback_plain_text || parsed.acts.is_empty() {
        return false;
    }
    let mut saw_speak = false;
    for act in &parsed.acts {
        match act {
            monoharness_protocol::ThoughtAct::Think { .. } => {}
            monoharness_protocol::ThoughtAct::Act { capability_id, .. }
                if capability_id.as_str() == "chat.speak" =>
            {
                saw_speak = true;
            }
            _ => return false,
        }
    }
    saw_speak
}

/// Untouched-work signals visible in the current user turn: unresolved
/// `[attachment:` markers or staged `.uploads/` file references in the active
/// `[TRIGGER]` (ignoring system instructions and older conversation history).
fn request_has_untouched_work(req: &monoharness_reason::ModelRequest) -> bool {
    req.messages
        .iter()
        .filter(|m| m.role == monoharness_reason::MessageRole::User)
        .flat_map(|m| &m.parts)
        .any(|part| match part {
            // Native multimodal bytes are already inline in the model's context;
            // only staged/unresolved file pointers require a tool read.
            MessagePart::Attachment(_) => false,
            MessagePart::Text(t) => {
                let scope = match t.find("[TRIGGER]") {
                    Some(idx) => &t[idx..],
                    None => t.as_str(),
                };
                scope.contains("[staged_workspace_file:")
                    || scope.contains(".uploads/")
                    || scope.contains("[attachment:")
            }
        })
}

/// Returns true when the wake offers at least one executable non-chat tool
/// AND the `[TRIGGER]` in the request is a fresh user input (not a tool receipt
/// or background completion wakeup) whose speak-only response appears to be an
/// unfinished holding preamble ("sebentar ya, sedang kubuatkan...") or an
/// unbacked completion claim ("berhasil disimpan") despite zero tools running.
fn speak_only_requires_action_continuation(
    req: &monoharness_reason::ModelRequest,
    speak_texts: &[String],
) -> bool {
    if request_has_untouched_work(req) {
        return true;
    }
    let has_action_tools = req
        .native_tools
        .iter()
        .any(|d| d.capability_id != "chat.speak");
    let has_prompt_caps = !has_action_tools
        && req.messages.iter().flat_map(|m| &m.parts).any(|p| match p {
            MessagePart::Text(t) => {
                t.contains("artifact.write")
                    || t.contains("workspace.run")
                    || t.contains("system.schedule_manage")
                    || t.contains("system.config_set")
                    || t.contains("system.soul_manage")
                    || t.contains("skill.read")
            }
            MessagePart::Attachment(_) => false,
        });
    if !has_action_tools && !has_prompt_caps {
        return false;
    }
    // Only check fresh user turns — tool receipt / bg completion wakes carry
    // tool_receipt / bg_job_completed / schedule_fired markers in [TRIGGER].
    let is_fresh_user_wake = req.messages.iter().flat_map(|m| &m.parts).any(|p| match p {
        MessagePart::Text(t) => {
            if let Some(trig_start) = t.find("[TRIGGER]") {
                let trig = &t[trig_start..];
                !trig.contains("tool_receipt")
                    && !trig.contains("bg_job_completed")
                    && !trig.contains("schedule_fired")
                    && !trig.contains("capability_receipt")
            } else {
                false
            }
        }
        MessagePart::Attachment(_) => false,
    });
    if !is_fresh_user_wake {
        return false;
    }
    let combined = speak_texts.join(" ");
    let trimmed = combined.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let ends_ellipsis = trimmed.ends_with("...") || trimmed.ends_with('…');
    let holding_markers = [
        "sebentar",
        "tunggu sebentar",
        "mohon tunggu",
        "sedang saya",
        "sedang ku",
        "sedang kusiapkan",
        "kubuatkan",
        "saya cek",
        "saya baca",
        "saya jalankan",
        "saya simpan",
        "saya buatkan",
        "akan saya",
        "mari saya",
        "one moment",
        "just a moment",
        "hang on",
        "hold on",
        "let me ",
        "i'll ",
        "i will ",
        "checking ",
        "reading ",
        "working on",
    ];
    let unbacked_claim_markers = [
        "berhasil disimpan",
        "sudah saya simpan",
        "sudah disimpan",
        "sudah dijadwalkan",
        "berhasil dijadwalkan",
        "berhasil dibuat",
        "artifact saved",
        "saved as an artifact",
        "successfully scheduled",
    ];
    let looks_holding = trimmed.len() <= 320
        && (ends_ellipsis || holding_markers.iter().any(|m| lower.contains(m)));
    let looks_unbacked_claim =
        trimmed.len() <= 480 && unbacked_claim_markers.iter().any(|m| lower.contains(m));
    looks_holding || looks_unbacked_claim
}

/// Visible `chat.speak` payload texts of a model output (lossy UTF-8).
fn output_speak_texts(output: &ModelOutput) -> Vec<String> {
    let ModelOutput::ThoughtActs(parsed) = output else {
        return Vec::new();
    };
    parsed
        .acts
        .iter()
        .filter_map(|act| match act {
            monoharness_protocol::ThoughtAct::Act {
                capability_id,
                payload,
                ..
            } if capability_id.as_str() == "chat.speak" => {
                Some(String::from_utf8_lossy(payload.as_bytes()).into_owned())
            }
            _ => None,
        })
        .collect()
}

/// Builds a speak-only continuation reprompt (mirrors the repair
/// pattern): replay the preamble as assistant text, then order tool calls
/// now. Applied at most twice per wake by `invoke_target_with_repair`.
fn build_speak_only_continuation_request(
    req: &monoharness_reason::ModelRequest,
    first_ok: &ModelCallSuccess,
    remaining_ms: u64,
) -> monoharness_reason::ModelRequest {
    let mut continuation = req.clone();
    continuation.timeout_ms = remaining_ms;
    let speak_text = output_speak_texts(&first_ok.output)
        .into_iter()
        .next()
        .unwrap_or_default();
    let assistant_text = if speak_text.trim().is_empty() {
        truncate_utf8(&first_ok.raw_text, 4096).to_owned()
    } else {
        truncate_utf8(&speak_text, 4096).to_owned()
    };
    continuation
        .messages
        .push(monoharness_reason::ModelMessage::text(
            monoharness_reason::MessageRole::Assistant,
            assistant_text,
        ));
    continuation.messages.push(monoharness_reason::ModelMessage::text(
        monoharness_reason::MessageRole::User,
        "Your previous reply only spoke to the user and called no tools, but this turn still has untouched work: the task you just promised has not been started with any tool call yet (this includes attached or staged files no tool has read). Do not end the turn on a preamble. Call tools as tools NOW to start that work, then continue the turn until the work is actually done.",
    ));
    continuation
}

#[allow(clippy::too_many_arguments)]
fn invoke_once_with_preview(
    provider: &Arc<dyn ModelProvider>,
    req: &monoharness_reason::ModelRequest,
    preview: Option<&crate::preview::PreviewHub>,
    phase_hub: Option<&crate::preview::PreviewHub>,
    stream_activity: Option<&Arc<tokio::sync::Notify>>,
    preview_place: &str,
    call_for_worker: &Arc<InFlightCall>,
    stream_draft: bool,
) -> Result<ModelCallSuccess, ModelCallFailure> {
    match preview {
        Some(hub) => {
            let id = call_for_worker.request_id.as_u64();
            let draft_place = if preview_place.is_empty() {
                hub.place()
            } else {
                preview_place
            };
            let mut extractor = crate::preview::DraftExtractor::new(draft_place);
            let call = Arc::clone(call_for_worker);
            let activity_text = stream_activity.cloned();
            let mut sink = |delta: &str| {
                if !stream_draft || call.is_claimed() {
                    return;
                }
                if let Some(n) = &activity_text {
                    n.notify_one();
                }
                if let Some(text) = extractor.push(delta) {
                    hub.publish(&crate::preview::PreviewEvent::Draft {
                        request_id: id,
                        text,
                    });
                }
            };
            let reasoning_call = Arc::clone(call_for_worker);
            let activity_reasoning = stream_activity.cloned();
            let mut emitted_reasoning_phase = false;
            let mut reasoning_sink = |chunk: &str| {
                if reasoning_call.is_claimed() {
                    return;
                }
                if let Some(n) = &activity_reasoning {
                    n.notify_one();
                }
                if !emitted_reasoning_phase
                    && !chunk.is_empty()
                    && let Some(ph) = phase_hub
                {
                    emitted_reasoning_phase = true;
                    ph.publish(&crate::preview::PreviewEvent::Phase {
                        request_id: id,
                        phase: "reasoning".to_owned(),
                        tool_name: None,
                        attempt: None,
                        detail: None,
                    });
                }
                hub.publish(&crate::preview::PreviewEvent::Reasoning {
                    request_id: id,
                    text: chunk.to_owned(),
                });
            };
            let activity_call = Arc::clone(call_for_worker);
            let activity_notify = stream_activity.cloned();
            let mut activity_sink = || {
                if activity_call.is_claimed() {
                    return;
                }
                if let Some(n) = &activity_notify {
                    n.notify_one();
                }
            };
            provider.invoke_streaming_with_activity(
                req,
                &mut sink,
                &mut reasoning_sink,
                &mut activity_sink,
            )
        }
        None => provider.invoke(req),
    }
}

#[allow(clippy::too_many_arguments)]
fn invoke_target_with_repair(
    provider: &Arc<dyn ModelProvider>,
    req: &monoharness_reason::ModelRequest,
    preview: Option<&crate::preview::PreviewHub>,
    phase_hub: Option<&crate::preview::PreviewHub>,
    stream_activity: Option<&Arc<tokio::sync::Notify>>,
    preview_place: &str,
    call_for_worker: &Arc<InFlightCall>,
    wall_start: std::time::Instant,
    timeout_ms: u64,
    meter: &AttemptMeterCtx<'_>,
    route_label: &str,
    model: &str,
) -> (Option<String>, Result<ModelCallSuccess, ModelCallFailure>) {
    let attempt1 = invoke_once_with_preview(
        provider,
        req,
        preview,
        phase_hub,
        stream_activity,
        preview_place,
        call_for_worker,
        true,
    );

    let purpose = meter.purpose;
    match attempt1 {
        Err(first_err)
            if matches!(purpose, ModelPurpose::Reason | ModelPurpose::Consolidate)
                && first_err.class == ProviderFailureClass::InvalidOutput
                && first_err.failed_wake.is_some()
                && !call_for_worker.is_claimed() =>
        {
            let elapsed_ms = wall_start.elapsed().as_millis() as u64;
            let remaining_ms = timeout_ms.saturating_sub(elapsed_ms);
            if remaining_ms > 500
                && let Some(fw) = first_err.failed_wake.as_deref()
            {
                if let Some(hub) = phase_hub {
                    hub.publish(&crate::preview::PreviewEvent::Phase {
                        request_id: call_for_worker.request_id.as_u64(),
                        phase: "retry".to_owned(),
                        tool_name: None,
                        attempt: Some(2),
                        detail: Some("repairing structured output".to_owned()),
                    });
                }
                let redacted_reason =
                    meter_failed_repair_attempt(meter, route_label, model, &first_err);
                let repair_req = build_repair_request(req, &first_err, fw, remaining_ms);
                let attempt2 = reject_plain_text_fallback(
                    invoke_once_with_preview(
                        provider,
                        &repair_req,
                        preview,
                        phase_hub,
                        stream_activity,
                        preview_place,
                        call_for_worker,
                        false,
                    ),
                    purpose,
                );
                (Some(redacted_reason), attempt2)
            } else {
                (None, Err(first_err))
            }
        }
        Ok(first_ok)
            if matches!(purpose, ModelPurpose::Reason | ModelPurpose::Consolidate)
                && matches!(&first_ok.output, ModelOutput::ThoughtActs(p) if p.fallback_plain_text)
                && !call_for_worker.is_claimed() =>
        {
            let first_err = plain_text_fallback_failure(first_ok);
            let elapsed_ms = wall_start.elapsed().as_millis() as u64;
            let remaining_ms = timeout_ms.saturating_sub(elapsed_ms);
            if remaining_ms > 500
                && let Some(fw) = first_err.failed_wake.as_deref()
            {
                if let Some(hub) = phase_hub {
                    hub.publish(&crate::preview::PreviewEvent::Phase {
                        request_id: call_for_worker.request_id.as_u64(),
                        phase: "retry".to_owned(),
                        tool_name: None,
                        attempt: Some(2),
                        detail: Some("retrying structured output format".to_owned()),
                    });
                }
                let redacted_reason =
                    meter_failed_repair_attempt(meter, route_label, model, &first_err);
                let repair_req = build_repair_request(req, &first_err, fw, remaining_ms);
                let attempt2 = reject_plain_text_fallback(
                    invoke_once_with_preview(
                        provider,
                        &repair_req,
                        preview,
                        phase_hub,
                        stream_activity,
                        preview_place,
                        call_for_worker,
                        false,
                    ),
                    purpose,
                );
                (Some(redacted_reason), attempt2)
            } else {
                (None, Err(first_err))
            }
        }
        Ok(first_ok)
            if purpose == ModelPurpose::Reason
                && output_is_speak_only(&first_ok.output)
                && speak_only_requires_action_continuation(
                    req,
                    &output_speak_texts(&first_ok.output),
                )
                && !call_for_worker.is_claimed() =>
        {
            // Speak-only continuation guard (Wave 5.1/5.2): a preamble-only step
            // must not close a turn that still has untouched attachments/staged files
            // or returned an unfinished holding/unbacked-claim preamble without
            // calling a tool. Reprompt at most twice; suppress duplicate drafts on retry.
            let elapsed_ms = wall_start.elapsed().as_millis() as u64;
            let remaining_ms = timeout_ms.saturating_sub(elapsed_ms);
            if remaining_ms > 500 {
                let mut chosen: Option<ModelCallSuccess> = None;
                for attempt in 2..=3u32 {
                    let elapsed_ms = wall_start.elapsed().as_millis() as u64;
                    let remaining_ms = timeout_ms.saturating_sub(elapsed_ms);
                    if remaining_ms <= 500 {
                        break;
                    }
                    if let Some(hub) = phase_hub {
                        hub.publish(&crate::preview::PreviewEvent::Phase {
                            request_id: call_for_worker.request_id.as_u64(),
                            phase: "retry".to_owned(),
                            tool_name: None,
                            attempt: Some(attempt),
                            detail: Some("continuing turn: tool work pending".to_owned()),
                        });
                    }
                    let continuation_req =
                        build_speak_only_continuation_request(req, &first_ok, remaining_ms);
                    match invoke_once_with_preview(
                        provider,
                        &continuation_req,
                        preview,
                        phase_hub,
                        stream_activity,
                        preview_place,
                        call_for_worker,
                        false,
                    ) {
                        Ok(second)
                            if !output_is_speak_only(&second.output)
                                && !matches!(&second.output, ModelOutput::ThoughtActs(p) if p.fallback_plain_text) =>
                        {
                            chosen = Some(second);
                            break;
                        }
                        _ => {}
                    }
                }
                (None, Ok(chosen.unwrap_or(first_ok)))
            } else {
                (None, Ok(first_ok))
            }
        }
        other => (None, other),
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_with_failover(
    candidates: &[(Route, bool)],
    policy: &crate::config::ModelFallbackConfig,
    circuit_breakers: &CircuitBreakerRegistry,
    req: &monoharness_reason::ModelRequest,
    preview: Option<&crate::preview::PreviewHub>,
    phase_hub: Option<&crate::preview::PreviewHub>,
    stream_activity: Option<&Arc<tokio::sync::Notify>>,
    preview_place: &str,
    call_for_worker: &Arc<InFlightCall>,
    wall_start: std::time::Instant,
    timeout_ms: u64,
    meter: &AttemptMeterCtx<'_>,
) -> WorkerOutcome {
    let mut last_failure: Option<WorkerOutcome> = None;

    for (target_idx, (cand_route, is_primary)) in candidates.iter().enumerate() {
        if call_for_worker.is_claimed() {
            break;
        }
        match circuit_breakers.before_call(
            &cand_route.label,
            &cand_route.model,
            meter.clock.now(),
            policy.cooldown_secs,
        ) {
            CircuitCheck::OpenBlocked => {
                meter.diagnostics.log(
                    meter.clock.now(),
                    LogLevel::Warn,
                    "gateway.circuit_breaker",
                    &format!(
                        "skipping open circuit provider={} model={} request={}",
                        cand_route.label, cand_route.model, req.request_id
                    ),
                );
                continue;
            }
            CircuitCheck::HalfOpenProbe { transitioned } => {
                if transitioned {
                    meter.diagnostics.log(
                        meter.clock.now(),
                        LogLevel::Info,
                        "gateway.circuit_breaker",
                        &format!(
                            "probing half-open circuit provider={} model={} request={}",
                            cand_route.label, cand_route.model, req.request_id
                        ),
                    );
                }
            }
            CircuitCheck::Allowed => {}
        }

        if !is_primary {
            meter.diagnostics.log(
                meter.clock.now(),
                LogLevel::Warn,
                "gateway.circuit_breaker",
                &format!(
                    "failing over request {} to fallback provider={} model={}",
                    req.request_id, cand_route.label, cand_route.model
                ),
            );
        }

        let provider = Arc::clone(
            cand_route
                .provider
                .0
                .0
                .as_ref()
                .expect("provider present before drop"),
        );

        for attempt in 0..=policy.max_retries {
            if call_for_worker.is_claimed() {
                break;
            }
            let elapsed_ms = wall_start.elapsed().as_millis() as u64;
            let remaining_ms = timeout_ms.saturating_sub(elapsed_ms).max(1);
            let mut cand_req = req.clone();
            cand_req.model = cand_route.model.clone();
            cand_req.timeout_ms = remaining_ms;
            let use_preview = if *is_primary && attempt == 0 {
                preview
            } else {
                None
            };
            if (attempt > 0 || !is_primary)
                && let Some(hub) = phase_hub
            {
                hub.publish(&crate::preview::PreviewEvent::Phase {
                    request_id: call_for_worker.request_id.as_u64(),
                    phase: "retry".to_owned(),
                    tool_name: None,
                    attempt: Some(attempt + 1),
                    detail: Some(format!("{} / {}", cand_route.label, cand_route.model)),
                });
            }

            let (repair_reason, outcome) = invoke_target_with_repair(
                &provider,
                &cand_req,
                use_preview,
                phase_hub,
                if use_preview.is_some() {
                    stream_activity
                } else {
                    None
                },
                preview_place,
                call_for_worker,
                wall_start,
                timeout_ms,
                meter,
                &cand_route.label,
                &cand_route.model,
            );

            match outcome {
                Ok(success) => {
                    if circuit_breakers.record_success(&cand_route.label, &cand_route.model) {
                        meter.diagnostics.log(
                            meter.clock.now(),
                            LogLevel::Info,
                            "gateway.circuit_breaker",
                            &format!(
                                "circuit closed after probe success provider={} model={}",
                                cand_route.label, cand_route.model
                            ),
                        );
                    }
                    return WorkerOutcome {
                        used_provider_label: cand_route.label.clone(),
                        used_model: cand_route.model.clone(),
                        first_failure_reason: repair_reason,
                        result: Ok(success),
                    };
                }
                Err(failure) => {
                    if !CircuitBreakerRegistry::is_transient_failure(failure.class) {
                        return WorkerOutcome {
                            used_provider_label: cand_route.label.clone(),
                            used_model: cand_route.model.clone(),
                            first_failure_reason: repair_reason,
                            result: Err(failure),
                        };
                    }
                    let opened = circuit_breakers.record_transient_failure(
                        &cand_route.label,
                        &cand_route.model,
                        meter.clock.now(),
                        policy.failure_threshold,
                    );
                    if opened {
                        meter.diagnostics.log(
                            meter.clock.now(),
                            LogLevel::Warn,
                            "gateway.circuit_breaker",
                            &format!(
                                "circuit opened provider={} model={} class={} threshold={}",
                                cand_route.label,
                                cand_route.model,
                                failure.class,
                                policy.failure_threshold
                            ),
                        );
                    }
                    last_failure = Some(WorkerOutcome {
                        used_provider_label: cand_route.label.clone(),
                        used_model: cand_route.model.clone(),
                        first_failure_reason: repair_reason,
                        result: Err(failure),
                    });
                    if opened {
                        break;
                    }
                    if attempt < policy.max_retries && !call_for_worker.is_claimed() {
                        let elapsed_after = wall_start.elapsed().as_millis() as u64;
                        let rem = timeout_ms.saturating_sub(elapsed_after);
                        let delay_ms = CircuitBreakerRegistry::deterministic_backoff_ms(
                            policy.backoff_base_ms,
                            attempt,
                            req.request_id,
                            target_idx,
                        )
                        .min(rem.saturating_sub(25));
                        if delay_ms > 0 {
                            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                        }
                    }
                }
            }
        }
    }

    last_failure.unwrap_or_else(|| {
        let (primary_route, _) = &candidates[0];
        let msg = "all configured model provider circuits are open".to_owned();
        let record = ModelCallRecord {
            request_id: req.request_id,
            purpose: meter.purpose,
            provider: primary_route.label.clone(),
            model: primary_route.model.clone(),
            usage: None,
            latency_ms: wall_start.elapsed().as_millis() as u64,
            outcome: CallOutcome::Failed(ProviderFailureClass::Server),
            strict_schema: true,
        };
        WorkerOutcome {
            used_provider_label: primary_route.label.clone(),
            used_model: primary_route.model.clone(),
            first_failure_reason: None,
            result: Err(ModelCallFailure {
                class: ProviderFailureClass::Server,
                status_code: None,
                detail: msg,
                failed_wake: None,
                record: Box::new(record),
                raw_text: None,
            }),
        }
    })
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn plain_text_fallback_failure(ok: monoharness_reason::ModelCallSuccess) -> ModelCallFailure {
    let fw = monoharness_reason::FailedWake::new(
        "output",
        "expected strict ThoughtBatch JSON object matching the schema, got plain text",
    );
    let mut record = ok.record;
    record.outcome = CallOutcome::Failed(ProviderFailureClass::InvalidOutput);
    ModelCallFailure {
        class: ProviderFailureClass::InvalidOutput,
        status_code: None,
        detail: fw.to_string(),
        failed_wake: Some(Box::new(fw)),
        record: Box::new(record),
        raw_text: Some(ok.raw_text),
    }
}

fn reject_plain_text_fallback(
    res: Result<monoharness_reason::ModelCallSuccess, ModelCallFailure>,
    purpose: ModelPurpose,
) -> Result<monoharness_reason::ModelCallSuccess, ModelCallFailure> {
    match res {
        Ok(ok)
            if matches!(purpose, ModelPurpose::Reason | ModelPurpose::Consolidate)
                && matches!(&ok.output, ModelOutput::ThoughtActs(p) if p.fallback_plain_text) =>
        {
            Err(plain_text_fallback_failure(ok))
        }
        other => other,
    }
}

fn build_repair_request(
    req: &monoharness_reason::ModelRequest,
    failure: &ModelCallFailure,
    fw: &monoharness_reason::FailedWake,
    remaining_ms: u64,
) -> monoharness_reason::ModelRequest {
    let mut repair = req.clone();
    repair.timeout_ms = remaining_ms;
    let assistant_text = failure
        .raw_text
        .as_deref()
        .map(|s| truncate_utf8(s, 4096).to_owned())
        .unwrap_or_else(|| failure.detail.clone());
    let user_prompt = if !req.native_tools.is_empty() {
        format!(
            "Your previous response could not be processed ({}: {}). \
             Invoke the required function tool(s) directly via native tool calling, \
             OR respond with clean natural-language text for the user. \
             NEVER output raw ThoughtBatch JSON, act/capability_id objects, or [ACT: ...] tags in assistant text.",
            fw.field, fw.reason
        )
    } else {
        let act_hint = if fw.field.ends_with(".act") {
            " Valid `act` values are \"think\", \"act\", \"expect\", \"resolve\", \"revise\", or \"consolidate\" \
             (for capabilities such as \"chat.speak\", set \"act\": \"act\" and put the capability in \"capability_id\")."
        } else if fw.field == "output" {
            " Return a strict JSON ThoughtBatch object {\"acts\":[...]} (use \"act\": \"act\" with \"capability_id\": \"chat.speak\" \
             and \"places\": [trigger place] to reply visibly to the user, or \"act\": \"think\" to stay silent)."
        } else {
            " Top-level JSON MUST have ONLY the key \"acts\" (array). \
             Inside \"acts\", \"act\":\"act\" allows ONLY keys [act, capability_id, places, people, payload, motivation, confidence_0_20, used_ids, expected, domain] \
             and \"act\":\"think\" allows ONLY keys [act, thought, motivation, confidence_0_20, used_ids, importance, basis, value, cost, domain]. \
             Remove all extra/unknown keys."
        };
        format!(
            "Your previous JSON output failed schema validation on field '{}': {}.{} \
             Return corrected JSON matching the schema with no commentary.",
            fw.field, fw.reason, act_hint
        )
    };
    repair.messages.push(monoharness_reason::ModelMessage::text(
        monoharness_reason::MessageRole::Assistant,
        assistant_text,
    ));
    repair.messages.push(monoharness_reason::ModelMessage::text(
        monoharness_reason::MessageRole::User,
        user_prompt,
    ));
    repair
}

/// Stable provider-visible conversation id for `key` (a place, or a TUI chat id): the value
/// that fills `{conversation_id}` in `[model.extra_headers]` for every model request.
#[must_use]
/// Explicit JSON Schema for built-in tools whose payload shape the generic
/// `{payload: string}` schema does not describe well enough for the model.
fn native_tool_parameters_for(capability_id: &str) -> serde_json::Value {
    match capability_id {
        "system.interaction_request" => serde_json::json!({
            "type": "object",
            "additionalProperties": true,
            "properties": {
                "kind": {
                    "type": "string",
                    "enum": ["form", "secret_input", "qr_or_code", "oauth_link", "live_status"],
                    "description": "Interaction kind. Use 'form' for a question card with choices or free text ('question' is accepted as an alias for 'form')."
                },
                "title": { "type": "string", "description": "Short card title." },
                "prompt": { "type": "string", "description": "The question shown to the user." },
                "fields": {
                    "type": "array",
                    "description": "Required for kind='form': one or more fields. Each field has key, label, optional description, optional options (choices), optional default_value, optional required.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "key": { "type": "string" },
                            "label": { "type": "string" },
                            "description": { "type": "string" },
                            "options": { "type": "array", "items": { "type": "string" } },
                            "default_value": { "type": "string" },
                            "required": { "type": "boolean" }
                        },
                        "required": ["key", "label"]
                    }
                },
                "options": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Shorthand for a single choice field when kind='form' (alias: choices)."
                },
                "payload": {
                    "type": "string",
                    "description": "Optional JSON-encoded arguments string (alternative to top-level args)."
                },
                "places": { "type": "array", "items": { "type": "string" } },
                "people": { "type": "array", "items": { "type": "string" } },
                "human_prompt": { "type": ["string", "null"] },
                "motivation": { "type": "integer", "minimum": 1, "maximum": 5 },
                "confidence_0_20": { "type": "integer", "minimum": 0, "maximum": 20 },
                "used_ids": { "type": "array", "items": { "type": "integer" } }
            },
            "required": ["kind"]
        }),
        "artifact.read" => serde_json::json!({
            "type": "object",
            "additionalProperties": true,
            "properties": {
                "hash": { "type": "string", "description": "Artifact hash id from a spilled tool result." },
                "offset_bytes": { "type": "integer", "minimum": 0, "description": "Byte offset to start reading from (cat-style)." },
                "limit_bytes": { "type": "integer", "minimum": 1, "description": "Maximum bytes to return." },
                "offset_line": { "type": "integer", "minimum": 1, "description": "1-based line offset to start reading from." },
                "limit_lines": { "type": "integer", "minimum": 1, "description": "Maximum lines to return." },
                "query": { "type": "string", "description": "Case-insensitive substring/pattern grep; returns matching lines with line numbers." },
                "pattern": { "type": "string", "description": "Alias of query." },
                "head": { "type": "integer", "minimum": 1, "description": "Return the first N lines." },
                "tail": { "type": "integer", "minimum": 1, "description": "Return the last N lines." },
                "payload": {
                    "type": "string",
                    "description": "Optional JSON-encoded arguments string (alternative to top-level args)."
                },
                "places": { "type": "array", "items": { "type": "string" } },
                "people": { "type": "array", "items": { "type": "string" } },
                "human_prompt": { "type": ["string", "null"] },
                "motivation": { "type": "integer", "minimum": 1, "maximum": 5 },
                "confidence_0_20": { "type": "integer", "minimum": 0, "maximum": 20 },
                "used_ids": { "type": "array", "items": { "type": "integer" } }
            },
            "required": ["hash"]
        }),
        _ => monoharness_reason::native_tool_parameters(),
    }
}

fn native_tool_description_for(capability_id: &str, fallback: &str) -> String {
    match capability_id {
        "system.interaction_request" => format!(
            "{fallback} Ask the user a structured question and wait for their answer. Use kind='form' with a non-empty fields array for a question card with options. Example arguments: {{\"kind\":\"form\",\"title\":\"Pilih format\",\"prompt\":\"Mau dibuatkan apa?\",\"fields\":[{{\"key\":\"format\",\"label\":\"Format\",\"options\":[\"laporan\",\"ringkasan\",\"ide\"],\"required\":true}}]}}. The turn pauses until the user answers or dismisses."
        ),
        "artifact.read" => format!(
            "{fallback} Read a spilled artifact like cat/grep: pass hash plus offset_bytes/limit_bytes or offset_line/limit_lines to page through a slice, query/pattern to grep matching lines, or head/tail for the first/last lines. The result includes a next cursor when more content remains."
        ),
        _ => fallback.to_owned(),
    }
}

/// Builds native function-tool definitions from this wake's selected capabilities
/// (Wave 5). Gateway-internal capabilities the model must never see are excluded;
/// duplicates across static/dynamic selections collapse by capability id.
fn build_native_tool_defs(plan: &ContextPlan) -> Vec<monoharness_reason::NativeToolDef> {
    let default_place = plan
        .place
        .as_ref()
        .or_else(|| {
            plan.visible_scope
                .as_ref()
                .and_then(|s| s.target_place.as_ref())
        })
        .map(|p| p.as_str().to_owned());
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut defs = Vec::new();
    for desc in plan
        .sections
        .static_core_caps
        .iter()
        .chain(plan.sections.dynamic_caps.iter())
    {
        if desc.flags.gateway_internal {
            continue;
        }
        let capability_id = desc.id.as_str().to_owned();
        if !seen.insert(capability_id.clone()) {
            continue;
        }
        defs.push(monoharness_reason::NativeToolDef {
            name: monoharness_reason::native_tool_name(&capability_id),
            description: native_tool_description_for(&capability_id, &desc.description),
            parameters: native_tool_parameters_for(&capability_id),
            capability_id,
            places: desc.places.iter().map(|p| p.as_str().to_owned()).collect(),
            default_place: default_place.clone(),
        });
    }
    defs
}

pub fn conversation_id_for(key: &str) -> String {
    format!("conv_{}", &blake3::hash(key.as_bytes()).to_hex()[..32])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_idle_timeout_is_longer_for_reasoning_calls() {
        assert_eq!(preview_idle_timeout_ms(120_000, 360_000, false), 45_000);
        assert_eq!(preview_idle_timeout_ms(120_000, 360_000, true), 120_000);
        assert_eq!(preview_idle_timeout_ms(30_000, 90_000, true), 90_000);
        assert_eq!(preview_idle_timeout_ms(300_000, 600_000, true), 300_000);
    }

    #[test]
    fn native_tool_defs_have_explicit_schemas_for_interaction_and_artifact_read() {
        let params = native_tool_parameters_for("system.interaction_request");
        assert_eq!(params["properties"]["kind"]["enum"][0], "form");
        assert_eq!(params["properties"]["fields"]["type"], "array");
        assert_eq!(params["required"][0], "kind");
        let desc = native_tool_description_for("system.interaction_request", "base");
        assert!(desc.contains("kind='form'"), "{desc}");
        assert!(desc.contains("fields"), "{desc}");

        let read = native_tool_parameters_for("artifact.read");
        for key in [
            "hash",
            "offset_bytes",
            "limit_bytes",
            "offset_line",
            "limit_lines",
            "query",
            "head",
            "tail",
        ] {
            assert!(
                read["properties"].get(key).is_some(),
                "artifact.read schema missing {key}: {read}"
            );
        }
        let read_desc = native_tool_description_for("artifact.read", "base");
        assert!(read_desc.contains("cat/grep"), "{read_desc}");
    }

    #[test]
    fn timeout_message_reports_actual_deadline_reason() {
        let idle = format_timeout_message(
            TimeoutReason::Idle { idle_ms: 45_000 },
            51_800,
            "test/model",
            ModelPurpose::Reason,
        );
        assert!(idle.contains("after 51800ms"), "{idle}");
        assert!(idle.contains("idle timeout 45000ms"), "{idle}");
        let hard = format_timeout_message(
            TimeoutReason::Hard { cap_ms: 360_000 },
            360_100,
            "m",
            ModelPurpose::Reason,
        );
        assert!(hard.contains("hard deadline 360000ms"), "{hard}");
        let deadline = format_timeout_message(
            TimeoutReason::Deadline {
                timeout_ms: 120_000,
            },
            120_000,
            "m",
            ModelPurpose::Reason,
        );
        assert!(deadline.contains("after 120000ms"), "{deadline}");
    }

    fn test_routes(model: &str) -> ModelRoutes {
        let mut cfg = GatewayConfig::default();
        cfg.model.model = model.to_owned();
        ModelRoutes::single(Arc::new(ScriptedModelProvider::new()), &cfg)
    }

    #[test]
    fn cached_model_supports_reasoning_requires_explicit_true() {
        let dir = std::env::temp_dir().join(format!(
            "monoharness-reasoning-gate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp cache dir");
        std::fs::write(
            dir.join("custom-relay.json"),
            r#"{"models":[{"id":"meta/muse-ember-1.1:free","supports_reasoning":true},{"id":"plain/model","supports_reasoning":false},{"id":"unknown/model"}],"fetched_at_ms":1}"#,
        )
        .expect("write model list fixture");
        assert!(cached_model_supports_reasoning(
            Some(&dir),
            "custom-relay",
            "meta/muse-ember-1.1:free"
        ));
        assert!(!cached_model_supports_reasoning(
            Some(&dir),
            "custom-relay",
            "plain/model"
        ));
        assert!(!cached_model_supports_reasoning(
            Some(&dir),
            "custom-relay",
            "unknown/model"
        ));
        assert!(!cached_model_supports_reasoning(
            Some(&dir),
            "missing-provider",
            "meta/muse-ember-1.1:free"
        ));
        assert!(!cached_model_supports_reasoning(
            None,
            "custom-relay",
            "meta/muse-ember-1.1:free"
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reload_render_config_preserves_model_cache_dir_when_data_dir_omitted() {
        let dir = std::env::temp_dir().join(format!(
            "monoharness-reload-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let cache_dir = dir.join("cache").join("models");
        std::fs::create_dir_all(&cache_dir).expect("temp cache dir");
        std::fs::write(
            cache_dir.join("monosaas-relay.json"),
            r#"{"models":[{"id":"meta/muse-ember-1.1:free","supports_reasoning":true}],"fetched_at_ms":1}"#,
        )
        .expect("write model list fixture");

        let cfg = GatewayConfig {
            data_dir: Some(dir.clone()),
            ..GatewayConfig::default()
        };
        let clock = Arc::new(crate::SystemClock::new());
        let exec = GatewayModelExecutor::with_routes(
            test_routes("meta/muse-ember-1.1:free"),
            &cfg,
            DailyBudgetTracker::new(clock.now(), 0),
            crate::DiagnosticSink::new(&ProviderSecrets::default()),
            crate::CueRecorder::new(),
            clock,
        );

        let mut reloaded_cfg = GatewayConfig {
            data_dir: None,
            ..GatewayConfig::default()
        };
        reloaded_cfg.soul.timezone = "Asia/Jakarta".to_owned();
        exec.reload_render_config(&reloaded_cfg);

        let guard = exec.render_cfg.read_unpoisoned("render cfg lock");
        assert_eq!(guard.soul_timezone, "Asia/Jakarta");
        assert_eq!(guard.model_cache_dir.as_deref(), Some(cache_dir.as_path()));
        assert!(
            cached_model_supports_reasoning(
                guard.model_cache_dir.as_deref(),
                "scripted",
                "meta/muse-ember-1.1:free"
            ) || cached_model_supports_reasoning(
                guard.model_cache_dir.as_deref(),
                "monosaas-relay",
                "meta/muse-ember-1.1:free"
            )
        );
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn soul_routes_are_fail_closed_and_isolated() {
        let live = LiveModel::new(test_routes("meta/muse-ember-1.1:free"));
        let default_route = live
            .route_for_soul(crate::souls::DEFAULT_SOUL_ID, ModelPurpose::Reason)
            .expect("default route");
        assert_eq!(default_route.model, "meta/muse-ember-1.1:free");
        assert!(live.route_for_soul("bot-a", ModelPurpose::Reason).is_none());
        live.set_soul_routes("bot-a", test_routes("openai/gpt-4o"));
        let bot_route = live
            .route_for_soul("bot-a", ModelPurpose::Reason)
            .expect("bot route");
        assert_eq!(bot_route.model, "openai/gpt-4o");
        let default_again = live
            .route_for_soul(crate::souls::DEFAULT_SOUL_ID, ModelPurpose::Reason)
            .expect("default still resolves");
        assert_eq!(default_again.model, "meta/muse-ember-1.1:free");
        assert!(live.route_for_soul("ghost", ModelPurpose::Reason).is_none());

        // LiveModel::replace evicts stale soul_routes (never clones old routes across config.apply).
        live.replace(test_routes("vendor-b/model-alpha"));
        assert_eq!(
            live.route_for_soul(crate::souls::DEFAULT_SOUL_ID, ModelPurpose::Reason)
                .expect("new default")
                .model,
            "vendor-b/model-alpha"
        );
        assert!(
            live.route_for_soul("bot-a", ModelPurpose::Reason).is_none(),
            "LiveModel::replace must evict stale soul routes"
        );

        // replace_with_souls swaps default + freshly derived soul routes atomically.
        let mut refreshed = std::collections::BTreeMap::new();
        refreshed.insert("bot-a".to_owned(), test_routes("vendor-a/model-gamma"));
        live.replace_with_souls(test_routes("vendor-b/model-beta"), refreshed);
        assert_eq!(
            live.route_for_soul("bot-a", ModelPurpose::Reason)
                .expect("refreshed bot-a")
                .model,
            "vendor-a/model-gamma"
        );
    }

    struct CountingTestProvider {
        name: String,
        calls: Arc<Mutex<Vec<String>>>,
        outcomes: Mutex<std::collections::VecDeque<Result<ModelCallSuccess, ModelCallFailure>>>,
    }

    impl CountingTestProvider {
        fn new(
            name: &str,
            outcomes: impl IntoIterator<Item = Result<ModelCallSuccess, ModelCallFailure>>,
        ) -> Self {
            Self {
                name: name.to_owned(),
                calls: Arc::new(Mutex::new(Vec::new())),
                outcomes: Mutex::new(outcomes.into_iter().collect()),
            }
        }

        fn call_models(&self) -> Vec<String> {
            self.calls.lock_unpoisoned("test provider calls").clone()
        }
    }

    impl ModelProvider for CountingTestProvider {
        fn provider_name(&self) -> &str {
            &self.name
        }

        fn invoke(
            &self,
            request: &monoharness_reason::ModelRequest,
        ) -> Result<ModelCallSuccess, ModelCallFailure> {
            self.calls
                .lock_unpoisoned("test provider calls")
                .push(request.model.clone());
            self.outcomes
                .lock_unpoisoned("test provider outcomes")
                .pop_front()
                .expect("scripted outcome available")
        }
    }

    fn ok_outcome(
        provider: &str,
        model: &str,
        total_tokens: u64,
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        let usage = monoharness_reason::TokenUsage {
            input_tokens: total_tokens / 2,
            output_tokens: total_tokens - total_tokens / 2,
            cached_tokens: None,
            reasoning_tokens: None,
            total_tokens,
        };
        Ok(ModelCallSuccess {
            output: ModelOutput::ThoughtActs(monoharness_reason::ParsedModelActs {
                protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
                acts: Vec::new(),
                rubrics: Vec::new(),
                fallback_plain_text: false,
            }),
            record: ModelCallRecord {
                request_id: EventId::new(1),
                purpose: ModelPurpose::Reason,
                provider: provider.to_owned(),
                model: model.to_owned(),
                usage: Some(usage),
                latency_ms: 5,
                outcome: CallOutcome::Success,
                strict_schema: true,
            },
            raw_text: "{\"acts\":[]}".to_owned(),
        })
    }

    fn err_outcome(
        provider: &str,
        model: &str,
        class: ProviderFailureClass,
        detail: &str,
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        Err(ModelCallFailure {
            class,
            status_code: match class {
                ProviderFailureClass::Authentication => Some(401),
                ProviderFailureClass::RateLimit => Some(429),
                ProviderFailureClass::Timeout => Some(504),
                ProviderFailureClass::Server => Some(503),
                ProviderFailureClass::InvalidOutput | ProviderFailureClass::InvalidRequest => {
                    Some(400)
                }
            },
            detail: detail.to_owned(),
            failed_wake: None,
            record: Box::new(ModelCallRecord {
                request_id: EventId::new(1),
                purpose: ModelPurpose::Reason,
                provider: provider.to_owned(),
                model: model.to_owned(),
                usage: None,
                latency_ms: 5,
                outcome: CallOutcome::Failed(class),
                strict_schema: true,
            }),
            raw_text: None,
        })
    }

    fn sample_request(id: u64, model: &str) -> monoharness_reason::ModelRequest {
        monoharness_reason::ModelRequest::text(
            EventId::new(id),
            ModelPurpose::Reason,
            model,
            "system prompt",
            "user prompt",
        )
    }

    fn act_outcome(
        provider: &str,
        model: &str,
        capability_id: &str,
        payload: &str,
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        Ok(ModelCallSuccess {
            output: ModelOutput::ThoughtActs(monoharness_reason::ParsedModelActs {
                protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
                acts: vec![monoharness_protocol::ThoughtAct::Act {
                    capability_id: monoharness_protocol::CapabilityId::new(capability_id),
                    places: vec![monoharness_protocol::PlaceId::new("web:soul")],
                    people: Vec::new(),
                    payload: monoharness_protocol::OpaquePayload::from_bytes(payload.as_bytes()),
                    motivation: 4,
                    confidence_0_20: 16,
                    used_ids: Vec::new(),
                    expected: None,
                    domain: None,
                }],
                rubrics: Vec::new(),
                fallback_plain_text: false,
            }),
            record: ModelCallRecord {
                request_id: EventId::new(1),
                purpose: ModelPurpose::Reason,
                provider: provider.to_owned(),
                model: model.to_owned(),
                usage: None,
                latency_ms: 5,
                outcome: CallOutcome::Success,
                strict_schema: true,
            },
            raw_text: format!("{{\"acts\":{{\"capability_id\":\"{capability_id}\"}}}}"),
        })
    }

    #[tokio::test]
    async fn speak_only_step_with_staged_work_continues_once_to_tool_act() {
        // Direct predicate evidence.
        let speak_only = act_outcome("openai", "gpt-4o", "chat.speak", "Siap, saya cek dulu.");
        assert!(output_is_speak_only(
            &speak_only.as_ref().expect("ok").output
        ));
        let mut staged_req = sample_request(90, "gpt-4o");
        staged_req
            .messages
            .push(monoharness_reason::ModelMessage::text(
                monoharness_reason::MessageRole::User,
                "[staged_workspace_file: path=\".uploads/catatan.txt\" filename=\"catatan.txt\"]",
            ));
        assert!(request_has_untouched_work(&staged_req));
        assert!(!request_has_untouched_work(&sample_request(91, "gpt-4o")));
        // System instructions mentioning `.uploads/` and older conversation history
        // before `[TRIGGER]` must NOT falsely flag untouched work.
        let mut sys_only = sample_request(92, "gpt-4o");
        sys_only.messages.insert(
            0,
            monoharness_reason::ModelMessage::text(
                monoharness_reason::MessageRole::System,
                "workspace_discipline: read staged files under .uploads/ before answering.",
            ),
        );
        sys_only.messages.push(monoharness_reason::ModelMessage::text(
            monoharness_reason::MessageRole::User,
            "[RECENT_CONVERSATION]\nuser: uploaded .uploads/old.txt\n[TRIGGER]\nuser: halo apa kabar?",
        ));
        assert!(!request_has_untouched_work(&sys_only));

        let clock = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(10_000)));
        let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
        let budget = DailyBudgetTracker::new(clock.now(), 100_000);
        let provider = Arc::new(CountingTestProvider::new(
            "openai",
            [
                act_outcome("openai", "gpt-4o", "chat.speak", "Siap, saya cek dulu."),
                act_outcome(
                    "openai",
                    "gpt-4o",
                    "workspace.run",
                    "{\"command\":\"cat .uploads/catatan.txt\"}",
                ),
            ],
        ));
        let mut cfg = GatewayConfig::default();
        cfg.model.catalog_provider = Some("openai".to_owned());
        cfg.model.model = "gpt-4o".to_owned();
        let routes = ModelRoutes::single(Arc::clone(&provider) as Arc<dyn ModelProvider>, &cfg);
        let exec = GatewayModelExecutor::with_routes(
            routes,
            &cfg,
            budget,
            diagnostics,
            CueRecorder::new(),
            Arc::clone(&clock) as Arc<dyn Clock>,
        );
        let out = exec
            .execute_prepared_cancellable(staged_req)
            .await
            .expect("continuation result");
        assert_eq!(
            provider.call_models().len(),
            2,
            "speak-only step must continue once, not close the turn"
        );
        match out {
            Input::ModelResult { acts, .. } => {
                assert_eq!(acts.len(), 1);
                match &acts[0] {
                    monoharness_protocol::ThoughtAct::Act { capability_id, .. } => {
                        assert_eq!(
                            capability_id.as_str(),
                            "workspace.run",
                            "continuation must reach the tool act"
                        );
                    }
                    other => panic!("expected tool act after continuation, got {other:?}"),
                }
            }
            other => panic!("expected ModelResult, got {other:?}"),
        }

        // Negative control: speak-only with no untouched work closes in one call.
        let provider2 = Arc::new(CountingTestProvider::new(
            "openai",
            [act_outcome(
                "openai",
                "gpt-4o",
                "chat.speak",
                "Jawaban final.",
            )],
        ));
        let routes2 = ModelRoutes::single(Arc::clone(&provider2) as Arc<dyn ModelProvider>, &cfg);
        let exec2 = GatewayModelExecutor::with_routes(
            routes2,
            &cfg,
            DailyBudgetTracker::new(clock.now(), 100_000),
            DiagnosticSink::new(&ProviderSecrets::default()),
            CueRecorder::new(),
            Arc::clone(&clock) as Arc<dyn Clock>,
        );
        let out2 = exec2
            .execute_prepared_cancellable(sample_request(92, "gpt-4o"))
            .await
            .expect("plain speak result");
        assert_eq!(
            provider2.call_models().len(),
            1,
            "no work signal must not trigger continuation"
        );
        assert!(matches!(out2, Input::ModelResult { .. }));

        // Bounded second continuation: speak-only twice, then a tool act.
        let provider3 = Arc::new(CountingTestProvider::new(
            "openai",
            [
                act_outcome("openai", "gpt-4o", "chat.speak", "Siap, saya cek dulu ya."),
                act_outcome(
                    "openai",
                    "gpt-4o",
                    "chat.speak",
                    "Saya periksa sekarang ya.",
                ),
                act_outcome(
                    "openai",
                    "gpt-4o",
                    "workspace.run",
                    "{\"command\":\"cat .uploads/catatan.txt\"}",
                ),
            ],
        ));
        let routes3 = ModelRoutes::single(Arc::clone(&provider3) as Arc<dyn ModelProvider>, &cfg);
        let exec3 = GatewayModelExecutor::with_routes(
            routes3,
            &cfg,
            DailyBudgetTracker::new(clock.now(), 100_000),
            DiagnosticSink::new(&ProviderSecrets::default()),
            CueRecorder::new(),
            Arc::clone(&clock) as Arc<dyn Clock>,
        );
        let mut staged_req3 = sample_request(93, "gpt-4o");
        staged_req3
            .messages
            .push(monoharness_reason::ModelMessage::text(
                monoharness_reason::MessageRole::User,
                "[staged_workspace_file: path=\".uploads/catatan.txt\" filename=\"catatan.txt\"]",
            ));
        let out3 = exec3
            .execute_prepared_cancellable(staged_req3)
            .await
            .expect("second continuation result");
        assert_eq!(
            provider3.call_models().len(),
            3,
            "speak-only twice must continue a bounded second time"
        );
        match out3 {
            Input::ModelResult { acts, .. } => {
                assert_eq!(acts.len(), 1);
                match &acts[0] {
                    monoharness_protocol::ThoughtAct::Act { capability_id, .. } => {
                        assert_eq!(
                            capability_id.as_str(),
                            "workspace.run",
                            "second continuation must reach the tool act"
                        );
                    }
                    other => panic!("expected tool act after second continuation, got {other:?}"),
                }
            }
            other => panic!("expected ModelResult, got {other:?}"),
        }
    }

    #[test]
    fn native_tool_defs_include_skill_read_and_exclude_gateway_internal() {
        // Descriptor evidence: the live concierge descriptor for skill.read
        // is not gateway_internal (lock-in for finding #8).
        let concierge = crate::concierge::ConciergeBody::capabilities();
        let skill_desc = concierge
            .iter()
            .find(|d| d.id.as_str() == "skill.read")
            .expect("skill.read descriptor registered");
        assert!(
            !skill_desc.flags.gateway_internal,
            "skill.read must not be gateway_internal"
        );

        let mut plan = ContextPlan::default();
        plan.sections
            .dynamic_caps
            .push(monoharness_protocol::CapabilityDescriptor {
                id: monoharness_protocol::CapabilityId::new("skill.read"),
                description: "Read skill".to_owned(),
                places: vec![monoharness_protocol::PlaceId::new("builtin-concierge")],
                flags: monoharness_protocol::CapabilityFlags {
                    communicative: false,
                    identity_changing: false,
                    irreversible: false,
                    pin_static_core: false,
                    gateway_internal: false,
                },
                typical_latency_ms: 1,
                capability_schema_hash: monoharness_protocol::CapabilitySchemaHash::new(
                    "test:skill.read",
                ),
                sensed_effect: None,
            });
        plan.sections
            .dynamic_caps
            .push(monoharness_protocol::CapabilityDescriptor {
                id: monoharness_protocol::CapabilityId::new("system.internal_only"),
                description: "internal".to_owned(),
                places: Vec::new(),
                flags: monoharness_protocol::CapabilityFlags {
                    communicative: false,
                    identity_changing: false,
                    irreversible: false,
                    pin_static_core: false,
                    gateway_internal: true,
                },
                typical_latency_ms: 1,
                capability_schema_hash: monoharness_protocol::CapabilitySchemaHash::new(
                    "test:internal",
                ),
                sensed_effect: None,
            });
        let defs = build_native_tool_defs(&plan);
        let skill = defs
            .iter()
            .find(|d| d.capability_id == "skill.read")
            .expect("skill.read must enter NativeToolDef");
        assert_eq!(skill.name, "skill_read");
        assert!(
            defs.iter()
                .all(|d| d.capability_id != "system.internal_only"),
            "gateway_internal caps must be excluded"
        );
    }

    #[test]
    fn followup_turn_attaches_image_from_history_segment_handle() {
        use monoharness_protocol::{Audience, OriginActor, Taint, VisibleScope};
        let dir = std::env::temp_dir().join(format!(
            "monoharness-attach-followup-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let owner = ActorId::new("per_owner");
        let soul_actor = ActorId::new("soul");
        let now = Time::from_millis(10_000);
        let png: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4];
        let mut att_store = crate::attachments::AttachmentStore::open(
            &dir,
            crate::attachments::AttachmentMasterKey::from_secret_str("unit-test-master-key"),
        )
        .expect("open attachment store");
        let handle = att_store
            .ingest_inline_bytes_named(
                "web",
                &owner,
                Some(EventId::new(41)),
                monoharness_protocol::ModalitySlot::Image,
                &png,
                now,
                Some("bukti.png"),
                Some("image/png"),
            )
            .expect("ingest png into web custody");

        let clock = Arc::new(crate::clock::VirtualClock::new(now));
        let mut cfg = GatewayConfig::default();
        cfg.model.model = "gpt-4o".to_owned();
        let exec = GatewayModelExecutor::with_routes(
            test_routes("gpt-4o"),
            &cfg,
            DailyBudgetTracker::new(now, 100_000),
            DiagnosticSink::new(&ProviderSecrets::default()),
            CueRecorder::new(),
            Arc::clone(&clock) as Arc<dyn Clock>,
        );
        exec.attach_attachment_store(Arc::new(Mutex::new(att_store)));

        // History event (turn 1 upload) carrying the audience; its segment
        // rides in place_tail of turn 2's plan (no re-upload in turn 2).
        let audience = Audience::new([owner.clone(), soul_actor.clone()]);
        let mut rec = monoharness_core::EventRecord::new_root(
            monoharness_core::EventKind::Percept,
            now,
            owner.clone(),
            PlaceId::new("web:soul"),
            audience.clone(),
            OriginActor::new(owner.clone()),
            Taint::Trusted,
            monoharness_core::NumericFeatures::default(),
            monoharness_protocol::OpaquePayload::from_bytes(b"[attachment:turn1]"),
            Vec::new(),
            None,
        );
        rec.id = EventId::new(41);
        rec.attachments = vec![handle.clone()];
        let mut store = monoharness_core::MemStore::new();
        store.append(rec).expect("append history event");

        let segment = monoharness_core::ContextSegment {
            slot: monoharness_core::ContextSlotKind::PlaceTail,
            segment_kind: monoharness_core::TrustSegmentKind::Trusted,
            event_id: Some(EventId::new(41)),
            place: Some(PlaceId::new("web:soul")),
            origin_actor: OriginActor::new(owner.clone()),
            taint: Taint::Trusted,
            timestamp_ms: Some(now),
            basis: None,
            recollection: None,
            is_gist: false,
            superseded_by: None,
            attachments: vec![handle],
            estimated_bytes: png.len(),
            is_reference_only: false,
            label: "turn1 upload".to_owned(),
        };
        let mut plan = ContextPlan {
            visible_scope: Some(VisibleScope::new(audience, Some(PlaceId::new("web:soul")))),
            ..ContextPlan::default()
        };
        plan.sections.place_tail = vec![segment];
        let mut req = monoharness_reason::ModelRequest::text(
            EventId::new(42),
            ModelPurpose::Reason,
            "gpt-4o",
            "sys",
            "turn2 question without re-upload",
        );
        exec.attach_resolved_attachments(&mut req, &plan, &store, "soul");
        let _ = std::fs::remove_dir_all(&dir);
        let has_attachment = req
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .any(|part| matches!(part, MessagePart::Attachment(_)));
        assert!(
            has_attachment,
            "follow-up request must carry the image part from the history segment handle"
        );
    }

    #[tokio::test]
    async fn circuit_breaker_opens_on_transient_failures_fails_over_and_recovers_via_half_open() {
        let clock = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(10_000)));
        let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
        let budget = DailyBudgetTracker::new(clock.now(), 100_000);
        let (usage_tx, mut usage_rx) = mpsc::channel(16);

        let primary = Arc::new(CountingTestProvider::new(
            "openai",
            [
                err_outcome("openai", "gpt-4o", ProviderFailureClass::RateLimit, "429"),
                err_outcome("openai", "gpt-4o", ProviderFailureClass::Server, "503"),
                ok_outcome("openai", "gpt-4o", 40),
            ],
        ));
        let fallback = Arc::new(CountingTestProvider::new(
            "backup-provider",
            [
                ok_outcome("backup-provider", "model-backup", 80),
                ok_outcome("backup-provider", "model-backup", 60),
            ],
        ));

        let mut cfg = GatewayConfig::default();
        cfg.model.catalog_provider = Some("openai".to_owned());
        cfg.model.model = "gpt-4o".to_owned();
        cfg.model.fallback = crate::config::ModelFallbackConfig {
            targets: vec!["backup-provider:model-backup".to_owned()],
            failure_threshold: 2,
            cooldown_secs: 60,
            backoff_base_ms: 0,
            max_retries: 2,
        };
        let routes = ModelRoutes::single(Arc::clone(&primary) as Arc<dyn ModelProvider>, &cfg)
            .with_fallback(
                vec![(
                    "backup-provider".to_owned(),
                    "model-backup".to_owned(),
                    Arc::clone(&fallback) as Arc<dyn ModelProvider>,
                )],
                cfg.model.fallback.clone(),
            );
        let exec = GatewayModelExecutor::with_routes(
            routes,
            &cfg,
            budget,
            diagnostics.clone(),
            CueRecorder::new(),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .with_usage_sink(usage_tx);

        // Call 1: primary fails twice (RateLimit + Server) reaching threshold=2 -> circuit opens
        // and fails over to backup-provider:model-backup.
        let out1 = exec
            .execute_prepared_cancellable(sample_request(1, "gpt-4o"))
            .await
            .expect("call 1 result");
        assert!(matches!(out1, Input::ModelResult { .. }), "{out1:?}");
        assert_eq!(
            exec.circuit_breakers().state("openai", "gpt-4o"),
            CircuitState::Open {
                opened_at: Time::from_millis(10_000)
            }
        );
        let u1 = usage_rx.recv().await.expect("usage 1");
        assert_eq!(u1.provider, "backup-provider");
        assert_eq!(u1.model, "model-backup");
        assert_eq!(u1.total_tokens, 80);

        // Call 2 (within 60s cooldown): primary circuit is Open -> skipped immediately,
        // fallback serves without touching primary again.
        clock.advance_by(10_000);
        let out2 = exec
            .execute_prepared_cancellable(sample_request(2, "gpt-4o"))
            .await
            .expect("call 2 result");
        assert!(matches!(out2, Input::ModelResult { .. }), "{out2:?}");
        assert_eq!(primary.call_models().len(), 2);
        assert_eq!(fallback.call_models().len(), 2);
        let u2 = usage_rx.recv().await.expect("usage 2");
        assert_eq!(u2.provider, "backup-provider");
        assert_eq!(u2.model, "model-backup");

        // Call 3 (after >= 60s cooldown): primary transitions Open -> HalfOpen, probes and
        // succeeds, closing the circuit back to Closed.
        clock.advance_by(55_000);
        let out3 = exec
            .execute_prepared_cancellable(sample_request(3, "gpt-4o"))
            .await
            .expect("call 3 result");
        assert!(matches!(out3, Input::ModelResult { .. }), "{out3:?}");
        assert_eq!(
            exec.circuit_breakers().state("openai", "gpt-4o"),
            CircuitState::Closed
        );
        assert_eq!(primary.call_models().len(), 3);
        let u3 = usage_rx.recv().await.expect("usage 3");
        assert_eq!(u3.provider, "openai");
        assert_eq!(u3.model, "gpt-4o");

        let msgs: Vec<String> = diagnostics
            .records()
            .into_iter()
            .map(|r| r.message)
            .collect();
        assert!(msgs.iter().any(|m| m.contains("circuit opened")));
        assert!(msgs.iter().any(|m| m.contains("failing over")));
        assert!(msgs.iter().any(|m| m.contains("probing half-open circuit")));
        assert!(
            msgs.iter()
                .any(|m| m.contains("circuit closed after probe success"))
        );
    }

    #[tokio::test]
    async fn fallback_does_not_trip_on_non_transient_auth_errors() {
        let clock = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(5_000)));
        let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
        let budget = DailyBudgetTracker::new(clock.now(), 100_000);

        let primary = Arc::new(CountingTestProvider::new(
            "openai",
            [err_outcome(
                "openai",
                "gpt-4o",
                ProviderFailureClass::Authentication,
                "401 invalid api key",
            )],
        ));
        let fallback = Arc::new(CountingTestProvider::new(
            "backup-provider",
            [ok_outcome("backup-provider", "model-backup", 50)],
        ));

        let mut cfg = GatewayConfig::default();
        cfg.model.catalog_provider = Some("openai".to_owned());
        cfg.model.model = "gpt-4o".to_owned();
        cfg.model.fallback = crate::config::ModelFallbackConfig {
            targets: vec!["backup-provider:model-backup".to_owned()],
            failure_threshold: 1,
            cooldown_secs: 60,
            backoff_base_ms: 0,
            max_retries: 2,
        };
        let routes = ModelRoutes::single(Arc::clone(&primary) as Arc<dyn ModelProvider>, &cfg)
            .with_fallback(
                vec![(
                    "backup-provider".to_owned(),
                    "model-backup".to_owned(),
                    Arc::clone(&fallback) as Arc<dyn ModelProvider>,
                )],
                cfg.model.fallback.clone(),
            );
        let exec = GatewayModelExecutor::with_routes(
            routes,
            &cfg,
            budget,
            diagnostics,
            CueRecorder::new(),
            Arc::clone(&clock) as Arc<dyn Clock>,
        );

        let out = exec
            .execute_prepared_cancellable(sample_request(10, "gpt-4o"))
            .await
            .expect("auth failure outcome");
        assert!(
            matches!(out, Input::ModelFailure { ref reason, .. } if reason.contains("authentication")),
            "expected fail-closed ModelFailure, got {out:?}"
        );
        assert_eq!(primary.call_models().len(), 1);
        assert_eq!(
            fallback.call_models().len(),
            0,
            "fallback must NOT be invoked on non-transient Authentication errors"
        );
        assert_eq!(
            exec.circuit_breakers().state("openai", "gpt-4o"),
            CircuitState::Closed
        );
    }

    /// Parameterized circuit-breaker sweep: failure-class classification,
    /// threshold/cooldown/half-open boundaries, and executor failover per
    /// class. Transient classes (RateLimit/Timeout/Server) trip + fail over;
    /// non-transient classes (Authentication/InvalidOutput) fail closed with
    /// no fallback and no circuit trip.
    #[test]
    fn circuit_breaker_classification_and_threshold_cooldown_sweep() {
        // Classification table.
        for class in [
            ProviderFailureClass::RateLimit,
            ProviderFailureClass::Timeout,
            ProviderFailureClass::Server,
        ] {
            assert!(
                CircuitBreakerRegistry::is_transient_failure(class),
                "{class:?} must be transient"
            );
        }
        for class in [
            ProviderFailureClass::Authentication,
            ProviderFailureClass::InvalidOutput,
        ] {
            assert!(
                !CircuitBreakerRegistry::is_transient_failure(class),
                "{class:?} must be non-transient"
            );
        }

        // Threshold sweep: below threshold stays Closed, at threshold Opens.
        for threshold in [1u32, 2, 3, 5] {
            let reg = CircuitBreakerRegistry::new();
            let t0 = Time::from_millis(100_000);
            for i in 1..threshold {
                assert!(
                    !reg.record_transient_failure("p", "m", t0, threshold),
                    "threshold {threshold}: failure {i} must not open yet"
                );
                assert_eq!(reg.state("p", "m"), CircuitState::Closed);
            }
            assert!(
                reg.record_transient_failure("p", "m", t0, threshold),
                "threshold {threshold}: failure at threshold must open"
            );
            assert_eq!(reg.state("p", "m"), CircuitState::Open { opened_at: t0 });
        }

        // Cooldown boundary: 1ms early stays blocked; exactly at cooldown the
        // circuit transitions to a half-open probe (once), then stays half-open.
        let reg = CircuitBreakerRegistry::new();
        let t0 = Time::from_millis(200_000);
        assert!(reg.record_transient_failure("p", "m", t0, 1));
        assert_eq!(
            reg.before_call("p", "m", Time::from_millis(200_000 + 59_999), 60),
            CircuitCheck::OpenBlocked
        );
        assert_eq!(
            reg.before_call("p", "m", Time::from_millis(200_000 + 60_000), 60),
            CircuitCheck::HalfOpenProbe { transitioned: true }
        );
        assert_eq!(
            reg.before_call("p", "m", Time::from_millis(200_000 + 60_001), 60),
            CircuitCheck::HalfOpenProbe {
                transitioned: false
            }
        );

        // Half-open probe failure reopens with a fresh opened_at.
        let t1 = Time::from_millis(200_000 + 60_001);
        assert!(reg.record_transient_failure("p", "m", t1, 1));
        assert_eq!(reg.state("p", "m"), CircuitState::Open { opened_at: t1 });

        // Half-open probe success closes and resets the failure streak: one
        // later failure (threshold 2) must not reopen.
        let reg = CircuitBreakerRegistry::new();
        assert!(!reg.record_transient_failure("p", "m", t0, 2));
        assert!(reg.record_transient_failure("p", "m", t0, 2));
        assert_eq!(
            reg.before_call("p", "m", Time::from_millis(200_000 + 60_000), 60),
            CircuitCheck::HalfOpenProbe { transitioned: true }
        );
        assert!(
            reg.record_success("p", "m"),
            "probe success reports recovery"
        );
        assert_eq!(reg.state("p", "m"), CircuitState::Closed);
        assert!(!reg.record_transient_failure("p", "m", t1, 2));
        assert_eq!(reg.state("p", "m"), CircuitState::Closed);
    }

    #[tokio::test]
    async fn fallback_behavior_parameterized_by_failure_class() {
        for class in [
            ProviderFailureClass::RateLimit,
            ProviderFailureClass::Timeout,
            ProviderFailureClass::Server,
            ProviderFailureClass::Authentication,
            ProviderFailureClass::InvalidOutput,
        ] {
            let transient = CircuitBreakerRegistry::is_transient_failure(class);
            let clock = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(7_000)));
            let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
            let budget = DailyBudgetTracker::new(clock.now(), 100_000);
            let primary = Arc::new(CountingTestProvider::new(
                "openai",
                [err_outcome("openai", "gpt-4o", class, "boom")],
            ));
            let fallback = Arc::new(CountingTestProvider::new(
                "backup-provider",
                [ok_outcome("backup-provider", "model-backup", 50)],
            ));
            let mut cfg = GatewayConfig::default();
            cfg.model.catalog_provider = Some("openai".to_owned());
            cfg.model.model = "gpt-4o".to_owned();
            cfg.model.fallback = crate::config::ModelFallbackConfig {
                targets: vec!["backup-provider:model-backup".to_owned()],
                failure_threshold: 1,
                cooldown_secs: 60,
                backoff_base_ms: 0,
                max_retries: 2,
            };
            let routes = ModelRoutes::single(Arc::clone(&primary) as Arc<dyn ModelProvider>, &cfg)
                .with_fallback(
                    vec![(
                        "backup-provider".to_owned(),
                        "model-backup".to_owned(),
                        Arc::clone(&fallback) as Arc<dyn ModelProvider>,
                    )],
                    cfg.model.fallback.clone(),
                );
            let exec = GatewayModelExecutor::with_routes(
                routes,
                &cfg,
                budget,
                diagnostics,
                CueRecorder::new(),
                Arc::clone(&clock) as Arc<dyn Clock>,
            );
            let out = exec
                .execute_prepared_cancellable(sample_request(42, "gpt-4o"))
                .await
                .unwrap_or_else(|| panic!("{class:?} call must produce an outcome"));
            if transient {
                assert!(
                    matches!(out, Input::ModelResult { .. }),
                    "{class:?} transient failure must fail over, got {out:?}"
                );
                assert_eq!(fallback.call_models().len(), 1, "{class:?} fallback calls");
                assert_eq!(
                    exec.circuit_breakers().state("openai", "gpt-4o"),
                    CircuitState::Open {
                        opened_at: Time::from_millis(7_000)
                    },
                    "{class:?} circuit must open at threshold 1"
                );
            } else {
                assert!(
                    matches!(out, Input::ModelFailure { .. }),
                    "{class:?} non-transient failure must fail closed, got {out:?}"
                );
                assert_eq!(
                    fallback.call_models().len(),
                    0,
                    "{class:?} must not invoke fallback"
                );
                assert_eq!(
                    exec.circuit_breakers().state("openai", "gpt-4o"),
                    CircuitState::Closed,
                    "{class:?} must not trip the circuit"
                );
            }
        }
    }
    #[test]
    fn model_fallback_toml_parses_and_exposes_config_schema() {
        let toml = r#"
version = 1

[model]
provider = "openai"
model = "gpt-5.2"

[model.fallback]
targets = ["openai:model-b", "groq:model-c"]
failure_threshold = 4
cooldown_secs = 45
backoff_base_ms = 250
max_retries = 3
"#;
        let cfg = crate::config::parse_config_str(
            toml,
            Path::new("monoharness.toml"),
            Path::new("secrets.toml"),
        )
        .expect("valid fallback config parses");
        assert_eq!(
            cfg.model.fallback.targets,
            vec!["openai:model-b".to_owned(), "groq:model-c".to_owned(),]
        );
        assert_eq!(cfg.model.fallback.failure_threshold, 4);
        assert_eq!(cfg.model.fallback.cooldown_secs, 45);
        assert_eq!(cfg.model.fallback.backoff_base_ms, 250);
        assert_eq!(cfg.model.fallback.max_retries, 3);

        let tree = cfg.to_json_tree();
        assert_eq!(
            crate::config_schema::json_value_at_key(&tree, "model.fallback.failure_threshold"),
            Some(&serde_json::json!(4))
        );
        for key in [
            "model.fallback.targets",
            "model.fallback.failure_threshold",
            "model.fallback.cooldown_secs",
            "model.fallback.backoff_base_ms",
            "model.fallback.max_retries",
        ] {
            let desc = crate::config_schema::find_setting(key)
                .unwrap_or_else(|| panic!("missing ConfigSchema descriptor for {key}"));
            assert_eq!(desc.section, "model");
        }

        // Invalid target format and out-of-range thresholds are rejected cleanly.
        let bad_target = crate::config::parse_config_str(
            "version = 1\n[model.fallback]\ntargets = [\"missing-colon\"]\n",
            Path::new("monoharness.toml"),
            Path::new("secrets.toml"),
        );
        assert!(bad_target.is_err());

        let bad_threshold = crate::config::parse_config_str(
            "version = 1\n[model.fallback]\nfailure_threshold = 0\n",
            Path::new("monoharness.toml"),
            Path::new("secrets.toml"),
        );
        assert!(bad_threshold.is_err());
    }

    #[tokio::test]
    async fn concurrency_limit_fails_closed_without_provider_invocation() {
        let clock = Arc::new(crate::clock::VirtualClock::new(Time::from_millis(10_000)));
        let diagnostics = DiagnosticSink::new(&ProviderSecrets::default());
        let budget = DailyBudgetTracker::new(clock.now(), 100_000);
        let provider = Arc::new(CountingTestProvider::new(
            "mock-provider",
            [ok_outcome("mock-provider", "mock-model", 10)],
        ));
        let mut cfg = GatewayConfig::default();
        cfg.model.model = "mock-model".to_owned();
        let exec = GatewayModelExecutor::with_provider(
            Arc::clone(&provider) as Arc<dyn ModelProvider>,
            &cfg,
            budget,
            diagnostics,
            CueRecorder::new(),
            Arc::clone(&clock) as Arc<dyn Clock>,
        );
        exec.set_soul_max_concurrent_turns(crate::souls::DEFAULT_SOUL_ID, Some(0));
        let out = exec
            .execute_prepared_cancellable(sample_request(1, "mock-model"))
            .await
            .expect("gate returns a failure input");
        match out {
            Input::ModelFailure { reason, .. } => {
                assert!(reason.contains("concurrency"), "reason: {reason}");
            }
            other => panic!("expected ModelFailure, got {other:?}"),
        }
        assert!(
            provider.call_models().is_empty(),
            "provider must not be invoked past the concurrency cap"
        );

        // With headroom the same call reaches the provider exactly once.
        exec.set_soul_max_concurrent_turns(crate::souls::DEFAULT_SOUL_ID, Some(2));
        let out2 = exec
            .execute_prepared_cancellable(sample_request(2, "mock-model"))
            .await
            .expect("call within limit resolves");
        assert!(matches!(out2, Input::ModelResult { .. }), "{out2:?}");
        assert_eq!(provider.call_models().len(), 1);
    }

    #[test]
    fn turn_registry_counts_in_flight_per_soul() {
        let reg = TurnRegistry::default();
        let (_c1, g1) = reg.register(
            EventId::new(1),
            ModelPurpose::Reason,
            Some("bot-a".to_owned()),
        );
        let (_c2, g2) = reg.register(EventId::new(2), ModelPurpose::Reason, None);
        let (_c3, g3) = reg.register(
            EventId::new(3),
            ModelPurpose::Classify,
            Some("bot-a".to_owned()),
        );
        assert_eq!(reg.in_flight(), 3);
        assert_eq!(reg.in_flight_for_soul(Some("bot-a")), 2);
        assert_eq!(
            reg.in_flight_for_soul(Some(crate::souls::DEFAULT_SOUL_ID)),
            1
        );
        assert_eq!(reg.in_flight_for_soul(None), 1);
        assert_eq!(reg.in_flight_for_soul(Some("ghost")), 0);
        drop(g1);
        drop(g2);
        drop(g3);
        assert_eq!(reg.in_flight(), 0);
    }

    #[test]
    fn build_native_tool_defs_exposes_all_system_skill_media_and_workspace_caps() {
        use monoharness_protocol::{CapabilityFlags, CapabilityId};
        let mut plan = ContextPlan {
            place: Some(PlaceId::new("web:concierge")),
            ..ContextPlan::default()
        };
        let make_cap = |id: &str| monoharness_protocol::CapabilityDescriptor {
            id: CapabilityId::new(id),
            capability_schema_hash: monoharness_protocol::CapabilitySchemaHash::new(format!(
                "h_{id}"
            )),
            places: vec![PlaceId::new("web:concierge")],
            flags: CapabilityFlags::default(),
            typical_latency_ms: 10,
            description: format!("desc {id}"),
            sensed_effect: None,
        };
        for id in [
            "chat.speak",
            "chat.send_media",
            "artifact.write",
            "system.soul_manage",
            "system.schedule_manage",
            "system.config_set",
            "system.config_inspect",
            "system.plugin_manage",
            "skill.read",
            "question",
            "task",
        ] {
            plan.sections.static_core_caps.push(make_cap(id));
        }
        for id in ["workspace.list_dir", "workspace.run", "workspace.write"] {
            plan.sections.dynamic_caps.push(make_cap(id));
        }
        let defs = build_native_tool_defs(&plan);
        let caps: BTreeSet<String> = defs.into_iter().map(|d| d.capability_id).collect();
        for expected in [
            "chat.speak",
            "chat.send_media",
            "artifact.write",
            "system.soul_manage",
            "system.schedule_manage",
            "system.config_set",
            "system.config_inspect",
            "system.plugin_manage",
            "skill.read",
            "question",
            "task",
            "workspace.list_dir",
            "workspace.run",
            "workspace.write",
        ] {
            assert!(caps.contains(expected), "missing native tool {expected}");
        }
    }

    #[test]
    fn build_repair_request_uses_native_guidance_when_native_tools_present() {
        let mut req = sample_request(77, "mock-model");
        req.native_tools.push(monoharness_reason::NativeToolDef {
            name: "system__soul_manage".to_owned(),
            capability_id: "system.soul_manage".to_owned(),
            description: "Manage soul".to_owned(),
            parameters: monoharness_reason::native_tool_parameters(),
            places: vec!["__concierge__".to_owned()],
            default_place: Some("web:concierge".to_owned()),
        });
        let failure = ModelCallFailure {
            class: ProviderFailureClass::InvalidOutput,
            record: monoharness_reason::ModelCallRecord {
                request_id: EventId::new(77),
                purpose: ModelPurpose::Reason,
                provider: "openai_compatible".to_owned(),
                model: "mock-model".to_owned(),
                usage: None,
                latency_ms: 5,
                outcome: monoharness_reason::CallOutcome::Failed(
                    ProviderFailureClass::InvalidOutput,
                ),
                strict_schema: true,
            }
            .into(),
            status_code: Some(200),
            failed_wake: Some(Box::new(monoharness_reason::FailedWake::new(
                "output",
                "bad act json",
            ))),
            detail: "bad".to_owned(),
            raw_text: Some("{\"capability_id\":\"system.soul_manage\"".to_owned()),
        };
        let repair = build_repair_request(
            &req,
            &failure,
            failure.failed_wake.as_deref().expect("fw"),
            5_000,
        );
        let last_msg = match &repair.messages.last().expect("repair user msg").parts[0] {
            MessagePart::Text(t) => t.as_str(),
            _ => "",
        };
        assert!(last_msg.contains("native tool calling"));
        assert!(!last_msg.contains("{\"acts\":[...]}"));
    }

    #[test]
    fn speak_only_holding_preamble_triggers_continuation_when_tools_available() {
        let mut req = monoharness_reason::ModelRequest::text(
            EventId::new(88),
            ModelPurpose::Reason,
            "mock-model",
            "sys",
            "[TRIGGER]\nfrom=owner: Hai, buatkan esai dan simpan sebagai artifact.\n[/TRIGGER]",
        );
        req.native_tools.push(monoharness_reason::NativeToolDef {
            name: "artifact__write".to_owned(),
            capability_id: "artifact.write".to_owned(),
            description: "Write artifact".to_owned(),
            parameters: monoharness_reason::native_tool_parameters(),
            places: vec!["web:soul".to_owned()],
            default_place: Some("web:soul".to_owned()),
        });
        assert!(speak_only_requires_action_continuation(
            &req,
            &["Sebentar ya, sedang kubuatkan artifact-nya...".to_owned()]
        ));
        assert!(!speak_only_requires_action_continuation(
            &req,
            &["Halo! Ada yang bisa saya bantu hari ini?".to_owned()]
        ));
    }
}
