//! Provider construction, route tables, live model hot-swap, and metered calls.

use super::*;
use monoharness_reason::model::registry::Price;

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

/// A registry-backed provider with the registry snapshot it was built from.
pub(super) type RegistryProvider = (Arc<dyn ModelProvider>, Arc<Registry>);

/// Builds the registry-driven provider for `config`: one [`GenAiModelProvider`] resolving
/// endpoint, key, upstream model and wire flags from the live registry on every call.
/// `Ok(None)` when no `[registry] path` is configured.
pub(super) fn build_registry_provider(
    config: &GatewayConfig,
    secrets: &ProviderSecrets,
) -> Result<Option<RegistryProvider>, ProviderInitError> {
    let Some(registry) =
        crate::model_registry::load_registry(&config.registry, secrets).map_err(|e| {
            ProviderInitError {
                detail: e.to_string(),
            }
        })?
    else {
        return Ok(None);
    };
    let handle = Arc::new(RegistryHandle::new(registry));
    let provider = provider_for_registry(config, secrets, Arc::clone(&handle))?;
    Ok(Some((Arc::new(provider), handle.snapshot())))
}

/// Registry-backed provider over `handle` with the wire settings of `config`. Blocking: call
/// from `spawn_blocking`.
pub(crate) fn provider_for_registry(
    config: &GatewayConfig,
    secrets: &ProviderSecrets,
    handle: Arc<RegistryHandle>,
) -> Result<GenAiModelProvider, ProviderInitError> {
    let mut cfg = GenAiModelConfig::new(GenAiDialect::OpenAiChat, "", None);
    cfg.default_timeout_ms = effective_model_timeout_ms(config.runtime.model_timeout_ms);
    cfg.silent_stream_ms = monoharness_reason::DEFAULT_SILENCE_TIMEOUT_MS;
    cfg.max_retries = config.runtime.model_max_retries;
    cfg.output_limits = config.model.output_limits.clone();
    cfg.output_limit_param = config.model.output_limit_param.clone();
    cfg.profile_name = Some(config.model.model.clone());
    cfg.extra_headers = config
        .model
        .extra_headers
        .iter()
        .map(|(k, v)| (k.clone(), monoharness_reason::ExtraHeaderValue::parse(v)))
        .collect();
    GenAiModelProvider::with_registry(cfg, handle, crate::model_registry::key_lookup(secrets))
        .map_err(|detail| ProviderInitError { detail })
}

/// Model timeout used by the executor: the configured limit, or [`NO_TIME_LIMIT_MS`] when
/// `runtime.model_timeout_ms` is `0` (no limit).
pub(super) fn effective_model_timeout_ms(configured_ms: u64) -> u64 {
    if configured_ms == 0 {
        monoharness_reason::NO_TIME_LIMIT_MS
    } else {
        configured_ms
    }
}

/// The `reasoning_effort` value the adapter sends for `used`'s upstream model.
pub(super) fn wire_effort(
    effort: Option<monoharness_reason::ReasoningEffort>,
    used: &UsedRoute,
) -> Option<String> {
    effort.map(|e| monoharness_reason::shape_reasoning(&used.upstream_model, e).effort)
}

/// Builds the configured [`ModelProvider`]: the registry-backed provider when `[registry]
/// path` is set, otherwise an empty [`ScriptedModelProvider`] (tests and lab inject their
/// own via [`GatewayModelExecutor::with_provider`]).
pub fn build_provider_from_config(
    config: &GatewayConfig,
    secrets: &ProviderSecrets,
) -> Result<Arc<dyn ModelProvider>, ProviderInitError> {
    Ok(build_registry_provider(config, secrets)?.map_or_else(
        || Arc::new(ScriptedModelProvider::new()) as Arc<dyn ModelProvider>,
        |(p, _)| p,
    ))
}

/// Async-safe builder running `reqwest::blocking::Client` construction on `spawn_blocking`
/// so it never creates/drops an inner blocking runtime on an async worker thread.
pub async fn build_provider_from_config_async(
    config: &GatewayConfig,
    secrets: &ProviderSecrets,
) -> Result<Arc<dyn ModelProvider>, ProviderInitError> {
    if config.registry.path.is_none() {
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

/// Route set of the main alias and each `[model.purposes.<purpose>]` alias. Every route
/// carries its own ordered failover list: the remaining routes of the same alias, never
/// another alias. Built from config, swapped live into a [`LiveModel`] by `config.apply`.
#[derive(Clone)]
pub struct ModelRoutes {
    pub(super) main: RouteSpec,
    pub(super) purposes: HashMap<ModelPurpose, RouteSpec>,
    pub(super) fallback_policy: crate::config::ModelFallbackConfig,
}

/// Provider, request model name (`alias` or `alias#N`), provider label (registry provider id)
/// and failover routes of one route.
#[derive(Clone)]
pub(super) struct RouteSpec {
    pub(super) provider: Arc<dyn ModelProvider>,
    pub(super) model: String,
    pub(super) label: String,
    /// Upstream model id of the route (the route's own `model`).
    pub(super) upstream_model: String,
    /// Registry context window of the route's model, when declared.
    pub(super) context_window: Option<u64>,
    /// Reasoning effort levels declared for this model route (empty when unknown).
    pub(super) efforts: Vec<String>,
    pub(super) fallbacks: Vec<RouteSpec>,
}

/// Model alias of a request route name (`alias` or `alias#N`); usage records the alias.
pub(super) fn alias_of_route(route_name: &str) -> String {
    parse_route_model_name(route_name).0.to_owned()
}

/// Label of a route served by a provider that is not registry-backed (scripted).
pub(super) const SCRIPTED_LABEL: &str = "scripted";

impl ModelRoutes {
    /// Routes where every purpose uses `provider` and the configured main alias (unless
    /// `[model.purposes.<purpose>]` names another alias).
    #[must_use]
    pub fn single(provider: Arc<dyn ModelProvider>, config: &GatewayConfig) -> Self {
        let route = |model: &str| RouteSpec {
            provider: Arc::clone(&provider),
            model: model.to_owned(),
            label: SCRIPTED_LABEL.to_owned(),
            upstream_model: model.to_owned(),
            context_window: None,
            efforts: Vec::new(),
            fallbacks: Vec::new(),
        };
        let purposes = config
            .model
            .purposes
            .iter()
            .filter_map(|(name, p)| Some((purpose_from_name(name)?, route(&p.model))))
            .collect();
        Self {
            main: route(&config.model.model),
            purposes,
            fallback_policy: config.registry.fallback.clone(),
        }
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

/// Route chain of `alias`: the first enabled route is primary, the rest are its ordered
/// failover routes. Routes of disabled providers are skipped entirely.
pub(super) fn alias_route(
    provider: &Arc<dyn ModelProvider>,
    registry: &Registry,
    alias: &str,
) -> Result<RouteSpec, ProviderInitError> {
    let fail = |detail: String| ProviderInitError { detail };
    if alias.is_empty() {
        return Err(fail(
            "no model alias selected: set [model] alias to an alias of the registry".to_owned(),
        ));
    }
    let def = registry.model(alias).ok_or_else(|| {
        fail(format!(
            "unknown model alias '{alias}' (not in the registry)"
        ))
    })?;
    if let Some(message) = &def.retired_message {
        return Err(fail(format!("model alias '{alias}' is retired: {message}")));
    }
    let mut routes = (0..def.routes.len())
        .filter(|&idx| {
            registry
                .provider(&def.routes[idx].provider)
                .is_some_and(|p| p.enabled)
        })
        .map(|idx| {
            let r = registry
                .resolve_route(alias, idx)
                .map_err(|e| fail(e.to_string()))?;
            Ok(RouteSpec {
                provider: Arc::clone(provider),
                model: route_model_name(alias, idx),
                label: r.provider,
                upstream_model: r.upstream_model,
                context_window: r.context_window,
                efforts: r.efforts.unwrap_or_default(),
                fallbacks: Vec::new(),
            })
        })
        .collect::<Result<Vec<_>, ProviderInitError>>()?
        .into_iter();
    let mut main = routes.next().ok_or_else(|| {
        fail(format!(
            "model alias '{alias}' has no enabled routes (every provider is disabled)"
        ))
    })?;
    main.fallbacks = routes.collect();
    Ok(main)
}

/// Builds the main route and one route per `[model.purposes.<purpose>]` alias. With an
/// injected `main` provider (tests, `monoharness web` before setup) or without a registry the
/// routes use that provider directly. Blocking: call from `spawn_blocking`.
pub fn build_model_routes(
    config: &GatewayConfig,
    secrets: &ProviderSecrets,
    main: Option<Arc<dyn ModelProvider>>,
) -> Result<ModelRoutes, ProviderInitError> {
    if main.is_none()
        && let Some((provider, registry)) = build_registry_provider(config, secrets)?
    {
        let mut routes = ModelRoutes::single(Arc::clone(&provider), config);
        routes.main = alias_route(&provider, &registry, &config.model.model)?;
        for (name, p) in &config.model.purposes {
            if let Some(purpose) = purpose_from_name(name) {
                routes
                    .purposes
                    .insert(purpose, alias_route(&provider, &registry, &p.model)?);
            }
        }
        return Ok(routes);
    }
    let provider = main.unwrap_or_else(|| Arc::new(ScriptedModelProvider::new()));
    Ok(ModelRoutes::single(provider, config))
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
pub(super) struct Route {
    pub(super) provider: BlockingSafeProvider,
    pub(super) model: String,
    pub(super) label: String,
    pub(super) upstream_model: String,
    pub(super) context_window: Option<u64>,
    efforts: Vec<String>,
    pub(super) fallbacks: Vec<Route>,
}

impl Route {
    pub(super) fn used(&self) -> UsedRoute {
        UsedRoute {
            provider: self.label.clone(),
            alias: alias_of_route(&self.model),
            upstream_model: self.upstream_model.clone(),
        }
    }
}

#[derive(Clone)]
pub(super) struct LiveRoutes {
    main: Route,
    pub(super) soul_routes: std::collections::BTreeMap<String, LiveRoutes>,
    purposes: HashMap<ModelPurpose, Route>,
    pub(super) fallback_policy: crate::config::ModelFallbackConfig,
    /// What the person entered; a cheaper model for small work is chosen among these only.
    entered_prices: std::collections::BTreeMap<String, Price>,
    /// Those and what the accounts say, for what a call cost.
    prices: std::collections::BTreeMap<String, Price>,
}

/// Selects the cheapest model alias by input plus output price; ties or empty prices keep `default_model`.
#[must_use]
pub fn select_cheapest_model(
    default_model: &str,
    prices: &std::collections::BTreeMap<String, Price>,
) -> String {
    let default_cost = prices.get(default_model).map(|p| p.input + p.output);
    let mut best: Option<(&str, f64)> = default_cost.map(|c| (default_model, c));
    for (alias, price) in prices {
        let total = price.input + price.output;
        if best.is_none_or(|(_, b)| total < b) {
            best = Some((alias.as_str(), total));
        }
    }
    best.map_or_else(|| default_model.to_owned(), |(a, _)| a.to_owned())
}

impl LiveRoutes {
    fn from_routes(r: ModelRoutes) -> Self {
        fn wrap(r: RouteSpec) -> Route {
            Route {
                provider: BlockingSafeProvider(Arc::new(ProviderSlot(Some(r.provider)))),
                model: r.model,
                label: r.label,
                upstream_model: r.upstream_model,
                context_window: r.context_window,
                efforts: r.efforts,
                fallbacks: r.fallbacks.into_iter().map(wrap).collect(),
            }
        }
        Self {
            main: wrap(r.main),
            purposes: r.purposes.into_iter().map(|(k, v)| (k, wrap(v))).collect(),
            soul_routes: std::collections::BTreeMap::new(),
            fallback_policy: r.fallback_policy,
            entered_prices: std::collections::BTreeMap::new(),
            prices: std::collections::BTreeMap::new(),
        }
    }

    pub(super) fn route(&self, purpose: ModelPurpose) -> &Route {
        self.purposes.get(&purpose).unwrap_or(&self.main)
    }

    fn resolved_route(&self, purpose: ModelPurpose) -> Route {
        let mut r = self.route(purpose).clone();
        if matches!(purpose, ModelPurpose::Consolidate | ModelPurpose::Classify)
            && !self.purposes.contains_key(&purpose)
        {
            r.model = select_cheapest_model(&r.model, &self.entered_prices);
        }
        r
    }
}

/// The swappable provider routes shared by the model executor and the gateway handle.
/// `config.apply` replaces them in place; the next model request uses the new ones.
#[derive(Clone)]
pub struct LiveModel {
    routes: Arc<Mutex<Arc<LiveRoutes>>>,
    circuits: CircuitBreakerRegistry,
}

impl LiveModel {
    /// Creates a live model holding `routes`.
    #[must_use]
    pub fn new(routes: ModelRoutes) -> Self {
        Self {
            routes: Arc::new(Mutex::new(Arc::new(LiveRoutes::from_routes(routes)))),
            circuits: CircuitBreakerRegistry::new(),
        }
    }

    /// State of the accounts behind the routes; it outlives a change of the routes.
    #[must_use]
    pub const fn circuits(&self) -> &CircuitBreakerRegistry {
        &self.circuits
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

    pub(super) fn snapshot(&self) -> Arc<LiveRoutes> {
        Arc::clone(&self.routes.lock_unpoisoned("live model lock"))
    }

    /// Registry context window of the route currently used for `purpose`.
    #[must_use]
    pub fn context_window_for(&self, purpose: ModelPurpose) -> Option<u64> {
        self.snapshot().route(purpose).context_window
    }

    /// Registry context window of the route currently used for `soul_id` and `purpose`.
    #[must_use]
    pub fn context_window_for_soul(&self, soul_id: &str, purpose: ModelPurpose) -> Option<u64> {
        let snap = self.snapshot();
        let routes = snap.soul_routes.get(soul_id).unwrap_or(&snap);
        routes.route(purpose).context_window
    }

    /// Returns the lowest reasoning effort level supported by the route for `(soul_id, purpose)`,
    /// or `None` when the route does not declare supported levels (omit the wire field).
    #[must_use]
    pub fn lowest_side_call_effort_for_soul(
        &self,
        soul_id: &str,
        purpose: ModelPurpose,
    ) -> Option<monoharness_reason::ReasoningEffort> {
        let snap = self.snapshot();
        let routes = snap.soul_routes.get(soul_id).unwrap_or(&snap);
        lowest_side_call_effort(&routes.route(purpose).efforts)
    }

    /// Provider label (registry provider id) currently used for `purpose`.
    #[must_use]
    pub fn label_for(&self, purpose: ModelPurpose) -> String {
        self.snapshot().route(purpose).label.clone()
    }

    /// `(provider_id, upstream_model)` of the route currently used for `soul_id` and `purpose`.
    #[must_use]
    pub fn route_identity_for(&self, soul_id: &str, purpose: ModelPurpose) -> (String, String) {
        let snap = self.snapshot();
        let routes = snap.soul_routes.get(soul_id).unwrap_or(&snap);
        let spec = routes.route(purpose);
        (spec.label.clone(), spec.upstream_model.clone())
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

    /// Takes the prices over: those of the registry, and before them what the person entered.
    pub fn set_model_prices(&self, config: &GatewayConfig) {
        let registry = crate::model_registry::read_registry(&config.registry);
        let mut prices: std::collections::BTreeMap<String, Price> = registry
            .iter()
            .flat_map(Registry::aliases)
            .filter_map(|m| {
                let route = registry.as_ref()?.resolve_route(&m.alias, 0).ok()?;
                Some((m.alias.clone(), route.price?))
            })
            .collect();
        prices.extend(config.model.prices.clone());
        let mut guard = self.routes.lock_unpoisoned("live model lock");
        let mut next = (**guard).clone();
        next.entered_prices.clone_from(&config.model.prices);
        next.prices = prices;
        *guard = Arc::new(next);
    }

    /// The price of a model by its alias or route name, when it is known.
    #[must_use]
    pub fn price_of(&self, model: &str) -> Option<Price> {
        let alias = parse_route_model_name(model).0;
        self.snapshot().prices.get(alias).copied()
    }

    pub(super) fn route_for_soul(&self, soul_id: &str, purpose: ModelPurpose) -> Option<Route> {
        let snap = Arc::clone(&self.routes.lock_unpoisoned("live routes lock"));
        if soul_id == crate::souls::DEFAULT_SOUL_ID {
            return Some(snap.resolved_route(purpose));
        }
        snap.soul_routes
            .get(soul_id)
            .map(|lr| lr.resolved_route(purpose))
    }

    #[must_use]
    pub fn route_for(&self, purpose: ModelPurpose) -> (Arc<dyn ModelProvider>, String) {
        let snap = self.snapshot();
        let r = snap.resolved_route(purpose);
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
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn metered_route_for(
        &self,
        purpose: ModelPurpose,
        budget: DailyBudgetTracker,
        soul_budget: DailyBudgetTracker,
        soul_health: SoulHealthTracker,
        diagnostics: DiagnosticSink,
        clock: Arc<dyn Clock>,
        usage_tx: Option<UsageSink>,
    ) -> (Arc<dyn ModelProvider>, String) {
        self.metered_route_for_soul(
            crate::souls::DEFAULT_SOUL_ID,
            purpose,
            budget,
            soul_budget,
            soul_health,
            diagnostics,
            clock,
            usage_tx,
        )
        .expect("default soul metered route always resolves")
    }

    /// Fail-closed metered route for `soul_id` (`None` when a non-default soul has no
    /// registered route).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn metered_route_for_soul(
        &self,
        soul_id: &str,
        purpose: ModelPurpose,
        budget: DailyBudgetTracker,
        soul_budget: DailyBudgetTracker,
        soul_health: SoulHealthTracker,
        diagnostics: DiagnosticSink,
        clock: Arc<dyn Clock>,
        usage_tx: Option<UsageSink>,
    ) -> Option<(Arc<dyn ModelProvider>, String)> {
        let r = self.route_for_soul(soul_id, purpose)?;
        let price = self.price_of(&r.used().alias);
        let inner = Arc::clone(
            r.provider
                .0
                .0
                .as_ref()
                .expect("provider present before drop"),
        );
        let metered: Arc<dyn ModelProvider> = Arc::new(MeteredModelProvider {
            inner,
            soul_id: soul_id.to_owned(),
            used: r.used(),
            price,
            budget,
            soul_budget,
            soul_health,
            diagnostics,
            clock,
            usage_tx,
        });
        Some((metered, r.model))
    }
}

pub(super) struct MeteredModelProvider {
    inner: Arc<dyn ModelProvider>,
    soul_id: String,
    used: UsedRoute,
    price: Option<Price>,
    budget: DailyBudgetTracker,
    soul_budget: DailyBudgetTracker,
    soul_health: SoulHealthTracker,
    diagnostics: DiagnosticSink,
    clock: Arc<dyn Clock>,
    usage_tx: Option<UsageSink>,
}

impl MeteredModelProvider {
    fn record_usage_in_soul_health(&self, now: Time, usage: Option<monoharness_reason::TokenUsage>) {
        let Some(u) = usage else {
            return;
        };
        let cost = self
            .price
            .map(|p| p.cost(u.input_tokens, u.cached_tokens.unwrap_or(0), u.output_tokens));
        self.soul_health
            .record_usage(&self.soul_id, now.as_millis(), u.total_tokens, cost);
    }

    fn record_outcome(
        &self,
        request: &monoharness_reason::ModelRequest,
        res: &Result<ModelCallSuccess, ModelCallFailure>,
    ) {
        let now = self.clock.now();
        match res {
            Ok(success) => {
                self.record_usage_in_soul_health(now, success.record.usage);
                let _ =
                    self.budget
                        .record_call(now, request.purpose, &self.used, success.record.usage);
                let _ = self.soul_budget.record_call(
                    now,
                    request.purpose,
                    &self.used,
                    success.record.usage,
                );
                emit_persisted_usage(
                    self.usage_tx.as_ref(),
                    Some(self.soul_id.as_str()),
                    now,
                    request.purpose,
                    &self.used,
                    &CallSummary::from_record(&success.record),
                );
                self.diagnostics.record_model_call(success.record.clone());
            }
            Err(failure) => {
                if failure.record.usage.is_some() {
                    self.record_usage_in_soul_health(now, failure.record.usage);
                    let _ = self.budget.record_call(
                        now,
                        request.purpose,
                        &self.used,
                        failure.record.usage,
                    );
                    let _ = self.soul_budget.record_call(
                        now,
                        request.purpose,
                        &self.used,
                        failure.record.usage,
                    );
                }
                emit_persisted_usage(
                    self.usage_tx.as_ref(),
                    Some(self.soul_id.as_str()),
                    now,
                    request.purpose,
                    &self.used,
                    &CallSummary::from_record(&failure.record),
                );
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
        on_activity: &mut dyn FnMut(Option<&str>),
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        let res =
            self.inner
                .invoke_streaming_with_activity(request, on_delta, on_reasoning, on_activity);
        self.record_outcome(request, &res);
        res
    }
}

#[cfg(test)]
mod cheapest_model_tests {
    use super::{Price, select_cheapest_model};
    use std::collections::BTreeMap;

    fn entered(prices: BTreeMap<String, Price>) -> super::GatewayConfig {
        let mut config = super::GatewayConfig::default();
        config.model.prices = prices;
        config
    }

    #[test]
    fn selects_cheapest_model_and_keeps_default_on_tie() {
        let mut prices = BTreeMap::new();
        prices.insert(
            "main".to_owned(),
            Price {
                input: 3.0,
                cached_input: None,
                output: 15.0,
            },
        );
        prices.insert(
            "cheap".to_owned(),
            Price {
                input: 0.1,
                cached_input: None,
                output: 0.4,
            },
        );
        assert_eq!(select_cheapest_model("main", &prices), "cheap");
        let live = super::LiveModel::new(super::tests::test_routes("main"));
        live.set_model_prices(&entered(prices));
        assert_eq!(live.route_for(super::ModelPurpose::Consolidate).1, "cheap");
        assert_eq!(live.route_for(super::ModelPurpose::Reason).1, "main");
        let mut tie = BTreeMap::new();
        tie.insert(
            "a-tie".to_owned(),
            Price {
                input: 1.0,
                cached_input: None,
                output: 1.0,
            },
        );
        tie.insert(
            "main".to_owned(),
            Price {
                input: 1.0,
                cached_input: None,
                output: 1.0,
            },
        );
        assert_eq!(select_cheapest_model("main", &tie), "main");
    }
}
