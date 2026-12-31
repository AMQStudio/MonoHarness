//! `GatewayOwner`: the typed control surface of the lock-holding process. The admin socket
//! (`crate::admin`) maps JSON-RPC methods one-to-one onto these methods, and an in-process
//! TUI can call them directly, so an attached and a local client behave the same.
//!
//! Admin methods never bypass a door: `turn.submit` enters through the same inbound path as
//! any body (`Input::Percept`), and `config.apply` only edits `monoharness.toml` and reloads.

use crate::sync_util::UnpoisonedMutexExt;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use monoharness_core::{EventDetail, Input, ModelPurpose};
use monoharness_protocol::{
    ActorId, ApprovalResolveParams, Audience, BodyId, CapabilityDescriptor, CapabilityFlags,
    ChannelId, OpaquePayload, OriginActor, Percept, PlaceId, Taint,
};
use monoharness_reason::model::registry::Registry;
use monoharness_reason::{ProviderSecrets, SecretString};
use serde::Serialize;
use serde_json::{Map, Value, json};
use toml_edit::{ArrayOfTables, Item, TableLike, value};

use crate::capabilities::{
    CapabilityCache, friendly_capability_label, friendly_capability_label_with_declared,
    friendly_plugin_label,
};
use crate::commands::CommandOutcome;
use crate::config::{ConfigError, GatewayConfig, load_config_file, update_config_with_backup};
use crate::runlog::RunLog;
use crate::runtime::GatewayHandle;
use crate::supervisor::{PluginInfo, PluginState, PluginSupervisor, SupervisorError};
use crate::waist2::CAPABILITY_APPROVAL_PROMPT;
mod abilities;
mod chat;
mod connect;
mod delegations;
mod interactions;
mod lost_apps;
mod marketplace;
mod plugins;
mod skills;
mod souls;
mod turns;
pub use turns::UnseenTurn;

pub use connect::{ConnectError, ConnectReason, ConnectRequest};
pub(crate) use connect::{completed, completion_reason};

/// JSON-RPC style error code: method not found.
pub const ERR_METHOD_NOT_FOUND: i32 = -32601;
/// JSON-RPC style error code: invalid params.
pub const ERR_INVALID_PARAMS: i32 = -32602;
/// Server-side failure while executing a valid request.
pub const ERR_SERVER: i32 = -32000;
/// Requested live Waist-2 body capability is not advertised by any connected body.
pub const ERR_CAPABILITY_UNAVAILABLE: i32 = -32004;

/// Error returned by owner / admin methods (maps to a JSON-RPC error object).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminError {
    pub code: i32,
    pub message: String,
}

impl AdminError {
    #[must_use]
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(ERR_INVALID_PARAMS, message)
    }

    #[must_use]
    pub fn server(message: impl Into<String>) -> Self {
        Self::new(ERR_SERVER, message)
    }

    fn soul_not_found(soul_id: &str) -> Self {
        Self::new(
            crate::souls::ERR_SOUL_NOT_FOUND,
            format!("soul not found: {soul_id}"),
        )
    }
}

impl fmt::Display for AdminError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for AdminError {}

impl From<SupervisorError> for AdminError {
    fn from(err: SupervisorError) -> Self {
        Self::invalid_params(err.to_string())
    }
}

/// Which kind of process hosts the gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnerMode {
    Tui,
    Serve,
}

/// Inputs for [`GatewayOwner::new`].
pub struct OwnerParams {
    pub handle: GatewayHandle,
    pub supervisor: PluginSupervisor,
    pub runlog: RunLog,
    pub mode: OwnerMode,
    pub config: GatewayConfig,
    pub config_path: PathBuf,
    pub secrets_path: PathBuf,
    pub data_dir: PathBuf,
    /// Actor used by `turn.submit` when the request names none.
    pub owner_actor: ActorId,
}

/// What `config.apply` / `config.reload` reloaded, plus any changed keys requiring a restart.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ReloadReport {
    pub valve: bool,
    pub plugins: Vec<String>,
    pub provider: bool,
    /// Model aliases the registry reload added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases_added: Vec<String>,
    /// Model aliases the registry reload retired.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases_retired: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restart_required: Vec<String>,
}

/// Signals the in-process `builtin-concierge` task to exit when the last caller-owned
/// [`GatewayOwner`] drops.
struct ConciergeShutdownGuard {
    shutdown_tx: tokio::sync::watch::Sender<bool>,
}

impl Drop for ConciergeShutdownGuard {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
    }
}

/// Live-notification hook (web SSE bridge) receiving a JSON payload.
pub type OwnerLiveHook = Arc<dyn Fn(Value) + Send + Sync>;

/// Typed control surface of the lock-holding gateway process.
pub struct GatewayOwner {
    handle: GatewayHandle,
    supervisor: PluginSupervisor,
    runlog: RunLog,
    mode: OwnerMode,
    config: Arc<Mutex<GatewayConfig>>,
    config_path: PathBuf,
    secrets_path: PathBuf,
    data_dir: PathBuf,
    owner_actor: ActorId,
    secrets_digest: Arc<Mutex<Option<[u8; 32]>>>,
    /// Registry as of the last successful load, so a reload can report added/retired aliases.
    registry_seen: Arc<Mutex<Option<Registry>>>,
    /// In-memory cache of `/models` discovery results per provider; cleared on registry reload.
    discovery_cache: Arc<monoharness_reason::DiscoveryCache>,
    jobs: Arc<crate::governance::Jobs>,
    approvals: Arc<tokio::sync::Mutex<BTreeMap<String, ApprovalsCache>>>,
    approvals_full_replays: Arc<std::sync::atomic::AtomicUsize>,
    interactions: crate::interactions::InteractionManager,
    mcp: crate::mcp_client::McpRegistry,
    souls: Arc<Mutex<crate::souls::SoulRegistry>>,
    /// Running delegations by task id: the assistant and the turn that works on them.
    delegated_turns: Arc<Mutex<std::collections::BTreeMap<String, (String, String)>>>,
    /// Optional live-notification hooks wired by the web layer (SSE): soul creation
    /// and schedule firings, so sidebars/bells update without reload.
    soul_created_hook: Arc<Mutex<Option<OwnerLiveHook>>>,
    schedule_fired_hook: Arc<Mutex<Option<OwnerLiveHook>>>,
    channels_changed_hook: Arc<Mutex<Option<OwnerLiveHook>>>,
    changes: Arc<crate::changes::Changes>,
    /// Tracks chat titles whose generation already failed so they are logged once and not retried.
    failed_title_keys: Arc<Mutex<std::collections::BTreeSet<String>>>,
    concierge_ready: tokio::sync::watch::Receiver<bool>,
    concierge_guard: Option<Arc<ConciergeShutdownGuard>>,
}

/// Pending approvals of one assistant, derived from its event log and kept between polls.
#[derive(Default)]
struct ApprovalsCache {
    /// Number of the last event folded into `entries` (`None` before the first poll).
    last: Option<monoharness_core::LogSeq>,
    /// Nothing up to this event can open an approval any more, so a replay starts after it.
    settled: Option<monoharness_core::LogSeq>,
    /// The last erasure up to `settled`: it holds the epoch that approvals are bound to.
    forget: Option<monoharness_core::EventRecord>,
    entries: Vec<crate::governance::PendingApprovalEntry>,
}

/// Sanitizes an LLM-generated short chat title to 2–6 clean words (`<= 64` chars). `None` when
/// the model answered in sentences instead of naming the topic.
#[must_use]
pub fn sanitize_generated_short_title(raw: &str) -> Option<String> {
    let first_line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())?
        .trim_start_matches(['#', '*', '-', '>', ' '])
        .trim()
        .trim_matches(['"', '\'', '`'])
        .trim_end_matches(['.', ':', ';', '!', '?'])
        .trim();
    let is_end = |c: char| matches!(c, '.' | '!' | '?' | '。' | '！' | '？');
    let in_sentences = first_line
        .chars()
        .zip(first_line.chars().skip(1))
        .any(|(c, next)| is_end(c) && (next.is_whitespace() || !c.is_ascii() && !is_end(next)));
    if first_line.is_empty() || in_sentences {
        return None;
    }
    let words: Vec<&str> = first_line.split_whitespace().take(6).collect();
    if words.is_empty() {
        return None;
    }
    let joined = words.join(" ");
    let clipped: String = joined.chars().take(64).collect();
    let trimmed = clipped.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// The name the owner gave the person whose private chat `place` is, like a contact in a phone.
pub(crate) fn person_name_at(
    persons: &[crate::config::PersonMappingConfig],
    place: &str,
) -> Option<String> {
    if crate::channels::is_group_place(place) {
        return None;
    }
    let is_theirs = |person: &&crate::config::PersonMappingConfig| {
        person.accounts.iter().any(|account| {
            account.body_id.as_str() == crate::config::ANY_APP
                && monoharness_valve::phone::is_number_of(&account.account_id, place)
        })
    };
    persons.iter().find(is_theirs)?.name.clone()
}

/// Shared check for non-provider secret targets accepted by `write_secret` and `interaction_request`.
pub(crate) fn check_secret_target(section: &str, name: &str) -> Result<(), AdminError> {
    let name = name.trim();
    let name_ok = !name.is_empty()
        && name.len() <= 128
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !name_ok {
        return Err(AdminError::invalid_params(
            "secret name must be 1..=128 characters of A-Z, a-z, 0-9 or _",
        ));
    }
    match section {
        "env" => Ok(()),
        "top" if matches!(name, "model_api_key" | "model_endpoint" | "embed_api_key") => Ok(()),
        _ => Err(AdminError::invalid_params(format!(
            "unsupported secret '{section}.{name}'"
        ))),
    }
}

impl GatewayOwner {
    #[must_use]
    pub fn new(p: OwnerParams) -> Self {
        p.handle.attach_plugin_supervisor(p.supervisor.clone());
        let discovery_cache = Arc::new(monoharness_reason::DiscoveryCache::new());
        p.handle
            .attach_discovery_cache(Arc::clone(&discovery_cache));
        let secrets_digest = secrets_toml_digest(&p.secrets_path);
        let (registry_seen, registry_error) =
            crate::model_registry::inspect_registry(&p.config.registry);
        if let Some(err) = registry_error {
            p.runlog
                .error("registry", &format!("failed to load model registry: {err}"));
        }
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let (ready_tx, ready_rx) = tokio::sync::watch::channel(false);
        let souls_registry = crate::souls::SoulRegistry::load(
            &p.data_dir,
            &p.config.soul.name.clone(),
            p.owner_actor.as_str(),
            p.handle.clock().now().as_millis(),
        );
        let changes = Arc::new(crate::changes::Changes::of(&p.data_dir));
        let owner = Self {
            handle: p.handle,
            supervisor: p.supervisor,
            runlog: p.runlog,
            mode: p.mode,
            config: Arc::new(Mutex::new(p.config)),
            config_path: p.config_path,
            secrets_path: p.secrets_path,
            data_dir: p.data_dir,
            owner_actor: p.owner_actor,
            secrets_digest: Arc::new(Mutex::new(secrets_digest)),
            registry_seen: Arc::new(Mutex::new(registry_seen)),
            discovery_cache,
            jobs: Arc::new(crate::governance::Jobs::default()),
            approvals: Arc::default(),
            approvals_full_replays: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            interactions: crate::interactions::InteractionManager::new(),
            mcp: crate::mcp_client::McpRegistry::default(),
            souls: Arc::new(Mutex::new(souls_registry)),
            delegated_turns: Arc::default(),
            soul_created_hook: Arc::new(Mutex::new(None)),
            schedule_fired_hook: Arc::new(Mutex::new(None)),
            channels_changed_hook: Arc::new(Mutex::new(None)),
            changes,
            failed_title_keys: Arc::new(Mutex::new(std::collections::BTreeSet::new())),
            concierge_ready: ready_rx,
            concierge_guard: Some(Arc::new(ConciergeShutdownGuard { shutdown_tx })),
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            let concierge_handle = owner.clone_without_guard();
            crate::concierge::spawn_concierge_body(concierge_handle, shutdown_rx, ready_tx);
            let mcp_cfgs = owner.config_snapshot().mcp_servers;
            if !mcp_cfgs.is_empty() {
                let mcp_owner = owner.clone_without_guard();
                tokio::spawn(async move {
                    crate::mcp_client::sync_mcp_servers(&mcp_owner, &mcp_cfgs).await;
                });
            }
            // Drain delegations queued offline (submitted while no gateway was
            // running) so they execute instead of stranding in `queued` forever.
            let drain_owner = owner.clone_without_guard();
            tokio::spawn(async move {
                drain_owner.drain_queued_delegations().await;
            });
        }
        owner
    }

    pub(crate) fn clone_without_guard(&self) -> Self {
        Self {
            handle: self.handle.clone(),
            supervisor: self.supervisor.clone(),
            runlog: self.runlog.clone(),
            mode: self.mode,
            config: Arc::clone(&self.config),
            config_path: self.config_path.clone(),
            secrets_path: self.secrets_path.clone(),
            data_dir: self.data_dir.clone(),
            owner_actor: self.owner_actor.clone(),
            secrets_digest: Arc::clone(&self.secrets_digest),
            registry_seen: Arc::clone(&self.registry_seen),
            discovery_cache: Arc::clone(&self.discovery_cache),
            jobs: Arc::clone(&self.jobs),
            approvals: Arc::clone(&self.approvals),
            approvals_full_replays: Arc::clone(&self.approvals_full_replays),
            interactions: self.interactions.clone(),
            mcp: self.mcp.clone(),
            souls: Arc::clone(&self.souls),
            delegated_turns: Arc::clone(&self.delegated_turns),
            soul_created_hook: Arc::clone(&self.soul_created_hook),
            schedule_fired_hook: Arc::clone(&self.schedule_fired_hook),
            channels_changed_hook: Arc::clone(&self.channels_changed_hook),
            changes: Arc::clone(&self.changes),
            failed_title_keys: Arc::clone(&self.failed_title_keys),
            concierge_ready: self.concierge_ready.clone(),
            concierge_guard: None,
        }
    }

    /// Returns the shared direct MCP server registry.
    #[must_use]
    pub fn mcp_registry(&self) -> &crate::mcp_client::McpRegistry {
        &self.mcp
    }

    /// Returns live connection statuses for configured `[mcp_servers.*]` entries.
    #[must_use]
    pub fn mcp_server_statuses(&self) -> Vec<crate::mcp_client::McpServerStatus> {
        self.mcp.statuses()
    }

    /// Returns a [`PluginEnvContext`] for running plugin status/setup subprocesses.
    #[must_use]
    pub fn plugin_env_context(&self) -> crate::plugins::PluginEnvContext {
        let cfg_dir = self
            .config_path
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf();
        let rbac_enabled = self
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .rbac
            .is_some();
        let plugin_env =
            crate::secrets::load_plugin_env_secrets(&self.secrets_path).unwrap_or_default();
        crate::plugins::PluginEnvContext {
            config_dir: Some(cfg_dir),
            data_dir: Some(self.data_dir.clone()),
            plugin_env,
            rbac_enabled,
        }
    }

    /// Seeds historical messages (fork or untrusted import) into a session `place`.
    pub async fn session_seed_messages(
        &self,
        soul_id: &str,
        place: &str,
        items: Vec<crate::runtime::SeedSessionMessage>,
    ) -> Result<usize, AdminError> {
        let sid = if soul_id.trim().is_empty() {
            crate::souls::DEFAULT_SOUL_ID
        } else {
            soul_id.trim()
        };
        self.handle
            .seed_session_messages(Some(sid), place, self.owner_actor.clone(), items)
            .await
            .map_err(|e| AdminError::server(e.to_string()))
    }

    /// Generates a concise 2-to-5 word chat title via the configured lightweight `Classify`
    /// model route using the lowest reasoning effort level the route supports (omitted when
    /// unknown) and no output token cap. Failed titles are logged once and not retried.
    #[must_use]
    pub fn generate_short_title(
        &self,
        soul_id: &str,
        user_text: &str,
        assistant_text: Option<&str>,
    ) -> Option<String> {
        let sid = if soul_id.trim().is_empty() {
            crate::souls::DEFAULT_SOUL_ID
        } else {
            soul_id.trim()
        };
        let label = self.handle.live_model().label_for(ModelPurpose::Classify);
        if label.is_empty() || label.eq_ignore_ascii_case("scripted") {
            self.runlog.warn(
                "title",
                &format!(
                    "generate_short_title skipped soul={sid}: classify label empty or scripted (label={label:?})"
                ),
            );
            return None;
        }
        let user_clip: String = user_text
            .lines()
            .filter(|l| {
                let t = l.trim();
                !t.is_empty()
                    && !t.starts_with("[attachment:")
                    && !t.starts_with("[staged_workspace_file:")
            })
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(500)
            .collect();
        if user_clip.trim().is_empty() {
            self.runlog.warn(
                "title",
                &format!("generate_short_title skipped soul={sid}: empty user text after stripping attachment markers"),
            );
            return None;
        }
        let assistant_clip: String = assistant_text
            .unwrap_or("")
            .trim()
            .chars()
            .take(300)
            .collect();
        let prompt = if assistant_clip.is_empty() {
            format!("User message:\n{user_clip}")
        } else {
            format!("User message:\n{user_clip}\n\nAssistant reply:\n{assistant_clip}")
        };
        let (provider, model) = self
            .handle
            .metered_classify_route_for_soul(Some(sid))
            .unwrap_or_else(|| self.handle.metered_classify_route());
        // Auto-titles run on every non-mock provider dialect, including
        // loopback SaaS relays (127.0.0.1:4319) whose endpoint is local but whose
        // provider is a live remote dialect. Only scripted/mock replies are skipped
        // (they are finite test fixtures); effort stays Off and callers remain
        // non-blocking + manual-title aware.
        if provider.provider_name().eq_ignore_ascii_case("scripted") {
            self.runlog.warn(
                "title",
                &format!(
                    "generate_short_title skipped soul={sid} model={model}: scripted provider"
                ),
            );
            return None;
        }
        let title_key = format!("{sid}:{}", blake3::hash(user_clip.as_bytes()).to_hex());
        if self
            .failed_title_keys
            .lock_unpoisoned("failed title keys lock")
            .contains(&title_key)
        {
            return None;
        }
        let mut req = monoharness_reason::ModelRequest::text(
            monoharness_protocol::EventId::new(0),
            ModelPurpose::Classify,
            model.clone(),
            "Write a short, descriptive 2-to-5 word topic title for this chat in the same language as the user message. Output ONLY the plain title text with no quotes, markdown, or trailing punctuation.",
            prompt,
        );
        req.response_schema = monoharness_reason::ResponseSchemaMode::None;
        req.reasoning_effort = self
            .handle
            .live_model()
            .lowest_side_call_effort_for_soul(sid, ModelPurpose::Classify);
        req.max_output_tokens = None;
        req.temperature = Some(0.2);
        req.timeout_ms = 20_000;

        match provider.invoke(&req) {
            Ok(res) => match sanitize_generated_short_title(&res.raw_text) {
                Some(title) => Some(title),
                None => {
                    if self
                        .failed_title_keys
                        .lock_unpoisoned("failed title keys lock")
                        .insert(title_key)
                    {
                        self.runlog.warn(
                            "title",
                            &format!(
                                "generate_short_title returned empty title soul={sid} model={model}"
                            ),
                        );
                    }
                    None
                }
            },
            Err(err) => {
                if self
                    .failed_title_keys
                    .lock_unpoisoned("failed title keys lock")
                    .insert(title_key)
                {
                    self.runlog.warn(
                        "title",
                        &format!(
                            "generate_short_title invoke failed soul={sid} model={model} class={:?} error={}",
                            err.class, err.detail
                        ),
                    );
                }
                None
            }
        }
    }

    /// Waits until the built-in in-process `builtin-concierge` Waist-2 body has finished
    /// `body/discover` registration on the gateway router.
    pub async fn wait_concierge_ready(&self) {
        let mut rx = self.concierge_ready.clone();
        if *rx.borrow() {
            return;
        }
        let _ = rx.wait_for(|ready| *ready).await;
    }

    /// Cleanly shuts down the built-in concierge body, supervised plugins, and gateway handle.
    pub async fn shutdown(&self) {
        if std::env::var_os("MH_TRACE_AWAITS").is_some() {
            eprintln!("[trace-await] owner-shutdown step=guard");
        }
        if let Some(guard) = &self.concierge_guard {
            let _ = guard.shutdown_tx.send(true);
        }
        if std::env::var_os("MH_TRACE_AWAITS").is_some() {
            eprintln!("[trace-await] owner-shutdown step=concierge-body");
        }
        self.handle
            .router()
            .shutdown_body(
                &BodyId::new(crate::concierge::CONCIERGE_BODY_ID),
                "gateway owner shutdown",
                500,
            )
            .await;
        if std::env::var_os("MH_TRACE_AWAITS").is_some() {
            eprintln!("[trace-await] owner-shutdown step=supervisor");
        }
        self.supervisor.shutdown().await;
        if std::env::var_os("MH_TRACE_AWAITS").is_some() {
            eprintln!("[trace-await] owner-shutdown step=handle");
        }
        self.handle.shutdown().await;
        if std::env::var_os("MH_TRACE_AWAITS").is_some() {
            eprintln!("[trace-await] owner-shutdown step=done");
        }
    }

    /// Pending approvals of the default assistant.
    pub async fn approvals_pending(
        &self,
    ) -> Result<Vec<crate::governance::PendingApprovalEntry>, AdminError> {
        self.approvals_pending_for_soul(crate::souls::DEFAULT_SOUL_ID)
            .await
    }

    /// Pending approvals of an assistant, maintained incrementally: an idle poll only asks the
    /// store for events after the cursor. When a new event can change the projection (hold,
    /// verdict, receipt, expectation, forget), the log is replayed from where all approvals were
    /// settled, not from its beginning.
    pub async fn approvals_pending_for_soul(
        &self,
        sid: &str,
    ) -> Result<Vec<crate::governance::PendingApprovalEntry>, AdminError> {
        use monoharness_core::EventKind;
        use std::sync::atomic::Ordering;
        /// An action and the decision to hold it are written closer together than this.
        const HELD_WITHIN_MS: u64 = 60_000;

        self.require_soul_known(Some(sid))?;
        let read = async |after| {
            self.handle
                .read_events_after_seq(Some(sid), after, usize::MAX)
                .await
                .map_err(|e| AdminError::server(e.to_string()))
        };
        let mut caches = self.approvals.lock().await;
        let cache = caches.entry(sid.to_owned()).or_default();
        let mut stale = cache.last.is_none();
        if cache.last.is_some() {
            let (total, new) = read(cache.last).await?;
            if cache.last.is_some_and(|last| total < last.as_u64()) {
                // Another assistant took over the name.
                *cache = ApprovalsCache::default();
                stale = true;
            } else if let Some(last) = new.last() {
                stale = new.iter().any(|e| {
                    matches!(
                        e.kind,
                        EventKind::HardForget
                            | EventKind::Action
                            | EventKind::Receipt
                            | EventKind::ExpectationChanged
                    ) || matches!(
                        &e.detail,
                        Some(monoharness_core::EventDetail::DoorVerdict {
                            door: monoharness_core::DoorKind::Action,
                            ..
                        })
                    )
                });
                cache.last = Some(last.seq);
            }
        }
        let b2p = self.body_to_plugin_map();
        let (soul_id, soul_name) = self.approval_soul_identity(sid);
        if stale {
            if cache.settled.is_none() {
                self.approvals_full_replays.fetch_add(1, Ordering::Relaxed);
            }
            let mut events: Vec<_> = cache.forget.iter().cloned().collect();
            events.extend(read(cache.settled).await?.1);
            let cfg = if sid == crate::souls::DEFAULT_SOUL_ID {
                self.config_snapshot()
            } else {
                self.soul_effective_config(sid)?
            };
            let secrets = crate::secrets::load_approval_secrets(Some(&self.secrets_path), |k| {
                std::env::var(k).ok()
            })
            .map_err(|e| AdminError::server(e.to_string()))?;
            let mac_key = crate::secrets::resolve_approval_mac_key(&secrets);
            cache.entries = crate::governance::pending_approvals_with_router_for_soul(
                &events,
                &self.owner_actor,
                &crate::governance::build_valve_config(cfg.policy_sections()),
                mac_key,
                Some(self.handle.router()),
                &b2p,
                &soul_id,
                &soul_name,
            );
            if let Some(last) = events.last() {
                cache.last = Some(last.seq);
                let recent = last.timestamp_ms.as_millis().saturating_sub(HELD_WITHIN_MS);
                let settled = events
                    .iter()
                    .take_while(|e| e.timestamp_ms.as_millis() < recent)
                    .count();
                if cache.entries.is_empty() && settled > 0 {
                    events.truncate(settled);
                    cache.settled = events.last().map(|e| e.seq);
                    cache.forget = events
                        .into_iter()
                        .rfind(|e| e.kind == EventKind::HardForget);
                }
            }
        } else {
            let router = self.handle.router();
            for entry in &mut cache.entries {
                entry.soul_id.clone_from(&soul_id);
                entry.soul_name.clone_from(&soul_name);
                if let Some(place) = entry.places.first() {
                    entry.origin =
                        crate::governance::resolve_place_plugin(place, Some(router), &b2p, None);
                }
            }
        }
        Ok(cache.entries.clone())
    }

    /// Maps live supervised `body_id`s to their configured `plugin_id`.
    #[must_use]
    pub fn body_to_plugin_map(&self) -> BTreeMap<String, String> {
        let mut all = self.supervisor.list();
        for soul in self.soul_ids() {
            let own = self.handle.soul_supervisor(&soul);
            all.extend(own.map(|s| s.list()).unwrap_or_default());
        }
        all.into_iter()
            .filter_map(|info| info.body_id.map(|bid| (bid, info.id)))
            .collect()
    }

    /// Returns `true` when `plugin_id` declares messaging support via its manifest (`kind = adapter`
    /// or `[contributes.channel]`) or requires `pairing`. Never inspects plugin ids.
    #[must_use]
    pub fn is_messaging_plugin(&self, plugin_id: &str) -> bool {
        let by_config = self.effective_plugins().into_iter().any(|p| {
            p.id == plugin_id
                && (p.kind == crate::config::PluginKind::Adapter
                    || crate::supervisor::plugin_contributes_for_config(&p)
                        .ok()
                        .flatten()
                        .is_some_and(|c| c.channel.is_some()))
        });
        if by_config {
            return true;
        }
        let mut all = self.supervisor.list();
        for soul in self.soul_ids() {
            if let Some(own) = self.handle.soul_supervisor(&soul) {
                all.extend(own.list());
            }
        }
        all.into_iter()
            .any(|info| info.id == plugin_id && info.needs.iter().any(|n| n == "pairing"))
    }

    /// Number of full event-log replays done for `approvals.list` (test hook).
    #[must_use]
    pub fn approvals_full_replays(&self) -> usize {
        self.approvals_full_replays
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    fn with_config<T>(&self, read: impl FnOnce(&GatewayConfig) -> T) -> T {
        read(&self.config.lock_unpoisoned("owner config lock"))
    }

    /// Plugins and bodies as configured now, plus registered built-in extensions.
    #[must_use]
    pub fn effective_plugins(&self) -> Vec<crate::config::PluginConfig> {
        let configured = self.with_config(GatewayConfig::effective_plugins);
        let builtins = self.supervisor.builtins();
        if builtins.is_empty() {
            configured
        } else {
            crate::plugins::merge_builtin_plugins(&builtins, configured).0
        }
    }

    /// Resolves the `(plugin_id, [contributes.changes])` of the first enabled
    /// extension (built-in or external) that supports reversible task changes.
    #[must_use]
    pub fn changes_provider(&self) -> Option<(String, crate::plugins::PluginChangesContributes)> {
        let plugins = self.effective_plugins();
        let builtins = self.supervisor.builtins();
        crate::plugins::find_changes_provider(&plugins, &builtins)
    }

    /// Invokes a task-change operation (`list`, `restore`, `reapply`) against the active
    /// extension declaring `[contributes.changes]`.
    pub async fn task_changes_call(
        &self,
        op: &str,
        task_id: &str,
        force: &[String],
        soul_id: Option<&str>,
    ) -> Result<Value, (u16, Value)> {
        let Some((plugin_id, provider)) = self.changes_provider() else {
            return Err((404, json!({ "error": "changes_provider_unavailable" })));
        };
        let cap = match op {
            "list" => provider.list,
            "restore" => provider.restore,
            "reapply" => provider.reapply,
            _ => return Err((400, json!({ "error": "invalid_changes_op" }))),
        };
        let body_id = soul_id
            .filter(|s| *s != crate::souls::DEFAULT_SOUL_ID)
            .and_then(|sid| self.handle.soul_supervisor(sid))
            .and_then(|sup| sup.info(&plugin_id))
            .and_then(|i| i.body_id)
            .or_else(|| self.supervisor.info(&plugin_id).and_then(|i| i.body_id))
            .unwrap_or_else(|| plugin_id.clone());
        let audience = monoharness_protocol::Audience::new(vec![self.owner_actor.clone()]);
        let payload = if op == "list" {
            json!({ "task_id": task_id })
        } else {
            json!({ "task_id": task_id, "force": force })
        };
        let receipt = self
            .handle
            .router()
            .invoke_internal_on_body(&body_id, &cap, payload, audience, soul_id)
            .await
            .map_err(|e| {
                (
                    502,
                    json!({ "error": "body_error", "message": e.to_string() }),
                )
            })?
            .ok_or_else(|| (404, json!({ "error": "changes_provider_not_connected" })))?;
        let detail_raw = receipt.detail.unwrap_or_else(|| "{}".to_owned());
        let mut detail_val: Value =
            serde_json::from_str(&detail_raw).unwrap_or_else(|_| json!({ "message": detail_raw }));
        // A page opens the files at this plugin.
        detail_val["plugin_id"] = json!(plugin_id);
        if receipt.outcome == monoharness_protocol::ReceiptOutcome::Done {
            return Ok(detail_val);
        }
        match receipt.reason_code.as_deref() {
            Some("ERR_CONFLICT") | Some("ERR_STILL_RUNNING") | Some("ERR_FOLDER_BUSY") => {
                Err((409, detail_val))
            }
            Some("ERR_CHANGES_NOT_FOUND") => Err((404, detail_val)),
            Some("ERR_NOT_RESTORABLE") | Some("ERR_PATH_REJECTED") => Err((400, detail_val)),
            _ => Err((500, detail_val)),
        }
    }

    /// `[plugins.<id>]` entries only, without `[[bodies]]`.
    #[must_use]
    pub fn declared_plugins(&self) -> Vec<crate::config::PluginConfig> {
        self.with_config(|cfg| cfg.plugins.clone())
    }

    /// Read role definitions and assignments from the same config revision.
    pub(crate) fn rbac_and_persons(
        &self,
    ) -> (
        Option<monoharness_valve::RbacConfig>,
        Vec<crate::config::PersonMappingConfig>,
    ) {
        self.with_config(|cfg| (cfg.rbac.clone(), cfg.persons.clone()))
    }

    /// Role, place and permission rules, when the config defines any.
    #[must_use]
    pub fn rbac_config(&self) -> Option<monoharness_valve::RbacConfig> {
        self.with_config(|cfg| cfg.rbac.clone())
    }

    /// The `[[person]]` entries: each known person's actor id, accounts and roles.
    #[must_use]
    pub fn persons(&self) -> Vec<crate::config::PersonMappingConfig> {
        self.with_config(|cfg| cfg.persons.clone())
    }

    /// The name the owner gave the person whose private chat `place` is, like a contact in a phone.
    #[must_use]
    pub fn name_of_person_at(&self, place: &str) -> Option<String> {
        self.with_config(|cfg| person_name_at(&cfg.persons, place))
    }

    /// Runs `f` against the running gateway's live identity resolver when it is wired, and
    /// otherwise against a resolver opened from the config and the identity log on disk.
    pub(crate) fn with_identity_resolver<T>(
        &self,
        f: impl FnOnce(&crate::identity::IdentityResolver) -> Result<T, AdminError>,
    ) -> Result<T, AdminError> {
        if let Some(live) = self.handle().seams().identity.as_deref() {
            return f(live);
        }
        let (identity, persons) = self.with_config(|c| (c.identity.clone(), c.persons.clone()));
        let fallback =
            crate::governance::links::open_resolver(&identity, &persons, self.data_dir())
                .map_err(AdminError::server)?;
        f(&fallback)
    }

    /// `[soul]` settings of the default soul.
    #[must_use]
    pub fn soul_settings(&self) -> crate::config::SoulConfig {
        self.with_config(|cfg| cfg.soul.clone())
    }

    /// The time zone an assistant lives in: its own, else the one of all.
    pub(crate) fn time_zone_of(&self, soul_id: &str) -> String {
        let known = |tz: &str| jiff::tz::TimeZone::get(tz).is_ok();
        let own = (soul_id != crate::souls::DEFAULT_SOUL_ID)
            .then(|| self.config_get_soul(&json!({ "soul_id": soul_id })).ok())
            .flatten()
            .and_then(|v| {
                let tz = v.pointer("/soul_config/soul/timezone")?.as_str()?.trim();
                known(tz).then(|| tz.to_owned())
            });
        own.or_else(|| Some(self.soul_settings().timezone).filter(|tz| known(tz)))
            .unwrap_or_else(|| "UTC".to_owned())
    }

    /// A moment as this assistant and its people write it.
    pub(crate) fn when(&self, soul_id: &str, ms: u64) -> String {
        let zone = self.time_zone_of(soul_id);
        monoharness_reason::format_when(monoharness_protocol::Time::from_millis(ms), Some(&zone))
    }

    /// `[model]` settings: the active alias, budget, limits and prices.
    #[must_use]
    pub fn model_settings(&self) -> crate::config::ModelConfig {
        self.with_config(|cfg| cfg.model.clone())
    }

    /// `[valve]` settings: the policy switches the Valve reads.
    #[must_use]
    pub fn valve_settings(&self) -> crate::config::ValveSectionConfig {
        self.with_config(|cfg| cfg.valve.clone())
    }

    /// `[web]` settings of the browser UI.
    #[must_use]
    pub fn web_settings(&self) -> crate::config::WebConfig {
        self.with_config(|cfg| cfg.web.clone())
    }

    /// Copy of the current configuration (after the latest `config.apply`).
    #[must_use]
    pub fn config_snapshot(&self) -> GatewayConfig {
        self.config.lock_unpoisoned("owner config lock").clone()
    }

    #[must_use]
    pub fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }

    #[must_use]
    pub fn secrets_path(&self) -> &std::path::Path {
        &self.secrets_path
    }

    #[must_use]
    pub fn owner_actor(&self) -> &ActorId {
        &self.owner_actor
    }

    pub(crate) fn jobs(&self) -> &crate::governance::Jobs {
        &self.jobs
    }

    #[must_use]
    pub fn handle(&self) -> &GatewayHandle {
        &self.handle
    }

    #[must_use]
    pub fn supervisor(&self) -> &PluginSupervisor {
        &self.supervisor
    }

    #[must_use]
    pub fn runlog(&self) -> &RunLog {
        &self.runlog
    }

    /// Returns `true` if any currently connected Waist-2 body advertises `capability_id`
    /// (matching `soul_id` or gateway-level). Returns `false` when the plugin is off or
    /// disconnected — the capability does not exist.
    #[must_use]
    pub fn has_live_capability(&self, capability_id: &str, soul_id: Option<&str>) -> bool {
        self.handle
            .router()
            .has_live_capability(capability_id, soul_id)
    }

    /// Plugin ids subscribed to `event` via `[contributes.events].observe`.
    #[must_use]
    pub fn plugin_observers_for_event(&self, event: &str) -> Vec<crate::supervisor::PluginInfo> {
        let all = self.handle.all_supervisors();
        let observing = all.iter().flat_map(|supervisor| {
            let ids = supervisor.observers_for_event(event);
            ids.into_iter().filter_map(|id| supervisor.info(&id))
        });
        observing.collect()
    }

    /// Invokes a live Waist-2 body capability via `action/execute` with `owner_actor` in
    /// `audience`, awaiting the settled [`monoharness_protocol::Receipt`] under a bounded
    /// timeout. The plugin's context of `conversation` goes with the call. Fails closed with [`ERR_CAPABILITY_UNAVAILABLE`] (`-32004`) when no
    /// connected body advertises `capability_id`.
    pub async fn invoke_body_capability(
        &self,
        capability_id: &str,
        payload: Value,
        soul_id: Option<&str>,
        conversation: Option<&str>,
    ) -> Result<monoharness_protocol::Receipt, AdminError> {
        let audience = Audience::new([self.owner_actor.clone()]);
        match self
            .handle
            .router()
            .invoke_capability(capability_id, payload, audience, soul_id, conversation)
            .await
        {
            Ok(Some(receipt)) => Ok(receipt),
            Ok(None) => Err(AdminError::new(
                ERR_CAPABILITY_UNAVAILABLE,
                "capability_unavailable",
            )),
            Err(err) => Err(AdminError::server(format!(
                "capability '{capability_id}' invocation failed: {err}"
            ))),
        }
    }

    /// Reads the live owner-takeover status for `place` under `soul_id`.
    pub async fn takeover_status(
        &self,
        soul_id: Option<&str>,
        place: &str,
    ) -> Result<crate::runtime::TakeoverSnapshot, AdminError> {
        self.handle
            .takeover_status(soul_id, place)
            .await
            .map_err(|e| AdminError::server(e.to_string()))
    }

    /// Explicitly activates or extends owner takeover on `place` for `soul_id`.
    pub async fn takeover_start(
        &self,
        soul_id: &str,
        place: &str,
        duration_minutes: Option<u32>,
    ) -> Result<crate::runtime::TakeoverSnapshot, AdminError> {
        self.handle
            .takeover_start(
                soul_id,
                place,
                duration_minutes,
                monoharness_valve::TakeoverSource::Explicit,
            )
            .await
            .map_err(|e| AdminError::server(e.to_string()))
    }

    /// Clears owner takeover immediately on `place` for `soul_id`, triggering catch-up reading
    /// when unanswered messages arrived during takeover.
    pub async fn takeover_return(
        &self,
        soul_id: &str,
        place: &str,
    ) -> Result<(crate::runtime::TakeoverSnapshot, bool), AdminError> {
        self.handle
            .takeover_return(soul_id, place)
            .await
            .map_err(|e| AdminError::server(e.to_string()))
    }

    /// Sends an owner reply directly to a connected-app chat over Waist-2 `chat.speak`, records
    /// the message (`from_me: true`, `source: "webui_takeover"`), stops any active assistant turn,
    /// and starts/resets the takeover timer.
    ///
    /// Returns `Ok((message_event_id, timestamp_ms, takeover_snapshot))`.
    pub async fn owner_reply_to_place(
        &self,
        soul_id: &str,
        place: &str,
        text: &str,
    ) -> Result<(u64, u64, crate::runtime::TakeoverSnapshot), AdminError> {
        let place_id = PlaceId::new(place);
        let audience = self
            .handle
            .place_tail_for_soul(
                Some(soul_id),
                place_id.clone(),
                &[monoharness_core::EventKind::Percept],
                None,
                5,
            )
            .await
            .ok()
            .and_then(|tail| {
                tail.into_iter()
                    .rev()
                    .find(|e| !e.audience.is_empty())
                    .map(|e| e.audience)
            })
            .unwrap_or_else(|| Audience::new([self.owner_actor.clone()]));
        match self
            .handle
            .router()
            .send_chat_speak_to_place(&place_id, text, audience, Some(soul_id))
            .await
        {
            Ok(Some(receipt)) if receipt.outcome == monoharness_protocol::ReceiptOutcome::Done => {}
            Ok(Some(receipt)) => {
                let detail = receipt
                    .detail
                    .unwrap_or_else(|| format!("{:?}", receipt.outcome));
                return Err(AdminError::new(-32005, format!("send_failed: {detail}")));
            }
            Ok(None) => {
                return Err(AdminError::new(
                    ERR_CAPABILITY_UNAVAILABLE,
                    "app_not_connected",
                ));
            }
            Err(err) => {
                return Err(AdminError::new(-32005, format!("send_failed: {err}")));
            }
        }
        let now_ms = self.handle.clock().now().as_millis();
        let (event_id, takeover) = self
            .handle
            .record_owner_reply(soul_id, place, self.owner_actor.clone(), text, now_ms)
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        Ok((event_id, now_ms, takeover))
    }

    /// Synchronously registers an in-process NDJSON Waist-2 body whose
    /// `BodyDiscoverResult` is already known (the gateway-end loops and the
    /// `Input::BodyState(Ready)` enqueue happen before this returns, so
    /// capability disclosure is race-free for embedding crates such as the
    /// web server, whose process owns no other body).
    pub fn register_inprocess_ndjson_body<R, W>(
        &self,
        reader: R,
        writer: W,
        discover: monoharness_protocol::BodyDiscoverResult,
        declared_display_name: Option<String>,
    ) -> BodyId
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        self.handle.router().register_inprocess_ndjson_body(
            reader,
            writer,
            discover,
            declared_display_name,
        )
    }

    /// `status`: `{owner:{pid,mode}, data_dir, provider, model, embedder, plugins, queue_depth}`.
    #[must_use]
    pub fn status(&self) -> Value {
        let cfg = self.config.lock_unpoisoned("owner config lock").clone();
        json!({
            "owner": { "pid": std::process::id(), "mode": self.mode },
            "data_dir": self.data_dir.display().to_string(),
            "socket": crate::admin::admin_socket_path(&self.data_dir).display().to_string(),
            "lock_path": self.data_dir.join(crate::lock::GATEWAY_LOCK_FILENAME).display().to_string(),
            "registry": cfg.registry.path.as_ref().map(|p| p.display().to_string()),
            "model": cfg.model.model,
            "embedder": cfg.embed.backend.as_str(),
            "plugins": self.supervisor.list().into_iter().map(|p| json!({
                "id": p.id,
                "state": p.state,
                "reason": p.reason,
            })).collect::<Vec<_>>(),
            "bodies": self.handle.router().connected_bodies().iter().map(|b| b.as_str().to_owned()).collect::<Vec<_>>(),
            "queue_depth": self.handle.ingress().len(),
            "model_calls_in_flight": self.handle.in_flight_model_calls(),
            "per_soul_turn_routing": true,
            "souls": self.souls.lock_unpoisoned("souls registry lock").list_value_unchecked(),
            "budget": self.budget_json(),
        })
    }

    fn budget_json(&self) -> Value {
        let (used, limit) = self.handle.budget().snapshot(self.handle.clock().now());
        json!({ "used": used, "limit": limit, "cost_usd": self.cost_today().0 })
    }

    /// Dollars of one model call, or `None` when its price is not known: never estimated.
    #[must_use]
    pub fn call_cost_usd(&self, model: &str, input: u64, cached: u64, output: u64) -> Option<f64> {
        let live = self.handle.live_model();
        Some(live.price_of(model)?.cost(input, cached, output))
    }

    fn row_cost(&self, row: &crate::provider::UsageRow) -> Option<f64> {
        let c = &row.counts;
        self.call_cost_usd(&row.model, c.input_tokens, c.cached_tokens, c.output_tokens)
    }

    /// Today's cost in dollars and that of every row; `None` while a price is not known,
    /// including that of the active model.
    fn cost_today(&self) -> (Option<f64>, Vec<Option<f64>>) {
        let live = self.handle.live_model();
        let rows = self
            .handle
            .budget()
            .usage_snapshot(self.handle.clock().now());
        let per_row: Vec<_> = rows.iter().map(|r| self.row_cost(r)).collect();
        let active = live.price_of(&live.route_for(ModelPurpose::Reason).1);
        let total = active.and_then(|_| per_row.iter().copied().sum::<Option<f64>>());
        (total, per_row)
    }

    /// `usage.get`: `{day_utc, budget:{used,limit,left}, cost_usd, purposes:[{purpose,
    /// provider, model, calls, input_tokens, output_tokens, cost_usd}]}` for today (UTC).
    /// Without `soul_id`, reports the whole-app tracker (`model.daily_token_budget`).
    /// With `soul_id` (including the default assistant), reports that assistant's own calls and
    /// own limit (`limits.daily_token_budget`), plus `app_budget` for the whole-app cap.
    pub fn usage_get_soul(&self, soul_id: Option<&str>) -> Result<Value, AdminError> {
        let Some(sid) = soul_id.filter(|s| !s.is_empty()) else {
            return Ok(self.usage_get());
        };
        self.require_soul_known(Some(sid))?;
        let now = self.handle.clock().now();
        let (app_used, app_limit) = self.handle.budget().snapshot(now);
        let tracker = self.handle.budget_for_soul(Some(sid));
        let (used, limit) = tracker.snapshot(now);
        let rows = tracker.usage_snapshot(now);
        let mut total = Some(0.0_f64);
        let purposes: Vec<Value> = rows
            .iter()
            .map(|r| {
                let cost = self.row_cost(r);
                total = match (total, cost) {
                    (Some(t), Some(c)) => Some(t + c),
                    _ => None,
                };
                json!({
                    "purpose": r.purpose,
                    "provider": r.provider,
                    "model": r.model,
                    "upstream_model": r.upstream_model,
                    "calls": r.counts.calls,
                    "input_tokens": r.counts.input_tokens,
                    "output_tokens": r.counts.output_tokens,
                    "cost_usd": cost,
                })
            })
            .collect();
        Ok(json!({
            "day_utc": now.as_millis() / 86_400_000,
            "budget": { "used": used, "limit": limit, "left": limit.map(|l| l.saturating_sub(used)) },
            "app_budget": { "used": app_used, "limit": app_limit, "left": app_limit.map(|l| l.saturating_sub(app_used)) },
            "cost_usd": total,
            "purposes": purposes,
            "soul_id": sid,
        }))
    }

    #[must_use]
    pub fn usage_get(&self) -> Value {
        let now = self.handle.clock().now();
        let (used, limit) = self.handle.budget().snapshot(now);
        let rows = self.handle.budget().usage_snapshot(now);
        let (total, per_row) = self.cost_today();
        let purposes: Vec<Value> = rows
            .iter()
            .zip(per_row)
            .map(|(r, cost)| {
                json!({
                    "purpose": r.purpose,
                    "provider": r.provider,
                    "model": r.model,
                    "upstream_model": r.upstream_model,
                    "calls": r.counts.calls,
                    "input_tokens": r.counts.input_tokens,
                    "output_tokens": r.counts.output_tokens,
                    "cost_usd": cost,
                })
            })
            .collect();
        json!({
            "day_utc": now.as_millis() / 86_400_000,
            "budget": { "used": used, "limit": limit, "left": limit.map(|l| l.saturating_sub(used)) },
            "cost_usd": total,
            "purposes": purposes,
        })
    }

    fn load_secrets(&self) -> Result<ProviderSecrets, AdminError> {
        crate::secrets::load_provider_secrets(Some(&self.secrets_path), |n| std::env::var(n).ok())
            .map_err(|e| AdminError::server(format!("failed to load secrets: {e}")))
    }

    pub fn registry_view(&self) -> Option<Registry> {
        crate::model_registry::read_registry(
            &self.config.lock_unpoisoned("owner config lock").registry,
        )
    }

    /// `providers.list`: `{current:{provider,model,ready}, providers:[{id,label,dialect,keyless,
    /// key_set,key_source,logged_in,current}]}` from the registry and key state (secrets.toml
    /// or the provider's `api_key_env`). Never returns key material.
    pub fn providers_list(&self) -> Result<Value, AdminError> {
        let secrets = self.load_secrets()?;
        let model = self.model_settings().model;
        let registry_cfg = self
            .config
            .lock_unpoisoned("owner config lock")
            .registry
            .clone();
        let (registry, registry_error) = crate::model_registry::inspect_registry(&registry_cfg);
        let current = registry
            .as_ref()
            .and_then(|r| r.model(&model))
            .and_then(|m| m.routes.first())
            .map(|r| r.provider.clone());
        let key_state = |p: &monoharness_reason::model::registry::ProviderDef| {
            let from_secrets = secrets
                .provider_keys
                .get(&p.id)
                .is_some_and(|k| !k.is_empty());
            let from_env = p
                .api_key_env
                .as_deref()
                .is_some_and(|n| std::env::var(n).is_ok_and(|v| !v.trim().is_empty()));
            (from_secrets, from_env)
        };
        // A model can answer when it is selected, not retired, and one of its routes leads to
        // an enabled provider that needs no key or has one.
        let ready = registry.as_ref().is_some_and(|r| {
            r.model(&model).is_some_and(|m| {
                !m.retired()
                    && m.routes.iter().any(|route| {
                        r.provider(&route.provider).is_some_and(|p| {
                            let (from_secrets, from_env) = key_state(p);
                            p.enabled && (p.api_key_env.is_none() || from_secrets || from_env)
                        })
                    })
            })
        });
        let circuits = self.handle.live_model().circuits();
        let providers: Vec<Value> = registry.iter().flat_map(Registry::providers).map(|p| {
            let (from_secrets, from_env) = key_state(p);
            let key_set = from_secrets || from_env;
            let keyless = p.api_key_env.is_none();
            json!({
                "id": p.id,
                "label": provider_label(p),
                "address": p.base_url,
                "last_call": circuits.last_call(&p.id).map(|problem| json!({ "ok": problem.is_none(), "reason": problem })),
                "dialect": p.dialect,
                "keyless": keyless,
                "key_set": key_set,
                "key_source": if from_secrets { Some("secrets") } else if from_env { Some("env") } else { None },
                "logged_in": key_set || keyless,
                "current": current.as_deref() == Some(p.id.as_str()),
                "enabled": p.enabled,
            })
        }).collect();
        let mut out = json!({
            "current": { "provider": current, "model": model, "ready": ready },
            "providers": providers,
        });
        if let Some(err) = registry_error
            && let Some(obj) = out.as_object_mut()
        {
            obj.insert("registry_error".to_owned(), Value::String(err));
        }
        Ok(out)
    }

    /// `models.list`: the registry's aliases for pickers, retired ones included and flagged
    /// (aliases whose every provider is disabled are hidden):
    /// `{models:[{alias, display_name, efforts, supports_reasoning, floating, retired,
    /// retired_message, current}]}`. Upstream model ids and routes are never exposed.
    pub async fn models_list(&self) -> Value {
        let current = self.model_settings().model;
        let Some(registry) = self.registry_view() else {
            return json!({ "models": [] });
        };
        let secrets = self.load_secrets().ok();
        // Providers are queried concurrently so one unreachable `/models` endpoint costs at
        // most one discovery timeout, not one per provider.
        let mut lookups = tokio::task::JoinSet::new();
        for p in registry.providers() {
            if !p.enabled {
                continue;
            }
            let api_key = secrets
                .as_ref()
                .and_then(|s| s.provider_keys.get(&p.id))
                .map(|k| k.expose().to_owned())
                .filter(|k| !k.trim().is_empty())
                .or_else(|| {
                    p.api_key_env
                        .as_deref()
                        .and_then(|n| std::env::var(n).ok())
                        .filter(|k| !k.trim().is_empty())
                });
            let cache = Arc::clone(&self.discovery_cache);
            let provider = p.clone();
            lookups.spawn(async move {
                let discovered = cache.get_or_fetch(&provider, api_key.as_deref()).await;
                (provider.id, discovered)
            });
        }
        let mut discovered_by_provider = std::collections::BTreeMap::new();
        while let Some(joined) = lookups.join_next().await {
            if let Ok((id, discovered)) = joined {
                discovered_by_provider.insert(id, discovered);
            }
        }

        let models: Vec<Value> = registry
            .aliases()
            .filter(|m| {
                m.routes
                    .iter()
                    .any(|r| registry.provider(&r.provider).is_some_and(|p| p.enabled))
            })
            .map(|m| {
                let first_idx = m
                    .routes
                    .iter()
                    .position(|r| registry.provider(&r.provider).is_some_and(|p| p.enabled))
                    .unwrap_or(0);
                let first = registry.resolve_route(&m.alias, first_idx).ok();
                let discovered = first.as_ref().and_then(|r| {
                    discovered_by_provider
                        .get(&r.provider)
                        .and_then(|by_id| by_id.get(&r.upstream_model))
                });
                let supports_reasoning = first
                    .as_ref()
                    .and_then(|r| r.capabilities.reasoning)
                    .or_else(|| discovered.and_then(|d| d.supports_reasoning));
                let efforts = if supports_reasoning == Some(false) {
                    None
                } else {
                    first.as_ref().and_then(|r| {
                        let raw = discovered
                            .and_then(|d| d.efforts.as_deref())
                            .or(r.efforts.as_deref());
                        monoharness_reason::normalize_efforts(&r.upstream_model, raw)
                    })
                };
                json!({
                    "alias": m.alias,
                    "display_name": m.display_name,
                    "provider": first.as_ref().map(|r| r.provider.clone()),
                    "efforts": efforts,
                    "supports_reasoning": supports_reasoning,
                    "floating": m.floating,
                    "retired": m.retired(),
                    "retired_message": m.retired_message,
                    "current": m.alias == current,
                })
            })
            .collect();
        json!({ "models": models })
    }

    /// `secrets.set` `{provider, api_key}`: writes `[providers.<id>] api_key` into
    /// `secrets.toml` (mode `0600`, other content kept) for a provider of the registry and
    /// rebuilds the live routes so the key applies to the next request. The key is never
    /// echoed back or logged.
    pub async fn secrets_set(&self, provider: &str, api_key: &str) -> Result<Value, AdminError> {
        let known = self
            .registry_view()
            .is_some_and(|r| r.provider(provider).is_some());
        if !known {
            return Err(AdminError::invalid_params(format!(
                "unknown provider '{provider}' (not in the registry)"
            )));
        }
        let key = api_key.trim();
        if key.is_empty() || key.chars().any(char::is_control) {
            return Err(AdminError::invalid_params(
                "api_key must be a non-empty single line",
            ));
        }
        write_provider_key(&self.secrets_path, provider, key)
            .map_err(|e| AdminError::server(format!("failed to write secrets: {e}")))?;
        *self.secrets_digest.lock_unpoisoned("secrets digest lock") =
            secrets_toml_digest(&self.secrets_path);
        self.handle
            .diagnostics()
            .register_secret(&SecretString::new(key));
        self.runlog.info(
            "settings",
            &format!("API key saved for provider '{provider}'"),
        );
        let cfg = self.config.lock_unpoisoned("owner config lock").clone();
        let fresh = self.load_secrets()?;
        self.handle.set_provider_secrets(&fresh);
        self.handle.rebuild_model(&cfg, &fresh).await.map_err(|e| {
            AdminError::server(format!("key saved but provider rebuild failed: {e}"))
        })?;
        self.discovery_cache.clear().await;
        self.handle.live_model().circuits().forget_call(provider);
        Ok(json!({ "ok": true, "provider_rebuilt": true }))
    }

    /// `providers.presets`: the embedded provider presets with whether each id is
    /// already in the registry: `{presets:[{id,display_name,dialect,added}]}`.
    #[must_use]
    pub fn providers_presets(&self) -> Value {
        let added: std::collections::BTreeSet<String> = self
            .registry_view()
            .iter()
            .flat_map(Registry::providers)
            .map(|p| p.id.clone())
            .collect();
        json!({
            "presets": crate::provider_presets::provider_presets()
                .iter()
                .map(|p| json!({
                    "id": p.id,
                    "display_name": p.display_name,
                    "dialect": p.dialect,
                    "keyless": p.keyless(),
                    "key_url": p.key_url,
                    "added": added.contains(&p.id),
                }))
                .collect::<Vec<_>>()
        })
    }

    fn registry_path(&self) -> Result<PathBuf, AdminError> {
        self.config
            .lock_unpoisoned("owner config lock")
            .registry
            .path
            .clone()
            .ok_or_else(|| {
                AdminError::server(
                    "no model registry configured: set [registry] path to a models.toml \
                     (see docs/model-registry.md)",
                )
            })
    }

    async fn rebuild_routes(&self) -> Result<(), AdminError> {
        let cfg = self.config.lock_unpoisoned("owner config lock").clone();
        let fresh = self.load_secrets()?;
        self.handle.set_provider_secrets(&fresh);
        self.handle.rebuild_model(&cfg, &fresh).await.map_err(|e| {
            AdminError::server(format!("registry saved but provider rebuild failed: {e}"))
        })?;
        self.discovery_cache.clear().await;
        Ok(())
    }

    /// `providers.add` `{preset_id, api_key?}`: writes `[providers.<id>]` from the
    /// preset into the live `models.toml` with `toml_edit` (existing content and
    /// comments kept), optionally stores the key through `secrets.set`, and
    /// rebuilds the live routes. Nothing is written when the provider already
    /// exists, the key is invalid (checked before any write, with the same
    /// rule as `secrets.set`), or the resulting registry does not validate;
    /// when storing the key fails, the previous registry content is restored.
    /// The key is never echoed back or logged.
    pub async fn provider_add_from_preset(
        &self,
        preset_id: &str,
        api_key: Option<&str>,
    ) -> Result<Value, AdminError> {
        let preset = crate::provider_presets::find_provider_preset(preset_id).ok_or_else(|| {
            AdminError::invalid_params(format!("unknown provider preset '{preset_id}'"))
        })?;
        self.add_provider_table(&preset, api_key).await
    }

    /// `providers.add` `{custom}`: validates the custom provider (slug id,
    /// dialect, `https://` or loopback `http://` base_url, key rule) and then
    /// follows the same atomic write path as a preset. Nothing is written on
    /// error. The key is never echoed back or logged.
    pub async fn provider_add_custom(
        &self,
        spec: &crate::provider_presets::CustomProvider,
    ) -> Result<Value, AdminError> {
        let preset = crate::provider_presets::validate_custom_provider(spec)
            .map_err(AdminError::invalid_params)?;
        self.add_provider_table(&preset, spec.api_key.as_deref())
            .await
    }

    async fn add_provider_table(
        &self,
        preset: &crate::provider_presets::ProviderPreset,
        api_key: Option<&str>,
    ) -> Result<Value, AdminError> {
        if let Some(key) = api_key {
            let key = key.trim();
            if key.is_empty() || key.chars().any(char::is_control) {
                return Err(AdminError::invalid_params(
                    "api_key must be a non-empty single line",
                ));
            }
        }
        let path = self.registry_path()?;
        let previous = match tokio::fs::read_to_string(&path).await {
            Ok(raw) => Some(raw),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(AdminError::server(format!(
                    "failed to read registry {}: {e}",
                    path.display()
                )));
            }
        };
        let raw = previous
            .clone()
            .unwrap_or_else(|| "schema = 1\n".to_owned());
        let mut doc: toml_edit::DocumentMut = raw.parse().map_err(|e| {
            AdminError::server(format!(
                "registry {} is not valid TOML: {e}",
                path.display()
            ))
        })?;
        crate::provider_presets::add_preset_to_document(&mut doc, preset)
            .map_err(AdminError::invalid_params)?;
        let candidate = doc.to_string();
        Registry::parse(&candidate).map_err(|e| {
            AdminError::invalid_params(format!("preset '{}' is invalid: {e}", preset.id))
        })?;
        crate::provider_presets::write_file_atomic(&path, &candidate).map_err(|e| {
            AdminError::server(format!("failed to write registry {}: {e}", path.display()))
        })?;
        match api_key {
            Some(key) => {
                if let Err(e) = self.secrets_set(&preset.id, key).await {
                    // The key could not be stored: put the registry back so a
                    // failed add leaves nothing behind.
                    match &previous {
                        Some(content) => {
                            let _ = crate::provider_presets::write_file_atomic(&path, content);
                        }
                        None => {
                            let _ = tokio::fs::remove_file(&path).await;
                        }
                    }
                    return Err(e);
                }
            }
            None => self.rebuild_routes().await?,
        }
        Ok(json!({ "ok": true, "provider": preset.id }))
    }

    /// `providers.set_enabled` `{id, enabled}`: writes `enabled` on
    /// `[providers.<id>]` in the live `models.toml` with `toml_edit`, validates
    /// the result, and rebuilds the live routes so a disabled provider is no
    /// longer routed. Disabling the provider of the current `[model] alias`
    /// still succeeds; the result then carries `current_model_unroutable` and
    /// the route rebuild is skipped (the previous routes stay in place).
    pub async fn provider_set_enabled(
        &self,
        provider_id: &str,
        enabled: bool,
    ) -> Result<Value, AdminError> {
        let known = self
            .registry_view()
            .is_some_and(|r| r.provider(provider_id).is_some());
        if !known {
            return Err(AdminError::invalid_params(format!(
                "unknown provider '{provider_id}' (not in the registry)"
            )));
        }
        let path = self.registry_path()?;
        let raw = tokio::fs::read_to_string(&path).await.map_err(|e| {
            AdminError::server(format!("failed to read registry {}: {e}", path.display()))
        })?;
        let mut doc: toml_edit::DocumentMut = raw.parse().map_err(|e| {
            AdminError::server(format!(
                "registry {} is not valid TOML: {e}",
                path.display()
            ))
        })?;
        crate::provider_presets::set_provider_enabled_in_document(&mut doc, provider_id, enabled)
            .map_err(AdminError::invalid_params)?;
        let candidate = doc.to_string();
        let registry = Registry::parse(&candidate).map_err(|e| {
            AdminError::invalid_params(format!("resulting registry is invalid: {e}"))
        })?;
        let current_alias = self.model_settings().model;
        let current_model_unroutable = registry.model(&current_alias).is_some_and(|m| {
            m.routes
                .iter()
                .all(|r| registry.provider(&r.provider).is_some_and(|p| !p.enabled))
        });
        crate::provider_presets::write_file_atomic(&path, &candidate).map_err(|e| {
            AdminError::server(format!("failed to write registry {}: {e}", path.display()))
        })?;
        if !current_model_unroutable {
            self.rebuild_routes().await?;
        }
        Ok(json!({
            "ok": true,
            "provider": provider_id,
            "enabled": enabled,
            "current_model_unroutable": current_model_unroutable,
        }))
    }

    async fn discovered_for_provider(
        &self,
        provider: &monoharness_reason::model::registry::ProviderDef,
    ) -> std::collections::BTreeMap<String, monoharness_reason::DiscoveredModel> {
        let secrets = self.load_secrets().ok();
        let api_key = secrets
            .as_ref()
            .and_then(|s| s.provider_keys.get(&provider.id))
            .map(|k| k.expose().to_owned())
            .filter(|k| !k.trim().is_empty())
            .or_else(|| {
                provider
                    .api_key_env
                    .as_deref()
                    .and_then(|n| std::env::var(n).ok())
                    .filter(|k| !k.trim().is_empty())
            });
        self.discovery_cache
            .get_or_fetch(provider, api_key.as_deref())
            .await
    }

    /// `providers.models` `{id}`: discovered models plus existing registry aliases
    /// routed through `provider_id`, for the owner's provider-folder settings UI.
    pub async fn provider_models_list(&self, provider_id: &str) -> Result<Value, AdminError> {
        let Some(registry) = self.registry_view() else {
            return Err(AdminError::invalid_params("no model registry configured"));
        };
        let Some(provider) = registry.provider(provider_id) else {
            return Err(AdminError::invalid_params(format!(
                "unknown provider '{provider_id}' (not in the registry)"
            )));
        };
        let discovered = self.discovered_for_provider(provider).await;
        let mut by_id: std::collections::BTreeMap<String, Value> =
            std::collections::BTreeMap::new();
        for (model_id, meta) in &discovered {
            let efforts = if meta.supports_reasoning == Some(false) {
                None
            } else {
                monoharness_reason::normalize_efforts(model_id, meta.efforts.as_deref())
            };
            by_id.insert(
                model_id.clone(),
                json!({
                    "id": model_id,
                    "display_name": model_id,
                    "alias": Value::Null,
                    "enabled": false,
                    "efforts": efforts,
                    "supports_reasoning": meta.supports_reasoning,
                    "default_max_output_tokens": meta.default_max_output_tokens,
                    "max_output_tokens": meta.max_output_tokens,
                }),
            );
        }
        for model in registry.aliases() {
            let Some(route) = model.routes.iter().find(|r| r.provider == provider_id) else {
                continue;
            };
            let resolved = registry
                .resolve_route(
                    &model.alias,
                    model
                        .routes
                        .iter()
                        .position(|r| r.provider == provider_id)
                        .unwrap_or(0),
                )
                .ok();
            let disc = discovered.get(&route.model);
            let supports_reasoning = resolved
                .as_ref()
                .and_then(|r| r.capabilities.reasoning)
                .or_else(|| disc.and_then(|d| d.supports_reasoning));
            let efforts = if supports_reasoning == Some(false) {
                None
            } else {
                let raw = disc
                    .and_then(|d| d.efforts.as_deref())
                    .or_else(|| resolved.as_ref().and_then(|r| r.efforts.as_deref()));
                monoharness_reason::normalize_efforts(&route.model, raw)
            };
            by_id.insert(
                route.model.clone(),
                json!({
                    "id": route.model,
                    "display_name": model.display_name,
                    "alias": model.alias,
                    "enabled": !model.retired(),
                    "efforts": efforts,
                    "supports_reasoning": supports_reasoning,
                    "default_max_output_tokens": disc.and_then(|d| d.default_max_output_tokens),
                    "max_output_tokens": disc
                        .and_then(|d| d.max_output_tokens)
                        .or_else(|| resolved.as_ref().and_then(|r| r.max_output)),
                }),
            );
        }
        let mut models: Vec<Value> = by_id.into_values().collect();
        models.sort_by(|a, b| {
            let ae = a.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            let be = b.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            let ai = a.get("id").and_then(Value::as_str).unwrap_or("");
            let bi = b.get("id").and_then(Value::as_str).unwrap_or("");
            be.cmp(&ae).then_with(|| ai.cmp(bi))
        });
        Ok(json!({
            "provider": provider_id,
            "enabled": provider.enabled,
            "models": models,
        }))
    }

    /// `providers.set_model_enabled` `{provider_id, model_id, enabled}`:
    /// enabling a model writes a new immutable alias to `models.toml` and updates
    /// sibling `models.lock` (never mutating existing locked fingerprints), or
    /// un-retires an existing alias. Disabling retires the alias so `models.lock`
    /// remains valid.
    pub async fn provider_set_model_enabled(
        &self,
        provider_id: &str,
        model_id: &str,
        enabled: bool,
    ) -> Result<Value, AdminError> {
        let model_id = model_id.trim();
        if model_id.is_empty() || model_id.chars().any(char::is_control) {
            return Err(AdminError::invalid_params(
                "model_id must be a non-empty single line",
            ));
        }
        let Some(current_reg) = self.registry_view() else {
            return Err(AdminError::invalid_params("no model registry configured"));
        };
        let Some(provider) = current_reg.provider(provider_id) else {
            return Err(AdminError::invalid_params(format!(
                "unknown provider '{provider_id}' (not in the registry)"
            )));
        };
        let existing_alias = current_reg
            .aliases()
            .find(|m| {
                m.routes
                    .iter()
                    .any(|r| r.provider == provider_id && r.model == model_id)
            })
            .map(|m| (m.alias.clone(), m.retired()));

        let path = self.registry_path()?;
        let raw = tokio::fs::read_to_string(&path).await.map_err(|e| {
            AdminError::server(format!("failed to read registry {}: {e}", path.display()))
        })?;
        let mut doc: toml_edit::DocumentMut = raw.parse().map_err(|e| {
            AdminError::server(format!(
                "registry {} is not valid TOML: {e}",
                path.display()
            ))
        })?;
        let lock_path = path.with_file_name("models.lock");
        let existing_lock = match tokio::fs::read_to_string(&lock_path).await {
            Ok(content) => Some(
                monoharness_reason::model::registry::RegistryLock::parse(&content)
                    .map_err(|e| AdminError::server(format!("invalid models.lock: {e}")))?,
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(AdminError::server(format!(
                    "failed to read {}: {e}",
                    lock_path.display()
                )));
            }
        };

        let (alias, created) = match (existing_alias, enabled) {
            (Some((alias, false)), true) => {
                return Ok(json!({
                    "ok": true,
                    "provider": provider_id,
                    "model_id": model_id,
                    "alias": alias,
                    "enabled": true,
                    "created": false,
                }));
            }
            (Some((alias, true)), true) => {
                crate::provider_presets::set_model_retired_in_document(
                    &mut doc, &alias, false, None,
                )
                .map_err(AdminError::invalid_params)?;
                (alias, false)
            }
            (Some((alias, _)), false) => {
                crate::provider_presets::set_model_retired_in_document(
                    &mut doc,
                    &alias,
                    true,
                    Some("Disabled in settings"),
                )
                .map_err(AdminError::invalid_params)?;
                (alias, false)
            }
            (None, false) => {
                return Ok(json!({
                    "ok": true,
                    "provider": provider_id,
                    "model_id": model_id,
                    "alias": Value::Null,
                    "enabled": false,
                    "created": false,
                }));
            }
            (None, true) => {
                let meta = match self.discovery_cache.get_cached(provider_id, model_id) {
                    Some(m) => Some(m),
                    None => self
                        .discovered_for_provider(provider)
                        .await
                        .remove(model_id),
                };
                let alias = add_discovered_alias(&mut doc, provider_id, model_id, meta.as_ref())?;
                (alias, true)
            }
        };

        let candidate = doc.to_string();
        let new_registry = Registry::parse(&candidate).map_err(|e| {
            AdminError::invalid_params(format!("resulting registry is invalid: {e}"))
        })?;
        if let Some(lock) = &existing_lock {
            new_registry
                .check_lock(lock)
                .map_err(|e| AdminError::invalid_params(format!("lock check failed: {e}")))?;
        }
        crate::provider_presets::write_file_atomic(&path, &candidate).map_err(|e| {
            AdminError::server(format!("failed to write registry {}: {e}", path.display()))
        })?;
        if created || existing_lock.is_some() {
            let mut next_lock = existing_lock.unwrap_or_default();
            for (k, v) in
                monoharness_reason::model::registry::RegistryLock::from_registry(&new_registry)
                    .aliases
            {
                next_lock.aliases.entry(k).or_insert(v);
            }
            crate::provider_presets::write_file_atomic(&lock_path, &next_lock.to_toml()).map_err(
                |e| AdminError::server(format!("failed to write {}: {e}", lock_path.display())),
            )?;
        }
        self.rebuild_routes().await?;
        if enabled && self.model_settings().model.is_empty() {
            self.config_apply(&json!({ "model": { "alias": alias } }))
                .await?;
        }
        Ok(json!({
            "ok": true,
            "provider": provider_id,
            "model_id": model_id,
            "alias": alias,
            "enabled": enabled,
            "created": created,
        }))
    }

    /// `secrets.set` `{env, value}` or `{key, value}`: writes `[env] <NAME>` (plugin environment)
    /// or one of the top-level keys `model_api_key`, `model_endpoint`, `embed_api_key` into
    /// `secrets.toml` (mode `0600`, other content kept). A missing `value` removes the entry.
    /// The value is never echoed or logged.
    pub fn secrets_set_named(
        &self,
        section: &str,
        name: &str,
        val: Option<&str>,
    ) -> Result<Value, AdminError> {
        self.write_secret(&self.secrets_path, section, name, val)
    }

    /// Saves a key that only the plugins of the assistant `soul_id` get; without one, a key of all.
    fn secrets_set_for(
        &self,
        soul_id: Option<&str>,
        section: &str,
        name: &str,
        val: &str,
    ) -> Result<Value, AdminError> {
        let own = soul_id.filter(|soul| *soul != crate::souls::DEFAULT_SOUL_ID);
        let Some(soul) = own.filter(|_| section == "env") else {
            return self.secrets_set_named(section, name, Some(val));
        };
        let path = crate::runtime::soul_secrets_path(&self.data_dir, soul);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| AdminError::server(format!("secrets directory: {e}")))?;
        }
        self.write_secret(&path, section, name, Some(val))
    }

    fn write_secret(
        &self,
        path: &std::path::Path,
        section: &str,
        name: &str,
        val: Option<&str>,
    ) -> Result<Value, AdminError> {
        let name = name.trim();
        check_secret_target(section, name)?;
        let val = val.map(str::trim);
        if let Some(v) = val
            && (v.is_empty() || v.chars().any(char::is_control))
        {
            return Err(AdminError::invalid_params(
                "value must be a non-empty single line",
            ));
        }
        write_named_secret(path, section, name, val)
            .map_err(|e| AdminError::server(format!("failed to write secrets: {e}")))?;
        *self.secrets_digest.lock_unpoisoned("secrets digest lock") =
            secrets_toml_digest(&self.secrets_path);
        if let Some(v) = val
            && name != "model_endpoint"
        {
            self.handle
                .diagnostics()
                .register_secret(&SecretString::new(v));
        }
        self.runlog.info(
            "settings",
            &format!(
                "secret {section}.{name} {}",
                if val.is_some() { "saved" } else { "removed" }
            ),
        );
        if section == "env" {
            self.refresh_plugin_env();
        }
        Ok(json!({ "ok": true }))
    }

    /// `capabilities.list`: `{groups, capabilities}` combining `core` (`agent.converse`),
    /// configured plugins (live or cached in `<data_dir>/capability_cache.json`), and any extra
    /// connected non-`body-tui` bodies, with friendly labels, risk tiers, and `owner_only` flags.
    #[must_use]
    pub fn capabilities_list(&self) -> Value {
        let by_body = self.handle.router().capabilities_by_body();
        let sup_list = self.supervisor.list();
        let cfg_plugins = self.effective_plugins();
        self.capabilities_list_with(by_body, sup_list, cfg_plugins, true)
    }

    /// `capabilities.list` with additive `soul_id`: without one the gateway-wide view; with one,
    /// only bodies that are unbound or bound to that assistant, of plugins that are on for it.
    pub fn capabilities_list_soul(&self, soul_id: Option<&str>) -> Result<Value, AdminError> {
        self.require_soul_known(soul_id)?;
        let Some(sid) = soul_id else {
            return Ok(self.capabilities_list());
        };
        let router = self.handle.router();
        let mut sup_list = self
            .handle
            .soul_supervisor(sid)
            .map(|s| s.list())
            .unwrap_or_default();
        sup_list.extend(self.supervisor.list());
        let body_to_plugin: BTreeMap<String, String> = sup_list
            .iter()
            .filter_map(|p| p.body_id.clone().map(|b| (b, p.id.clone())))
            .collect();
        let is_enabled = |pid: &str| self.plugin_on(sid, pid);
        let by_body: BTreeMap<BodyId, Vec<CapabilityDescriptor>> = router
            .capabilities_by_body()
            .into_iter()
            .filter(|(bid, _)| {
                let bound = router.body_soul(bid);
                if bound.as_deref().is_some_and(|b| b != sid) {
                    return false;
                }
                match body_to_plugin.get(bid.as_str()) {
                    Some(pid) => is_enabled(pid),
                    None => match bound {
                        Some(_) => bid.as_str().split('@').next().is_some_and(is_enabled),
                        None => true,
                    },
                }
            })
            .collect();
        let cfg_plugins: Vec<_> = self
            .effective_plugins()
            .into_iter()
            .filter(|p| is_enabled(&p.id))
            .collect();
        let sup_list: Vec<PluginInfo> =
            sup_list.into_iter().filter(|p| is_enabled(&p.id)).collect();
        Ok(self.capabilities_list_with(by_body, sup_list, cfg_plugins, false))
    }

    fn capabilities_list_with(
        &self,
        by_body: BTreeMap<BodyId, Vec<CapabilityDescriptor>>,
        sup_list: Vec<PluginInfo>,
        cfg_plugins: Vec<crate::config::PluginConfig>,
        update_cache: bool,
    ) -> Value {
        let mut sup_by_id: BTreeMap<&str, &PluginInfo> = BTreeMap::new();
        let mut body_to_plugin: BTreeMap<&str, &str> = BTreeMap::new();
        for info in &sup_list {
            sup_by_id.insert(info.id.as_str(), info);
            if let Some(bid) = &info.body_id {
                body_to_plugin.insert(bid.as_str(), info.id.as_str());
            }
        }

        let mut cache = CapabilityCache::load(&self.data_dir);
        let mut cache_dirty = false;
        for (body_id, caps) in &by_body {
            if body_id.as_str() == "body-tui" {
                continue;
            }
            let plugin_id = body_to_plugin
                .get(body_id.as_str())
                .copied()
                .unwrap_or_else(|| body_id.as_str());
            if cache.update_plugin(plugin_id, caps.clone()) {
                cache_dirty = true;
            }
        }
        if cache_dirty && update_cache {
            cache.save(&self.data_dir);
        }

        let mut groups: Vec<Value> = Vec::new();
        let mut flat_caps: Vec<Value> = Vec::new();
        let mut seen_cap_ids: BTreeSet<String> = BTreeSet::new();

        let core_desc = "Allow this role to chat with and wake the agent";
        let core_display = friendly_capability_label("agent.converse");
        let core_flags = json!({
            "communicative": true,
            "identity_changing": false,
            "irreversible": false,
            "pin_static_core": false,
            "gateway_internal": false,
        });
        groups.push(json!({
            "id": "core",
            "label": "Core Agent",
            "kind": "core",
            "running": true,
            "body_id": Value::Null,
            "capabilities": [
                {
                    "id": "agent.converse",
                    "display_name": core_display,
                    "description": core_desc,
                    "flags": core_flags,
                    "risk_tier": "R0",
                    "owner_only": false,
                }
            ],
        }));
        seen_cap_ids.insert("agent.converse".to_owned());
        flat_caps.push(json!({
            "id": "agent.converse",
            "display_name": core_display,
            "description": core_desc,
            "plugin_id": "core",
            "flags": core_flags,
            "risk_tier": "R0",
            "owner_only": false,
        }));

        let body_display_names = self.handle.router().body_display_names();
        let body_cap_labels = self.handle.router().body_capability_labels();
        let mut covered_bodies: BTreeSet<String> = BTreeSet::new();
        let mut seen_plugins: BTreeSet<String> = BTreeSet::new();

        for plugin in &cfg_plugins {
            if !seen_plugins.insert(plugin.id.clone()) {
                continue;
            }
            let sup = sup_by_id.get(plugin.id.as_str()).copied();
            let sup_body_id = sup.and_then(|s| s.body_id.clone());
            let sup_running = sup.is_some_and(|s| s.state == PluginState::Running);

            let (running, body_id_opt, raw_caps) = if let Some(bid) = sup_body_id {
                let live = by_body.get(&BodyId::new(&bid));
                if live.is_some() {
                    covered_bodies.insert(bid.clone());
                }
                let caps = live
                    .cloned()
                    .or_else(|| cache.get(&plugin.id).map(<[CapabilityDescriptor]>::to_vec))
                    .unwrap_or_default();
                (sup_running, Some(bid), caps)
            } else if let Some(live) = by_body.get(&BodyId::new(&plugin.id)) {
                covered_bodies.insert(plugin.id.clone());
                (true, Some(plugin.id.clone()), live.clone())
            } else {
                let caps = cache
                    .get(&plugin.id)
                    .map(<[CapabilityDescriptor]>::to_vec)
                    .unwrap_or_default();
                (false, None, caps)
            };

            let declared_display = body_id_opt
                .as_deref()
                .and_then(|bid| body_display_names.get(&BodyId::new(bid)))
                .map(String::as_str)
                .or(plugin.display_name.as_deref());
            let declared_caps = body_id_opt
                .as_deref()
                .and_then(|bid| body_cap_labels.get(&BodyId::new(bid)));
            let group_caps = collect_group_capabilities(
                &plugin.id,
                &raw_caps,
                declared_caps,
                &mut seen_cap_ids,
                &mut flat_caps,
            );
            groups.push(json!({
                "id": plugin.id,
                "label": friendly_plugin_label(&plugin.id, declared_display),
                "kind": plugin.kind.as_str(),
                "running": running,
                "body_id": body_id_opt,
                "capabilities": group_caps,
            }));
        }

        for (body_id, caps) in &by_body {
            if body_id.as_str() == "body-tui" || covered_bodies.contains(body_id.as_str()) {
                continue;
            }
            let plugin_id = body_to_plugin
                .get(body_id.as_str())
                .copied()
                .unwrap_or_else(|| body_id.as_str());
            if !seen_plugins.insert(plugin_id.to_owned()) {
                continue;
            }
            let declared_display = body_display_names.get(body_id).map(String::as_str);
            let declared_caps = body_cap_labels.get(body_id);
            let group_caps = collect_group_capabilities(
                plugin_id,
                caps,
                declared_caps,
                &mut seen_cap_ids,
                &mut flat_caps,
            );
            groups.push(json!({
                "id": plugin_id,
                "label": friendly_plugin_label(plugin_id, declared_display),
                "kind": "adapter",
                "running": true,
                "body_id": body_id.as_str(),
                "capabilities": group_caps,
            }));
        }

        json!({ "groups": groups, "capabilities": flat_caps })
    }

    /// `events.since` with additive `soul_id`: reads the selected soul's own event log
    /// (live bundle or cold on-disk store) and its own per-soul budget.
    pub async fn events_since_soul(
        &self,
        from: usize,
        soul_id: Option<&str>,
    ) -> Result<Value, AdminError> {
        self.require_soul_known(soul_id)?;
        let sid = match soul_id {
            None | Some(crate::souls::DEFAULT_SOUL_ID) => return self.events_since(from).await,
            Some(s) => s,
        };
        let events = self
            .handle
            .read_events_for_soul(Some(sid))
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        let total = events.len();
        let tail = events.get(from..).unwrap_or_default();
        let events_json = serde_json::to_value(tail)
            .map_err(|e| AdminError::server(format!("failed to encode events: {e}")))?;
        let (used, limit) = self
            .handle
            .budget_for_soul(Some(sid))
            .snapshot(self.handle.clock().now());
        Ok(json!({
            "total": total,
            "events": events_json,
            "budget": { "used": used, "limit": limit, "cost_usd": Value::Null },
            "soul_id": sid,
        }))
    }

    /// `events.since`: `{total, events, budget}` with the log entries at index `from..`.
    pub async fn events_since(&self, from: usize) -> Result<Value, AdminError> {
        let events = self
            .handle
            .read_events()
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        let total = events.len();
        let tail = events.get(from..).unwrap_or_default();
        let events_json = serde_json::to_value(tail)
            .map_err(|e| AdminError::server(format!("failed to encode events: {e}")))?;
        Ok(json!({ "total": total, "events": events_json, "budget": self.budget_json() }))
    }

    /// Cursor read by sequence number: returns `{total, events, budget, soul_id}` with only
    /// events strictly after `after_seq` (`0` reads from the beginning).
    pub async fn events_since_seq(
        &self,
        after_seq: u64,
        limit: usize,
        soul_id: Option<&str>,
    ) -> Result<Value, AdminError> {
        self.require_soul_known(soul_id)?;
        let sid = soul_id
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::souls::DEFAULT_SOUL_ID);
        let cursor = (after_seq > 0).then(|| monoharness_core::LogSeq::new(after_seq));
        let (total_seq, events) = self
            .handle
            .read_events_after_seq(Some(sid), cursor, limit)
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        let events_json = serde_json::to_value(&events)
            .map_err(|e| AdminError::server(format!("failed to encode events: {e}")))?;
        let budget = if sid == crate::souls::DEFAULT_SOUL_ID {
            self.budget_json()
        } else {
            let (used, limit_tok) = self
                .handle
                .budget_for_soul(Some(sid))
                .snapshot(self.handle.clock().now());
            json!({ "used": used, "limit": limit_tok, "cost_usd": Value::Null })
        };
        Ok(json!({
            "total": total_seq,
            "events": events_json,
            "budget": budget,
            "soul_id": sid,
        }))
    }

    /// Up to `limit` events of `kinds` recorded at `place` before `before` (`None`: the last ones),
    /// oldest first.
    pub async fn place_events(
        &self,
        soul_id: &str,
        place: &str,
        kinds: &[monoharness_core::EventKind],
        before: Option<u64>,
        limit: usize,
    ) -> Result<Vec<monoharness_core::EventRecord>, AdminError> {
        self.require_soul_known(Some(soul_id))?;
        let before = before.map(monoharness_core::LogSeq::new);
        self.handle
            .place_tail_for_soul(Some(soul_id), PlaceId::new(place), kinds, before, limit)
            .await
            .map_err(|e| AdminError::server(e.to_string()))
    }

    /// Returns the last assigned log sequence number for `soul_id` (`0` if empty).
    pub async fn last_seq_for_soul(&self, soul_id: Option<&str>) -> Result<u64, AdminError> {
        self.require_soul_known(soul_id)?;
        self.handle
            .last_seq_for_soul(soul_id)
            .await
            .map_err(|e| AdminError::server(e.to_string()))
    }

    /// `commands.list`: `{commands:[CommandSpec]}` of the gateway slash-command registry.
    #[must_use]
    pub fn commands_list(&self) -> Value {
        let reg = self.handle.command_registry();
        let specs: Vec<_> = reg
            .lock_unpoisoned("cmd reg lock")
            .all_commands()
            .into_iter()
            .cloned()
            .collect();
        json!({ "commands": specs })
    }

    /// `commands.run`: runs a slash command from `actor` at `place`. The result is
    /// `{outcome:"handled",reply_text,actions}`, `{outcome:"denied",reason}`,
    /// `{outcome:"forward",body_id,command,args}` or `{outcome:"unknown"}`.
    #[must_use]
    pub async fn command_run(&self, raw: &str, actor: Option<&str>, place: Option<&str>) -> Value {
        self.command_run_inner(raw, actor, place, None).await
    }

    /// `commands.run` with additive `soul_id`: unknown/quarantined souls refuse
    /// pre-enqueue; capability visibility filters to the selected soul's view.
    pub async fn command_run_soul(
        &self,
        raw: &str,
        actor: Option<&str>,
        place: Option<&str>,
        soul_id: Option<&str>,
    ) -> Result<Value, AdminError> {
        match soul_id {
            None | Some(crate::souls::DEFAULT_SOUL_ID) => {
                Ok(self.command_run(raw, actor, place).await)
            }
            Some(sid) => {
                if !self.soul_routable_known(sid) {
                    return Err(AdminError::soul_not_found(sid));
                }
                let caps = crate::runtime::capabilities_for_soul_view(self.handle.router(), sid);
                Ok(self.command_run_inner(raw, actor, place, Some(caps)).await)
            }
        }
    }

    async fn command_run_inner(
        &self,
        raw: &str,
        actor: Option<&str>,
        place: Option<&str>,
        caps_override: Option<Vec<monoharness_protocol::CapabilityDescriptor>>,
    ) -> Value {
        let actor = actor.map_or_else(|| self.owner_actor.clone(), ActorId::new);
        let place = place.map(PlaceId::new);
        let caps = caps_override.unwrap_or_else(|| self.handle.router().all_capabilities());
        let rbac = self
            .config
            .lock_unpoisoned("owner config lock")
            .rbac
            .clone();
        let promises = self.handle.promises_list().await.unwrap_or_default();
        let now_ms = self.handle.clock().now().as_millis();
        let data = self.slash_data(promises, now_ms);
        let outcome = self
            .handle
            .command_registry()
            .lock_unpoisoned("cmd reg lock")
            .try_handle_slash_command_descriptors_data(
                raw,
                &actor,
                &self.owner_actor,
                place.as_ref(),
                rbac.as_ref(),
                &caps,
                &data,
            );
        match outcome {
            Some(CommandOutcome::Handled {
                reply_text,
                actions,
            }) => {
                json!({ "outcome": "handled", "reply_text": reply_text, "actions": actions })
            }
            Some(CommandOutcome::Denied { reason }) => {
                json!({ "outcome": "denied", "reason": reason })
            }
            Some(CommandOutcome::ForwardToPlugin {
                body_id,
                command,
                args,
            }) => json!({
                "outcome": "forward", "body_id": body_id.as_str(), "command": command, "args": args,
            }),
            None => json!({ "outcome": "unknown" }),
        }
    }

    /// Builds the data snapshot for parity commands on the admin path.
    fn slash_data(
        &self,
        promises: Vec<crate::runtime::PromiseListItem>,
        now_ms: u64,
    ) -> crate::commands::SlashData {
        let cfg = self.config.lock_unpoisoned("owner config lock").clone();
        let (used, limit) = self.handle.budget().snapshot(self.handle.clock().now());
        let bodies = self.handle.router().connected_bodies();
        let plugins = self.supervisor.list();
        let plugins_text = if plugins.is_empty() {
            "No plugins configured.".to_owned()
        } else {
            let rows: Vec<String> = plugins
                .iter()
                .map(|p| format!("{} ({:?})", p.id, p.state))
                .collect();
            format!("Plugins:\n{}", rows.join("\n"))
        };
        crate::commands::SlashData {
            promises: Some(promises),
            now_ms,
            status_text: format!("Mono is running. Model: {}", cfg.model.model),
            doctor_text: format!(
                "Mono doctor (gateway): model {} \u{00B7} bodies connected: {} \u{00B7} usage {used} / {} tokens. Full checks: run /doctor in the Mono TUI.",
                cfg.model.model,
                bodies.len(),
                limit.map_or_else(|| "no limit".to_owned(), |l| l.to_string()),
            ),
            usage_text: if let Some(limit) = limit {
                format!("Usage today: {used} / {limit} tokens")
            } else {
                "Usage today: no daily token limit set.".to_owned()
            },
            plugins_text,
            model_text: format!("Model: {}", cfg.model.model),
        }
    }

    /// `approvals.resolve`: submits an attested out-of-band `approval/resolve` into the owner.
    pub async fn approvals_resolve(
        &self,
        params: ApprovalResolveParams,
    ) -> Result<Value, AdminError> {
        let res = self
            .handle
            .resolve_approval(params)
            .await
            .map_err(|e| AdminError::server(e.message))?;
        Ok(json!({ "applied": res.applied }))
    }

    /// `config.schema`: returns the versioned declarative configuration schema registry
    /// (sections, settings with types/tiers/apply modes, exclusions, and built-in plugin presets).
    #[must_use]
    pub fn config_schema(&self) -> Value {
        serde_json::to_value(crate::config_schema::config_schema())
            .expect("config schema serialization is infallible")
    }

    /// `config.get`: `{path, toml}` with the raw file text (comments included).
    pub fn config_get(&self) -> Result<Value, AdminError> {
        let raw = std::fs::read_to_string(&self.config_path)
            .map_err(|e| AdminError::server(format!("failed to read config: {e}")))?;
        // The same content by key, for a form; a file that does not parse still shows its text.
        let values: Value = toml_edit::de::from_str(&raw).unwrap_or_default();
        Ok(json!({ "path": self.config_path.display().to_string(), "toml": raw, "values": values }))
    }

    /// `config.apply`: merges the JSON `patch` into `monoharness.toml` with `toml_edit` (a `.bak`
    /// copy is written first, comments are preserved, `null` removes a key) and reloads only
    /// what changed: valve and live soul metadata (in the Core owner task), plugins (restart
    /// changed ones), and live model provider routes, while reporting any non-live changed keys
    /// in [`ReloadReport::restart_required`].
    /// The last `limit` things that the owner or an assistant changed, oldest first.
    #[must_use]
    pub fn recent_changes(&self, limit: usize) -> Vec<crate::changes::Change> {
        self.changes.last(limit)
    }

    fn note_change(
        &self,
        did: crate::changes::Did,
        thing: crate::changes::Thing,
        name: &str,
        about: &str,
    ) {
        let now = self.handle.clock().now().as_millis();
        self.changes.note(now, did, thing, name, about);
    }

    pub async fn config_apply(&self, patch: &Value) -> Result<ReloadReport, AdminError> {
        let Some(obj) = patch.as_object() else {
            return Err(AdminError::invalid_params(
                "config.apply patch must be an object",
            ));
        };
        let mut obj = obj.clone();
        for list in ["always_answer", "guest_in"] {
            if let Some(entries) = (obj.get_mut("valve"))
                .and_then(|valve| valve.get_mut(list))
                .and_then(Value::as_array_mut)
            {
                Box::pin(crate::concierge::chats::with_group_ids(self, entries))
                    .await
                    .map_err(AdminError::invalid_params)?;
            }
        }
        // Turning a plugin on is refused while it cannot start (not paired, secret missing).
        for id in enabling_plugins(&obj) {
            let was_enabled = self.supervisor.info(&id).is_some_and(|i| i.enabled);
            if was_enabled {
                continue;
            }
            if let Some(r) = self.supervisor.readiness(&id).await
                && !r.ready
            {
                return Err(AdminError::invalid_params(format!(
                    "cannot enable '{id}': {}",
                    r.reason()
                )));
            }
        }
        let installed: std::collections::BTreeSet<String> =
            self.declared_plugins().into_iter().map(|p| p.id).collect();
        let mut changed = crate::changes::of_settings(&obj, |id| installed.contains(id));
        for (_, thing, name, _) in &mut changed {
            if *thing == crate::changes::Thing::App {
                *name = self.plugin_name(name);
            }
        }
        let before = tokio::fs::read_to_string(&self.config_path)
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        update_config_with_backup(&self.config_path, &self.secrets_path, |doc| {
            merge_table(doc.as_table_mut(), &obj, "")
        })
        .map_err(|e| AdminError::server(e.to_string()))?;
        let new_cfg = load_config_file(&self.config_path, &self.secrets_path)
            .map_err(|e| AdminError::server(e.to_string()))?;
        if obj.contains_key("person") {
            let old = self.config_snapshot();
            if let Err(err) =
                enforce_owner_identity_invariant(&self.owner_actor, &old.persons, &new_cfg.persons)
            {
                tokio::fs::write(&self.config_path, before)
                    .await
                    .map_err(|e| AdminError::server(e.to_string()))?;
                return Err(err);
            }
        }
        let applied = self
            .reload_from_parsed(new_cfg, None, false, "applied")
            .await;
        if applied.is_err() {
            // What was refused must not wait in the file for the next start.
            tokio::fs::write(&self.config_path, before)
                .await
                .map_err(|e| AdminError::server(e.to_string()))?;
        } else {
            for (did, thing, name, about) in changed {
                self.note_change(did, thing, &name, &about);
            }
        }
        applied
    }

    /// `config.reload`: re-reads `monoharness.toml` and `secrets.toml` from disk, validates
    /// fail-closed (never writing `.bak` or mutating live config/provider on error), and
    /// hot-reloads Valve/RBAC/Persons, [`PluginSupervisor`], and [`LiveModel`].
    pub async fn config_reload(&self) -> Result<ReloadReport, AdminError> {
        let new_cfg = load_config_file(&self.config_path, &self.secrets_path)
            .map_err(|e| AdminError::server(e.to_string()))?;
        let gw_secrets = crate::secrets::load_gateway_secrets(Some(&self.secrets_path), |n| {
            std::env::var(n).ok()
        })
        .map_err(|e| AdminError::server(format!("failed to load secrets: {e}")))?;
        let new_secrets_digest = secrets_toml_digest(&self.secrets_path);
        let secrets_changed =
            *self.secrets_digest.lock_unpoisoned("secrets digest lock") != new_secrets_digest;
        let report = self
            .reload_from_parsed(
                new_cfg,
                Some(gw_secrets.providers.clone()),
                secrets_changed,
                "reloaded",
            )
            .await?;
        *self.secrets_digest.lock_unpoisoned("secrets digest lock") = new_secrets_digest;
        register_provider_secrets(&self.handle, &gw_secrets.providers);
        Ok(report)
    }

    async fn reload_from_parsed(
        &self,
        mut new_cfg: GatewayConfig,
        secrets: Option<ProviderSecrets>,
        secrets_changed: bool,
        verb: &str,
    ) -> Result<ReloadReport, AdminError> {
        if let Some(renamed_from) = normalize_owner_row_to_runtime(&self.owner_actor, &mut new_cfg)
        {
            self.runlog.warn(
                "settings",
                &format!(
                    "owner actor_id '{renamed_from}' in config mapped to running owner '{}' to keep rights, chats, and memory",
                    self.owner_actor.as_str()
                ),
            );
        }
        let old = self.config_snapshot();
        // Preserve CLI/boot-supplied `data_dir` when `monoharness.toml` omits it so
        // live config reloads neither warn `restart required for: data_dir` nor
        // wipe it in `RenderRuntimeConfig`.
        if new_cfg.data_dir.is_none() && old.data_dir.is_some() {
            new_cfg.data_dir = old.data_dir.clone();
        }
        let mut report = ReloadReport {
            restart_required: crate::config_schema::restart_required_keys(&old, &new_cfg),
            ..ReloadReport::default()
        };

        // An explicit `config.reload` (the only caller passing secrets) always re-reads the
        // registry file; `config.apply` rebuilds only when the model, registry or keys changed.
        let explicit_reload = secrets.is_some();
        if explicit_reload
            || old.model != new_cfg.model
            || old.registry != new_cfg.registry
            || secrets_changed
        {
            report.provider = true;
        }
        if report.provider && new_cfg.registry.path.is_some() {
            let secrets = match secrets {
                Some(s) => s,
                None => self.load_secrets()?,
            };
            // Fail-closed: the registry is rebuilt and validated in full first; on error the
            // previous routes keep serving.
            if let Err(e) = self.handle.rebuild_model(&new_cfg, &secrets).await {
                self.runlog.warn(
                    "provider",
                    &format!("provider rebuild failed, previous provider kept: {e}"),
                );
                return Err(AdminError::invalid_params(format!(
                    "provider could not be rebuilt (previous provider kept): {e}"
                )));
            }
            self.runlog.info(
                "provider",
                &format!("provider rebuilt: alias {}", new_cfg.model.model),
            );
            self.discovery_cache.clear().await;
            let (next_reg, reg_err) = crate::model_registry::inspect_registry(&new_cfg.registry);
            if let Some(err) = reg_err {
                self.runlog.error(
                    "registry",
                    &format!("failed to reload model registry: {err}"),
                );
            }
            if let Some(next) = next_reg {
                let previous = self
                    .registry_seen
                    .lock_unpoisoned("registry seen lock")
                    .replace(next.clone());
                if let Some(previous) = previous {
                    let diff = previous.diff(&next);
                    report.aliases_added = diff.added;
                    report.aliases_retired = diff.retired;
                }
            }
        }

        if old.valve != new_cfg.valve
            || old.rbac != new_cfg.rbac
            || old.persons != new_cfg.persons
            || old.model != new_cfg.model
            || old.soul != new_cfg.soul
        {
            if old.model.daily_token_budget != new_cfg.model.daily_token_budget {
                self.handle
                    .budget()
                    .set_limit(new_cfg.model.daily_token_budget);
            }
            report.valve = self
                .handle
                .reload_valve(&new_cfg)
                .await
                .map_err(|e| AdminError::server(e.to_string()))?;
        }

        if old.effective_plugins() != new_cfg.effective_plugins() {
            report.plugins = self.supervisor.reload(new_cfg.effective_plugins()).await;
            // The other assistants run their own instances.
            let told = self.handle.reload_valve(&new_cfg).await;
            told.map_err(|e| AdminError::server(e.to_string()))?;
        }
        if old.mcp_servers != new_cfg.mcp_servers {
            crate::mcp_client::sync_mcp_servers(&self.clone_without_guard(), &new_cfg.mcp_servers)
                .await;
        }

        *self.config.lock_unpoisoned("owner config lock") = new_cfg.clone();
        // Valve / RBAC settings feed the approval projection: rebuild it on the next poll.
        self.approvals.lock().await.clear();

        if !report.restart_required.is_empty() {
            self.runlog.info(
                "settings",
                &format!(
                    "restart required for: {}",
                    report.restart_required.join(", ")
                ),
            );
        }

        self.runlog.info(
            "settings",
            &format!(
                "config {verb} (valve={}, plugins=[{}], provider={}, restart_required=[{}])",
                report.valve,
                report.plugins.join(","),
                report.provider,
                report.restart_required.join(",")
            ),
        );
        Ok(report)
    }
}

/// Ensures tools (`config_apply`) can never remove `owner = true`, create a second owner, or
/// change the owner's `actor_id` away from the running app's `owner_actor`.
fn enforce_owner_identity_invariant(
    owner_actor: &ActorId,
    old: &[crate::config::PersonMappingConfig],
    next: &[crate::config::PersonMappingConfig],
) -> Result<(), AdminError> {
    let owners: Vec<_> = next.iter().filter(|p| p.is_owner).collect();
    if owners.len() > 1 {
        return Err(AdminError::invalid_params(
            "cannot create a second owner; exactly one owner is permitted",
        ));
    }
    if old.iter().any(|p| p.is_owner) && owners.is_empty() {
        return Err(AdminError::invalid_params(
            "cannot remove owner status from the sole owner",
        ));
    }
    if let Some(owner_row) = owners.first()
        && owner_row.actor_id != *owner_actor
    {
        return Err(AdminError::invalid_params(format!(
            "cannot change owner actor_id from '{}' to '{}'; use actor_id='owner' with add_account to link accounts",
            owner_actor.as_str(),
            owner_row.actor_id.as_str()
        )));
    }
    Ok(())
}

/// Remaps a manually edited owner row whose `actor_id` differs from the running app's
/// `owner_actor` back onto `owner_actor` so live reload preserves rights, chats, and memory.
pub(crate) fn normalize_owner_row_to_runtime(
    owner_actor: &ActorId,
    cfg: &mut GatewayConfig,
) -> Option<String> {
    let owner_idx = cfg.persons.iter().position(|p| p.is_owner)?;
    if cfg.persons[owner_idx].actor_id == *owner_actor {
        return None;
    }
    let old_id = cfg.persons[owner_idx].actor_id.clone();
    cfg.persons[owner_idx].actor_id = owner_actor.clone();
    if let Some(rbac) = &mut cfg.rbac
        && let Some(roles) = rbac.actor_roles.remove(&old_id)
    {
        rbac.actor_roles.insert(owner_actor.clone(), roles);
    }
    Some(old_id.as_str().to_owned())
}

/// Adds an alias for `model_id` to `doc` with what the provider's listing says about it, and
/// returns the alias.
fn add_discovered_alias(
    doc: &mut toml_edit::DocumentMut,
    provider_id: &str,
    model_id: &str,
    meta: Option<&monoharness_reason::DiscoveredModel>,
) -> Result<String, AdminError> {
    let alias = crate::provider_presets::derive_model_alias(provider_id, model_id);
    let supports_reasoning = meta.and_then(|d| d.supports_reasoning);
    let efforts = if supports_reasoning == Some(false) {
        None
    } else {
        monoharness_reason::normalize_efforts(model_id, meta.and_then(|d| d.efforts.as_deref()))
    };
    // Names are unique in the registry, but two accounts may offer the same model.
    let taken = Registry::parse(&doc.to_string()).is_ok_and(|registry| {
        registry
            .aliases()
            .any(|m| m.alias == model_id || m.display_name == model_id)
    });
    let display_name = if taken {
        format!("{model_id} ({provider_id})")
    } else {
        model_id.to_owned()
    };
    crate::provider_presets::add_model_alias_to_document(
        doc,
        &alias,
        &display_name,
        provider_id,
        model_id,
        efforts.as_deref(),
        meta.unwrap_or(&monoharness_reason::DiscoveredModel::default()),
    )
    .map_err(AdminError::invalid_params)?;
    Ok(alias)
}

/// Sets `[providers.<id>] api_key` in `secrets.toml`, keeping everything else, and leaves the
/// file at mode `0600` (written to a private temporary file, then renamed into place).
/// Public form of the provider key write (used by the first-run wizard, which has no owner yet).
pub fn write_provider_key(path: &std::path::Path, id: &str, key: &str) -> std::io::Result<()> {
    let raw = std::fs::read_to_string(path).unwrap_or_default();
    if raw.trim_start().starts_with('{') {
        return Err(std::io::Error::other(
            "secrets file is JSON; convert it to TOML to store provider keys",
        ));
    }
    let mut doc: toml_edit::DocumentMut = raw
        .parse()
        .map_err(|e| std::io::Error::other(format!("secrets file is not valid TOML: {e}")))?;
    if !doc.get("providers").is_some_and(Item::is_table_like) {
        let mut t = toml_edit::Table::new();
        t.set_implicit(true);
        doc.insert("providers", Item::Table(t));
    }
    let providers = doc["providers"]
        .as_table_like_mut()
        .expect("providers table");
    if !providers.get(id).is_some_and(Item::is_table_like) {
        providers.insert(id, Item::Table(toml_edit::Table::new()));
    }
    providers
        .get_mut(id)
        .and_then(Item::as_table_like_mut)
        .expect("provider table")
        .insert("api_key", value(key));
    write_secrets_doc_private(path, &doc)
}

/// Sets or removes (`val == None`) `[env] <name>` or a top-level key of `secrets.toml`
/// (same guarantees as [`write_provider_key`]).
fn write_named_secret(
    path: &std::path::Path,
    section: &str,
    name: &str,
    val: Option<&str>,
) -> std::io::Result<()> {
    let raw = std::fs::read_to_string(path).unwrap_or_default();
    if raw.trim_start().starts_with('{') {
        return Err(std::io::Error::other(
            "secrets file is JSON; convert it to TOML to store secrets",
        ));
    }
    let mut doc: toml_edit::DocumentMut = raw
        .parse()
        .map_err(|e| std::io::Error::other(format!("secrets file is not valid TOML: {e}")))?;
    if section == "env" {
        if !doc.get("env").is_some_and(Item::is_table_like) {
            if val.is_none() {
                return Ok(());
            }
            doc.insert("env", Item::Table(toml_edit::Table::new()));
        }
        let env = doc["env"].as_table_like_mut().expect("env table");
        match val {
            Some(v) => {
                env.insert(name, value(v));
            }
            None => {
                env.remove(name);
            }
        }
    } else {
        match val {
            Some(v) => {
                doc.insert(name, value(v));
            }
            None => {
                doc.remove(name);
            }
        }
    }
    write_secrets_doc_private(path, &doc)
}

fn write_secrets_doc_private(
    path: &std::path::Path,
    doc: &toml_edit::DocumentMut,
) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("toml.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    f.write_all(doc.to_string().as_bytes())?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

/// Ids of plugins a `config.apply` patch turns on (`{"plugins":{"<id>":{"enabled":true}}}`).
fn enabling_plugins(patch: &Map<String, Value>) -> Vec<String> {
    patch
        .get("plugins")
        .and_then(Value::as_object)
        .map(|plugins| {
            plugins
                .iter()
                .filter(|(_, v)| v.get("enabled") == Some(&Value::Bool(true)))
                .map(|(id, _)| id.clone())
                .collect()
        })
        .unwrap_or_default()
}

fn merge_table(
    table: &mut dyn TableLike,
    patch: &Map<String, Value>,
    prefix: &str,
) -> Result<(), ConfigError> {
    for (key, val) in patch {
        let full = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match val {
            Value::Null => {
                table.remove(key);
            }
            Value::Object(map) => {
                if !table.get(key).is_some_and(Item::is_table_like) {
                    table.insert(key, Item::Table(toml_edit::Table::new()));
                }
                let child = table
                    .get_mut(key)
                    .and_then(Item::as_table_like_mut)
                    .expect("table just ensured");
                merge_table(child, map, &full)?;
            }
            other => {
                let mut new_item = json_to_item(other, &full)?;
                if let (Some(Item::Value(old)), Item::Value(nv)) = (table.get(key), &mut new_item) {
                    *nv.decor_mut() = old.decor().clone();
                }
                table.insert(key, new_item);
            }
        }
    }
    Ok(())
}

fn json_to_item(v: &Value, key: &str) -> Result<Item, ConfigError> {
    if let Value::Array(items) = v
        && !items.is_empty()
        && items.iter().all(Value::is_object)
    {
        let mut aot = ArrayOfTables::new();
        for it in items {
            let Item::Value(toml_edit::Value::InlineTable(inline)) = json_to_item_value(it, key)?
            else {
                continue;
            };
            aot.push(inline.into_table());
        }
        return Ok(Item::ArrayOfTables(aot));
    }
    Ok(Item::Value(json_to_value(v, key)?))
}

fn json_to_item_value(v: &Value, key: &str) -> Result<Item, ConfigError> {
    Ok(Item::Value(json_to_value(v, key)?))
}

fn json_to_value(v: &Value, key: &str) -> Result<toml_edit::Value, ConfigError> {
    let bad = |what: &str| ConfigError::InvalidValue {
        key: key.to_owned(),
        value: what.to_owned(),
        expected: "string, bool, number, array or object",
    };
    Ok(match v {
        Value::Null => return Err(bad("null")),
        Value::Bool(b) => value(*b).into_value().expect("value"),
        Value::String(s) => value(s.as_str()).into_value().expect("value"),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                value(i).into_value().expect("value")
            } else if let Some(f) = n.as_f64() {
                value(f).into_value().expect("value")
            } else {
                return Err(bad(&n.to_string()));
            }
        }
        Value::Array(items) => {
            let mut arr = toml_edit::Array::new();
            for it in items {
                arr.push(json_to_value(it, key)?);
            }
            toml_edit::Value::Array(arr)
        }
        Value::Object(map) => {
            let mut tbl = toml_edit::InlineTable::new();
            for (k, val) in map {
                tbl.insert(k, json_to_value(val, key)?);
            }
            toml_edit::Value::InlineTable(tbl)
        }
    })
}

/// The name the owner gave an account, else its brand, else its address as written.
fn provider_label(provider: &monoharness_reason::model::registry::ProviderDef) -> String {
    let brand =
        || crate::provider_presets::find_provider_preset(&provider.id).map(|p| p.display_name);
    let address = || {
        let url = provider.base_url.as_str();
        let host = url.split_once("://").map_or(url, |(_, rest)| rest);
        host.split('/').next().unwrap_or(host).to_owned()
    };
    let named = provider.display_name.clone().or_else(brand);
    named.unwrap_or_else(address)
}

fn collect_group_capabilities(
    plugin_id: &str,
    descriptors: &[CapabilityDescriptor],
    declared_labels: Option<&BTreeMap<String, String>>,
    seen_cap_ids: &mut BTreeSet<String>,
    flat_caps: &mut Vec<Value>,
) -> Vec<Value> {
    let mut group_seen = BTreeSet::new();
    let mut group_caps = Vec::new();
    for cap in descriptors {
        let id = cap.id.as_str();
        if !group_seen.insert(id.to_owned()) {
            continue;
        }
        let declared = declared_labels.and_then(|m| m.get(id)).map(String::as_str);
        let display_name = friendly_capability_label_with_declared(id, declared);
        let risk_tier = capability_risk_tier(cap.flags);
        let owner_only = cap.flags.identity_changing
            || cap.flags.gateway_internal
            || id == CAPABILITY_APPROVAL_PROMPT;
        let flags = json!({
            "communicative": cap.flags.communicative,
            "identity_changing": cap.flags.identity_changing,
            "irreversible": cap.flags.irreversible,
            "pin_static_core": cap.flags.pin_static_core,
            "gateway_internal": cap.flags.gateway_internal,
        });
        group_caps.push(json!({
            "id": id,
            "display_name": display_name,
            "description": cap.description,
            "flags": flags,
            "risk_tier": risk_tier,
            "owner_only": owner_only,
        }));
        if seen_cap_ids.insert(id.to_owned()) {
            flat_caps.push(json!({
                "id": id,
                "display_name": display_name,
                "description": cap.description,
                "plugin_id": plugin_id,
                "flags": flags,
                "risk_tier": risk_tier,
                "owner_only": owner_only,
            }));
        }
    }
    group_caps
}

fn capability_risk_tier(flags: CapabilityFlags) -> &'static str {
    match monoharness_valve::approvals::classify_action_risk(flags, false, false, Taint::Trusted) {
        monoharness_valve::approvals::RiskTier::R0 => "R0",
        monoharness_valve::approvals::RiskTier::R1 => "R1",
        monoharness_valve::approvals::RiskTier::R2 => "R2",
        monoharness_valve::approvals::RiskTier::R3 => "R3",
    }
}

fn secrets_toml_digest(path: &std::path::Path) -> Option<[u8; 32]> {
    std::fs::read(path)
        .ok()
        .map(|bytes| *blake3::hash(&bytes).as_bytes())
}

fn register_provider_secrets(handle: &GatewayHandle, secrets: &ProviderSecrets) {
    let diag = handle.diagnostics();
    if let Some(k) = &secrets.model_api_key {
        diag.register_secret(k);
    }
    if let Some(k) = &secrets.embed_api_key {
        diag.register_secret(k);
    }
    for k in secrets.provider_keys.values() {
        diag.register_secret(k);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generated_title_names_the_topic_and_is_not_a_reply() {
        let title = sanitize_generated_short_title;
        assert_eq!(title("\"Trip to Bali.\"").as_deref(), Some("Trip to Bali"));
        assert_eq!(title("Upgrade to v1.2").as_deref(), Some("Upgrade to v1.2"));
        assert_eq!(title("Hello! I am ready to help."), None);
        assert_eq!(title("你好！我可以帮忙。"), None);
    }

    #[tokio::test]
    async fn sequential_plugin_installs_merge_without_evicting_existing_plugins() {
        let dir = std::env::temp_dir().join(format!(
            "monoharness-coinstall-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let data_dir = dir.join("data");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let cfg_path = dir.join("monoharness.toml");
        let secrets_path = dir.join("secrets.toml");
        let toml = format!(
            "version = 1\ndata_dir = {:?}\n\n[plugins.workspace]\nenabled = false\nkind = \"capability\"\ntransport = \"stdio\"\ncommand = \"/bin/true\"\n\n[plugins.\"web-search\"]\nenabled = false\nkind = \"capability\"\ntransport = \"stdio\"\ncommand = \"/bin/true\"\n",
            data_dir.display().to_string()
        );
        std::fs::write(&cfg_path, toml).expect("write config");
        std::fs::write(&secrets_path, "").expect("write secrets");

        let cfg = load_config_file(&cfg_path, &secrets_path).expect("load config");
        let secrets = ProviderSecrets::default();
        let rt = crate::runtime::GatewayRuntime::start(
            cfg.clone(),
            &secrets,
            || Ok(monoharness_core::MemStore::new()),
            monoharness_core::CoreConfig::default(),
            monoharness_core::NoopDoors,
            crate::runtime::GatewayOptions {
                clock: Arc::new(crate::clock::SystemClock::new()),
                provider: Some(Arc::new(monoharness_reason::ScriptedModelProvider::new())),
                diagnostics: crate::DiagnosticSink::new(&secrets),
                cues: crate::CueRecorder::new(),
                seams: crate::GatewaySeams::default(),
                plugin_secrets_path: None,
                plugin_config_dir: None,
            },
        )
        .await
        .expect("start gateway");
        let handle = rt.handle();
        let log = crate::runlog::RunLog::new(
            Arc::clone(handle.clock()),
            handle.diagnostics().clone(),
            None,
        );
        let sup = crate::supervisor::PluginSupervisor::new(
            handle.clone(),
            crate::plugins::PluginEnvContext {
                config_dir: None,
                data_dir: Some(data_dir.clone()),
                rbac_enabled: false,
                plugin_env: Default::default(),
            },
            Arc::new(crate::clock::SystemClock::new()),
            log.clone(),
            crate::supervisor::RestartPolicy::default(),
            cfg.effective_plugins(),
        );
        let owner = GatewayOwner::new(OwnerParams {
            handle: handle.clone(),
            supervisor: sup,
            runlog: log,
            mode: crate::OwnerMode::Serve,
            config: cfg,
            config_path: cfg_path.clone(),
            secrets_path,
            data_dir,
            owner_actor: ActorId::new("per_owner"),
        });

        let tg_bin = dir.join("plugin-telegram");
        let wa_bin = dir.join("plugin-whatsapp");
        std::fs::write(&tg_bin, "#!/bin/sh\n").expect("tg bin");
        std::fs::write(&wa_bin, "#!/bin/sh\n").expect("wa bin");

        let r1 = owner
            .apply_installed_plugin_registration("telegram", &tg_bin, "capability", Some(false))
            .await
            .expect("install telegram");
        assert!(!r1.0);

        let r2 = owner
            .apply_installed_plugin_registration("whatsapp", &wa_bin, "capability", Some(false))
            .await
            .expect("install whatsapp");
        assert!(!r2.0);

        let listed = owner.plugins_list();
        let ids: Vec<String> = listed["plugins"]
            .as_array()
            .expect("plugins array")
            .iter()
            .filter_map(|p| p.get("id").and_then(Value::as_str).map(ToOwned::to_owned))
            .collect();
        for expected in ["workspace", "web-search", "telegram", "whatsapp"] {
            assert!(
                ids.iter().any(|id| id == expected),
                "expected '{expected}' to remain after sequential co-install; got {ids:?}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
