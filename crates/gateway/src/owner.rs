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

use monoharness_core::{Input, ModelPurpose};
use monoharness_protocol::{
    ActorId, ApprovalResolveParams, Audience, BodyId, CapabilityDescriptor, CapabilityFlags,
    ChannelId, OpaquePayload, Percept, PlaceId, Taint,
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
            concierge_ready: ready_rx,
            concierge_guard: Some(Arc::new(ConciergeShutdownGuard { shutdown_tx })),
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            let concierge_handle = owner.clone_without_guard();
            crate::concierge::spawn_concierge_body(concierge_handle, shutdown_rx, ready_tx);
        }
        owner
    }

    fn clone_without_guard(&self) -> Self {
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

    pub fn config_get_soul(&self, params: &Value) -> Result<Value, AdminError> {
        match params.get("soul_id").and_then(Value::as_str) {
            None | Some(crate::souls::DEFAULT_SOUL_ID) => self.config_get(),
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

    pub fn souls_list(&self) -> Result<Value, AdminError> {
        self.souls
            .lock_unpoisoned("souls registry lock")
            .list_value()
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

    pub fn souls_create(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .create_soul(params, "owner", true, now_ms)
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
            {
                let mut reg = self.souls.lock_unpoisoned("souls registry lock");
                reg.set_task_state(&task.task_id, "dispatched", now_ms, None, None, None)?;
            }
            let text = task.message_text.clone().unwrap_or_default();
            match self
                .turn_submit_to_soul(
                    &text,
                    Some(&task.sender_soul_id),
                    None,
                    None,
                    &task.receiver_soul_id,
                )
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
                }
                Err(e) => {
                    let mut reg = self.souls.lock_unpoisoned("souls registry lock");
                    reg.set_task_state(
                        &task.task_id,
                        "failed",
                        self.handle.clock().now().as_millis(),
                        None,
                        Some("delivery_failed".to_owned()),
                        Some(e.message.clone()),
                    )?;
                }
            }
        }
        let reg = self.souls.lock_unpoisoned("souls registry lock");
        Ok(reg
            .task_routable(&task.task_id)
            .map(|t| t.view(true))
            .unwrap_or_else(|| task.view(true)))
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
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AdminError::invalid_params("missing string param 'person_id'"))?
            .to_owned();
        let categories: Vec<String> = params
            .get("categories")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_else(|| {
                crate::user_memory::USER_MEMORY_CATEGORIES
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect()
            });
        let facts = um.facts_for(&[person_id], &categories);
        Ok(json!({ "facts": facts }))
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
            cache.entries = crate::governance::pending_approvals_with_router(
                &events,
                &self.owner_actor,
                &crate::governance::build_valve_config(&cfg),
                mac_key,
                Some(self.handle.router()),
                &b2p,
            );
            cache.last_id = events.last().map(|e| e.id);
        } else if !cache.entries.is_empty() {
            let b2p = self.body_to_plugin_map();
            let router = self.handle.router();
            for entry in &mut cache.entries {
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

    /// `true` when `entry` counts as logged in: it has its own key (secrets or env), or it is a
    /// keyless provider the owner enabled in `/provider`.
    fn is_logged_in(&self, entry: &CatalogEntry, secrets: &ProviderSecrets) -> bool {
        secrets
            .api_key_for(entry, |n| std::env::var(n).ok())
            .is_some()
            || (entry.keyless
                && self
                    .config
                    .lock_unpoisoned("owner config lock")
                    .enabled_providers
                    .iter()
                    .any(|p| p == &entry.id))
    }

    /// `providers.list`: `{current:{provider,model}, providers:[{id,label,keyless,key_set,
    /// key_source,logged_in,custom,base_url,discovery,default_model,current}]}` from the
    /// catalog, the named custom providers and key state. Never returns key material.
    pub fn providers_list(&self) -> Result<Value, AdminError> {
        let secrets = self.load_secrets()?;
        let (current, model, custom_ids, enabled) = {
            let cfg = self.config.lock_unpoisoned("owner config lock");
            (
                cfg.model.catalog_provider.clone(),
                cfg.model.model.clone(),
                cfg.custom_providers
                    .iter()
                    .map(|e| e.id.clone())
                    .collect::<Vec<_>>(),
                cfg.enabled_providers.clone(),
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
                json!({
                    "id": e.id,
                    "label": e.label,
                    "keyless": e.keyless,
                    "key_set": source.is_some(),
                    "key_source": source,
                    "logged_in": self.is_logged_in(e, &secrets),
                    "enabled": enabled.contains(&e.id),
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
                    "provider": entry.id, "models": l.models, "fetched_at_ms": l.fetched_at_ms,
                    "stale": false, "cached": true, "error": null,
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
                "models": cached.as_ref().map_or_else(Vec::new, |l| l.models.clone()),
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
            "provider": entry.id, "models": list.models, "fetched_at_ms": list.fetched_at_ms,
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
        let in_use = cfg.model.catalog_provider.as_deref() == Some(entry.id.as_str())
            || cfg
                .model
                .purposes
                .values()
                .any(|p| p.catalog_provider.as_deref() == Some(entry.id.as_str()));
        let mut rebuilt = false;
        if in_use && cfg.model.provider != crate::config::ModelProviderKind::Scripted {
            let secrets = self.load_secrets()?;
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
        if cache_dirty {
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
        new_cfg: GatewayConfig,
        secrets: Option<ProviderSecrets>,
        secrets_changed: bool,
        verb: &str,
    ) -> Result<ReloadReport, AdminError> {
        let old = self.config_snapshot();
        let mut report = ReloadReport {
            restart_required: crate::config_schema::restart_required_keys(&old, &new_cfg),
            ..ReloadReport::default()
        };

        if old.model != new_cfg.model || secrets_changed {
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

    /// `plugins.list`.
    #[must_use]
    pub fn plugins_list(&self) -> Value {
        json!({ "plugins": self.supervisor.list() })
    }

    /// `marketplace.catalog`: versioned official catalog with computed approval flags.
    pub fn marketplace_catalog(&self) -> Result<Value, AdminError> {
        let catalog = crate::marketplace::official_catalog()
            .map_err(|e| AdminError::server(e.to_string()))?;
        Ok(catalog.to_query_value())
    }

    /// `marketplace.info`: one official catalog entry by canonical id,
    /// with optional `locale` resolving beginner-friendly public copy.
    pub fn marketplace_info(&self, id: &str, locale: Option<&str>) -> Result<Value, AdminError> {
        let catalog = crate::marketplace::official_catalog()
            .map_err(|e| AdminError::server(e.to_string()))?;
        catalog
            .info_query_value_for_locale(id, locale)
            .map_err(|e| match e {
                crate::marketplace::MarketplaceError::UnknownPlugin(_) => {
                    AdminError::invalid_params(e.to_string())
                }
                _ => AdminError::server(e.to_string()),
            })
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
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("toml.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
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
