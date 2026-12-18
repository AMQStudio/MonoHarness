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

use monoharness_core::{EventDetail, EventKind, EventRecord, Input, ModelPurpose};
use monoharness_protocol::{
    ActorId, ApprovalResolveParams, Audience, BodyId, CapabilityDescriptor, CapabilityFlags,
    ChannelId, OpaquePayload, OriginActor, Percept, PlaceId, Taint,
};
use monoharness_reason::model::catalog::{self, CatalogEntry};
use monoharness_reason::model::discovery;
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
    jobs: Arc<crate::governance::Jobs>,
    approvals: Arc<tokio::sync::Mutex<ApprovalsCache>>,
    approvals_full_replays: Arc<std::sync::atomic::AtomicUsize>,
    interactions: crate::interactions::InteractionManager,
    souls: Arc<Mutex<crate::souls::SoulRegistry>>,
    /// Optional live-notification hooks wired by the web layer (SSE): soul creation
    /// and schedule firings, so sidebars/bells update without reload (Wave 5).
    soul_created_hook: Arc<Mutex<Option<OwnerLiveHook>>>,
    schedule_fired_hook: Arc<Mutex<Option<OwnerLiveHook>>>,
    concierge_ready: tokio::sync::watch::Receiver<bool>,
    concierge_guard: Option<Arc<ConciergeShutdownGuard>>,
}

/// Pending approvals derived from the event log, kept between `approvals.list` polls.
#[derive(Default)]
struct ApprovalsCache {
    /// Id of the last event folded into `entries` (`None` before the first poll).
    last_id: Option<monoharness_protocol::EventId>,
    entries: Vec<crate::governance::PendingApprovalEntry>,
}

/// Sanitizes an LLM-generated short chat title to 2–6 clean words (`<= 64` chars).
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
    if first_line.is_empty() {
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

impl GatewayOwner {
    #[must_use]
    pub fn new(p: OwnerParams) -> Self {
        p.handle.attach_plugin_supervisor(p.supervisor.clone());
        let secrets_digest = secrets_toml_digest(&p.secrets_path);
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let (ready_tx, ready_rx) = tokio::sync::watch::channel(false);
        let souls_registry = crate::souls::SoulRegistry::load(
            &p.data_dir,
            &p.config.soul.name.clone(),
            p.owner_actor.as_str(),
            p.handle.clock().now().as_millis(),
        );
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
            jobs: Arc::new(crate::governance::Jobs::default()),
            approvals: Arc::new(tokio::sync::Mutex::new(ApprovalsCache::default())),
            approvals_full_replays: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            interactions: crate::interactions::InteractionManager::new(),
            souls: Arc::new(Mutex::new(souls_registry)),
            soul_created_hook: Arc::new(Mutex::new(None)),
            schedule_fired_hook: Arc::new(Mutex::new(None)),
            concierge_ready: ready_rx,
            concierge_guard: Some(Arc::new(ConciergeShutdownGuard { shutdown_tx })),
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            let concierge_handle = owner.clone_without_guard();
            crate::concierge::spawn_concierge_body(concierge_handle, shutdown_rx, ready_tx);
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
            jobs: Arc::clone(&self.jobs),
            approvals: Arc::clone(&self.approvals),
            approvals_full_replays: Arc::clone(&self.approvals_full_replays),
            interactions: self.interactions.clone(),
            souls: Arc::clone(&self.souls),
            soul_created_hook: Arc::clone(&self.soul_created_hook),
            schedule_fired_hook: Arc::clone(&self.schedule_fired_hook),
            concierge_ready: self.concierge_ready.clone(),
            concierge_guard: None,
        }
    }

    /// Returns the owner's [`crate::interactions::InteractionManager`].
    #[must_use]
    pub fn interactions(&self) -> &crate::interactions::InteractionManager {
        &self.interactions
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

    pub fn souls_grant_list(&self) -> Result<Value, AdminError> {
        self.souls
            .lock_unpoisoned("souls registry lock")
            .grant_list_value()
    }

    pub fn souls_approval_bind(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .bind_approval(params, "owner", now_ms)
    }

    /// Whether `sid` names a registered, non-tombstoned soul the dispatcher
    /// will route turns to (default soul always known).
    pub fn soul_routable_known(&self, sid: &str) -> bool {
        if sid == crate::souls::DEFAULT_SOUL_ID {
            return true;
        }
        let reg = self.souls.lock_unpoisoned("souls registry lock");
        reg.soul_record(sid)
            .is_some_and(|r| r.state == "registered" || r.state == "active")
    }

    fn default_soul_config_merged(&self, rec_cfg: Option<&Value>) -> Value {
        let cfg = self.config_snapshot();
        let mut out = serde_json::Map::new();
        let mut soul_map = serde_json::Map::new();
        if !cfg.soul.timezone.trim().is_empty() {
            soul_map.insert("timezone".to_owned(), json!(cfg.soul.timezone));
        }
        if !cfg.soul.language.trim().is_empty() {
            soul_map.insert("language".to_owned(), json!(cfg.soul.language));
        }
        if !cfg.soul.name.trim().is_empty() {
            soul_map.insert("name".to_owned(), json!(cfg.soul.name));
        }
        if let Some(src_soul) = rec_cfg
            .and_then(|c| c.get("soul"))
            .and_then(Value::as_object)
        {
            for (k, v) in src_soul {
                soul_map.insert(k.clone(), v.clone());
            }
        } else if let Some(instr) = rec_cfg.and_then(|c| c.get("instructions")) {
            soul_map.insert("instructions".to_owned(), instr.clone());
        }
        if !soul_map.is_empty() {
            out.insert("soul".to_owned(), Value::Object(soul_map));
        }

        let mut model_map = serde_json::Map::new();
        if !cfg.model.model.trim().is_empty() {
            model_map.insert("model".to_owned(), json!(cfg.model.model));
        }
        if let Some(effort) = cfg.model.reasoning_effort {
            model_map.insert("reasoning_effort".to_owned(), json!(effort.as_str()));
        }
        if let Some(src_model) = rec_cfg
            .and_then(|c| c.get("model"))
            .and_then(Value::as_object)
        {
            for (k, v) in src_model {
                model_map.insert(k.clone(), v.clone());
            }
        }
        if !model_map.is_empty() {
            out.insert("model".to_owned(), Value::Object(model_map));
        }

        if let Some(rec_obj) = rec_cfg.and_then(Value::as_object) {
            for (k, v) in rec_obj {
                if k != "soul" && k != "model" && k != "instructions" {
                    out.insert(k.clone(), v.clone());
                }
            }
        }
        Value::Object(out)
    }

    pub fn config_get_soul(&self, params: &Value) -> Result<Value, AdminError> {
        match params.get("soul_id").and_then(Value::as_str) {
            None | Some(crate::souls::DEFAULT_SOUL_ID) => {
                let rec = {
                    let reg = self.souls.lock_unpoisoned("souls registry lock");
                    reg.ensure_healthy()?;
                    reg.soul_record(crate::souls::DEFAULT_SOUL_ID)
                };
                let mut base = self.config_get()?;
                if let Some(obj) = base.as_object_mut() {
                    obj.insert(
                        "soul_id".to_owned(),
                        Value::String(crate::souls::DEFAULT_SOUL_ID.to_owned()),
                    );
                    if let Some(ref r) = rec {
                        obj.insert("epoch".to_owned(), json!(r.epoch));
                    }
                    obj.insert(
                        "soul_config".to_owned(),
                        self.default_soul_config_merged(rec.as_ref().map(|r| &r.config_redacted)),
                    );
                }
                Ok(base)
            }
            Some(sid) => {
                let rec = {
                    let reg = self.souls.lock_unpoisoned("souls registry lock");
                    reg.ensure_healthy()?;
                    reg.soul_record(sid)
                };
                let rec = rec.ok_or_else(|| {
                    AdminError::new(
                        crate::souls::ERR_SOUL_NOT_FOUND,
                        format!("soul not found: {sid}"),
                    )
                })?;
                let mut base = self.config_get()?;
                if let Some(obj) = base.as_object_mut() {
                    obj.insert("soul_id".to_owned(), Value::String(sid.to_owned()));
                    obj.insert("epoch".to_owned(), json!(rec.epoch));
                    obj.insert("soul_config".to_owned(), rec.config_redacted.clone());
                }
                Ok(base)
            }
        }
    }

    /// Derives the effective [`GatewayConfig`] for a registered non-default soul.
    pub fn soul_effective_config(&self, sid: &str) -> Result<GatewayConfig, AdminError> {
        let rec = self
            .souls
            .lock_unpoisoned("souls registry lock")
            .soul_record(sid)
            .ok_or_else(|| {
                AdminError::new(
                    crate::souls::ERR_SOUL_NOT_FOUND,
                    format!("soul not found: {sid}"),
                )
            })?;
        crate::runtime::soul_effective_gateway_config(&self.config_snapshot(), &rec)
            .map(|(cfg, _)| cfg)
            .map_err(AdminError::server)
    }

    /// `(soul_id, display_name)` for approval entries: the registry record's display name when
    /// present, else the configured default-soul name, else the raw id.
    fn approval_soul_identity(&self, soul_id: &str) -> (String, String) {
        let from_registry = {
            let reg = self.souls.lock_unpoisoned("souls registry lock");
            reg.soul_record(soul_id)
                .map(|rec| rec.display_name)
                .filter(|name| !name.trim().is_empty())
        };
        if let Some(name) = from_registry {
            return (soul_id.to_owned(), name);
        }
        if soul_id == crate::souls::DEFAULT_SOUL_ID {
            let configured = self
                .config
                .lock_unpoisoned("owner config lock")
                .soul
                .name
                .trim()
                .to_owned();
            if !configured.is_empty() {
                return (soul_id.to_owned(), configured);
            }
        }
        (soul_id.to_owned(), soul_id.to_owned())
    }

    /// Pending approvals for a registered non-default soul (`events` and `valve` are scoped to
    /// that soul). Default soul callers use [`Self::approvals_pending`] for incremental caching.
    pub async fn approvals_pending_for_soul(
        &self,
        sid: &str,
    ) -> Result<Vec<crate::governance::PendingApprovalEntry>, AdminError> {
        self.require_soul_known(Some(sid))?;
        let eff_cfg = self.soul_effective_config(sid)?;
        let events = self
            .handle
            .read_events_for_soul(Some(sid))
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        let secrets = crate::secrets::load_approval_secrets(Some(&self.secrets_path), |k| {
            std::env::var(k).ok()
        })
        .map_err(|e| AdminError::server(e.to_string()))?;
        let mac_key = crate::secrets::resolve_approval_mac_key(&secrets);
        let b2p = self.body_to_plugin_map();
        let (soul_id, soul_name) = self.approval_soul_identity(sid);
        Ok(crate::governance::pending_approvals_with_router_for_soul(
            &events,
            &self.owner_actor,
            &crate::governance::build_valve_config(&eff_cfg),
            mac_key,
            Some(self.handle.router()),
            &b2p,
            &soul_id,
            &soul_name,
        ))
    }

    pub async fn all_souls_memory_stats(
        &self,
    ) -> Result<std::collections::BTreeMap<String, crate::SoulMemoryStats>, AdminError> {
        self.handle
            .all_souls_memory_stats()
            .await
            .map_err(|e| AdminError::server(e.to_string()))
    }

    pub fn souls_list(&self) -> Result<Value, AdminError> {
        let mut out = self
            .souls
            .lock_unpoisoned("souls registry lock")
            .list_value()?;
        if let Some(arr) = out.get_mut("souls").and_then(Value::as_array_mut) {
            for item in arr {
                if let Some(obj) = item.as_object_mut()
                    && obj.get("is_default").and_then(Value::as_bool) == Some(true)
                {
                    let existing = obj.get("config").cloned();
                    obj.insert(
                        "config".to_owned(),
                        self.default_soul_config_merged(existing.as_ref()),
                    );
                }
            }
        }
        Ok(out)
    }

    pub fn souls_get(&self, params: &Value) -> Result<Value, AdminError> {
        let soul_id = params
            .get("soul_id")
            .and_then(Value::as_str)
            .ok_or_else(|| AdminError::invalid_params("missing string param 'soul_id'"))?;
        self.souls
            .lock_unpoisoned("souls registry lock")
            .get_value(soul_id)
    }

    /// Registers the live `soul_created` notification hook (web SSE bridge).
    pub fn set_soul_created_hook(&self, hook: OwnerLiveHook) {
        *self
            .soul_created_hook
            .lock_unpoisoned("soul created hook lock") = Some(hook);
    }

    /// Registers the live `schedule_fired` / `promise_alert` notification hook
    /// (web SSE bridge) invoked by the concierge schedule pump when a job comes due.
    pub fn set_schedule_fired_hook(&self, hook: OwnerLiveHook) {
        *self
            .schedule_fired_hook
            .lock_unpoisoned("schedule fired hook lock") = Some(hook);
    }

    /// Emits a live schedule-due notification to the registered web hook, if any.
    pub fn notify_schedule_fired(&self, payload: Value) {
        let hook = self
            .schedule_fired_hook
            .lock_unpoisoned("schedule fired hook lock")
            .clone();
        if let Some(hook) = hook {
            hook(payload);
        }
    }

    /// Returns the environment-provided API key for `provider`, if one is set
    /// (used to persist env-detected keys at onboarding so the chat runtime,
    /// which reads the secret store, can use them — Wave 5 N7).
    #[must_use]
    pub fn env_api_key_for(&self, provider: &str) -> Option<String> {
        let entry = Self::catalog_entry(provider).ok()?;
        entry
            .api_key_env
            .iter()
            .find_map(|name| std::env::var(name).ok())
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    }

    pub fn souls_create(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        let created = self
            .souls
            .lock_unpoisoned("souls registry lock")
            .create_soul(params, "owner", true, now_ms)?;
        // Live sidebar update (BUG-07): notify the web SSE bridge immediately so the
        // new bot appears without a reload.
        let hook = self
            .soul_created_hook
            .lock_unpoisoned("soul created hook lock")
            .clone();
        if let Some(hook) = hook {
            hook(json!({
                "type": "soul_created",
                "soul_id": created.get("soul_id").cloned().unwrap_or(Value::Null),
                "soul": created.clone(),
            }));
        }
        Ok(created)
    }

    pub fn souls_activate(&self, soul_id: &str) -> Result<Value, AdminError> {
        self.souls
            .lock_unpoisoned("souls registry lock")
            .activate_soul(soul_id)
    }

    pub fn souls_update(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .update_soul(params, "owner", true, now_ms)
    }

    pub fn souls_delete(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .delete_soul(params, "owner", true, now_ms)
    }

    pub fn souls_grant(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .issue_grant(params, "owner", now_ms)
    }

    pub fn souls_grant_revoke(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .revoke_grant(params, "owner", now_ms)
    }

    pub async fn delegations_submit(&self, params: &Value) -> Result<Value, AdminError> {
        self.delegations_submit_as(params, "owner").await
    }

    /// Delegation submit with an explicit authenticated principal (bot-envelope
    /// path for in-process trusted callers). Non-owner principals may only send
    /// as themselves; enforced in the registry with audited refusals.
    pub async fn delegations_submit_as(
        &self,
        params: &Value,
        principal: &str,
    ) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        let (task, created) = {
            let mut reg = self.souls.lock_unpoisoned("souls registry lock");
            reg.submit_delegation(params, principal, now_ms)?
        };
        if created && task.routable {
            self.dispatch_delegation_task(&task.task_id).await?;
        }
        let reg = self.souls.lock_unpoisoned("souls registry lock");
        Ok(reg
            .task_routable(&task.task_id)
            .map(|t| t.view(true))
            .unwrap_or_else(|| task.view(true)))
    }

    /// Claims and dispatches one queued delegation task. The claim
    /// (`queued -> dispatched`) is journaled under the registry lock first,
    /// so boot-time draining can never double-dispatch a live submission.
    /// Delivery failures finalize the task as `failed` instead of erroring.
    async fn dispatch_delegation_task(&self, task_id: &str) -> Result<(), AdminError> {
        let task = {
            let mut reg = self.souls.lock_unpoisoned("souls registry lock");
            reg.claim_queued_task(task_id, self.handle.clock().now().as_millis())?
        };
        let Some(task) = task else {
            return Ok(());
        };
        let text = task.message_text.clone().unwrap_or_default();
        let baseline = if task.receiver_soul_id == crate::souls::DEFAULT_SOUL_ID {
            self.handle
                .read_events()
                .await
                .map(|events| events.len())
                .unwrap_or(0)
        } else {
            self.handle
                .read_events_for_soul(Some(&task.receiver_soul_id))
                .await
                .map(|events| events.len())
                .unwrap_or(0)
        };
        match self
            .turn_submit_delegated_to_soul(&text, &task.sender_soul_id, &task.receiver_soul_id)
            .await
        {
            Ok(_) => {
                let mut reg = self.souls.lock_unpoisoned("souls registry lock");
                reg.set_task_state(
                    &task.task_id,
                    "running",
                    self.handle.clock().now().as_millis(),
                    None,
                    None,
                    None,
                )?;
                drop(reg);
                self.spawn_delegation_watcher(&task.task_id, &task.receiver_soul_id, baseline);
            }
            Err(e) => {
                let mut reg = self.souls.lock_unpoisoned("souls registry lock");
                reg.set_task_state(
                    &task.task_id,
                    "failed",
                    self.handle.clock().now().as_millis(),
                    Some(crate::souls::bounded_result_summary(&e.message)),
                    Some("delivery_failed".to_owned()),
                    Some(e.message.clone()),
                )?;
            }
        }
        Ok(())
    }

    /// Drains delegations that were queued offline (no gateway running at
    /// submit time). Called once at owner boot; returns how many queued tasks
    /// were claimed for dispatch. Tasks whose receiver is unknown stay queued
    /// visibly instead of stranding silently.
    pub async fn drain_queued_delegations(&self) -> usize {
        let queued = {
            let reg = self.souls.lock_unpoisoned("souls registry lock");
            reg.queued_routable_tasks()
        };
        let mut drained = 0usize;
        for task in &queued {
            if self.dispatch_delegation_task(&task.task_id).await.is_ok() {
                drained += 1;
            }
        }
        drained
    }
    pub fn delegations_get(&self, params: &Value) -> Result<Value, AdminError> {
        self.souls
            .lock_unpoisoned("souls registry lock")
            .get_task(params, "owner")
    }

    pub fn delegations_list(&self, params: &Value) -> Result<Value, AdminError> {
        self.souls
            .lock_unpoisoned("souls registry lock")
            .list_tasks(params, "owner")
    }

    /// Records one shared user fact (owner socket only). Provenance is
    /// mandatory: origin soul is validated against the registry when given.
    pub fn user_memory_record(&self, params: &Value) -> Result<Value, AdminError> {
        let um = self
            .handle
            .user_memory()
            .clone()
            .ok_or_else(|| AdminError::server("user memory store unavailable"))?;
        let person_id = params
            .get("person_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AdminError::invalid_params("missing string param 'person_id'"))?
            .to_owned();
        let category = params
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("fact")
            .to_owned();
        if !crate::user_memory::USER_MEMORY_CATEGORIES.contains(&category.as_str()) {
            return Err(AdminError::invalid_params(format!(
                "unknown user memory category '{category}'"
            )));
        }
        let text = params
            .get("text")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AdminError::invalid_params("missing string param 'text'"))?
            .to_owned();
        let origin_soul_id = params
            .get("origin_soul_id")
            .and_then(Value::as_str)
            .unwrap_or(crate::souls::DEFAULT_SOUL_ID)
            .to_owned();
        if !self.soul_routable_known(&origin_soul_id) {
            return Err(AdminError::new(
                crate::souls::ERR_SOUL_NOT_FOUND,
                format!("soul not found: {origin_soul_id}"),
            ));
        }
        um.record(&crate::user_memory::UserFact {
            person_id,
            category,
            key: params
                .get("key")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            text,
            origin_soul_id,
            source_event_id: params.get("source_event_id").and_then(Value::as_u64),
            created_ms: params
                .get("created_ms")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| self.handle.clock().now().as_millis()),
        })
        .map_err(AdminError::server)?;
        Ok(json!({ "ok": true }))
    }

    /// Lists current shared user facts for a person (owner socket only).
    pub fn user_memory_list(&self, params: &Value) -> Result<Value, AdminError> {
        let um = self
            .handle
            .user_memory()
            .clone()
            .ok_or_else(|| AdminError::server("user memory store unavailable"))?;
        let person_id = params
            .get("person_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let categories: Option<Vec<String>> =
            params.get("categories").and_then(Value::as_array).map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            });
        let facts = um.all_facts(person_id, categories.as_deref());
        Ok(json!({ "facts": facts }))
    }

    /// Spawns the bounded completion watcher for a dispatched delegation: it
    /// scans receiver events past `baseline` and persists the deterministic
    /// `result_summary` on completion/failure (restart reconciles leftovers
    /// to `unknown`, as before).
    fn spawn_delegation_watcher(&self, task_id: &str, receiver: &str, baseline: usize) {
        let souls = Arc::clone(&self.souls);
        let handle = self.handle.clone();
        let clock = Arc::clone(self.handle.clock());
        let timeout_ms = self
            .config_snapshot()
            .runtime
            .model_timeout_ms
            .max(15_000)
            .saturating_mul(2);
        let task_id = task_id.to_owned();
        let receiver = receiver.to_owned();
        tokio::spawn(async move {
            watch_delegation_completion(
                souls, handle, clock, task_id, receiver, baseline, timeout_ms,
            )
            .await;
        });
    }

    fn chat_places_path(&self) -> PathBuf {
        self.data_dir.join("chat_places.json")
    }

    fn load_chat_places(&self) -> ChatPlacesFile {
        match std::fs::read_to_string(self.chat_places_path()) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => ChatPlacesFile::default(),
        }
    }

    fn save_chat_places(&self, file: &ChatPlacesFile) -> Result<(), AdminError> {
        use std::io::Write as _;
        let path = self.chat_places_path();
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(file)
            .map_err(|e| AdminError::server(format!("chat places serialize failed: {e}")))?;
        {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&tmp)
                .map_err(|e| AdminError::server(format!("chat places open failed: {e}")))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
            }
            writeln!(f, "{text}")
                .map_err(|e| AdminError::server(format!("chat places write failed: {e}")))?;
            f.flush()
                .map_err(|e| AdminError::server(format!("chat places flush failed: {e}")))?;
        }
        std::fs::rename(&tmp, &path)
            .map_err(|e| AdminError::server(format!("chat places rename failed: {e}")))?;
        Ok(())
    }

    async fn soul_events(&self, soul_id: &str) -> Result<Vec<EventRecord>, AdminError> {
        let events = if soul_id == crate::souls::DEFAULT_SOUL_ID {
            self.handle.read_events().await
        } else {
            self.handle.read_events_for_soul(Some(soul_id)).await
        };
        events.map_err(|e| AdminError::server(e.to_string()))
    }

    /// Lists chat places (sessions) for a soul, merging event-derived activity
    /// with place metadata; tombstoned places are excluded.
    pub async fn chat_places_list(&self, soul_id: &str) -> Result<Value, AdminError> {
        self.require_soul_known(Some(soul_id))?;
        let events = self.soul_events(soul_id).await?;
        let mut activity: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();
        for ev in &events {
            let place = ev.place.as_str().to_owned();
            let entry = activity.entry(place).or_default();
            if entry.1 == 0 {
                entry.1 = ev.timestamp_ms.as_millis();
            }
            entry.2 = entry.2.max(ev.timestamp_ms.as_millis());
            let is_message = ev.kind == EventKind::Percept
                || matches!(&ev.detail, Some(EventDetail::Action { capability_id, .. }) if capability_id.as_str() == "chat.speak");
            if is_message {
                entry.0 += 1;
            }
        }
        let file = self.load_chat_places();
        let mut place_ids: BTreeSet<String> = activity.keys().cloned().collect();
        for meta in file.places.values() {
            if meta.soul_id == soul_id && !meta.deleted {
                place_ids.insert(meta.place_id.clone());
            }
        }
        let mut places: Vec<Value> = Vec::new();
        for place_id in place_ids {
            let meta = file.places.get(&chat_place_key(soul_id, &place_id));
            if meta.is_some_and(|m| m.deleted) {
                continue;
            }
            let (count, first_ms, last_ms) = activity.get(&place_id).copied().unwrap_or_default();
            places.push(json!({
                "place_id": place_id,
                "title": meta.map_or_else(|| place_id.clone(), |m| m.title.clone()),
                "created_at_ms": meta.map_or(first_ms, |m| m.created_at_ms),
                "updated_at_ms": meta.map_or(last_ms, |m| m.updated_at_ms),
                "last_activity_ms": last_ms,
                "message_count": count,
                "explicit": meta.is_some(),
            }));
        }
        Ok(json!({ "soul_id": soul_id, "places": places }))
    }

    /// Creates (idempotently) a chat place for a soul. The place becomes
    /// explicit in listings even before its first message.
    pub fn chat_places_create(
        &self,
        soul_id: &str,
        place_id: &str,
        title: Option<&str>,
    ) -> Result<Value, AdminError> {
        self.require_soul_known(Some(soul_id))?;
        if !valid_chat_place_id(place_id) {
            return Err(AdminError::invalid_params(format!(
                "invalid place_id '{place_id}'"
            )));
        }
        let title = title.unwrap_or(place_id);
        if !valid_chat_title(title) {
            return Err(AdminError::invalid_params("invalid place title"));
        }
        let now_ms = self.handle.clock().now().as_millis();
        let mut file = self.load_chat_places();
        let key = chat_place_key(soul_id, place_id);
        if let Some(existing) = file.places.get_mut(&key) {
            if !existing.deleted {
                return Ok(chat_place_view(existing));
            }
            existing.deleted = false;
            existing.title = title.to_owned();
            existing.updated_at_ms = now_ms;
            let view = chat_place_view(existing);
            self.save_chat_places(&file)?;
            return Ok(view);
        }
        let meta = ChatPlaceMeta {
            soul_id: soul_id.to_owned(),
            place_id: place_id.to_owned(),
            title: title.to_owned(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            deleted: false,
        };
        let view = chat_place_view(&meta);
        file.places.insert(key, meta);
        self.save_chat_places(&file)?;
        Ok(view)
    }

    /// Renames a chat place (creating its metadata entry if event-derived only).
    pub fn chat_places_rename(
        &self,
        soul_id: &str,
        place_id: &str,
        title: &str,
    ) -> Result<Value, AdminError> {
        self.require_soul_known(Some(soul_id))?;
        if !valid_chat_place_id(place_id) {
            return Err(AdminError::invalid_params(format!(
                "invalid place_id '{place_id}'"
            )));
        }
        if !valid_chat_title(title) {
            return Err(AdminError::invalid_params("invalid place title"));
        }
        let now_ms = self.handle.clock().now().as_millis();
        let mut file = self.load_chat_places();
        let key = chat_place_key(soul_id, place_id);
        let meta = file.places.entry(key).or_insert_with(|| ChatPlaceMeta {
            soul_id: soul_id.to_owned(),
            place_id: place_id.to_owned(),
            title: title.to_owned(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            deleted: false,
        });
        meta.title = title.to_owned();
        meta.deleted = false;
        meta.updated_at_ms = now_ms;
        let view = chat_place_view(meta);
        self.save_chat_places(&file)?;
        Ok(view)
    }

    /// Tombstones a chat place: it leaves listings, but events remain auditable
    /// and `chat_history` stays readable.
    pub fn chat_places_delete(&self, soul_id: &str, place_id: &str) -> Result<Value, AdminError> {
        self.require_soul_known(Some(soul_id))?;
        if !valid_chat_place_id(place_id) {
            return Err(AdminError::invalid_params(format!(
                "invalid place_id '{place_id}'"
            )));
        }
        let now_ms = self.handle.clock().now().as_millis();
        let mut file = self.load_chat_places();
        let key = chat_place_key(soul_id, place_id);
        let meta = file.places.entry(key).or_insert_with(|| ChatPlaceMeta {
            soul_id: soul_id.to_owned(),
            place_id: place_id.to_owned(),
            title: place_id.to_owned(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            deleted: false,
        });
        meta.deleted = true;
        meta.updated_at_ms = now_ms;
        self.save_chat_places(&file)?;
        Ok(json!({ "soul_id": soul_id, "place_id": place_id, "deleted": true }))
    }

    /// Ordered chat history for one `(soul_id, place)`: percepts as `user`,
    /// `chat.speak` actions as `assistant`, everything else as `event`.
    pub async fn chat_history(
        &self,
        soul_id: &str,
        place: &str,
        from: usize,
        limit: usize,
    ) -> Result<Value, AdminError> {
        self.require_soul_known(Some(soul_id))?;
        if !valid_chat_place_id(place) {
            return Err(AdminError::invalid_params(format!(
                "invalid place '{place}'"
            )));
        }
        let events = self.soul_events(soul_id).await?;
        let filtered: Vec<&EventRecord> = events
            .iter()
            .filter(|ev| ev.place.as_str() == place)
            .collect();
        let total = filtered.len();
        let limit = if limit == 0 { 200 } else { limit.min(1000) };
        let messages: Vec<Value> = filtered
            .iter()
            .skip(from)
            .take(limit)
            .map(|ev| project_chat_event(ev))
            .collect();
        Ok(json!({
            "soul_id": soul_id,
            "place": place,
            "total": total,
            "from": from,
            "messages": messages,
        }))
    }

    /// Stages an uploaded attachment blob into custody under scope `soul_id`
    /// and returns its handle metadata. MIME is validated against the
    /// pass-through allowlist; the returned `mime_type` is sniffed from bytes
    /// when recognizable.
    pub fn chat_attachment_stage(
        &self,
        soul_id: &str,
        bytes: &[u8],
        mime_type: &str,
    ) -> Result<Value, AdminError> {
        self.require_soul_known(Some(soul_id))?;
        let Some(slot) = crate::attachments::upload_modality_slot_for_mime(mime_type) else {
            return Err(AdminError::invalid_params(format!(
                "unsupported attachment mime_type '{mime_type}'"
            )));
        };
        if bytes.is_empty() || bytes.len() > crate::attachments::MAX_UPLOAD_ATTACHMENT_BYTES {
            return Err(AdminError::invalid_params(format!(
                "attachment size {} out of bounds (max {})",
                bytes.len(),
                crate::attachments::MAX_UPLOAD_ATTACHMENT_BYTES
            )));
        }
        let store =
            crate::attachments::attachment_store_for_root(&self.data_dir).ok_or_else(|| {
                AdminError::server("attachment custody store unavailable for this data dir")
            })?;
        let now = self.handle.clock().now();
        let mut guard = store.lock_unpoisoned("attachment store lock");
        let handle = if bytes.len() <= monoharness_protocol::MAX_INLINE_ATTACHMENT_BYTES {
            guard.ingest_inline_bytes(soul_id, &self.owner_actor, None, slot, bytes, now)
        } else {
            let params = monoharness_protocol::BlobPutParams {
                headers: monoharness_protocol::Waist2Headers::new(format!("chat-upload-{soul_id}")),
                sha256: crate::attachments::sha256_hex(bytes),
                byte_len: bytes.len() as u64,
                inline_bytes: Some(OpaquePayload::from_bytes(bytes.to_vec())),
            };
            let staged = guard
                .put_staged_blob(Some(soul_id), params, now)
                .map_err(|e| AdminError::server(e.to_string()))?;
            guard.promote_staged_blob(
                &staged.blob_ref,
                soul_id,
                &self.owner_actor,
                None,
                slot,
                now,
            )
        }
        .map_err(|e| AdminError::server(e.to_string()))?;
        let slot_name = match handle.modality_slot {
            monoharness_protocol::ModalitySlot::Image => "image",
            monoharness_protocol::ModalitySlot::AudioVoice => "audio_voice",
            monoharness_protocol::ModalitySlot::Video => "video",
            monoharness_protocol::ModalitySlot::SensorBlob => "sensor_blob",
        };
        Ok(json!({
            "handle_id": handle.handle_id,
            "modality_slot": slot_name,
            "mime_type": crate::attachments::sniff_attachment_mime(bytes).unwrap_or(mime_type),
            "byte_len": handle.byte_len,
            "expires_at_ms": handle.expires_at_ms.as_millis(),
        }))
    }

    /// Submits one chat turn carrying custody attachment handles (resolved in
    /// `soul_id` scope, owner scope as fallback). Unknown handles refuse.
    pub async fn chat_turn_submit(
        &self,
        soul_id: &str,
        place: &str,
        text: &str,
        attachment_handle_ids: &[String],
    ) -> Result<Value, AdminError> {
        self.chat_turn_submit_inner(soul_id, place, text, attachment_handle_ids, None)
            .await
    }

    /// Submits or resumes a client-correlated conversation turn.
    pub async fn chat_turn_submit_with_id(
        &self,
        soul_id: &str,
        place: &str,
        text: &str,
        attachment_handle_ids: &[String],
        turn_id: &str,
    ) -> Result<Value, AdminError> {
        if !turn_id.starts_with("turn-")
            || turn_id.len() > 128
            || !turn_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(AdminError::invalid_params("invalid turn identifier"));
        }
        self.chat_turn_submit_inner(soul_id, place, text, attachment_handle_ids, Some(turn_id))
            .await
    }

    async fn chat_turn_submit_inner(
        &self,
        soul_id: &str,
        place: &str,
        text: &str,
        attachment_handle_ids: &[String],
        turn_id: Option<&str>,
    ) -> Result<Value, AdminError> {
        self.require_soul_known(Some(soul_id))?;
        if !valid_chat_place_id(place) {
            return Err(AdminError::invalid_params(format!(
                "invalid place '{place}'"
            )));
        }
        let mut handles = Vec::new();
        if !attachment_handle_ids.is_empty() {
            let store =
                crate::attachments::attachment_store_for_root(&self.data_dir).ok_or_else(|| {
                    AdminError::server("attachment custody store unavailable for this data dir")
                })?;
            let guard = store.lock_unpoisoned("attachment store lock");
            for id in attachment_handle_ids {
                // Deterministic carry-over (Wave 5.1): web uploads live in the
                // `web` custody scope and every permanent handle embeds its
                // scope (`att:<scope>:<hex>`), so try soul, owner, `web`, and
                // the embedded scope regardless of marker-scope resolution.
                let mut scopes: Vec<String> = vec![
                    soul_id.to_owned(),
                    self.owner_actor.as_str().to_owned(),
                    "web".to_owned(),
                ];
                if let Some(embedded) = id
                    .strip_prefix("att:")
                    .and_then(|rest| rest.split_once(':'))
                    .map(|(scope, _)| scope.to_owned())
                    && !scopes.iter().any(|sc| sc == &embedded)
                {
                    scopes.push(embedded);
                }
                let mut found = None;
                for scope in &scopes {
                    if let Ok(h) = guard.handle_for_scope_id(scope, id) {
                        found = Some(h);
                        break;
                    }
                }
                match found {
                    Some(h) => handles.push(h),
                    None => {
                        self.runlog.warn(
                            "attachments",
                            &format!(
                                "chat_turn_submit unknown attachment handle '{id}' soul='{soul_id}' tried scopes={scopes:?}"
                            ),
                        );
                        return Err(AdminError::invalid_params(format!(
                            "unknown attachment handle '{id}' for soul '{soul_id}'"
                        )));
                    }
                }
            }
        }
        let actor = self.owner_actor.clone();
        let target = ActorId::new(soul_id);
        let now = self.handle.clock().now();
        let mut percept = Percept::minimal(
            actor.clone(),
            PlaceId::new(place),
            Audience::new([actor.clone(), target.clone()]),
            now,
            OpaquePayload::from_bytes(text.as_bytes()),
        );
        percept.taint = Taint::Trusted;
        percept.addressees = vec![target];
        percept.length = Some(text.len() as u64);
        percept.attachments = handles;
        percept.correlation_id = turn_id.map(monoharness_protocol::CorrelationId::new);
        self.turn_submit_percept_to_soul(percept, soul_id).await
    }

    pub fn delegations_cancel(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .cancel_task(params, "owner", now_ms)
    }

    /// Lists active and recent surface-agnostic interactions (never containing secrets).
    #[must_use]
    pub fn interactions_list(&self) -> Value {
        json!({ "interactions": self.interactions.list() })
    }

    /// Submits a user response to an open interaction (`SecretInput`, `Form`, or `LiveStatus`).
    ///
    /// For `SecretInput`, writes directly to `secrets.toml` (`0600`) and stores zero secret bytes.
    pub async fn interactions_submit(&self, params: &Value) -> Result<Value, AdminError> {
        let id = params
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AdminError::invalid_params("missing string param 'id'"))?;
        let Some(session) = self.interactions.get(id) else {
            return Err(AdminError::invalid_params(format!(
                "unknown interaction '{id}'"
            )));
        };
        if !session.state.is_open() {
            return Err(AdminError::invalid_params(format!(
                "interaction '{id}' is already closed"
            )));
        }
        if let Some(sid) = params.get("soul_id").and_then(Value::as_str) {
            if !self.soul_routable_known(sid) {
                return Err(AdminError::new(
                    crate::souls::ERR_SOUL_NOT_FOUND,
                    format!("soul not found: {sid}"),
                ));
            }
            let session_soul = session
                .soul_id
                .as_deref()
                .unwrap_or(crate::souls::DEFAULT_SOUL_ID);
            if sid != session_soul {
                return Err(AdminError::new(
                    crate::souls::ERR_SOUL_FORBIDDEN,
                    format!("interaction '{id}' belongs to soul '{session_soul}'"),
                ));
            }
        }
        let now_ms = self.handle.clock().now().as_millis();
        match &session.kind {
            crate::interactions::InteractionKind::SecretInput { section, key, .. } => {
                let raw_val = params
                    .get("value")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        AdminError::invalid_params("missing non-empty secret 'value'")
                    })?;
                if section == "provider" {
                    self.secrets_set(key, raw_val).await?;
                } else {
                    self.secrets_set_named(section, key, Some(raw_val))?;
                }
                let updated = self
                    .interactions
                    .complete(id, format!("Saved secret '{key}' (redacted)"), None, now_ms)
                    .ok_or_else(|| AdminError::server("failed to finalize interaction"))?;
                if let Some(pid) = session.auto_start_plugin.as_deref() {
                    let _ = self.plugins_start(pid).await;
                }
                Ok(json!({ "ok": true, "interaction": updated }))
            }
            crate::interactions::InteractionKind::Form { .. } => {
                let values = params
                    .get("values")
                    .cloned()
                    .or_else(|| params.get("value").cloned())
                    .unwrap_or(Value::Null);
                let updated = self
                    .interactions
                    .complete(id, "Form submitted", Some(values), now_ms)
                    .ok_or_else(|| AdminError::server("failed to finalize interaction"))?;
                Ok(json!({ "ok": true, "interaction": updated }))
            }
            crate::interactions::InteractionKind::LiveStatus { .. } => {
                let confirmed = params
                    .get("confirmed")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let updated = if confirmed {
                    self.interactions.complete(
                        id,
                        "Confirmed by owner",
                        Some(json!({ "confirmed": true })),
                        now_ms,
                    )
                } else {
                    self.interactions.cancel(id, now_ms)
                }
                .ok_or_else(|| AdminError::server("failed to finalize interaction"))?;
                Ok(json!({ "ok": true, "interaction": updated }))
            }
            crate::interactions::InteractionKind::QrOrCode { .. }
            | crate::interactions::InteractionKind::OAuthLink { .. } => {
                Err(AdminError::invalid_params(
                    "streaming QR/OAuth interactions complete automatically or via interactions.cancel",
                ))
            }
        }
    }

    /// Cancels an active interaction and terminates any attached plugin setup subprocess.
    pub fn interactions_cancel(&self, id: &str) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        let Some(updated) = self.interactions.cancel(id, now_ms) else {
            return Err(AdminError::invalid_params(format!(
                "unknown interaction '{id}'"
            )));
        };
        Ok(json!({ "ok": true, "interaction": updated }))
    }

    /// Lists custom `SKILL.md` skills, plugin-bundled skills, and learned `SkillBook` procedures/lessons.
    pub async fn skills_list(&self, soul_id: Option<&str>) -> Result<Value, AdminError> {
        let sid = soul_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::souls::DEFAULT_SOUL_ID);
        let custom_skills = crate::skills::list_custom_skills(&self.data_dir, Some(sid));
        let plugins = self
            .config
            .lock_unpoisoned("owner config lock")
            .plugins
            .clone();
        let plugin_skills = crate::skills::list_plugin_skills(&self.data_dir, &plugins);
        let learned_skills = self
            .handle
            .learned_skills_list_for_soul(Some(sid))
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        Ok(json!({
            "custom_skills": custom_skills,
            "plugin_skills": plugin_skills,
            "learned_skills": learned_skills,
        }))
    }

    /// Reads full `SKILL.md` / SOP content across custom, plugin-bundled, and learned layers.
    pub async fn skills_read(
        &self,
        slug: &str,
        soul_id: Option<&str>,
    ) -> Result<crate::skills::SkillEntry, AdminError> {
        let sid = soul_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::souls::DEFAULT_SOUL_ID);
        let plugins = self
            .config
            .lock_unpoisoned("owner config lock")
            .plugins
            .clone();
        let learned = self
            .handle
            .learned_skills_list_for_soul(Some(sid))
            .await
            .unwrap_or_default();
        crate::skills::resolve_skill_for_read(&self.data_dir, &plugins, &learned, slug, Some(sid))
    }

    /// Creates a new `<data_dir>/[souls/<id>/]skills/<slug>/SKILL.md` entry.
    pub fn skills_create(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        let skill = crate::skills::upsert_custom_skill(&self.data_dir, None, params, true, now_ms)?;
        Ok(json!({ "ok": true, "skill": skill }))
    }

    /// Updates a custom `SKILL.md` entry OR toggles a plugin-bundled skill's enabled override.
    pub fn skills_update(&self, slug: &str, params: &Value) -> Result<Value, AdminError> {
        let source = params
            .get("source")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let plugins = self
            .config
            .lock_unpoisoned("owner config lock")
            .plugins
            .clone();
        if source == "plugin" {
            let enabled = params
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| AdminError::invalid_params("missing bool field 'enabled'"))?;
            let plugin_id = params.get("plugin_id").and_then(Value::as_str);
            crate::skills::set_plugin_skill_enabled(&self.data_dir, plugin_id, slug, enabled)?;
            let updated = crate::skills::list_plugin_skills(&self.data_dir, &plugins)
                .into_iter()
                .find(|s| {
                    s.slug == slug
                        && plugin_id.is_none_or(|pid| s.plugin_id.as_deref() == Some(pid))
                })
                .ok_or_else(|| {
                    AdminError::invalid_params(format!("plugin skill '{slug}' not found"))
                })?;
            return Ok(json!({ "ok": true, "skill": updated }));
        }
        let now_ms = self.handle.clock().now().as_millis();
        match crate::skills::upsert_custom_skill(&self.data_dir, Some(slug), params, false, now_ms)
        {
            Ok(skill) => Ok(json!({ "ok": true, "skill": skill })),
            Err(err) => {
                // Wave 5 N1: the toggle may omit scope/soul_id while the skill lives
                // in another scope — resolve it anywhere and retry the upsert there.
                if let Some(enabled) = params.get("enabled").and_then(Value::as_bool)
                    && let Some(existing) =
                        crate::skills::find_custom_skill_any_scope(&self.data_dir, slug)
                {
                    let mut retry = params.clone();
                    if let Some(obj) = retry.as_object_mut() {
                        obj.insert("scope".to_owned(), json!(existing.scope.clone()));
                        obj.insert("enabled".to_owned(), json!(enabled));
                        if !obj.contains_key("name") {
                            obj.insert("name".to_owned(), json!(existing.name.clone()));
                        }
                    }
                    return crate::skills::upsert_custom_skill(
                        &self.data_dir,
                        Some(slug),
                        &retry,
                        false,
                        now_ms,
                    )
                    .map(|skill| json!({ "ok": true, "skill": skill }));
                }
                // If no custom skill matched and only `enabled` toggle was passed, check plugin skills.
                if let Some(enabled) = params.get("enabled").and_then(Value::as_bool) {
                    let plugin_matches: Vec<_> =
                        crate::skills::list_plugin_skills(&self.data_dir, &plugins)
                            .into_iter()
                            .filter(|s| s.slug == slug)
                            .collect();
                    if let Some(ps) = plugin_matches.first() {
                        crate::skills::set_plugin_skill_enabled(
                            &self.data_dir,
                            ps.plugin_id.as_deref(),
                            slug,
                            enabled,
                        )?;
                        let mut updated = ps.clone();
                        updated.enabled = enabled;
                        return Ok(json!({ "ok": true, "skill": updated }));
                    }
                }
                Err(err)
            }
        }
    }

    /// Deletes a `SKILL.md` directory for `slug` under `scope`/`soul_id` (`"global"` by default).
    pub fn skills_delete(
        &self,
        slug: &str,
        scope: Option<&str>,
        soul_id: Option<&str>,
    ) -> Result<Value, AdminError> {
        match crate::skills::delete_custom_skill(&self.data_dir, slug, scope, soul_id) {
            Ok(()) => Ok(json!({ "ok": true, "deleted": slug })),
            Err(err) => {
                // Wave 5 N1: delete may omit scope/soul_id; resolve the skill in
                // whichever scope it was created and delete it there.
                if let Some(existing) =
                    crate::skills::find_custom_skill_any_scope(&self.data_dir, slug)
                {
                    crate::skills::delete_custom_skill(
                        &self.data_dir,
                        slug,
                        Some(&existing.scope),
                        None,
                    )?;
                    Ok(json!({ "ok": true, "deleted": slug }))
                } else {
                    Err(err)
                }
            }
        }
    }

    /// Promotes a learned `SkillBook` procedure or lesson into a persistent `SKILL.md` SOP.
    pub async fn skills_promote_learned(
        &self,
        id: &str,
        soul_id: Option<&str>,
        scope: Option<&str>,
    ) -> Result<Value, AdminError> {
        let sid = soul_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::souls::DEFAULT_SOUL_ID);
        let learned = self
            .handle
            .learned_skills_list_for_soul(Some(sid))
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        let proc_match = format!("proc:{id}");
        let lesson_match = format!("lesson:{id}");
        let Some(item) = learned
            .into_iter()
            .find(|l| l.id == id || l.id == proc_match || l.id == lesson_match)
        else {
            return Err(AdminError::invalid_params(format!(
                "learned skill '{id}' not found"
            )));
        };
        let target_scope = scope
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("global");
        let payload = crate::skills::learned_skill_to_upsert_json(&item, target_scope);
        let now_ms = self.handle.clock().now().as_millis();
        let skill =
            crate::skills::upsert_custom_skill(&self.data_dir, None, &payload, false, now_ms)?;
        Ok(json!({ "ok": true, "skill": skill }))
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
    /// model route with reasoning disabled (`ReasoningEffort::Off`, `ResponseSchemaMode::None`).
    /// Returns `None` when running offline/scripted or if the provider call fails so callers
    /// can safely retain deterministic heuristic titles with 0 extra latency on user turns.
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
        // Wave 5 (#4): auto-titles run on every non-mock provider dialect, including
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
        let mut req = monoharness_reason::ModelRequest::text(
            monoharness_protocol::EventId::new(0),
            ModelPurpose::Classify,
            model.clone(),
            "Write a short, descriptive 2-to-5 word topic title for this chat in the same language as the user message. Output ONLY the plain title text with no quotes, markdown, or trailing punctuation.",
            prompt,
        );
        req.response_schema = monoharness_reason::ResponseSchemaMode::None;
        req.reasoning_effort = Some(monoharness_reason::ReasoningEffort::Off);
        req.max_output_tokens = Some(256);
        req.temperature = Some(0.2);
        req.timeout_ms = 20_000;

        let invoke_once = |r: &monoharness_reason::ModelRequest| -> Option<String> {
            match provider.invoke(r) {
                Ok(res) => sanitize_generated_short_title(&res.raw_text),
                Err(err) => {
                    self.runlog.warn(
                        "title",
                        &format!(
                            "generate_short_title invoke failed soul={sid} model={model} class={:?} error={}",
                            err.class, err.detail
                        ),
                    );
                    None
                }
            }
        };

        if let Some(title) = invoke_once(&req) {
            return Some(title);
        }
        // Fallback retry without forcing `reasoning_effort = off` and with a
        // wider token ceiling for thinking/reasoning relays that reject `off`
        // or spend tokens before emitting the short topic title.
        req.reasoning_effort = None;
        req.max_output_tokens = Some(512);
        let title = invoke_once(&req);
        if title.is_none() {
            self.runlog.warn(
                "title",
                &format!("generate_short_title empty title after retry soul={sid} model={model}"),
            );
        }
        title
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

    /// Pending approvals, maintained incrementally: an idle poll only asks the store for events
    /// after the cursor (O(new events)); the log is replayed in full only when a new event
    /// can change the approval projection (hold, verdict, receipt, expectation, forget).
    pub async fn approvals_pending(
        &self,
    ) -> Result<Vec<crate::governance::PendingApprovalEntry>, AdminError> {
        use monoharness_core::EventKind;
        use std::sync::atomic::Ordering;
        let mut cache = self.approvals.lock().await;
        let mut stale = cache.last_id.is_none();
        if let Some(after) = cache.last_id {
            match self.handle.read_events_after(after).await {
                Ok(new) => {
                    if let Some(last) = new.last() {
                        stale = new.iter().any(|e| {
                            matches!(
                                e.kind,
                                EventKind::HardForget
                                    | EventKind::Action
                                    | EventKind::DoorVerdict
                                    | EventKind::Receipt
                                    | EventKind::ExpectationChanged
                            )
                        });
                        cache.last_id = Some(last.id);
                    }
                }
                Err(_) => stale = true,
            }
        }
        if stale {
            self.approvals_full_replays.fetch_add(1, Ordering::Relaxed);
            let events = self
                .handle
                .read_events()
                .await
                .map_err(|e| AdminError::server(e.to_string()))?;
            let cfg = self.config_snapshot();
            let secrets = crate::secrets::load_approval_secrets(Some(&self.secrets_path), |k| {
                std::env::var(k).ok()
            })
            .map_err(|e| AdminError::server(e.to_string()))?;
            let mac_key = crate::secrets::resolve_approval_mac_key(&secrets);
            let b2p = self.body_to_plugin_map();
            let (soul_id, soul_name) = self.approval_soul_identity(crate::souls::DEFAULT_SOUL_ID);
            cache.entries = crate::governance::pending_approvals_with_router_for_soul(
                &events,
                &self.owner_actor,
                &crate::governance::build_valve_config(&cfg),
                mac_key,
                Some(self.handle.router()),
                &b2p,
                &soul_id,
                &soul_name,
            );
            cache.last_id = events.last().map(|e| e.id);
        } else if !cache.entries.is_empty() {
            let b2p = self.body_to_plugin_map();
            let router = self.handle.router();
            let (soul_id, soul_name) = self.approval_soul_identity(crate::souls::DEFAULT_SOUL_ID);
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
        self.supervisor
            .list()
            .into_iter()
            .filter_map(|info| info.body_id.map(|bid| (bid, info.id)))
            .collect()
    }

    /// Number of full event-log replays done for `approvals.list` (test hook).
    #[must_use]
    pub fn approvals_full_replays(&self) -> usize {
        self.approvals_full_replays
            .load(std::sync::atomic::Ordering::Relaxed)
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

    /// Invokes a live Waist-2 body capability via `action/execute` with `owner_actor` in
    /// `audience`, awaiting the settled [`monoharness_protocol::Receipt`] under a bounded
    /// timeout. Fails closed with [`ERR_CAPABILITY_UNAVAILABLE`] (`-32004`) when no
    /// connected body advertises `capability_id`.
    pub async fn invoke_body_capability(
        &self,
        capability_id: &str,
        payload: Value,
        soul_id: Option<&str>,
    ) -> Result<monoharness_protocol::Receipt, AdminError> {
        let audience = Audience::new([self.owner_actor.clone()]);
        match self
            .handle
            .router()
            .invoke_capability(capability_id, payload, audience, soul_id)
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
            "provider": cfg.model.provider.as_str(),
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

    fn cache_dir(&self) -> PathBuf {
        self.data_dir.join("cache").join("models")
    }

    /// `(input, output)` USD per million tokens for `provider`/`model`: the user's
    /// `[model.prices]` entry, else the discovery cache.
    fn price_of(&self, cfg: &GatewayConfig, provider: &str, model: &str) -> Option<(f64, f64)> {
        if let Some(p) = cfg.model.price_for(provider, model) {
            return Some((p.input_per_mtok, p.output_per_mtok));
        }
        let list = discovery::read_cache(&self.cache_dir(), provider)?;
        let m = list.models.iter().find(|m| m.id == model)?;
        Some((m.price_in_per_mtok?, m.price_out_per_mtok?))
    }

    /// USD cost of one model call priced from the `[model.prices]` entry or the discovery cache
    /// (`input_tokens` includes cached tokens). `None` when no price is known: never estimated.
    #[must_use]
    pub fn call_cost_usd(
        &self,
        provider: &str,
        model: &str,
        input_tokens: u64,
        output_tokens: u64,
    ) -> Option<f64> {
        let cfg = self.config.lock_unpoisoned("owner config lock").clone();
        let (price_in, price_out) = self.price_of(&cfg, provider, model)?;
        Some(input_tokens as f64 / 1e6 * price_in + output_tokens as f64 / 1e6 * price_out)
    }

    /// Today's cost in USD and the per-row costs, or `None` while any price is unknown
    /// (including the active model's): the status bar then hides the cost.
    fn cost_today(&self) -> (Option<f64>, Vec<Option<f64>>) {
        let cfg = self.config.lock_unpoisoned("owner config lock").clone();
        let rows = self
            .handle
            .budget()
            .usage_snapshot(self.handle.clock().now());
        let label = self.handle.live_model().label_for(ModelPurpose::Reason);
        let (_, model) = self.handle.live_model().route_for(ModelPurpose::Reason);
        let active = self.price_of(&cfg, &label, &model);
        let per_row: Vec<Option<f64>> = rows
            .iter()
            .map(|r| {
                self.price_of(&cfg, &r.provider, &r.model).map(|(pi, po)| {
                    r.counts.input_tokens as f64 / 1e6 * pi
                        + r.counts.output_tokens as f64 / 1e6 * po
                })
            })
            .collect();
        let total = if active.is_some() && per_row.iter().all(Option::is_some) {
            Some(per_row.iter().flatten().sum())
        } else {
            None
        };
        (total, per_row)
    }

    /// `usage.get`: `{day_utc, budget:{used,limit,left}, cost_usd, purposes:[{purpose,
    /// provider, model, calls, input_tokens, output_tokens, cost_usd}]}` for today (UTC).
    /// `usage.get` with additive `soul_id`: an extra soul reports its own per-soul budget
    /// and usage rows (cost is computed with the gateway price table).
    pub fn usage_get_soul(&self, soul_id: Option<&str>) -> Result<Value, AdminError> {
        self.require_soul_known(soul_id)?;
        let sid = match soul_id {
            None | Some(crate::souls::DEFAULT_SOUL_ID) => return Ok(self.usage_get()),
            Some(s) => s,
        };
        let now = self.handle.clock().now();
        let tracker = self.handle.budget_for_soul(Some(sid));
        let (used, limit) = tracker.snapshot(now);
        let cfg = self.config_snapshot();
        let rows = tracker.usage_snapshot(now);
        let mut total = Some(0.0_f64);
        let purposes: Vec<Value> = rows
            .iter()
            .map(|r| {
                let cost = self.price_of(&cfg, &r.provider, &r.model).map(|(pi, po)| {
                    r.counts.input_tokens as f64 / 1e6 * pi
                        + r.counts.output_tokens as f64 / 1e6 * po
                });
                total = match (total, cost) {
                    (Some(t), Some(c)) => Some(t + c),
                    _ => None,
                };
                json!({
                    "purpose": r.purpose,
                    "provider": r.provider,
                    "model": r.model,
                    "calls": r.counts.calls,
                    "input_tokens": r.counts.input_tokens,
                    "output_tokens": r.counts.output_tokens,
                    "cost_usd": cost,
                })
            })
            .collect();
        Ok(json!({
            "day_utc": now.as_millis() / 86_400_000,
            "budget": { "used": used, "limit": limit, "left": limit.saturating_sub(used) },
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
                    "calls": r.counts.calls,
                    "input_tokens": r.counts.input_tokens,
                    "output_tokens": r.counts.output_tokens,
                    "cost_usd": cost,
                })
            })
            .collect();
        json!({
            "day_utc": now.as_millis() / 86_400_000,
            "budget": { "used": used, "limit": limit, "left": limit.saturating_sub(used) },
            "cost_usd": total,
            "purposes": purposes,
        })
    }

    fn load_secrets(&self) -> Result<ProviderSecrets, AdminError> {
        crate::secrets::load_provider_secrets(Some(&self.secrets_path), |n| std::env::var(n).ok())
            .map_err(|e| AdminError::server(format!("failed to load secrets: {e}")))
    }

    fn catalog_entry(provider: &str) -> Result<&'static CatalogEntry, AdminError> {
        catalog::find(provider)
            .ok_or_else(|| AdminError::invalid_params(format!("unknown provider '{provider}'")))
    }

    /// Base URL override from `[model.provider_options]`, only for the configured provider.
    fn base_override(&self, id: &str) -> Option<String> {
        let cfg = self.config.lock_unpoisoned("owner config lock");
        (cfg.model.catalog_provider.as_deref() == Some(id))
            .then(|| cfg.model.provider_base_url.clone())
            .flatten()
    }

    fn provider_is_enabled_in_cfg(
        cfg: &GatewayConfig,
        entry: &CatalogEntry,
        is_custom: bool,
        key_set: bool,
    ) -> bool {
        let pcfg = cfg.provider_configs.get(&entry.id);
        let managed = pcfg.is_some_and(|p| p.managed) || entry.managed;
        if let Some(explicit) = pcfg.and_then(|p| p.enabled).or(entry.enabled) {
            return explicit;
        }
        cfg.enabled_providers.contains(&entry.id) || key_set || is_custom || managed
    }

    /// True when `[providers.<id>].managed = true` or `[providers.custom.<id>].managed = true`.
    #[must_use]
    pub fn is_provider_managed(&self, id: &str) -> bool {
        let cfg = self.config.lock_unpoisoned("owner config lock");
        cfg.provider_configs.get(id).is_some_and(|p| p.managed)
            || cfg.custom_providers.iter().any(|c| c.id == id && c.managed)
    }

    /// `true` when `entry` counts as logged in: it has its own key (secrets or env), or it is a
    /// keyless provider that is enabled/custom/managed.
    fn is_logged_in(&self, entry: &CatalogEntry, secrets: &ProviderSecrets) -> bool {
        if secrets
            .api_key_for(entry, |n| std::env::var(n).ok())
            .is_some()
        {
            return true;
        }
        if !entry.keyless {
            return false;
        }
        let cfg = self.config.lock_unpoisoned("owner config lock");
        let is_custom = cfg.custom_providers.iter().any(|c| c.id == entry.id);
        Self::provider_is_enabled_in_cfg(&cfg, entry, is_custom, false)
    }

    /// `providers.list`: `{current:{provider,model}, providers:[{id,label,display_name,keyless,key_set,
    /// key_source,logged_in,enabled,managed,custom,base_url,discovery,default_model,current}]}` from the
    /// catalog, the named custom providers and key state. Never returns key material.
    pub fn providers_list(&self) -> Result<Value, AdminError> {
        let secrets = self.load_secrets()?;
        let (current, model, custom_ids, cfg_snap) = {
            let cfg = self.config.lock_unpoisoned("owner config lock");
            (
                cfg.model.catalog_provider.clone(),
                cfg.model.model.clone(),
                cfg.custom_providers
                    .iter()
                    .map(|e| e.id.clone())
                    .collect::<Vec<_>>(),
                cfg.clone(),
            )
        };
        let mut all: Vec<&'static CatalogEntry> = catalog::entries().iter().collect();
        all.extend(custom_ids.iter().filter_map(|id| catalog::find(id)));
        let providers: Vec<Value> = all
            .into_iter()
            .map(|e| {
                let is_custom = custom_ids.contains(&e.id);
                let from_secrets = secrets.provider_keys.get(&e.id).is_some_and(|k| !k.is_empty());
                let from_env = e
                    .api_key_env
                    .iter()
                    .any(|n| std::env::var(n).is_ok_and(|v| !v.trim().is_empty()));
                let source = if from_secrets {
                    Some("secrets")
                } else if from_env {
                    Some("env")
                } else {
                    None
                };
                let key_set = source.is_some();
                let pcfg = cfg_snap.provider_configs.get(&e.id);
                let managed = pcfg.is_some_and(|p| p.managed) || e.managed;
                let enabled = Self::provider_is_enabled_in_cfg(&cfg_snap, e, is_custom, key_set);
                let display_name = pcfg
                    .and_then(|p| p.display_name.clone())
                    .or_else(|| e.display_name.clone());
                let label = display_name.clone().unwrap_or_else(|| e.label.clone());
                json!({
                    "id": e.id,
                    "label": label,
                    "display_name": display_name,
                    "keyless": e.keyless,
                    "key_set": key_set,
                    "key_source": source,
                    "logged_in": self.is_logged_in(e, &secrets),
                    "enabled": enabled,
                    "managed": managed,
                    "custom": is_custom,
                    "base_url": if is_custom { Value::String(e.base_url.clone()) } else { Value::Null },
                    "discovery": e.discovery != catalog::DiscoveryMode::None,
                    "default_model": e.default_model,
                    "current": current.as_deref() == Some(e.id.as_str()),
                })
            })
            .collect();
        Ok(json!({ "current": { "provider": current, "model": model }, "providers": providers }))
    }

    /// Toggles or sets `enabled` for a provider (`[providers.<id>].enabled` and `[providers].enabled`).
    pub async fn provider_toggle(
        &self,
        id: &str,
        explicit_enabled: Option<bool>,
    ) -> Result<Value, AdminError> {
        let _ = Self::catalog_entry(id)?;
        let (next_enabled, mut enabled_list, is_custom) = {
            let cfg = self.config.lock_unpoisoned("owner config lock");
            let secrets = self.load_secrets()?;
            let entry = Self::catalog_entry(id)?;
            let is_custom = cfg.custom_providers.iter().any(|c| c.id == id);
            let key_set = secrets
                .api_key_for(entry, |n| std::env::var(n).ok())
                .is_some();
            let cur = Self::provider_is_enabled_in_cfg(&cfg, entry, is_custom, key_set);
            let next = explicit_enabled.unwrap_or(!cur);
            (next, cfg.enabled_providers.clone(), is_custom)
        };
        if next_enabled {
            if !enabled_list.iter().any(|p| p == id) {
                enabled_list.push(id.to_owned());
            }
        } else {
            enabled_list.retain(|p| p != id);
        }
        let mut prov_patch = serde_json::Map::new();
        prov_patch.insert("enabled".to_owned(), json!(enabled_list));
        prov_patch.insert(id.to_owned(), json!({ "enabled": next_enabled }));
        if is_custom {
            prov_patch.insert(
                "custom".to_owned(),
                json!({ id: { "enabled": next_enabled } }),
            );
        }
        self.config_apply(&json!({ "providers": Value::Object(prov_patch) }))
            .await?;
        Ok(json!({ "ok": true, "id": id, "enabled": next_enabled }))
    }

    /// Updates mutable fields (`enabled`, `display_name`, `base_url`, `dialect`, `keyless`) on a provider.
    pub async fn provider_update(&self, id: &str, body: &Value) -> Result<Value, AdminError> {
        let _ = Self::catalog_entry(id)?;
        let (mut enabled_list, is_custom) = {
            let cfg = self.config.lock_unpoisoned("owner config lock");
            (
                cfg.enabled_providers.clone(),
                cfg.custom_providers.iter().any(|c| c.id == id),
            )
        };
        let mut entry_patch = serde_json::Map::new();
        let mut custom_patch = serde_json::Map::new();
        if let Some(en) = body.get("enabled").and_then(Value::as_bool) {
            entry_patch.insert("enabled".to_owned(), json!(en));
            custom_patch.insert("enabled".to_owned(), json!(en));
            if en {
                if !enabled_list.iter().any(|p| p == id) {
                    enabled_list.push(id.to_owned());
                }
            } else {
                enabled_list.retain(|p| p != id);
            }
        }
        if let Some(dn) = body.get("display_name") {
            match dn {
                Value::Null => {
                    entry_patch.insert("display_name".to_owned(), Value::Null);
                    custom_patch.insert("display_name".to_owned(), Value::Null);
                }
                Value::String(s) => {
                    let trimmed = s.trim();
                    let v = if trimmed.is_empty() {
                        Value::Null
                    } else {
                        Value::String(trimmed.to_owned())
                    };
                    entry_patch.insert("display_name".to_owned(), v.clone());
                    custom_patch.insert("display_name".to_owned(), v);
                }
                _ => {
                    return Err(AdminError::invalid_params(
                        "provider display_name must be a string or null",
                    ));
                }
            }
        }
        if is_custom {
            for k in ["base_url", "dialect", "keyless"] {
                if let Some(v) = body.get(k) {
                    custom_patch.insert(k.to_owned(), v.clone());
                }
            }
        }
        let mut prov_patch = serde_json::Map::new();
        prov_patch.insert("enabled".to_owned(), json!(enabled_list));
        if !entry_patch.is_empty() {
            prov_patch.insert(id.to_owned(), Value::Object(entry_patch));
        }
        if is_custom && !custom_patch.is_empty() {
            prov_patch.insert(
                "custom".to_owned(),
                json!({ id: Value::Object(custom_patch) }),
            );
        }
        self.config_apply(&json!({ "providers": Value::Object(prov_patch) }))
            .await?;
        if let Some(api_key) = body
            .get("api_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.secrets_set(id, api_key).await?;
        }
        let listed = self.providers_list()?;
        let row = listed
            .get("providers")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|p| p.get("id").and_then(Value::as_str) == Some(id))
            })
            .cloned()
            .unwrap_or_else(|| json!({ "id": id }));
        Ok(json!({ "ok": true, "provider": row }))
    }

    /// Creates a custom provider `[providers.custom.<id>]` and optionally stores its API key.
    pub async fn provider_create_custom(&self, body: &Value) -> Result<Value, AdminError> {
        let raw_name = body
            .get("name")
            .or_else(|| body.get("display_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let raw_id = body
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let id = match (raw_id, raw_name) {
            (Some(i), _) => i.to_owned(),
            (None, Some(n)) => {
                let slug: String = n
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() {
                            c.to_ascii_lowercase()
                        } else {
                            '-'
                        }
                    })
                    .collect();
                let slug = slug.trim_matches('-').to_owned();
                if slug.is_empty() {
                    return Err(AdminError::invalid_params("invalid custom provider name"));
                }
                slug
            }
            (None, None) => {
                return Err(AdminError::invalid_params(
                    "custom provider requires 'id' or 'name'",
                ));
            }
        };
        let Some(base_url) = body
            .get("base_url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err(AdminError::invalid_params(
                "custom provider requires non-empty 'base_url'",
            ));
        };
        let dialect = body
            .get("dialect")
            .and_then(Value::as_str)
            .unwrap_or("openai_chat");
        let keyless = body
            .get("keyless")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut custom_obj = serde_json::Map::new();
        custom_obj.insert("base_url".to_owned(), json!(base_url));
        custom_obj.insert("dialect".to_owned(), json!(dialect));
        custom_obj.insert("keyless".to_owned(), json!(keyless));
        custom_obj.insert("enabled".to_owned(), json!(true));
        if let Some(name) = raw_name {
            custom_obj.insert("display_name".to_owned(), json!(name));
        }
        self.config_apply(&json!({
            "providers": {
                "custom": { id.clone(): Value::Object(custom_obj) }
            }
        }))
        .await?;
        if let Some(api_key) = body
            .get("api_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.secrets_set(&id, api_key).await?;
        }
        let listed = self.providers_list()?;
        let row = listed
            .get("providers")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|p| p.get("id").and_then(Value::as_str) == Some(&id))
            })
            .cloned()
            .unwrap_or_else(|| json!({ "id": id }));
        Ok(row)
    }

    /// Removes a custom provider (or clears per-provider overrides on a catalog provider).
    pub async fn provider_delete(&self, id: &str) -> Result<Value, AdminError> {
        let is_custom = self
            .config
            .lock_unpoisoned("owner config lock")
            .custom_providers
            .iter()
            .any(|c| c.id == id);
        if !is_custom {
            return Err(AdminError::invalid_params(format!(
                "built-in provider '{id}' cannot be deleted; disable it instead"
            )));
        }
        let mut enabled_list = self
            .config
            .lock_unpoisoned("owner config lock")
            .enabled_providers
            .clone();
        enabled_list.retain(|p| p != id);
        self.config_apply(&json!({
            "providers": {
                "enabled": enabled_list,
                "custom": { id: Value::Null },
                id: Value::Null,
            }
        }))
        .await?;
        Ok(json!({ "ok": true, "id": id, "deleted": true }))
    }

    /// Returns all per-model preferences (`[models.preferences]`).
    #[must_use]
    pub fn models_preferences_get(&self) -> Value {
        let prefs = self
            .config
            .lock_unpoisoned("owner config lock")
            .model
            .preferences
            .clone();
        json!({ "preferences": prefs })
    }

    /// Updates per-model preferences (`[models.preferences."<provider>/<model_id>"]`).
    pub async fn models_preferences_put(&self, body: &Value) -> Result<Value, AdminError> {
        let prefs_obj = body
            .get("preferences")
            .and_then(Value::as_object)
            .or_else(|| body.as_object())
            .ok_or_else(|| {
                AdminError::invalid_params("models preferences payload must be a JSON object")
            })?;
        let mut patch_map = serde_json::Map::new();
        if let Some(key) = prefs_obj.get("key").and_then(Value::as_str) {
            let mut entry = serde_json::Map::new();
            if let Some(v) = prefs_obj.get("enabled_in_selector") {
                entry.insert("enabled_in_selector".to_owned(), v.clone());
            }
            if let Some(v) = prefs_obj.get("default_effort") {
                entry.insert("default_effort".to_owned(), v.clone());
            }
            patch_map.insert(key.to_owned(), Value::Object(entry));
        } else {
            for (k, v) in prefs_obj {
                patch_map.insert(k.clone(), v.clone());
            }
        }
        self.config_apply(&json!({
            "models": {
                "preferences": Value::Object(patch_map)
            }
        }))
        .await?;
        Ok(self.models_preferences_get())
    }

    fn enrich_models_efforts(mut models: Vec<discovery::ModelInfo>) -> Vec<discovery::ModelInfo> {
        for m in &mut models {
            if m.supported_efforts.is_none() {
                if m.supports_reasoning == Some(false) {
                    m.supported_efforts = Some(Vec::new());
                } else if m.supports_reasoning == Some(true) {
                    m.supported_efforts = Some(vec![
                        "off".to_owned(),
                        "minimal".to_owned(),
                        "low".to_owned(),
                        "medium".to_owned(),
                        "high".to_owned(),
                        "xhigh".to_owned(),
                        "max".to_owned(),
                    ]);
                }
            }
        }
        models
    }

    fn enrich_models_with_prefs(
        &self,
        provider_id: &str,
        models: Vec<discovery::ModelInfo>,
    ) -> Vec<Value> {
        let prefs = self
            .config
            .lock_unpoisoned("owner config lock")
            .model
            .preferences
            .clone();
        Self::enrich_models_efforts(models)
            .into_iter()
            .map(|m| {
                let key = format!("{provider_id}/{}", m.id);
                let pref = prefs.get(&key);
                let mut val = serde_json::to_value(&m).unwrap_or(Value::Null);
                if let Value::Object(ref mut obj) = val {
                    obj.insert("provider".to_owned(), json!(provider_id));
                    obj.insert("key".to_owned(), json!(key));
                    obj.insert(
                        "enabled_in_selector".to_owned(),
                        json!(pref.is_none_or(|p| p.enabled_in_selector)),
                    );
                    obj.insert(
                        "default_effort".to_owned(),
                        json!(pref.and_then(|p| p.default_effort.clone())),
                    );
                }
                val
            })
            .collect()
    }

    /// `models.discover` `{provider, refresh}`: `{provider, models:[ModelInfo], fetched_at_ms,
    /// stale, cached, error}`. Without `refresh` only the cache is read (instant, no network);
    /// with `refresh` the provider is asked (10 s timeout) and the cache rewritten, falling
    /// back to the cached list (`stale: true`) plus an `error` text when that fails.
    pub async fn models_discover(
        &self,
        provider: &str,
        refresh: bool,
    ) -> Result<Value, AdminError> {
        let entry = Self::catalog_entry(provider)?;
        let cache_dir = self.cache_dir();
        if !refresh {
            let list = discovery::read_cache(&cache_dir, &entry.id);
            return Ok(match list {
                Some(l) => json!({
                    "provider": entry.id,
                    "models": self.enrich_models_with_prefs(&entry.id, l.models),
                    "fetched_at_ms": l.fetched_at_ms,
                    "stale": false,
                    "cached": true,
                    "error": null,
                }),
                None => json!({
                    "provider": entry.id, "models": [], "fetched_at_ms": 0,
                    "stale": false, "cached": true, "error": null,
                }),
            });
        }
        let secrets = self.load_secrets()?;
        // Never ask a provider that is not logged in (no key, or a local provider the owner
        // has not enabled): no request is made, no key is sent anywhere.
        if !self.is_logged_in(entry, &secrets) {
            let cached = discovery::read_cache(&cache_dir, &entry.id);
            return Ok(json!({
                "provider": entry.id,
                "models": cached.as_ref().map_or_else(Vec::new, |l| self.enrich_models_with_prefs(&entry.id, l.models.clone())),
                "fetched_at_ms": cached.as_ref().map_or(0, |l| l.fetched_at_ms),
                "stale": cached.is_some(), "cached": true, "error": "not logged in",
            }));
        }
        let key = secrets.api_key_for(entry, |n| std::env::var(n).ok());
        let base = self.base_override(&entry.id);
        let (list, err) = tokio::task::spawn_blocking(move || {
            discovery::list_models_cached(entry, key.as_ref(), base.as_deref(), &cache_dir)
        })
        .await
        .map_err(|e| AdminError::server(format!("discovery task failed: {e}")))?;
        let unreachable_local =
            entry.keyless && matches!(err, Some(discovery::DiscoveryError::Network(_)));
        let error = if unreachable_local {
            Some("not running".to_owned())
        } else {
            err.map(|e| e.to_string())
        };
        if let Some(e) = &error {
            if unreachable_local {
                self.runlog
                    .info("discovery", &format!("'{}' is not running", entry.id));
            } else {
                self.runlog.warn(
                    "discovery",
                    &format!("model discovery for '{}' failed: {e}", entry.id),
                );
            }
        }
        Ok(json!({
            "provider": entry.id,
            "models": self.enrich_models_with_prefs(&entry.id, list.models),
            "fetched_at_ms": list.fetched_at_ms,
            "stale": list.stale, "cached": false, "error": error,
        }))
    }

    /// `providers.test` `{provider, api_key?}`: connection test by listing models with the
    /// given key (or the stored one): `{ok, model_count, latency_ms, error}`. Saves nothing.
    pub async fn providers_test(
        &self,
        provider: &str,
        api_key: Option<&str>,
    ) -> Result<Value, AdminError> {
        let entry = Self::catalog_entry(provider)?;
        let key = match api_key.map(str::trim).filter(|k| !k.is_empty()) {
            Some(k) => Some(SecretString::new(k)),
            None => self
                .load_secrets()?
                .api_key_for(entry, |n| std::env::var(n).ok()),
        };
        let base = self.base_override(&entry.id);
        let started = std::time::Instant::now();
        let res = tokio::task::spawn_blocking(move || {
            discovery::list_models(entry, key.as_ref(), base.as_deref())
        })
        .await
        .map_err(|e| AdminError::server(format!("connection test task failed: {e}")))?;
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(match res {
            Ok(models) => {
                self.runlog.info(
                    "discovery",
                    &format!(
                        "connection test for '{}': {} models in {latency_ms} ms",
                        entry.id,
                        models.len()
                    ),
                );
                json!({ "ok": true, "model_count": models.len(), "latency_ms": latency_ms, "error": null })
            }
            Err(e) => {
                self.runlog.warn(
                    "discovery",
                    &format!("connection test for '{}' failed: {e}", entry.id),
                );
                json!({ "ok": false, "model_count": 0, "latency_ms": latency_ms, "error": e.to_string() })
            }
        })
    }

    /// `secrets.set` `{provider, api_key}`: writes `[providers.<id>] api_key` into
    /// `secrets.toml` (mode `0600`, other content kept) and rebuilds the live provider when
    /// that provider is in use. The key is never echoed back or logged.
    pub async fn secrets_set(&self, provider: &str, api_key: &str) -> Result<Value, AdminError> {
        let entry = Self::catalog_entry(provider)?;
        let key = api_key.trim();
        if key.is_empty() || key.chars().any(char::is_control) {
            return Err(AdminError::invalid_params(
                "api_key must be a non-empty single line",
            ));
        }
        write_provider_key(&self.secrets_path, &entry.id, key)
            .map_err(|e| AdminError::server(format!("failed to write secrets: {e}")))?;
        *self.secrets_digest.lock_unpoisoned("secrets digest lock") =
            secrets_toml_digest(&self.secrets_path);
        self.handle
            .diagnostics()
            .register_secret(&SecretString::new(key));
        self.runlog.info(
            "settings",
            &format!("API key saved for provider '{}'", entry.id),
        );
        let cfg = self.config.lock_unpoisoned("owner config lock").clone();
        // Extra souls pin their own provider: keep the cached secrets fresh for the next
        // bundle creation, and re-derive their routes when one of them uses this provider.
        let fresh = self.load_secrets()?;
        self.handle.set_provider_secrets(&fresh);
        let soul_uses = self.any_soul_uses_provider(&entry.id);
        let in_use = soul_uses
            || cfg.model.catalog_provider.as_deref() == Some(entry.id.as_str())
            || cfg
                .model
                .purposes
                .values()
                .any(|p| p.catalog_provider.as_deref() == Some(entry.id.as_str()));
        let mut rebuilt = false;
        if in_use && cfg.model.provider != crate::config::ModelProviderKind::Scripted {
            let secrets = fresh;
            self.handle
                .rebuild_model(&cfg, &secrets)
                .await
                .map_err(|e| {
                    AdminError::server(format!("key saved but provider rebuild failed: {e}"))
                })?;
            rebuilt = true;
        }
        Ok(json!({ "ok": true, "provider_rebuilt": rebuilt }))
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
            "env" => {}
            "top" if matches!(name, "model_api_key" | "model_endpoint" | "embed_api_key") => {}
            _ => {
                return Err(AdminError::invalid_params(format!(
                    "unsupported secret '{section}.{name}'"
                )));
            }
        }
        let val = val.map(str::trim);
        if let Some(v) = val
            && (v.is_empty() || v.chars().any(char::is_control))
        {
            return Err(AdminError::invalid_params(
                "value must be a non-empty single line",
            ));
        }
        write_named_secret(&self.secrets_path, section, name, val)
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
        Ok(json!({ "ok": true }))
    }

    /// `capabilities.list`: `{groups, capabilities}` combining `core` (`agent.converse`),
    /// configured plugins (live or cached in `<data_dir>/capability_cache.json`), and any extra
    /// connected non-`body-tui` bodies, with friendly labels, risk tiers, and `owner_only` flags.
    #[must_use]
    pub fn capabilities_list(&self) -> Value {
        let by_body = self.handle.router().capabilities_by_body();
        let sup_list = self.supervisor.list();
        let cfg_plugins = self
            .config
            .lock_unpoisoned("owner config lock")
            .effective_plugins();
        self.capabilities_list_with(by_body, sup_list, cfg_plugins, true)
    }

    /// Plugins enabled for a non-default soul (`None` = soul config has no
    /// `plugins` key, i.e. inherit every gateway plugin).
    fn soul_enabled_plugins(&self, sid: &str) -> Option<Vec<String>> {
        let reg = self.souls.lock_unpoisoned("souls registry lock");
        let rec = reg.soul_record(sid)?;
        match rec.config_redacted.get("plugins")? {
            Value::Array(vals) => Some(
                vals.iter()
                    .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                    .collect(),
            ),
            Value::Object(map) => Some(
                map.iter()
                    .filter(|(_, v)| {
                        v.as_object()
                            .and_then(|o| o.get("enabled"))
                            .and_then(Value::as_bool)
                            .unwrap_or(true)
                    })
                    .map(|(k, _)| k.clone())
                    .collect(),
            ),
            _ => None,
        }
    }

    /// `true` when any registered extra soul pins `provider_id` (flat `provider` key or
    /// nested `model.provider`).
    fn any_soul_uses_provider(&self, provider_id: &str) -> bool {
        let reg = self.souls.lock_unpoisoned("souls registry lock");
        reg.soul_ids()
            .into_iter()
            .filter(|sid| sid.as_str() != crate::souls::DEFAULT_SOUL_ID)
            .filter_map(|sid| reg.soul_record(&sid))
            .any(|rec| {
                let c = &rec.config_redacted;
                c.get("provider").and_then(Value::as_str) == Some(provider_id)
                    || c.pointer("/model/provider").and_then(Value::as_str) == Some(provider_id)
            })
    }

    /// Refuses unknown / tombstoned souls with [`crate::souls::ERR_SOUL_NOT_FOUND`].
    pub fn require_soul_known(&self, soul_id: Option<&str>) -> Result<(), AdminError> {
        match soul_id {
            Some(sid) if !self.soul_routable_known(sid) => Err(AdminError::new(
                crate::souls::ERR_SOUL_NOT_FOUND,
                format!("soul not found: {sid}"),
            )),
            _ => Ok(()),
        }
    }

    /// `capabilities.list` with additive `soul_id`: the default soul (or `None`) keeps the
    /// gateway-wide view; a registered extra soul sees only bodies that are unbound or bound to
    /// it, its own per-soul supervisor plugins, and its enabled plugin allowlist.
    pub fn capabilities_list_soul(&self, soul_id: Option<&str>) -> Result<Value, AdminError> {
        self.require_soul_known(soul_id)?;
        let sid = match soul_id {
            None | Some(crate::souls::DEFAULT_SOUL_ID) => return Ok(self.capabilities_list()),
            Some(s) => s,
        };
        let router = self.handle.router();
        let enabled = self.soul_enabled_plugins(sid);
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
        let is_enabled = |pid: &str| enabled.as_ref().is_none_or(|e| e.iter().any(|x| x == pid));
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
            .config
            .lock_unpoisoned("owner config lock")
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
                    return Err(AdminError::new(
                        crate::souls::ERR_SOUL_NOT_FOUND,
                        format!("soul not found: {sid}"),
                    ));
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
            status_text: format!(
                "Mono is running. Provider: {} \u{00B7} Model: {}",
                cfg.model.provider.as_str(),
                cfg.model.model
            ),
            doctor_text: format!(
                "Mono doctor (gateway): provider {} \u{00B7} model {} \u{00B7} bodies connected: {} \u{00B7} usage {used} / {limit} tokens. Full checks: run /doctor in the Mono TUI.",
                cfg.model.provider.as_str(),
                cfg.model.model,
                bodies.len(),
            ),
            usage_text: if limit > 0 {
                format!("Usage today: {used} / {limit} tokens")
            } else {
                "Usage today: no daily token limit set.".to_owned()
            },
            plugins_text,
            model_text: format!(
                "Provider: {}\nModel: {}",
                cfg.model.provider.as_str(),
                cfg.model.model
            ),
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
        Ok(json!({ "path": self.config_path.display().to_string(), "toml": raw }))
    }

    /// `config.apply`: merges the JSON `patch` into `monoharness.toml` with `toml_edit` (a `.bak`
    /// copy is written first, comments are preserved, `null` removes a key) and reloads only
    /// what changed: valve and live soul metadata (in the Core owner task), plugins (restart
    /// changed ones), and live model provider routes, while reporting any non-live changed keys
    /// in [`ReloadReport::restart_required`].
    pub async fn config_apply(&self, patch: &Value) -> Result<ReloadReport, AdminError> {
        let Some(obj) = patch.as_object() else {
            return Err(AdminError::invalid_params(
                "config.apply patch must be an object",
            ));
        };
        let obj = obj.clone();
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
        update_config_with_backup(&self.config_path, &self.secrets_path, |doc| {
            merge_table(doc.as_table_mut(), &obj, "")
        })
        .map_err(|e| AdminError::server(e.to_string()))?;
        let new_cfg = load_config_file(&self.config_path, &self.secrets_path)
            .map_err(|e| AdminError::server(e.to_string()))?;
        self.reload_from_parsed(new_cfg, None, false, "applied")
            .await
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
        let old = self.config_snapshot();
        // Preserve CLI/boot-supplied `data_dir` when `monoharness.toml` omits it so
        // live config reloads neither warn `restart required for: data_dir` nor
        // wipe `model_cache_dir` in `RenderRuntimeConfig`.
        if new_cfg.data_dir.is_none() && old.data_dir.is_some() {
            new_cfg.data_dir = old.data_dir.clone();
        }
        let mut report = ReloadReport {
            restart_required: crate::config_schema::restart_required_keys(&old, &new_cfg),
            ..ReloadReport::default()
        };

        if (old.model != new_cfg.model || secrets_changed)
            && !(new_cfg.model.provider == crate::config::ModelProviderKind::OpenAiCompatible
                && new_cfg.model.catalog_provider.is_none())
        {
            report.provider = true;
            if new_cfg.model.provider != crate::config::ModelProviderKind::Scripted {
                // Scripted providers are injected by the embedder and cannot be rebuilt
                // from config; every other provider is rebuilt live for the next request.
                let secrets = match secrets {
                    Some(s) => s,
                    None => self.load_secrets()?,
                };
                if let Err(e) = self.handle.rebuild_model(&new_cfg, &secrets).await {
                    self.runlog.warn(
                        "provider",
                        &format!("provider rebuild failed, previous provider kept: {e}"),
                    );
                    return Err(AdminError::server(format!(
                        "provider could not be rebuilt (previous provider kept): {e}"
                    )));
                }
                self.runlog.info(
                    "provider",
                    &format!(
                        "provider rebuilt: {} / {}",
                        new_cfg
                            .model
                            .catalog_provider
                            .as_deref()
                            .unwrap_or_else(|| new_cfg.model.provider.as_str()),
                        new_cfg.model.model
                    ),
                );
            }
        }

        let soul_live_changed = old.soul.name != new_cfg.soul.name
            || old.soul.language != new_cfg.soul.language
            || old.soul.timezone != new_cfg.soul.timezone;
        if old.valve != new_cfg.valve
            || old.rbac != new_cfg.rbac
            || old.persons != new_cfg.persons
            || old.model.daily_token_budget != new_cfg.model.daily_token_budget
            || soul_live_changed
        {
            report.valve = self
                .handle
                .reload_valve(&new_cfg)
                .await
                .map_err(|e| AdminError::server(e.to_string()))?;
        }

        if old.effective_plugins() != new_cfg.effective_plugins() {
            report.plugins = self.supervisor.reload(new_cfg.effective_plugins()).await;
        }

        *self.config.lock_unpoisoned("owner config lock") = new_cfg.clone();
        // Valve / RBAC settings feed the approval projection: rebuild it on the next poll.
        self.approvals.lock().await.last_id = None;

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

    /// Resolves merged [`PluginVisualMetadata`] for `plugin_id` from live `body/discover` `_meta`,
    /// `default_plugin_candidate_dirs`, and any extra caller-provided `extra_dirs`.
    #[must_use]
    pub fn plugin_visual_metadata(
        &self,
        plugin_id: &str,
        extra_dirs: &[PathBuf],
    ) -> crate::plugins::PluginVisualMetadata {
        let mut candidate_dirs = crate::plugins::default_plugin_candidate_dirs(plugin_id);
        for d in extra_dirs {
            if !candidate_dirs.contains(d) {
                candidate_dirs.push(d.clone());
            }
        }
        let manifest = crate::plugins::load_plugin_manifest_from_dirs(&candidate_dirs);
        let body_meta_map = self.handle.router().body_visual_metadata();
        let sup_body_id = self.supervisor.info(plugin_id).and_then(|i| i.body_id);
        let prefix = format!("{plugin_id}@");
        let live_meta = sup_body_id
            .as_deref()
            .and_then(|bid| body_meta_map.get(&BodyId::new(bid)))
            .or_else(|| body_meta_map.get(&BodyId::new(plugin_id)))
            .or_else(|| {
                body_meta_map
                    .iter()
                    .find(|(bid, _)| bid.as_str().starts_with(&prefix))
                    .map(|(_, m)| m)
            });

        let mut merged = manifest
            .map(|m| crate::plugins::PluginVisualMetadata {
                icon_svg: m.icon_svg,
                assistant_scope: m.assistant_scope,
                config_schema: m.config_schema,
                capability_meta: m.capability_meta,
            })
            .unwrap_or_default();
        if let Some(live) = live_meta {
            if live.icon_svg.is_some() {
                merged.icon_svg = live.icon_svg.clone();
            }
            if live.assistant_scope != crate::plugins::AssistantScope::AllAssistants {
                merged.assistant_scope = live.assistant_scope;
            }
            if !live.config_schema.is_empty() {
                merged.config_schema = live.config_schema.clone();
            }
            if !live.capability_meta.is_empty() {
                merged.capability_meta = live.capability_meta.clone();
            }
        }
        if merged.icon_svg.is_none()
            && let Some(shipped) = crate::marketplace::official_plugin_icon_svg(plugin_id)
        {
            merged.icon_svg = Some(shipped.to_owned());
        }
        merged
    }

    /// True when `[plugins.<id>].managed = true` is configured for `id`.
    #[must_use]
    pub fn is_plugin_managed(&self, id: &str) -> bool {
        self.config
            .lock_unpoisoned("owner config lock")
            .effective_plugins()
            .into_iter()
            .any(|p| p.id == id && p.managed)
    }

    /// Resolves `assistant_scope` for `id` (`"all_assistants"` or `"per_assistant"`).
    #[must_use]
    pub fn plugin_assistant_scope(
        &self,
        id: &str,
        extra_dirs: &[PathBuf],
    ) -> crate::plugins::AssistantScope {
        self.plugin_visual_metadata(id, extra_dirs).assistant_scope
    }

    fn enrich_plugin_list(&self, plugins: Vec<PluginInfo>) -> Vec<Value> {
        let body_display_names = self.handle.router().body_display_names();
        let body_visual_map = self.handle.router().body_visual_metadata();
        let cfg_plugins = self
            .config
            .lock_unpoisoned("owner config lock")
            .effective_plugins();
        let env_ctx = self.plugin_env_context();
        let cfg_dir = env_ctx
            .config_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from("."));
        let mut out = Vec::with_capacity(plugins.len());
        for info in plugins {
            let declared_body_name = info
                .body_id
                .as_deref()
                .and_then(|bid| body_display_names.get(&BodyId::new(bid)))
                .or_else(|| body_display_names.get(&BodyId::new(&info.id)))
                .map(String::as_str);
            let cfg_entry = cfg_plugins.iter().find(|p| p.id == info.id);
            let configured_name = cfg_entry.and_then(|p| p.display_name.as_deref());
            let managed = cfg_entry.is_some_and(|p| p.managed);
            let runtime_managed_lifecycle = cfg_entry.is_some_and(|p| p.runtime_managed_lifecycle);
            let candidate_dirs = crate::plugins::default_plugin_candidate_dirs(&info.id);
            let manifest = crate::plugins::load_plugin_manifest_from_dirs(&candidate_dirs);
            let display_name = crate::plugins::resolve_plugin_display_name(
                &info.id,
                declared_body_name,
                configured_name,
                &candidate_dirs,
            );
            let prefix = format!("{}@", info.id);
            let live_visual = info
                .body_id
                .as_deref()
                .and_then(|bid| body_visual_map.get(&BodyId::new(bid)))
                .or_else(|| body_visual_map.get(&BodyId::new(&info.id)))
                .or_else(|| {
                    body_visual_map
                        .iter()
                        .find(|(bid, _)| bid.as_str().starts_with(&prefix))
                        .map(|(_, m)| m)
                });
            let mut visual = manifest
                .map(|m| crate::plugins::PluginVisualMetadata {
                    icon_svg: m.icon_svg,
                    assistant_scope: m.assistant_scope,
                    config_schema: m.config_schema,
                    capability_meta: m.capability_meta,
                })
                .unwrap_or_default();
            if let Some(live) = live_visual {
                if live.icon_svg.is_some() {
                    visual.icon_svg = live.icon_svg.clone();
                }
                if live.assistant_scope != crate::plugins::AssistantScope::AllAssistants {
                    visual.assistant_scope = live.assistant_scope;
                }
                if !live.config_schema.is_empty() {
                    visual.config_schema = live.config_schema.clone();
                }
                if !live.capability_meta.is_empty() {
                    visual.capability_meta = live.capability_meta.clone();
                }
            }
            let icon_path = match crate::plugins::resolve_plugin_icon_from_dirs(&candidate_dirs) {
                crate::plugins::PluginIconResolution::Valid(p) => Some(p),
                _ => None,
            };
            let has_icon = icon_path.is_some() || visual.icon_svg.is_some();
            let cfg_file = cfg_dir.join("plugins").join(format!("{}.toml", info.id));
            let (_, mut cfg_values) = crate::plugins::read_plugin_toml_config(&cfg_file);
            for field in &visual.config_schema {
                if field.secret
                    && env_ctx
                        .plugin_env
                        .get(&field.key)
                        .is_some_and(|s| !s.expose().trim().is_empty())
                {
                    cfg_values.insert(field.key.clone(), json!("[REDACTED]"));
                }
            }
            let mut val = serde_json::to_value(&info).unwrap_or(Value::Null);
            if let Value::Object(ref mut map) = val {
                map.insert("display_name".to_owned(), Value::String(display_name));
                map.insert("has_icon".to_owned(), Value::Bool(has_icon));
                map.insert("icon_svg".to_owned(), json!(visual.icon_svg));
                map.insert(
                    "assistant_scope".to_owned(),
                    Value::String(visual.assistant_scope.as_str().to_owned()),
                );
                map.insert("config_schema".to_owned(), json!(visual.config_schema));
                map.insert("managed".to_owned(), Value::Bool(managed));
                map.insert(
                    "runtime_managed_lifecycle".to_owned(),
                    Value::Bool(runtime_managed_lifecycle),
                );
                map.insert("config".to_owned(), Value::Object(cfg_values));
            }
            out.push(val);
        }
        out
    }

    /// Resolves the internal canonical icon file path for a plugin (never serialized directly).
    #[must_use]
    pub fn plugin_icon_path(&self, plugin_id: &str) -> Option<PathBuf> {
        let dirs = crate::plugins::default_plugin_candidate_dirs(plugin_id);
        match crate::plugins::resolve_plugin_icon_from_dirs(&dirs) {
            crate::plugins::PluginIconResolution::Valid(p) => Some(p),
            _ => None,
        }
    }

    /// `plugins.list`.
    #[must_use]
    pub fn plugins_list(&self) -> Value {
        json!({ "plugins": self.enrich_plugin_list(self.supervisor.list()) })
    }

    /// Resolves the supervisor serving `soul_id`: the gateway supervisor for the default soul,
    /// else the live per-soul supervisor (`None` when that soul has no plugins running yet).
    fn supervisor_for_soul(
        &self,
        soul_id: Option<&str>,
    ) -> Result<Option<Arc<PluginSupervisor>>, AdminError> {
        self.require_soul_known(soul_id)?;
        match soul_id {
            None | Some(crate::souls::DEFAULT_SOUL_ID) => Ok(None),
            Some(sid) => Ok(self.handle.soul_supervisor(sid)),
        }
    }

    fn is_default_soul(soul_id: Option<&str>) -> bool {
        matches!(soul_id, None | Some(crate::souls::DEFAULT_SOUL_ID))
    }

    /// `plugins.list` with additive `soul_id` (per-soul supervisor plugins + config for extra souls).
    pub fn plugins_list_soul(&self, soul_id: Option<&str>) -> Result<Value, AdminError> {
        let sup = self.supervisor_for_soul(soul_id)?;
        if Self::is_default_soul(soul_id) {
            return Ok(self.plugins_list());
        }
        let sid = soul_id.unwrap_or_default();
        let rec_opt = self
            .souls
            .lock_unpoisoned("souls registry lock")
            .soul_record(sid);
        let sup_list = sup.map(|s| s.list()).unwrap_or_default();
        let global_list = self.supervisor.list();

        let mut merged_infos: Vec<PluginInfo> =
            Vec::with_capacity(global_list.len().max(sup_list.len()));
        let mut seen = std::collections::BTreeSet::new();
        for g in &global_list {
            seen.insert(g.id.clone());
            let mut info = g.clone();
            let scope = self.plugin_assistant_scope(&g.id, &[]);
            if let Some(s_info) = sup_list.iter().find(|s| s.id == g.id) {
                info = s_info.clone();
            } else if scope == crate::plugins::AssistantScope::PerAssistant {
                info.enabled = false;
                info.state = crate::supervisor::PluginState::Stopped;
                info.pid = None;
                info.body_id = None;
                info.reason = None;
            }
            if let Some(rec) = rec_opt.as_ref()
                && let Some(plugins_val) = rec.config_redacted.get("plugins")
            {
                match plugins_val {
                    Value::Array(arr) => {
                        info.enabled = arr.iter().any(|v| v.as_str() == Some(g.id.as_str()));
                    }
                    Value::Object(map) => {
                        if let Some(en) = map
                            .get(&g.id)
                            .and_then(|v| v.get("enabled"))
                            .and_then(Value::as_bool)
                        {
                            info.enabled = en;
                        }
                    }
                    _ => {}
                }
            }
            merged_infos.push(info);
        }
        for s_info in sup_list {
            if seen.insert(s_info.id.clone()) {
                merged_infos.push(s_info);
            }
        }

        let mut enriched = self.enrich_plugin_list(merged_infos);
        if let Some(rec) = rec_opt.as_ref() {
            for item in &mut enriched {
                let Some(obj) = item.as_object_mut() else {
                    continue;
                };
                let Some(pid) = obj.get("id").and_then(Value::as_str).map(ToOwned::to_owned) else {
                    continue;
                };
                if let Some(per_soul_cfg) = rec.plugin_config(&pid) {
                    obj.insert("config".to_owned(), per_soul_cfg);
                } else if obj.get("assistant_scope").and_then(Value::as_str)
                    == Some(crate::plugins::AssistantScope::PerAssistant.as_str())
                {
                    obj.insert("config".to_owned(), json!({}));
                }
            }
        }
        Ok(json!({ "plugins": enriched, "soul_id": soul_id }))
    }

    /// Updates `enabled` for `id` either globally/default-soul (`[plugins.<id>]`) or
    /// per-soul (`souls.update` `plugins.<id>.enabled`).
    pub async fn plugin_set_enabled_soul(
        &self,
        id: &str,
        enabled: bool,
        soul_id: Option<&str>,
    ) -> Result<(), AdminError> {
        self.require_soul_known(soul_id)?;
        if Self::is_default_soul(soul_id) {
            let cfg = self.config_snapshot();
            let existing = cfg.plugins.iter().find(|p| p.id == id);
            let missing_command = existing.is_none_or(|p| {
                matches!(
                    &p.transport,
                    crate::config::BodyTransportConfig::Stdio { command, .. }
                        if command.trim().is_empty()
                )
            });
            let patch = if enabled && missing_command {
                if let Some((path, kind, default_args)) =
                    crate::plugin_presets::discover_plugin_command_on_disk(id)
                {
                    let mut obj = serde_json::Map::new();
                    obj.insert("enabled".to_owned(), json!(true));
                    obj.insert("transport".to_owned(), json!("stdio"));
                    obj.insert("command".to_owned(), json!(path.display().to_string()));
                    if existing.is_none() {
                        obj.insert("kind".to_owned(), json!(kind.as_str()));
                        if !default_args.is_empty() {
                            obj.insert("args".to_owned(), json!(default_args));
                        }
                    }
                    json!({ "plugins": { id: Value::Object(obj) } })
                } else if existing.is_none() {
                    return Err(AdminError::invalid_params(format!(
                        "plugin '{id}' is not configured and no binary was found on disk (install it first)"
                    )));
                } else {
                    json!({ "plugins": { id: { "enabled": true } } })
                }
            } else if !enabled && existing.is_none() {
                return Ok(());
            } else {
                json!({ "plugins": { id: { "enabled": enabled } } })
            };
            self.config_apply(&patch).await?;
            return Ok(());
        }
        let sid = soul_id.unwrap_or_default();
        let (epoch, existing_plugins) = {
            let reg = self.souls.lock_unpoisoned("souls registry lock");
            let rec = reg
                .soul_record(sid)
                .ok_or_else(|| AdminError::invalid_params(format!("soul not found: {sid}")))?;
            (rec.epoch, rec.config_redacted.get("plugins").cloned())
        };
        let plugins_patch = match existing_plugins {
            Some(Value::Array(arr)) => {
                let mut map = serde_json::Map::new();
                for item in arr {
                    if let Some(existing_id) = item.as_str() {
                        map.insert(existing_id.to_owned(), json!({ "enabled": true }));
                    }
                }
                map.insert(id.to_owned(), json!({ "enabled": enabled }));
                Value::Object(map)
            }
            _ => json!({ id: { "enabled": enabled } }),
        };
        self.souls_update(&json!({
            "soul_id": sid,
            "expected_epoch": epoch,
            "config_patch": { "plugins": plugins_patch },
        }))?;
        if let Some(sup) = self.handle.soul_supervisor(sid)
            && sup.info(id).is_some()
        {
            if enabled {
                let _ = sup.start(id).await;
            } else {
                let _ = sup.stop(id).await;
            }
        }
        Ok(())
    }

    /// Reads redacted configuration and schema for `id` (global or per-soul).
    pub fn plugin_config_get(&self, id: &str, soul_id: Option<&str>) -> Result<Value, AdminError> {
        self.require_soul_known(soul_id)?;
        let env_ctx = self.plugin_env_context();
        let visual = self.plugin_visual_metadata(id, &[]);
        if !Self::is_default_soul(soul_id) {
            let sid = soul_id.unwrap_or_default();
            let reg = self.souls.lock_unpoisoned("souls registry lock");
            let rec = reg
                .soul_record(sid)
                .ok_or_else(|| AdminError::invalid_params(format!("soul not found: {sid}")))?;
            let mut cfg = rec
                .plugin_config(id)
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            for field in &visual.config_schema {
                if field.secret
                    && env_ctx
                        .plugin_env
                        .get(&field.key)
                        .is_some_and(|s| !s.expose().trim().is_empty())
                {
                    cfg.insert(field.key.clone(), json!("[REDACTED]"));
                }
            }
            return Ok(json!({
                "ok": true,
                "plugin_id": id,
                "soul_id": sid,
                "config": Value::Object(cfg),
                "config_schema": visual.config_schema,
            }));
        }
        let cfg_dir = env_ctx
            .config_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from("."));
        let cfg_file = cfg_dir.join("plugins").join(format!("{id}.toml"));
        let (exists, mut cfg) = crate::plugins::read_plugin_toml_config(&cfg_file);
        for field in &visual.config_schema {
            if field.secret
                && env_ctx
                    .plugin_env
                    .get(&field.key)
                    .is_some_and(|s| !s.expose().trim().is_empty())
            {
                cfg.insert(field.key.clone(), json!("[REDACTED]"));
            }
        }
        Ok(json!({
            "ok": true,
            "plugin_id": id,
            "soul_id": soul_id,
            "exists": exists,
            "config": Value::Object(cfg),
            "config_schema": visual.config_schema,
        }))
    }

    /// Updates configuration for `id` (global `plugins/<id>.toml` or per-soul `plugins.<id>.config`),
    /// routing `secret: true` / secret-like keys safely into `secrets.toml` `[env]`.
    pub async fn plugin_config_set(
        &self,
        id: &str,
        patch: &serde_json::Map<String, Value>,
        soul_id: Option<&str>,
    ) -> Result<Value, AdminError> {
        self.require_soul_known(soul_id)?;
        let visual = self.plugin_visual_metadata(id, &[]);
        let mut non_secret_patch = serde_json::Map::new();
        let mut updated_keys = Vec::new();
        for (k, v) in patch {
            let is_schema_secret = visual
                .config_schema
                .iter()
                .any(|f| f.key == *k && (f.secret || f.field_type == "secret"));
            if is_schema_secret || crate::plugins::is_secret_like_plugin_key(k) {
                match v {
                    Value::Null => {
                        self.secrets_set_named("env", k, None)?;
                        updated_keys.push(k.clone());
                    }
                    Value::String(s) => {
                        let trimmed = s.trim();
                        if trimmed != "[REDACTED]" {
                            let val_opt = (!trimmed.is_empty()).then_some(trimmed);
                            self.secrets_set_named("env", k, val_opt)?;
                            updated_keys.push(k.clone());
                        }
                    }
                    _ => {
                        return Err(AdminError::invalid_params(format!(
                            "secret field '{k}' must be a string or null"
                        )));
                    }
                }
            } else {
                non_secret_patch.insert(k.clone(), v.clone());
                updated_keys.push(k.clone());
            }
        }

        if !Self::is_default_soul(soul_id) {
            if !non_secret_patch.is_empty() {
                let sid = soul_id.unwrap_or_default();
                let (epoch, existing_plugins) = {
                    let reg = self.souls.lock_unpoisoned("souls registry lock");
                    let rec = reg.soul_record(sid).ok_or_else(|| {
                        AdminError::invalid_params(format!("soul not found: {sid}"))
                    })?;
                    (rec.epoch, rec.config_redacted.get("plugins").cloned())
                };
                let mut merged_cfg = existing_plugins
                    .as_ref()
                    .and_then(|p| p.get(id))
                    .and_then(|e| e.get("config"))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                for (k, v) in &non_secret_patch {
                    if v.is_null() {
                        merged_cfg.remove(k);
                    } else {
                        merged_cfg.insert(k.clone(), v.clone());
                    }
                }
                let plugins_patch = match existing_plugins {
                    Some(Value::Array(arr)) => {
                        let mut map = serde_json::Map::new();
                        for item in arr {
                            if let Some(existing_id) = item.as_str() {
                                map.insert(existing_id.to_owned(), json!({ "enabled": true }));
                            }
                        }
                        map.insert(
                            id.to_owned(),
                            json!({ "config": Value::Object(merged_cfg) }),
                        );
                        Value::Object(map)
                    }
                    _ => json!({ id: { "config": Value::Object(merged_cfg) } }),
                };
                self.souls_update(&json!({
                    "soul_id": sid,
                    "expected_epoch": epoch,
                    "config_patch": { "plugins": plugins_patch },
                }))?;
            }
            return Ok(json!({
                "ok": true,
                "plugin_id": id,
                "soul_id": soul_id,
                "applied_keys": updated_keys,
            }));
        }

        if !non_secret_patch.is_empty() {
            let env_ctx = self.plugin_env_context();
            let cfg_dir = env_ctx.config_dir.unwrap_or_else(|| PathBuf::from("."));
            let cfg_file = cfg_dir.join("plugins").join(format!("{id}.toml"));
            tokio::task::spawn_blocking(move || {
                crate::plugins::write_plugin_toml_config(&cfg_file, &non_secret_patch)
            })
            .await
            .map_err(|e| AdminError::server(format!("plugin config write failed: {e}")))?
            .map_err(AdminError::server)?;
        }
        Ok(json!({
            "ok": true,
            "plugin_id": id,
            "soul_id": soul_id,
            "applied_keys": updated_keys,
        }))
    }

    /// Stops and removes `[plugins.<id>]` from `monoharness.toml`.
    pub async fn plugin_remove(&self, id: &str) -> Result<ReloadReport, AdminError> {
        let _ = self.plugins_stop(id).await;
        let patch = json!({ "plugins": { id: Value::Null } });
        self.config_apply(&patch).await
    }

    /// `plugins.start|stop|restart` with additive `soul_id`.
    pub async fn plugins_action_soul(
        &self,
        action: &str,
        id: &str,
        soul_id: Option<&str>,
    ) -> Result<(), AdminError> {
        let sup = self.supervisor_for_soul(soul_id)?;
        if Self::is_default_soul(soul_id) {
            return match action {
                "start" => self.plugins_start(id).await,
                "stop" => self.plugins_stop(id).await,
                _ => self.plugins_restart(id).await,
            };
        }
        let sid = soul_id.unwrap_or_default();
        let sup = sup.ok_or_else(|| {
            AdminError::invalid_params(format!("plugin '{id}' is not configured for soul '{sid}'"))
        })?;
        let outcome = match action {
            "start" => Some(sup.start(id).await?),
            "stop" => {
                sup.stop(id).await?;
                None
            }
            _ => Some(sup.restart(id).await?),
        };
        if outcome == Some(crate::supervisor::FirstOutcome::NeedsSetup) {
            let reason = sup
                .info(id)
                .and_then(|i| i.reason)
                .unwrap_or_else(|| "needs setup".to_owned());
            return Err(AdminError::invalid_params(format!(
                "cannot start '{id}': {reason}"
            )));
        }
        Ok(())
    }

    /// `marketplace.catalog`: versioned official catalog (`entries` preserved) plus
    /// `online_plugins` covering all release-backed built-in presets (`telegram`, `whatsapp`,
    /// `workspace`, `web-search`, `mcp-bridge`) with local install/config status.
    pub fn marketplace_catalog(&self) -> Result<Value, AdminError> {
        let catalog = crate::marketplace::official_catalog()
            .map_err(|e| AdminError::server(e.to_string()))?;
        let mut out = catalog.to_query_value();
        let install_root = crate::marketplace::plugin_install_root();
        let cfg = self.config_snapshot();
        let online_plugins: Vec<Value> = crate::plugin_presets::all_plugin_presets()
            .into_iter()
            .filter_map(|p| {
                let repo = crate::marketplace::official_release_repo(&p.id)?;
                let installed_bin = crate::marketplace::installed_plugin_binary_path(
                    &install_root,
                    &p.id,
                    &p.binary,
                );
                let discovered = if installed_bin.is_file() {
                    Some(installed_bin)
                } else {
                    crate::plugin_presets::discover_builtin_binary(&p)
                };
                let configured = cfg.plugins.iter().any(|cp| cp.id == p.id);
                let enabled = cfg.plugins.iter().any(|cp| cp.id == p.id && cp.enabled);
                let icon_svg = self
                    .plugin_visual_metadata(&p.id, &[])
                    .icon_svg
                    .or_else(|| {
                        crate::marketplace::official_plugin_icon_svg(&p.id).map(ToOwned::to_owned)
                    });
                Some(json!({
                    "id": p.id,
                    "display_name": p.display_name,
                    "description": p.description,
                    "kind": p.kind.as_str(),
                    "tier": p.tier.as_str(),
                    "binary": p.binary,
                    "icon_svg": icon_svg,
                    "release_repo": repo,
                    "secrets": p.secret_hints,
                    "pairing_required": p.needs_pairing,
                    "installed": discovered.is_some(),
                    "installed_path": discovered.map(|d| d.display().to_string()),
                    "configured": configured,
                    "enabled": enabled,
                }))
            })
            .collect();
        if let Value::Object(ref mut map) = out {
            map.insert("online_plugins".to_owned(), Value::Array(online_plugins));
        }
        Ok(out)
    }

    /// `marketplace.info`: one official catalog entry (or release-backed official preset)
    /// by canonical id, with optional `locale` resolving beginner-friendly public copy.
    pub fn marketplace_info(&self, id: &str, locale: Option<&str>) -> Result<Value, AdminError> {
        let catalog = crate::marketplace::official_catalog()
            .map_err(|e| AdminError::server(e.to_string()))?;
        match catalog.info_query_value_for_locale(id, locale) {
            Ok(v) => Ok(v),
            Err(crate::marketplace::MarketplaceError::UnknownPlugin(_)) => {
                let Some(preset) = crate::plugin_presets::find_plugin_preset(id) else {
                    return Err(AdminError::invalid_params(format!(
                        "unknown marketplace plugin '{id}'"
                    )));
                };
                let Some(repo) = crate::marketplace::official_release_repo(id) else {
                    return Err(AdminError::invalid_params(format!(
                        "unknown marketplace plugin '{id}'"
                    )));
                };
                let install_root = crate::marketplace::plugin_install_root();
                let installed_bin = crate::marketplace::installed_plugin_binary_path(
                    &install_root,
                    &preset.id,
                    &preset.binary,
                );
                let discovered = if installed_bin.is_file() {
                    Some(installed_bin)
                } else {
                    crate::plugin_presets::discover_builtin_binary(&preset)
                };
                let cfg = self.config_snapshot();
                let configured = cfg.plugins.iter().any(|cp| cp.id == preset.id);
                Ok(json!({
                    "schema_version": catalog.schema_version,
                    "catalog_version": catalog.catalog_version,
                    "publisher": catalog.publisher,
                    "entry": {
                        "id": preset.id,
                        "display_name": preset.display_name,
                        "description": preset.description,
                        "kind": preset.kind.as_str(),
                        "tier": preset.tier.as_str(),
                        "binary": preset.binary,
                        "release_repo": repo,
                        "requested_access": {
                            "secrets": preset.secret_hints,
                            "pairing_required": preset.needs_pairing,
                        },
                        "installed": discovered.is_some(),
                        "installed_path": discovered.map(|d| d.display().to_string()),
                        "configured": configured,
                    },
                    "resolved_copy": {
                        "display_name": preset.display_name,
                        "summary": preset.description,
                        "description": preset.description,
                    }
                }))
            }
            Err(e) => Err(AdminError::server(e.to_string())),
        }
    }

    /// Registers a pre-installed/on-disk plugin binary into `[plugins.<id>]`
    /// without overwriting or evicting any existing configured plugins.
    pub async fn register_local_plugin_install(
        &self,
        target: &str,
        command_path: &std::path::Path,
        explicit_enabled: Option<bool>,
    ) -> Result<Value, AdminError> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Err(AdminError::invalid_params("missing string param 'id'"));
        }
        let preset_opt = crate::plugin_presets::find_plugin_preset(trimmed);
        let (enabled, report) = self
            .apply_installed_plugin_registration(
                trimmed,
                command_path,
                preset_opt.as_ref(),
                explicit_enabled,
            )
            .await?;
        Ok(json!({
            "ok": true,
            "id": trimmed,
            "plugin_id": trimmed,
            "installed": true,
            "preinstalled": true,
            "command": command_path.display().to_string(),
            "enabled": enabled,
            "reloaded": report,
        }))
    }

    async fn apply_installed_plugin_registration(
        &self,
        plugin_id: &str,
        command_path: &std::path::Path,
        preset_opt: Option<&crate::plugin_presets::PluginPreset>,
        explicit_enabled: Option<bool>,
    ) -> Result<(bool, ReloadReport), AdminError> {
        let kind = preset_opt.map(|p| p.kind.as_str()).unwrap_or("capability");
        let args = preset_opt
            .map(|p| p.default_args.clone())
            .unwrap_or_default();
        let deps = preset_opt
            .map(|p| p.dependencies.clone())
            .unwrap_or_default();
        let opt_deps = preset_opt
            .map(|p| p.optional_dependencies.clone())
            .unwrap_or_default();
        let needs_setup = preset_opt.is_some_and(|p| p.needs_pairing || !p.secret_hints.is_empty());
        let existing_enabled = self
            .config_snapshot()
            .plugins
            .into_iter()
            .find(|p| p.id == plugin_id)
            .map(|p| p.enabled);
        let enabled = explicit_enabled
            .or(existing_enabled)
            .unwrap_or(!needs_setup);

        let mut plugin_entry = json!({
            "kind": kind,
            "transport": "stdio",
            "command": command_path.display().to_string(),
            "args": args,
            "enabled": enabled,
        });
        if !deps.is_empty() {
            plugin_entry["dependencies"] = json!(deps);
        }
        if !opt_deps.is_empty() {
            plugin_entry["optional_dependencies"] = json!(opt_deps);
        }
        let mut plugins_patch = serde_json::Map::new();
        plugins_patch.insert(plugin_id.to_owned(), plugin_entry);
        let patch = json!({ "plugins": plugins_patch });
        let report = self.config_apply(&patch).await?;
        Ok((enabled, report))
    }

    /// `marketplace.install`: downloads/verifies (via `SHA256SUMS.txt` or `--from-source`) an
    /// official preset or explicit GitHub repo plugin and registers it in `monoharness.toml`.
    pub async fn marketplace_install(
        &self,
        target: &str,
        version: Option<&str>,
        from_source: bool,
        allow_unverified: bool,
    ) -> Result<Value, AdminError> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Err(AdminError::invalid_params(
                "missing string param 'id' or 'repo'",
            ));
        }
        let (plugin_id, repo_spec, is_official, preset_opt) =
            if crate::marketplace::looks_like_github_target(trimmed) {
                let spec = crate::marketplace::parse_github_repo_spec(trimmed)
                    .map_err(AdminError::invalid_params)?;
                let id = spec.default_plugin_id();
                let preset = crate::plugin_presets::find_plugin_preset(&id);
                let official = crate::marketplace::official_release_repo(&id)
                    .is_some_and(|r| r == spec.slug());
                (id, spec, official, preset)
            } else {
                let preset =
                    crate::plugin_presets::find_plugin_preset(trimmed).ok_or_else(|| {
                        AdminError::invalid_params(format!(
                            "unknown marketplace plugin '{trimmed}'"
                        ))
                    })?;
                let repo_slug =
                    crate::marketplace::official_release_repo(trimmed).ok_or_else(|| {
                        AdminError::invalid_params(format!(
                            "plugin '{trimmed}' has no public online release"
                        ))
                    })?;
                let spec = crate::marketplace::parse_github_repo_spec(repo_slug)
                    .map_err(AdminError::server)?;
                (trimmed.to_owned(), spec, true, Some(preset))
            };

        let ver_owned = version.map(ToOwned::to_owned);
        let pid_clone = plugin_id.clone();
        let preset_bin = preset_opt.as_ref().map(|p| p.binary.to_owned());
        let outcome = tokio::task::spawn_blocking(move || {
            let req = crate::marketplace::GithubInstallRequest {
                plugin_id: &pid_clone,
                repo: &repo_spec,
                version: ver_owned.as_deref(),
                explicit_bin: None,
                preset_bin: preset_bin.as_deref(),
                allow_unverified,
                is_official,
                json_mode: true,
            };
            crate::marketplace::install_via_github(from_source, &req, None)
        })
        .await
        .map_err(|e| AdminError::server(format!("install task failed: {e}")))?
        .map_err(AdminError::server)?;

        let needs_setup = preset_opt
            .as_ref()
            .is_some_and(|p| p.needs_pairing || !p.secret_hints.is_empty());
        let (enabled, report) = self
            .apply_installed_plugin_registration(
                &plugin_id,
                &outcome.installed_path,
                preset_opt.as_ref(),
                None,
            )
            .await?;

        Ok(json!({
            "ok": true,
            "id": plugin_id,
            "installed_path": outcome.installed_path.display().to_string(),
            "provenance": outcome.provenance.as_str(),
            "integrity": outcome.integrity,
            "repo": outcome.repo_slug,
            "version": outcome.resolved_version,
            "enabled": enabled,
            "needs_setup": needs_setup,
            "reloaded": report,
        }))
    }

    /// `plugins.start`.
    pub async fn plugins_start(&self, id: &str) -> Result<(), AdminError> {
        let outcome = self.supervisor.start(id).await?;
        self.refuse_if_needs_setup(id, outcome)
    }

    /// Turns a `needs_setup` start into an error carrying the reason (`needs pairing`).
    fn refuse_if_needs_setup(
        &self,
        id: &str,
        outcome: crate::supervisor::FirstOutcome,
    ) -> Result<(), AdminError> {
        if outcome != crate::supervisor::FirstOutcome::NeedsSetup {
            return Ok(());
        }
        let reason = self
            .supervisor
            .info(id)
            .and_then(|i| i.reason)
            .unwrap_or_else(|| "needs setup".to_owned());
        Err(AdminError::invalid_params(format!(
            "cannot start '{id}': {reason}"
        )))
    }

    /// `plugins.stop`.
    pub async fn plugins_stop(&self, id: &str) -> Result<(), AdminError> {
        self.supervisor.stop(id).await?;
        Ok(())
    }

    /// `plugins.restart`.
    pub async fn plugins_restart(&self, id: &str) -> Result<(), AdminError> {
        let outcome = self.supervisor.restart(id).await?;
        self.refuse_if_needs_setup(id, outcome)
    }

    /// Runs the attachment custody seam over a locally built turn percept before
    /// submission, mirroring the Waist-2 `percept/emit` path: `[attachment:<id>]`
    /// markers in the text resolve into percept attachments (web-scope blobs are
    /// promoted into the actor scope and markers rewritten) and staged handles
    /// promote to permanent custody. Without a registered store this is a no-op.
    fn ingest_turn_attachments(&self, percept: &mut Percept) -> Result<(), AdminError> {
        use crate::seams::AttachmentCustodySeam;
        let Some(store) = crate::attachments::attachment_store_for_root(&self.data_dir) else {
            return Ok(());
        };
        let mut bridge =
            crate::attachments::GatewayAttachmentBridge::new(store, self.handle.clock().clone());
        bridge
            .ingest_percept_attachments(&BodyId::new("web:chat"), percept)
            .map_err(|e| AdminError::server(e.to_string()))
    }

    /// Delegation delivery: submits `text` to `receiver_soul_id` on behalf of the
    /// registry-authenticated `sender_soul_id`.
    ///
    /// The percept actor is the gateway owner (the admin-socket principal that
    /// already authorized the delegation in the soul registry), with the sender
    /// soul preserved as `origin_actor`. Submitting with the sender soul as the
    /// percept actor made every live delegation fail the inbound RBAC door
    /// (`valve.inbound.rbac: agent_not_permitted`): a soul id is not a registered
    /// person, so Valve refused it like an unregistered guest. Origin-actor
    /// provenance still lets Valve/Core attribute and narrow the turn by sender
    /// (identity-changing capabilities stay stripped for non-owner origins), and
    /// unauthorized senders never reach this path because the registry refuses
    /// spoofed/cycle/depth-exceeding submissions first.
    pub async fn turn_submit_delegated_to_soul(
        &self,
        text: &str,
        sender_soul_id: &str,
        receiver_soul_id: &str,
    ) -> Result<Value, AdminError> {
        let actor = self.owner_actor.clone();
        let target = ActorId::new(receiver_soul_id);
        let now = self.handle.clock().now();
        let mut percept = Percept::minimal(
            actor.clone(),
            PlaceId::new("cli:terminal"),
            Audience::new([actor.clone(), target.clone()]),
            now,
            OpaquePayload::from_bytes(text.as_bytes()),
        );
        percept.origin_actor = Some(OriginActor::new(ActorId::new(sender_soul_id)));
        percept.taint = Taint::Trusted;
        percept.addressees = vec![target];
        percept.length = Some(text.len() as u64);
        self.ingest_turn_attachments(&mut percept)?;
        if let Some(pq) = self.handle.pre_queue_service() {
            let _ = pq.enrich_percept_async(&mut percept).await;
        }
        let outcome = self
            .handle
            .submit_and_wait_to_soul(receiver_soul_id, Input::Percept(Box::new(percept)))
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        Ok(json!({ "ok": true, "effects_spawned": outcome.effects_spawned }))
    }
    /// `turn.submit`: sends `text` into the inbound door as a trusted percept from the owner
    /// (or `actor`) at `place` (default `cli:terminal`) and waits for the owner step.
    pub async fn turn_submit_to_soul(
        &self,
        text: &str,
        actor: Option<&str>,
        place: Option<&str>,
        channel: Option<&str>,
        target_soul_id: &str,
    ) -> Result<Value, AdminError> {
        let actor = actor.map_or_else(|| self.owner_actor.clone(), ActorId::new);
        let target = ActorId::new(target_soul_id);
        let now = self.handle.clock().now();
        let mut percept = Percept::minimal(
            actor.clone(),
            PlaceId::new(place.unwrap_or("cli:terminal")),
            Audience::new([actor.clone(), target.clone()]),
            now,
            OpaquePayload::from_bytes(text.as_bytes()),
        );
        percept.taint = if actor == self.owner_actor {
            Taint::Trusted
        } else {
            Taint::Untrusted
        };
        percept.addressees = vec![target];
        percept.length = Some(text.len() as u64);
        percept.channel = channel.map(ChannelId::new);
        self.ingest_turn_attachments(&mut percept)?;
        if let Some(pq) = self.handle.pre_queue_service() {
            let _ = pq.enrich_percept_async(&mut percept).await;
        }
        let outcome = self
            .handle
            .submit_and_wait_to_soul(target_soul_id, Input::Percept(Box::new(percept)))
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        Ok(json!({ "ok": true, "effects_spawned": outcome.effects_spawned }))
    }

    pub async fn turn_submit(
        &self,
        text: &str,
        actor: Option<&str>,
        place: Option<&str>,
        channel: Option<&str>,
    ) -> Result<Value, AdminError> {
        let actor = actor.map_or_else(|| self.owner_actor.clone(), ActorId::new);
        let now = self.handle.clock().now();
        let mut percept = Percept::minimal(
            actor.clone(),
            PlaceId::new(place.unwrap_or("cli:terminal")),
            Audience::new([actor.clone(), ActorId::new("soul")]),
            now,
            OpaquePayload::from_bytes(text.as_bytes()),
        );
        percept.taint = if actor == self.owner_actor {
            Taint::Trusted
        } else {
            Taint::Untrusted
        };
        percept.addressees = vec![ActorId::new("soul")];
        percept.length = Some(text.len() as u64);
        percept.channel = channel.map(ChannelId::new);
        self.ingest_turn_attachments(&mut percept)?;
        if let Some(pq) = self.handle.pre_queue_service() {
            let _ = pq.enrich_percept_async(&mut percept).await;
        }
        let outcome = self
            .handle
            .submit_and_wait(Input::Percept(Box::new(percept)))
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        Ok(json!({ "ok": true, "effects_spawned": outcome.effects_spawned }))
    }

    /// `turn.submit` with a complete client-built percept (the TUI attaches files and lab
    /// actors). It still enters through the inbound door like any body's percept; the admin
    /// socket is owner-only, so the client is trusted to build it.
    pub async fn turn_submit_percept_to_soul(
        &self,
        mut percept: Percept,
        soul_id: &str,
    ) -> Result<Value, AdminError> {
        self.ingest_turn_attachments(&mut percept)?;
        if let Some(pq) = self.handle.pre_queue_service() {
            let _ = pq.enrich_percept_async(&mut percept).await;
        }
        let outcome = self
            .handle
            .submit_and_wait_to_soul(soul_id, Input::Percept(Box::new(percept)))
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        Ok(json!({ "ok": true, "effects_spawned": outcome.effects_spawned }))
    }

    pub async fn turn_submit_percept(&self, mut percept: Percept) -> Result<Value, AdminError> {
        self.ingest_turn_attachments(&mut percept)?;
        if let Some(pq) = self.handle.pre_queue_service() {
            let _ = pq.enrich_percept_async(&mut percept).await;
        }
        let outcome = self
            .handle
            .submit_and_wait(Input::Percept(Box::new(percept)))
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        Ok(json!({ "ok": true, "effects_spawned": outcome.effects_spawned }))
    }

    /// `turn.cancel` with additive `soul_id`: cancels only that soul's in-flight reasoning.
    pub fn turn_cancel_soul(&self, soul_id: Option<&str>) -> Result<Value, AdminError> {
        self.require_soul_known(soul_id)?;
        if soul_id.is_none() {
            return Ok(self.turn_cancel());
        }
        let n = self.handle.cancel_turn_for_soul(soul_id);
        if n > 0 {
            self.runlog.info("turn", "turn cancelled by owner");
        }
        Ok(json!({ "cancelled": n > 0 }))
    }

    /// Marks the logical turn `turn_id` terminal in Core (user Stop / regenerate),
    /// so parked approvals/questions/background jobs cannot wake it later.
    pub async fn turn_cancel_by_id(
        &self,
        soul_id: &str,
        turn_id: &str,
    ) -> Result<Value, AdminError> {
        self.require_soul_known(Some(soul_id))?;
        if !turn_id.starts_with("turn-") {
            return Err(AdminError::invalid_params("invalid turn identifier"));
        }
        let correlation_id = monoharness_protocol::CorrelationId::new(turn_id);
        let outcome = self
            .handle
            .submit_and_wait_to_soul(soul_id, Input::CancelTurn { correlation_id })
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        Ok(json!({ "ok": true, "effects_spawned": outcome.effects_spawned }))
    }

    /// `turn.cancel`: `{"cancelled": true|false}`.
    #[must_use]
    pub fn turn_cancel(&self) -> Value {
        let n = self.handle.cancel_turn();
        if n > 0 {
            self.runlog.info("turn", "turn cancelled by owner");
        }
        json!({ "cancelled": n > 0 })
    }
}

/// Extracts user-visible text from a chat event payload: speak-act payloads
/// in ThoughtBatch JSON, plain JSON `text`/`content` envelopes, or raw text.
fn chat_text_of_event(ev: &EventRecord) -> Option<String> {
    let text = String::from_utf8_lossy(ev.payload.as_bytes());
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let draft = crate::preview::draft_text_of(trimmed, ev.place.as_str());
    if !draft.trim().is_empty() {
        return Some(draft);
    }
    if trimmed.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            for key in ["text", "content", "message"] {
                if let Some(s) = v.get(key).and_then(Value::as_str)
                    && !s.trim().is_empty()
                {
                    return Some(s.to_owned());
                }
            }
            if let Some(s) = v.pointer("/message/text").and_then(Value::as_str)
                && !s.trim().is_empty()
            {
                return Some(s.to_owned());
            }
        }
        return None;
    }
    Some(trimmed.to_owned())
}

fn delegation_task_terminal(state: &str) -> bool {
    matches!(state, "completed" | "failed" | "cancelled" | "unknown")
}

/// Bounded watcher finalizing one delegation from receiver events (see
/// `spawn_delegation_watcher`); first terminal signal wins.
async fn watch_delegation_completion(
    souls: Arc<Mutex<crate::souls::SoulRegistry>>,
    handle: GatewayHandle,
    clock: Arc<dyn crate::clock::Clock>,
    task_id: String,
    receiver: String,
    mut scanned: usize,
    timeout_ms: u64,
) {
    fn finalize(
        souls: &Arc<Mutex<crate::souls::SoulRegistry>>,
        clock: &Arc<dyn crate::clock::Clock>,
        task_id: &str,
        state: &str,
        summary: Option<String>,
        error_code: Option<String>,
        error_message: Option<String>,
    ) {
        let mut reg = souls.lock_unpoisoned("souls registry lock");
        let Some(current) = reg.task_routable(task_id) else {
            return;
        };
        if delegation_task_terminal(&current.state) {
            return;
        }
        let (state, summary) = if current.cancel_requested && state == "completed" {
            ("cancelled", summary)
        } else {
            (state, summary)
        };
        let _ = reg.set_task_state(
            task_id,
            state,
            clock.now().as_millis(),
            summary.map(|s| crate::souls::bounded_result_summary(&s)),
            error_code,
            error_message,
        );
    }

    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    let mut last_speak: Option<String> = None;
    let mut silent_since: Option<(std::time::Instant, monoharness_core::DecisionOutcome)> = None;
    loop {
        {
            let reg = souls.lock_unpoisoned("souls registry lock");
            match reg.task_routable(&task_id) {
                None => return,
                Some(current) if delegation_task_terminal(&current.state) => return,
                Some(_) => {}
            }
        }
        let events = if receiver == crate::souls::DEFAULT_SOUL_ID {
            handle.read_events().await.unwrap_or_default()
        } else {
            handle
                .read_events_for_soul(Some(&receiver))
                .await
                .unwrap_or_default()
        };
        let fresh: Vec<&EventRecord> = events.iter().skip(scanned).collect();
        scanned = events.len();
        for ev in fresh {
            match &ev.detail {
                Some(EventDetail::Action { capability_id, .. })
                    if capability_id.as_str() == "chat.speak" =>
                {
                    if let Some(text) = chat_text_of_event(ev) {
                        finalize(
                            &souls,
                            &clock,
                            &task_id,
                            "completed",
                            Some(text),
                            None,
                            None,
                        );
                        return;
                    }
                }
                Some(EventDetail::Failure {
                    component, detail, ..
                }) => {
                    finalize(
                        &souls,
                        &clock,
                        &task_id,
                        "failed",
                        Some(format!("{component}: {detail}")),
                        Some("turn_failed".to_owned()),
                        Some(detail.clone()),
                    );
                    return;
                }
                Some(EventDetail::Decision { outcome, .. })
                    if matches!(
                        outcome,
                        monoharness_core::DecisionOutcome::Silent
                            | monoharness_core::DecisionOutcome::DoorBlocked
                    ) =>
                {
                    silent_since.get_or_insert_with(|| (std::time::Instant::now(), *outcome));
                }
                _ if ev.kind == EventKind::Thought => {
                    if let Some(text) = chat_text_of_event(ev) {
                        last_speak = Some(text);
                    }
                }
                _ => {}
            }
        }
        if let Some((since, outcome)) = silent_since
            && since.elapsed() >= std::time::Duration::from_millis(500)
        {
            if outcome == monoharness_core::DecisionOutcome::DoorBlocked {
                finalize(
                    &souls,
                    &clock,
                    &task_id,
                    "failed",
                    Some(last_speak.unwrap_or_else(|| {
                        "door_blocked: receiver door refused the delegated turn".to_owned()
                    })),
                    Some("door_blocked".to_owned()),
                    Some("receiver door refused the delegated percept".to_owned()),
                );
            } else {
                finalize(
                    &souls,
                    &clock,
                    &task_id,
                    "completed",
                    Some(last_speak.unwrap_or_default()),
                    None,
                    None,
                );
            }
            return;
        }
        if std::time::Instant::now() >= deadline {
            finalize(
                &souls,
                &clock,
                &task_id,
                "unknown",
                Some(last_speak.unwrap_or_else(|| {
                    "delegation timed out waiting for receiver turn".to_owned()
                })),
                Some("completion_timeout".to_owned()),
                Some("receiver turn did not complete within the delegation window".to_owned()),
            );
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// Chat place metadata sidecar (`chat_places.json`): titles/tombstones only;
/// events stay the immutable audit log (production Wave-2 helpers).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct ChatPlaceMeta {
    soul_id: String,
    place_id: String,
    title: String,
    created_at_ms: u64,
    updated_at_ms: u64,
    deleted: bool,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct ChatPlacesFile {
    #[serde(default)]
    places: BTreeMap<String, ChatPlaceMeta>,
}

fn chat_place_key(soul_id: &str, place_id: &str) -> String {
    format!("{soul_id}\u{1f}{place_id}")
}

fn valid_chat_place_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.contains("..")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || ":_-./".contains(c))
}

fn valid_chat_title(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && !s.chars().any(|c| c.is_control())
}

fn chat_place_view(meta: &ChatPlaceMeta) -> Value {
    json!({
        "soul_id": meta.soul_id,
        "place_id": meta.place_id,
        "title": meta.title,
        "created_at_ms": meta.created_at_ms,
        "updated_at_ms": meta.updated_at_ms,
    })
}

fn project_chat_event(ev: &EventRecord) -> Value {
    let (role, text) = match &ev.detail {
        Some(EventDetail::Action { capability_id, .. })
            if capability_id.as_str() == "chat.speak" =>
        {
            ("assistant", chat_text_of_event(ev).unwrap_or_default())
        }
        Some(EventDetail::Failure {
            component, detail, ..
        }) => ("event", format!("{component}: {detail}")),
        _ if ev.kind == EventKind::Percept => ("user", chat_text_of_event(ev).unwrap_or_default()),
        _ => ("event", String::new()),
    };
    json!({
        "event_id": ev.id.as_u64(),
        "kind": ev.kind.as_str(),
        "actor_id": ev.actor.as_str(),
        "place": ev.place.as_str(),
        "timestamp_ms": ev.timestamp_ms.as_millis(),
        "role": role,
        "text": crate::souls::bounded_result_summary(&text),
        "attachment_handle_ids": ev.attachments.iter().map(|h| h.handle_id.clone()).collect::<Vec<_>>(),
    })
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

/// Applies a JSON merge `patch` to `monoharness.toml` on disk exactly like `config.apply` does
/// (`.bak` written first, comments preserved, `null` removes a key, validated before the write)
/// but without reloading a running gateway. Used by a TUI that has no gateway yet.
pub fn apply_config_patch_to_file(
    config_path: &std::path::Path,
    secrets_path: &std::path::Path,
    patch: &Value,
) -> Result<(), ConfigError> {
    let Some(obj) = patch.as_object() else {
        return Err(ConfigError::InvalidType {
            key: "patch".to_owned(),
            expected: "JSON object",
        });
    };
    update_config_with_backup(config_path, secrets_path, |doc| {
        merge_table(doc.as_table_mut(), obj, "")
    })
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
    match monoharness_valve::approvals::classify_action_risk(
        flags,
        false,
        false,
        Taint::Trusted,
        Default::default(),
    ) {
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
            "version = 1\ndata_dir = {:?}\n\n[model]\nprovider = \"scripted\"\n\n[plugins.workspace]\nenabled = false\nkind = \"capability\"\ntransport = \"stdio\"\ncommand = \"/bin/true\"\n\n[plugins.\"web-search\"]\nenabled = false\nkind = \"capability\"\ntransport = \"stdio\"\ncommand = \"/bin/true\"\n",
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
                provider: None,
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
            .register_local_plugin_install("telegram", &tg_bin, None)
            .await
            .expect("install telegram");
        assert_eq!(r1["enabled"], json!(false));

        let r2 = owner
            .register_local_plugin_install("whatsapp", &wa_bin, None)
            .await
            .expect("install whatsapp");
        assert_eq!(r2["enabled"], json!(false));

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
