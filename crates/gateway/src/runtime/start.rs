//! Runtime startup and graceful shutdown.

use super::*;

/// Optional runtime builders for [`GatewayRuntime::start`].
pub struct GatewayOptions {
    pub clock: Arc<dyn Clock>,
    pub provider: Option<Arc<dyn ModelProvider>>,
    pub diagnostics: DiagnosticSink,
    pub cues: CueRecorder,
    pub seams: GatewaySeams,
    /// `secrets.toml` path for per-soul plugin instance env filtering.
    pub plugin_secrets_path: Option<std::path::PathBuf>,
    /// Plugin config dir for per-soul plugin instance env (`plugins/{id}.toml`).
    pub plugin_config_dir: Option<std::path::PathBuf>,
}

/// Running Gateway instance owning the handle and background Core owner task.
pub struct GatewayRuntime {
    handle: GatewayHandle,
    owner_join: Option<tokio::task::JoinHandle<()>>,
    cue_join: Option<tokio::task::JoinHandle<()>>,
}

impl GatewayRuntime {
    /// Starts the Gateway with one dedicated Core owner task that calls `Core::open` and `Core::step`.
    pub async fn start<S, F, D>(
        config: GatewayConfig,
        secrets: &monoharness_reason::ProviderSecrets,
        open_store: F,
        core_config: CoreConfig,
        doors: D,
        mut options: GatewayOptions,
    ) -> Result<Self, GatewayError>
    where
        S: Store + Send + 'static,
        F: FnOnce() -> Result<S, StoreError> + Send + 'static,
        D: DoorController + 'static,
    {
        core_config
            .validate()
            .map_err(|e| GatewayError::CoreConfig(e.to_string()))?;
        options.diagnostics.register_secrets(secrets);

        if options.seams.identity.is_none() {
            let log_path = config
                .data_dir
                .as_ref()
                .map(|d| d.join("identity_events.jsonl"));
            let resolver =
                IdentityResolver::new(config.identity.clone(), &config.persons, log_path)
                    .map_err(|e| GatewayError::ProviderInit(e.to_string()))?;
            options.seams.identity = Some(Arc::new(resolver));
        }

        if options.seams.pre_queue_service.is_none() {
            let gemma = (config.embed.backend == EmbedBackendKind::EmbeddingGemma2)
                .then(|| crate::prequeue::local_gemma(&config.embed));
            let embedder: Arc<dyn monoharness_reason::Embedder> = match &gemma {
                Some(gemma) => Arc::clone(gemma) as _,
                None => build_embedder_from_config_async(&config.embed, secrets)
                    .await
                    .map_err(|e| GatewayError::ProviderInit(e.to_string()))?,
            };
            let service = PreQueueService::new(
                embedder,
                None,
                options.diagnostics.clone(),
                Arc::clone(&options.clock),
                config.embed.timeout_ms,
            );
            options.seams.pre_queue_service = Some(Arc::new(service.with_local(gemma)));
        }

        let main_provider_override = options.provider.clone();
        let routes = build_model_routes_async(&config, secrets, options.provider)
            .await
            .map_err(|e| GatewayError::ProviderInit(e.to_string()))?;

        let (usage_tx, usage_rx) = mpsc::channel(DEFAULT_BOUNDED_QUEUE_CAP);
        let budget = DailyBudgetTracker::new(options.clock.now(), config.model.daily_token_budget);
        let default_soul_budget = DailyBudgetTracker::new(options.clock.now(), None);
        let soul_budgets: SoulBudgets = Arc::new(std::sync::Mutex::new(
            [(
                crate::souls::DEFAULT_SOUL_ID.to_owned(),
                default_soul_budget,
            )]
            .into_iter()
            .collect(),
        ));
        let mut model_exec = GatewayModelExecutor::with_routes(
            routes,
            &config,
            budget.clone(),
            options.diagnostics.clone(),
            options.cues.clone(),
            Arc::clone(&options.clock),
        )
        .with_soul_budgets(Arc::clone(&soul_budgets))
        .with_usage_sink(usage_tx.clone());

        let turns = model_exec.turns().clone();
        let live_model = model_exec.live_model().clone();
        let preview = model_exec.preview().clone();
        let last_wake_stats = model_exec.last_wake_stats_handle();
        let plugin_supervisor = model_exec.plugin_supervisor_handle();
        let soul_supervisors = model_exec.soul_supervisors();
        let watches = model_exec.watches();
        let apps_to_have = model_exec.apps_to_have();
        let discovery_cache = model_exec.discovery_cache_handle();
        let seams_for_handle = options.seams.clone();
        let pre_queue_for_owner = options.seams.pre_queue_service.clone();
        let ingress = IngressQueue::new();
        let router = BodyRouter::new(
            ingress.clone(),
            options.seams,
            options.diagnostics.clone(),
            options.cues.clone(),
            Arc::clone(&options.clock),
            config.runtime.action_timeout_ms,
            config.runtime.hook_timeout_ms,
            config.runtime.working_cue_ms,
            config.runtime.progress_note_ms,
        );
        if let Some(dir) = config.data_dir.as_ref() {
            router.set_background_origins_path(dir.join("background_origins.json"));
            router.open_contexts(dir.join("plugin_contexts.json"));
            router.open_looks(dir.join(crate::plugin_looks::LOOKS_FILE));
            match crate::app_archive::AppArchive::open(&dir.join("app_archive.db")) {
                Ok(archive) => router.set_archive(Arc::new(archive)),
                Err(e) => options.diagnostics.log(
                    options.clock.now(),
                    LogLevel::Warn,
                    "gateway.archive",
                    &format!("old messages of connected apps cannot be kept: {e}"),
                ),
            }
        }
        model_exec.attach_router(router.clone());
        if let Some(dir) = config.data_dir.as_ref()
            && let Some(store) = crate::attachments::seam_store_for_root(&seams_for_handle, dir)
        {
            model_exec.attach_attachment_store(store);
        }
        let user_memory: Option<Arc<crate::user_memory::UserMemoryStore>> = match &config.data_dir {
            Some(dir) => match crate::user_memory::UserMemoryStore::open(dir) {
                Ok(s) => Some(Arc::new(s)),
                Err(e) => {
                    options.diagnostics.log(
                        options.clock.now(),
                        LogLevel::Error,
                        "gateway.user_memory",
                        &format!("user memory store unavailable: {e}"),
                    );
                    None
                }
            },
            None => None,
        };
        if let Some(um) = &user_memory {
            model_exec
                .attach_user_memory(Arc::clone(um), config.data_dir.clone().unwrap_or_default());
        }
        let channels: Arc<Mutex<crate::channels::ChannelStore>> =
            Arc::new(Mutex::new(match &config.data_dir {
                Some(dir) => crate::channels::ChannelStore::open(dir),
                None => crate::channels::ChannelStore::in_memory(),
            }));
        model_exec.attach_channels(Arc::clone(&channels));
        let soul_health = crate::provider::SoulHealthTracker::open(config.data_dir.as_deref());
        soul_health.set_timezone(&config.soul.timezone);
        model_exec.attach_soul_health(soul_health.clone());
        model_exec.live_model().set_model_prices(&config);

        let (control_tx, control_rx) = mpsc::channel(DEFAULT_BOUNDED_QUEUE_CAP);
        router.set_control_tx(control_tx.clone());
        router.set_command_context(crate::percept_commands::CommandContext::from_config(
            config.policy_sections(),
        ));
        let promises_snapshot: Arc<Mutex<Vec<PromiseListItem>>> = Arc::new(Mutex::new(Vec::new()));
        router.set_command_runtime(crate::waist2::CommandRuntimeHandles {
            live_model: live_model.clone(),
            budget: budget.clone(),
            render_cfg: model_exec.render_cfg_handle(),
            last_wake_stats: Arc::clone(&last_wake_stats),
            promises: Arc::clone(&promises_snapshot),
        });
        let (ready_tx, ready_rx) = oneshot::channel();
        let ownership_stats = OwnershipStats::default();
        let data_root = config.data_dir.clone().unwrap_or_default();
        let provider_secrets = Arc::new(std::sync::RwLock::new(secrets.clone()));
        let event_seqs: Arc<
            Mutex<std::collections::BTreeMap<String, tokio::sync::watch::Sender<u64>>>,
        > = Arc::new(Mutex::new(std::collections::BTreeMap::new()));
        let (souls_changed, _) = tokio::sync::watch::channel(0u64);
        let (board_changed, _) = tokio::sync::broadcast::channel(64);

        let mut doors: Box<dyn DoorController> = Box::new(doors);
        doors.attach_router(router.clone());
        let owner_ctx = OwnerTaskContext {
            ingress: ingress.clone(),
            control_rx,
            usage_rx,
            router: router.clone(),
            model_exec,
            budget: budget.clone(),
            diagnostics: options.diagnostics.clone(),
            clock: Arc::clone(&options.clock),
            stats: ownership_stats.clone(),
            pre_queue_service: pre_queue_for_owner,
            guest_notice_cooldown: std::collections::HashMap::new(),
            owed: (config.data_dir.as_ref())
                .map(|dir| super::owed::Owed::open(dir.join("owed_answers.json")))
                .unwrap_or_default(),
            burst_debounce_ms: config.runtime.burst_debounce_ms,
            burst_max_wait_ms: config.runtime.burst_max_wait_ms,
            promises_snapshot: Arc::clone(&promises_snapshot),
            soul_data_root: data_root.clone(),
            soul_budgets: Arc::clone(&soul_budgets),
            base_config: config.clone(),
            provider_secrets: Arc::clone(&provider_secrets),
            main_provider_override,
            action_owners: std::collections::BTreeMap::new(),
            written_elsewhere: std::collections::BTreeMap::new(),
            user_memory: user_memory.clone(),
            plugin_configs: config.plugins.clone(),
            plugin_secrets_path: options.plugin_secrets_path.clone(),
            plugin_config_dir: options.plugin_config_dir.clone(),
            plugin_rbac_enabled: config.rbac.is_some(),
            soul_supervisors: Arc::clone(&soul_supervisors),
            event_seqs: Arc::clone(&event_seqs),
            souls_changed: souls_changed.clone(),
            channels: Arc::clone(&channels),
            pending_peer_forwards: Vec::new(),
            soul_health: soul_health.clone(),
            pending_progress_checks: Vec::new(),
            pending_owner_notices: Vec::new(),
            silent_notified_places: std::collections::BTreeSet::new(),
        };

        let owner_join = tokio::spawn(async move {
            run_core_owner_task(open_store, core_config, doors, owner_ctx, ready_tx).await;
        });

        ready_rx.await.map_err(|_| GatewayError::OwnerExited)??;

        let mut cue_rx = options.cues.subscribe();
        let cue_router = router.clone();
        let cue_join = tokio::spawn(async move {
            while let Some(cue) = cue_rx.recv().await {
                if matches!(
                    cue.kind,
                    crate::cues::LifecycleCueKind::WorkingCue
                        | crate::cues::LifecycleCueKind::ProgressNote
                ) && let Some(place) = cue.place
                {
                    cue_router.spawn_typing_cue(cue.soul.as_deref(), place, true);
                }
            }
        });

        let handle = GatewayHandle {
            ingress,
            control_tx,
            router,
            diagnostics: options.diagnostics,
            cues: options.cues,
            budget,
            usage_tx,
            clock: options.clock,
            seams: seams_for_handle,
            ownership_stats,
            shutdown_grace_ms: config.runtime.body_shutdown_grace_ms,
            turns,
            live_model,
            preview,
            last_wake_stats,
            watches,
            apps_to_have,
            plugin_supervisor,
            discovery_cache,
            user_memory,
            data_root,
            provider_secrets,
            soul_supervisors,
            soul_budgets,
            event_seqs,
            souls_changed,
            board_changed,
            channels,
            soul_health,
            forgets: Arc::default(),
        };

        Ok(Self {
            handle,
            owner_join: Some(owner_join),
            cue_join: Some(cue_join),
        })
    }

    /// Convenience starter opening a durable [`SegmentedStore`] rooted at `store_dir`.
    pub async fn start_segmented<D>(
        config: GatewayConfig,
        secrets: &monoharness_reason::ProviderSecrets,
        store_dir: std::path::PathBuf,
        core_config: CoreConfig,
        doors: D,
        options: GatewayOptions,
    ) -> Result<Self, GatewayError>
    where
        D: DoorController + 'static,
    {
        Self::start(
            config,
            secrets,
            move || SegmentedStore::open(StoreConfig::new(store_dir)),
            core_config,
            doors,
            options,
        )
        .await
    }

    /// Convenience starter opening a durable [`SegmentedStore`] rooted at `store_dir` and
    /// loading `[soul] core_config` at the edge.
    pub async fn start_segmented_with_configured_core<D>(
        config: GatewayConfig,
        secrets: &monoharness_reason::ProviderSecrets,
        store_dir: std::path::PathBuf,
        doors: D,
        options: GatewayOptions,
    ) -> Result<Self, GatewayError>
    where
        D: DoorController + 'static,
    {
        let loaded_cfg = config.load_core_config()?;
        Self::start_segmented(
            config,
            secrets,
            store_dir,
            loaded_cfg.config,
            doors,
            options,
        )
        .await
    }

    /// Returns a cloneable [`GatewayHandle`].
    #[must_use]
    pub fn handle(&self) -> GatewayHandle {
        self.handle.clone()
    }

    /// Gracefully shuts down the Gateway and awaits the Core owner task exit.
    pub async fn shutdown(mut self) {
        if let Some(cue_join) = self.cue_join.take() {
            cue_join.abort();
        }
        self.handle.shutdown().await;
        shutdown_all_soul_supervisors(&self.handle.soul_supervisors).await;
        if let Some(mut join) = self.owner_join.take()
            && tokio::time::timeout(std::time::Duration::from_secs(2), &mut join)
                .await
                .is_err()
        {
            join.abort();
            let _ = join.await;
        }
    }
}

pub(super) async fn shutdown_all_soul_supervisors(supervisors: &SoulSupervisors) {
    let drained: Vec<Arc<crate::supervisor::PluginSupervisor>> = {
        let mut map = supervisors.lock_unpoisoned("soul supervisors lock");
        std::mem::take(&mut *map).into_values().collect()
    };
    for sup in drained {
        sup.shutdown().await;
    }
}

pub(crate) type SoulSupervisors = Arc<
    std::sync::Mutex<std::collections::BTreeMap<String, Arc<crate::supervisor::PluginSupervisor>>>,
>;

pub(crate) type SoulBudgets =
    Arc<std::sync::Mutex<std::collections::BTreeMap<String, DailyBudgetTracker>>>;
