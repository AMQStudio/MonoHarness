//! Plugin supervision shared by `monoharness serve` and a TUI hosting the gateway.
//!
//! The supervisor owns every plugin child process: it autostarts `enabled = true` plugins in
//! dependency order, pipes stderr into the runtime log (`plugin:<id>`) and a last-20-lines
//! buffer, watches for exit or body-RPC disconnect, restarts with backoff (1 s / 5 s / 30 s,
//! giving up at the 4th failure in 10 minutes), and guards each plugin with an advisory lock
//! `<data_dir>/plugins/<id>.lock` (state `running_elsewhere` when another process holds it).
//! Backoff uses the injected [`Clock`], so tests advance a [`crate::VirtualClock`] instead of
//! sleeping.

use crate::sync_util::UnpoisonedMutexExt;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use monoharness_protocol::BodyId;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{broadcast, oneshot, watch};
use tokio::task::JoinHandle;

use crate::clock::Clock;
use crate::config::{BodyTransportConfig, PluginConfig};
use crate::lock::{FileLock, LockError, acquire_plugin_lock};
use crate::plugins::{
    BuiltinExtension, PluginEnvContext, build_plugin_env, merge_builtin_plugins,
    resolve_plugin_boot_order,
};
use crate::runlog::RunLog;
use crate::runtime::GatewayHandle;
use crate::waist2::BodyRouter;

/// Number of trailing stderr lines kept per plugin.
pub const STDERR_TAIL_LINES: usize = 20;
/// The longest line of a plugin that is written down in one piece, in bytes.
const MOST_IN_A_LINE: u64 = 64 * 1024;

const BODY_POLL_INTERVAL: Duration = Duration::from_millis(200);
const STOP_GRACE: Duration = Duration::from_secs(2);
const FIRST_OUTCOME_TIMEOUT: Duration = Duration::from_secs(20);
const ON_DEMAND_ACTIVATE_TIMEOUT: Duration = Duration::from_secs(5);
const STDERR_DRAIN: Duration = Duration::from_millis(500);
/// How often a `needs_setup` plugin is re-checked (auto-start after pairing / secret set).
const READINESS_POLL: Duration = Duration::from_secs(2);

/// Lifecycle state of a supervised plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginState {
    Stopped,
    Starting,
    Running,
    Failed,
    /// Another process holds `<data_dir>/plugins/<id>.lock`; nothing is spawned here.
    RunningElsewhere,
    /// The adapter cannot start yet (not paired, secret missing); see `needs`.
    NeedsSetup,
}

impl PluginState {
    /// Wire label (`stopped`, `starting`, `running`, `failed`, `running_elsewhere`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Failed => "failed",
            Self::RunningElsewhere => "running_elsewhere",
            Self::NeedsSetup => "needs_setup",
        }
    }
}

/// Snapshot of one plugin for `plugins.list` / `status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginInfo {
    pub id: String,
    pub enabled: bool,
    pub state: PluginState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_id: Option<String>,
    /// Clock time (epoch ms) of the next scheduled restart while backing off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at_ms: Option<u64>,
    #[serde(default)]
    pub stderr_tail: Vec<String>,
    /// What a `needs_setup` plugin is missing: `pairing`, `secret:<NAME>`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
}

/// Plugin state change published on [`PluginSupervisor::subscribe`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginStateEvent {
    pub id: String,
    pub state: PluginState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at_ms: Option<u64>,
    #[serde(default)]
    pub ts_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
}

/// Restart backoff policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartPolicy {
    /// Delay before restart number `n` (1-based, clamped to the last entry).
    pub delays_ms: Vec<u64>,
    /// Give up when this many failures happened inside `window_ms` (the 4th failure: delays
    /// 1 s, 5 s, 30 s are used, then no further restart).
    pub max_failures: usize,
    pub window_ms: u64,
}

impl Default for RestartPolicy {
    fn default() -> Self {
        Self {
            delays_ms: vec![1_000, 5_000, 30_000],
            max_failures: 4,
            window_ms: 600_000,
        }
    }
}

impl RestartPolicy {
    fn delay_for(&self, failures_in_window: usize) -> u64 {
        let idx = failures_in_window.saturating_sub(1);
        self.delays_ms
            .get(idx)
            .or_else(|| self.delays_ms.last())
            .copied()
            .unwrap_or(1_000)
    }
}

/// Supervisor API error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SupervisorError {
    UnknownPlugin(String),
}

impl fmt::Display for SupervisorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownPlugin(id) => write!(f, "unknown plugin '{id}'"),
        }
    }
}

impl std::error::Error for SupervisorError {}

/// A connected app that worked and stopped without anybody asking for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LostPlugin {
    pub plugin_id: String,
    /// The assistant whose own connection it is; `None` for one that all share.
    pub soul_id: Option<String>,
    /// It must be linked or given its key again; otherwise it only failed too often.
    pub must_be_set_up: bool,
}

/// What the first start attempt of a run ended in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstOutcome {
    Running,
    RunningElsewhere,
    Failed,
    /// The adapter is not ready (pairing / secret missing); nothing was spawned.
    NeedsSetup,
    /// Still starting when the wait gave up, or already running before this call.
    Pending,
}

struct RunCtl {
    stop: watch::Sender<bool>,
    join: JoinHandle<()>,
}

struct Slot {
    config: PluginConfig,
    state: PluginState,
    reason: Option<String>,
    pid: Option<u32>,
    body_id: Option<String>,
    retry_at_ms: Option<u64>,
    tail: VecDeque<String>,
    needs: Vec<String>,
    run: Option<RunCtl>,
    /// It has worked since it was last started or stopped on purpose.
    worked: bool,
    starting: Option<watch::Receiver<Option<FirstOutcome>>>,
}

impl Slot {
    fn new(config: PluginConfig) -> Self {
        Self {
            config,
            state: PluginState::Stopped,
            reason: None,
            pid: None,
            body_id: None,
            retry_at_ms: None,
            tail: VecDeque::new(),
            needs: Vec::new(),
            run: None,
            worked: false,
            starting: None,
        }
    }

    fn info(&self) -> PluginInfo {
        PluginInfo {
            id: self.config.id.clone(),
            enabled: self.config.enabled,
            state: self.state,
            reason: self.reason.clone(),
            pid: self.pid,
            body_id: self.body_id.clone(),
            retry_at_ms: self.retry_at_ms,
            stderr_tail: self.tail.iter().cloned().collect(),
            needs: self.needs.clone(),
        }
    }
}

#[derive(Default)]
struct Table {
    order: Vec<String>,
    slots: BTreeMap<String, Slot>,
}

struct SupInner {
    router: BodyRouter,
    env_ctx: Mutex<PluginEnvContext>,
    clock: Arc<dyn Clock>,
    runlog: RunLog,
    policy: RestartPolicy,
    table: Mutex<Table>,
    builtins: Mutex<Vec<BuiltinExtension>>,
    warned_shadowed: Mutex<BTreeSet<String>>,
    events: broadcast::Sender<PluginStateEvent>,
    /// Soul this supervisor's instances are bound to (registered body ids
    /// `"{plugin}@{soul}"`); `None` for the default/global supervisor.
    soul_id: Option<String>,
}

/// Owns plugin processes for the lock-holding gateway process. Cheap to clone.
#[derive(Clone)]
pub struct PluginSupervisor {
    inner: Arc<SupInner>,
}

impl PluginSupervisor {
    /// Where the words of its plugins are written down.
    pub(crate) fn runlog(&self) -> RunLog {
        self.inner.runlog.clone()
    }

    /// Creates a supervisor for `configs` (nothing is started yet).
    #[must_use]
    pub fn new(
        handle: GatewayHandle,
        env_ctx: PluginEnvContext,
        clock: Arc<dyn Clock>,
        runlog: RunLog,
        policy: RestartPolicy,
        configs: Vec<PluginConfig>,
    ) -> Self {
        Self::build(
            handle.router().clone(),
            env_ctx,
            clock,
            runlog,
            policy,
            configs,
            None,
        )
    }

    /// Creates a soul-bound supervisor from a bare router (owner-task use, where
    /// no [`GatewayHandle`] exists yet). Instances register as `"{plugin}@{soul}"`.
    #[must_use]
    pub fn new_for_soul_with_router(
        router: BodyRouter,
        env_ctx: PluginEnvContext,
        clock: Arc<dyn Clock>,
        runlog: RunLog,
        policy: RestartPolicy,
        configs: Vec<PluginConfig>,
        soul_id: String,
    ) -> Self {
        Self::build(
            router,
            env_ctx,
            clock,
            runlog,
            policy,
            configs,
            Some(soul_id),
        )
    }

    fn build(
        router: BodyRouter,
        env_ctx: PluginEnvContext,
        clock: Arc<dyn Clock>,
        runlog: RunLog,
        policy: RestartPolicy,
        configs: Vec<PluginConfig>,
        soul_id: Option<String>,
    ) -> Self {
        runlog.register_secret_values(env_ctx.plugin_env.values().map(|s| s.expose()));
        let mut table = Table::default();
        for cfg in configs {
            if table.slots.contains_key(&cfg.id) {
                continue;
            }
            table.order.push(cfg.id.clone());
            table.slots.insert(cfg.id.clone(), Slot::new(cfg));
        }
        let (events, _rx) = broadcast::channel(256);
        Self {
            inner: Arc::new(SupInner {
                router,
                env_ctx: Mutex::new(env_ctx),
                clock,
                runlog,
                policy,
                table: Mutex::new(table),
                builtins: Mutex::new(Vec::new()),
                warned_shadowed: Mutex::new(BTreeSet::new()),
                events,
                soul_id,
            }),
        }
    }

    /// Registers built-in extensions on this supervisor, ignoring any configured duplicate IDs
    /// and logging old installed copies once.
    pub fn set_builtins(&self, builtins: Vec<BuiltinExtension>) {
        if builtins.is_empty() {
            return;
        }
        let data_dir = self.inner.env_ctx().data_dir;
        for ext in &builtins {
            if let Some(dir) = data_dir.as_deref() {
                let legacy = crate::marketplace::plugin_install_root().join(&ext.id);
                let data_legacy = dir.join("plugins").join(&ext.id);
                for candidate in [legacy, data_legacy] {
                    let has_manifest = candidate.join("mono.plugin.toml").is_file()
                        || candidate.join("plugin.toml").is_file()
                        || candidate.join("manifest.toml").is_file();
                    if has_manifest {
                        let key = format!("{}:{}", ext.id, candidate.display());
                        let first = self
                            .inner
                            .warned_shadowed
                            .lock_unpoisoned("supervisor warned shadowed lock")
                            .insert(key);
                        if first {
                            self.inner.runlog.warn(
                                "plugins",
                                &format!(
                                    "ignoring installed copy of built-in extension '{}' at '{}'; built-in version is used",
                                    ext.id,
                                    candidate.display()
                                ),
                            );
                        }
                    }
                }
            }
        }
        let ignored = {
            let mut t = self.inner.table.lock_unpoisoned("supervisor table lock");
            let existing: Vec<PluginConfig> = t
                .order
                .iter()
                .filter_map(|id| t.slots.get(id).map(|s| s.config.clone()))
                .collect();
            let (merged, dup) = merge_builtin_plugins(&builtins, existing);
            t.order.clear();
            for cfg in merged {
                let id = cfg.id.clone();
                if let Some(slot) = t.slots.get_mut(&id) {
                    slot.config = cfg;
                } else {
                    t.slots.insert(id.clone(), Slot::new(cfg));
                }
                t.order.push(id);
            }
            dup
        };
        for id in ignored {
            let key = format!("cfg:{id}");
            let first = self
                .inner
                .warned_shadowed
                .lock_unpoisoned("supervisor warned shadowed lock")
                .insert(key);
            if first {
                self.inner.runlog.warn(
                    "plugins",
                    &format!(
                        "ignoring configured plugin '{id}' because it is built into MonoHarness"
                    ),
                );
            }
        }
        *self
            .inner
            .builtins
            .lock_unpoisoned("supervisor builtins lock") = builtins;
    }

    /// Returns all built-in extensions registered on this supervisor.
    #[must_use]
    pub fn builtins(&self) -> Vec<BuiltinExtension> {
        self.inner
            .builtins
            .lock_unpoisoned("supervisor builtins lock")
            .clone()
    }

    /// Looks up a registered built-in extension by plugin ID.
    #[must_use]
    pub fn builtin(&self, id: &str) -> Option<BuiltinExtension> {
        self.inner
            .builtins
            .lock_unpoisoned("supervisor builtins lock")
            .iter()
            .find(|b| b.id == id)
            .cloned()
    }

    /// Returns `true` when `id` is a built-in extension.
    #[must_use]
    pub fn is_builtin(&self, id: &str) -> bool {
        self.inner
            .builtins
            .lock_unpoisoned("supervisor builtins lock")
            .iter()
            .any(|b| b.id == id)
    }

    fn contributes_for(
        &self,
        config: &PluginConfig,
    ) -> Result<Option<crate::plugins::PluginContributes>, String> {
        if let Some(ext) = self.builtin(&config.id) {
            return ext.contributes();
        }
        plugin_contributes_for_config(config)
    }

    /// Subscribes to plugin state changes.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<PluginStateEvent> {
        self.inner.events.subscribe()
    }

    /// Snapshot of every plugin in configuration order.
    #[must_use]
    pub fn list(&self) -> Vec<PluginInfo> {
        let t = self.inner.table.lock_unpoisoned("supervisor table lock");
        t.order
            .iter()
            .filter_map(|id| t.slots.get(id))
            .map(Slot::info)
            .collect()
    }

    /// Replaces the secrets that plugins get. A running plugin reads them at its next start.
    pub fn set_plugin_env(
        &self,
        env: std::collections::BTreeMap<String, monoharness_reason::SecretString>,
    ) {
        let values = env.values().map(|s| s.expose());
        self.inner.runlog.register_secret_values(values);
        let mut ctx = self.inner.env_ctx.lock_unpoisoned("plugin env lock");
        ctx.plugin_env = env;
    }

    /// The folders and keys that its plugins start with.
    #[must_use]
    pub fn env_context(&self) -> PluginEnvContext {
        self.inner.env_ctx()
    }

    /// Runs the readiness check of plugin `id` (used to refuse enabling an unready adapter). What
    /// is missing is kept, so that [`Self::info`] tells it also while the plugin is off.
    pub async fn readiness(&self, id: &str) -> Option<crate::readiness::Readiness> {
        let config = self
            .inner
            .table
            .lock_unpoisoned("supervisor table lock")
            .slots
            .get(id)
            .map(|s| s.config.clone())?;
        let ready = self.inner.readiness(&config).await;
        let mut table = self.inner.table.lock_unpoisoned("supervisor table lock");
        if let Some(slot) = table.slots.get_mut(id)
            && slot.state != PluginState::Running
        {
            slot.needs.clone_from(&ready.needs);
        }
        Some(ready)
    }

    /// Snapshot of one plugin.
    #[must_use]
    pub fn info(&self, id: &str) -> Option<PluginInfo> {
        self.inner
            .table
            .lock_unpoisoned("supervisor table lock")
            .slots
            .get(id)
            .map(Slot::info)
    }

    /// Starts every `enabled = true` plugin in dependency order. A plugin with a missing or
    /// cyclic hard dependency becomes `Failed` with the reason; the others still start.
    pub async fn start_enabled(&self) {
        let weak = Arc::downgrade(&self.inner);
        let activator: crate::waist2::PluginActivator = Arc::new(move |events| {
            let weak = weak.clone();
            Box::pin(async move {
                let Some(inner) = weak.upgrade() else {
                    return false;
                };
                PluginSupervisor { inner }.activate_for(&events).await
            })
        });
        self.inner
            .router
            .set_activator(self.inner.soul_id.clone(), activator);
        let (configs, rbac) = {
            let t = self.inner.table.lock_unpoisoned("supervisor table lock");
            (
                t.order
                    .iter()
                    .filter_map(|id| t.slots.get(id))
                    .map(|s| s.config.clone())
                    .collect::<Vec<_>>(),
                self.inner.env_ctx().rbac_enabled,
            )
        };
        let builtin: &[&str] = if rbac { &["rbac"] } else { &[] };
        let plan = resolve_plugin_boot_order(&configs, builtin);
        for skip in &plan.skipped {
            self.inner.set_state(
                &skip.id,
                PluginState::Failed,
                Some(skip.reason.clone()),
                None,
                None,
                None,
            );
        }
        let mut bad: BTreeSet<String> = plan.skipped.iter().map(|s| s.id.clone()).collect();
        for plugin in plan.ordered {
            if let Some(dep) = plugin
                .dependencies
                .iter()
                .find(|d| bad.contains(d.as_str()))
            {
                self.inner.set_state(
                    &plugin.id,
                    PluginState::Failed,
                    Some(format!("required dependency '{dep}' failed to start")),
                    None,
                    None,
                    None,
                );
                bad.insert(plugin.id.clone());
                continue;
            }
            // A plugin that guards actions starts at once, whatever wakes it otherwise.
            if let Ok(Some(c)) = self.contributes_for(&plugin)
                && !c.matches_activation("on_startup")
                && c.events.hooks.is_empty()
            {
                continue;
            }
            if let Ok(FirstOutcome::Failed | FirstOutcome::NeedsSetup) =
                self.start(&plugin.id).await
            {
                bad.insert(plugin.id.clone());
            }
        }
    }

    /// Starts a plugin (resetting its failure history) and waits for its first start outcome.
    /// A plugin that is already running is left untouched.
    pub async fn start(&self, id: &str) -> Result<FirstOutcome, SupervisorError> {
        self.start_with_timeout(id, FIRST_OUTCOME_TIMEOUT, false)
            .await
    }

    async fn start_with_timeout(
        &self,
        id: &str,
        timeout: Duration,
        wait_existing: bool,
    ) -> Result<FirstOutcome, SupervisorError> {
        let mut rx = {
            let mut t = self.inner.table.lock_unpoisoned("supervisor table lock");
            let slot = t
                .slots
                .get_mut(id)
                .ok_or_else(|| SupervisorError::UnknownPlugin(id.to_owned()))?;
            if slot.run.as_ref().is_some_and(|r| !r.join.is_finished()) {
                if wait_existing {
                    if let Some(existing) = slot.starting.clone() {
                        existing
                    } else if slot.state == PluginState::Running {
                        return Ok(FirstOutcome::Running);
                    } else {
                        return Ok(FirstOutcome::Pending);
                    }
                } else {
                    return Ok(FirstOutcome::Pending);
                }
            } else {
                let (stop_tx, stop_rx) = watch::channel(false);
                let (first_tx, first_rx) = oneshot::channel();
                let (start_tx, start_rx) = watch::channel(None);
                let inner = Arc::clone(&self.inner);
                let config = slot.config.clone();
                let join = tokio::spawn(supervise(inner, config, stop_rx, first_tx));
                let inner_done = Arc::clone(&self.inner);
                let id_done = id.to_owned();
                tokio::spawn(async move {
                    let outcome = first_rx.await.unwrap_or(FirstOutcome::Failed);
                    let _ = start_tx.send(Some(outcome));
                    let mut t = inner_done.table.lock_unpoisoned("supervisor table lock");
                    if let Some(s) = t.slots.get_mut(&id_done) {
                        s.starting = None;
                    }
                });
                slot.run = Some(RunCtl {
                    stop: stop_tx,
                    join,
                });
                slot.starting = Some(start_rx.clone());
                start_rx
            }
        };
        Ok(tokio::time::timeout(timeout, rx.wait_for(Option::is_some))
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|v| *v)
            .unwrap_or(FirstOutcome::Pending))
    }

    /// Stops a plugin: cancels any pending restart, asks the body to shut down, then kills the
    /// process if it lingers. Idempotent.
    pub async fn stop(&self, id: &str) -> Result<(), SupervisorError> {
        let run = {
            let mut t = self.inner.table.lock_unpoisoned("supervisor table lock");
            let slot = t
                .slots
                .get_mut(id)
                .ok_or_else(|| SupervisorError::UnknownPlugin(id.to_owned()))?;
            slot.run.take()
        };
        if let Some(run) = run {
            let _ = run.stop.send(true);
            let _ = run.join.await;
        }
        self.inner.router.withdraw_hooks(&self.inner.instance(id));
        // The run loop already reported `stopped`; only a plugin that was never started (or
        // failed and gave up) still needs the state reset. Log the stop once.
        let already_stopped = self
            .inner
            .table
            .lock_unpoisoned("supervisor table lock")
            .slots
            .get(id)
            .is_some_and(|s| s.state == PluginState::Stopped);
        if !already_stopped {
            self.inner
                .set_state(id, PluginState::Stopped, None, None, None, None);
        }
        Ok(())
    }

    /// True if plugin `id` declares no `activation_events` or matches `event`.
    #[must_use]
    pub fn should_activate_for(&self, id: &str, event: &str) -> bool {
        let cfg = self
            .inner
            .table
            .lock_unpoisoned("supervisor table lock")
            .slots
            .get(id)
            .map(|s| s.config.clone());
        match cfg.and_then(|c| self.contributes_for(&c).ok().flatten()) {
            Some(c) => c.matches_activation(event),
            None => true,
        }
    }

    /// Starts enabled, stopped plugins whose manifest explicitly declares an `activation_events`
    /// entry matching any event in `events` (waiting on an already in-flight start so concurrent
    /// callers start each plugin once). Returns `true` if at least one matching plugin is running.
    pub async fn activate_for(&self, events: &[String]) -> bool {
        if events.is_empty() {
            return false;
        }
        let candidates: Vec<(String, PluginConfig)> = {
            let t = self.inner.table.lock_unpoisoned("supervisor table lock");
            t.order
                .iter()
                .filter_map(|id| {
                    let slot = t.slots.get(id)?;
                    if !slot.config.enabled {
                        return None;
                    }
                    let eligible_state =
                        slot.state == PluginState::Stopped || slot.starting.is_some();
                    if !eligible_state {
                        return None;
                    }
                    Some((id.clone(), slot.config.clone()))
                })
                .collect()
        };
        let mut activated = false;
        for (id, cfg) in candidates {
            let Ok(Some(contributes)) = self.contributes_for(&cfg) else {
                continue;
            };
            if contributes.activation_events.is_empty() {
                continue;
            }
            if !events.iter().any(|ev| self.should_activate_for(&id, ev)) {
                continue;
            }
            if matches!(
                self.start_with_timeout(&id, ON_DEMAND_ACTIVATE_TIMEOUT, true)
                    .await,
                Ok(FirstOutcome::Running)
            ) {
                activated = true;
            }
        }
        activated
    }

    /// Plugin ids subscribed to `event` via `[contributes.events].observe`.
    #[must_use]
    pub fn observers_for_event(&self, event: &str) -> Vec<String> {
        let t = self.inner.table.lock_unpoisoned("supervisor table lock");
        t.order
            .iter()
            .filter_map(|id| {
                let slot = t.slots.get(id)?;
                if !slot.config.enabled {
                    return None;
                }
                let c = self.contributes_for(&slot.config).ok().flatten()?;
                c.events
                    .observe
                    .iter()
                    .any(|e| e == event)
                    .then(|| id.clone())
            })
            .collect()
    }

    /// Stops then starts a plugin.
    pub async fn restart(&self, id: &str) -> Result<FirstOutcome, SupervisorError> {
        self.stop(id).await?;
        self.start(id).await
    }

    /// Stops every plugin (used at gateway shutdown).
    pub async fn shutdown(&self) {
        let ids: Vec<String> = self
            .inner
            .table
            .lock_unpoisoned("supervisor table lock")
            .order
            .clone();
        for id in ids {
            let _ = self.stop(&id).await;
        }
    }

    /// Applies a new plugin configuration: removed plugins are stopped and dropped, changed
    /// ones restarted when they were running (or enabled), new enabled ones started. Returns
    /// the ids whose configuration changed.
    pub async fn reload(&self, new_configs: Vec<PluginConfig>) -> Vec<String> {
        let builtins = self.builtins();
        let (new_configs, ignored) = if builtins.is_empty() {
            (new_configs, Vec::new())
        } else {
            merge_builtin_plugins(&builtins, new_configs)
        };
        for id in ignored {
            let key = format!("cfg:{id}");
            let first = self
                .inner
                .warned_shadowed
                .lock_unpoisoned("supervisor warned shadowed lock")
                .insert(key);
            if first {
                self.inner.runlog.warn(
                    "plugins",
                    &format!(
                        "ignoring configured plugin '{id}' because it is built into MonoHarness"
                    ),
                );
            }
        }
        let mut changed = Vec::new();
        let current: Vec<(String, PluginConfig)> = {
            let t = self.inner.table.lock_unpoisoned("supervisor table lock");
            t.order
                .iter()
                .filter_map(|id| t.slots.get(id).map(|s| (id.clone(), s.config.clone())))
                .collect()
        };
        let new_ids: BTreeSet<String> = new_configs.iter().map(|c| c.id.clone()).collect();
        for (id, _) in &current {
            if !new_ids.contains(id) {
                let _ = self.stop(id).await;
                let mut t = self.inner.table.lock_unpoisoned("supervisor table lock");
                t.slots.remove(id);
                t.order.retain(|x| x != id);
                changed.push(id.clone());
            }
        }
        let mut to_start = Vec::new();
        for cfg in new_configs {
            let existing = current.iter().find(|(id, _)| *id == cfg.id).map(|(_, c)| c);
            match existing {
                None => {
                    let id = cfg.id.clone();
                    let enabled = cfg.enabled;
                    let mut t = self.inner.table.lock_unpoisoned("supervisor table lock");
                    t.order.push(id.clone());
                    t.slots.insert(id.clone(), Slot::new(cfg));
                    drop(t);
                    changed.push(id.clone());
                    if enabled {
                        to_start.push(id);
                    }
                }
                Some(old) if *old != cfg => {
                    let id = cfg.id.clone();
                    let _ = self.stop(&id).await;
                    let enabled = cfg.enabled;
                    if let Some(slot) = self
                        .inner
                        .table
                        .lock_unpoisoned("supervisor table lock")
                        .slots
                        .get_mut(&id)
                    {
                        slot.config = cfg;
                    }
                    changed.push(id.clone());
                    if enabled {
                        to_start.push(id);
                    }
                }
                Some(_) => {}
            }
        }
        for id in to_start {
            let _ = self.start(&id).await;
        }
        changed
    }
}

impl SupInner {
    fn env_ctx(&self) -> PluginEnvContext {
        self.env_ctx.lock_unpoisoned("plugin env lock").clone()
    }

    async fn readiness(&self, plugin: &PluginConfig) -> crate::readiness::Readiness {
        let all: Vec<PluginConfig> = {
            let table = self.table.lock_unpoisoned("supervisor table lock");
            table.slots.values().map(|s| s.config.clone()).collect()
        };
        let env = self.env_ctx();
        crate::plugin_keys::readiness(&self.router, plugin, &all, &env, false).await
    }

    fn instance(&self, id: &str) -> crate::waist2::hooks::PluginInstance {
        (id.to_owned(), self.soul_id.clone())
    }

    fn set_state(
        &self,
        id: &str,
        state: PluginState,
        reason: Option<String>,
        pid: Option<u32>,
        body_id: Option<String>,
        retry_at_ms: Option<u64>,
    ) {
        self.set_state_needs(id, state, reason, pid, body_id, retry_at_ms, Vec::new());
    }

    #[allow(clippy::too_many_arguments)]
    fn set_state_needs(
        &self,
        id: &str,
        state: PluginState,
        reason: Option<String>,
        pid: Option<u32>,
        body_id: Option<String>,
        retry_at_ms: Option<u64>,
        needs: Vec<String>,
    ) {
        {
            let mut t = self.table.lock_unpoisoned("supervisor table lock");
            let Some(slot) = t.slots.get_mut(id) else {
                return;
            };
            // An app that people write in and that stops for good is something the owner must know.
            let ended = match state {
                PluginState::Running => {
                    slot.worked = true;
                    false
                }
                PluginState::NeedsSetup => true,
                PluginState::Failed => retry_at_ms.is_none(),
                _ => {
                    if state == PluginState::Stopped {
                        slot.worked = false;
                    }
                    false
                }
            };
            if ended
                && std::mem::take(&mut slot.worked)
                && slot.config.kind == crate::config::PluginKind::Adapter
            {
                self.router.report_lost_plugin(LostPlugin {
                    plugin_id: id.to_owned(),
                    soul_id: self.soul_id.clone(),
                    must_be_set_up: state == PluginState::NeedsSetup,
                });
            }
            slot.state = state;
            slot.reason = reason.clone();
            slot.pid = pid;
            slot.body_id = body_id;
            slot.retry_at_ms = retry_at_ms;
            slot.needs = needs.clone();
        }
        let msg = match (&reason, state) {
            (Some(r), _) => format!("plugin '{id}' {}: {r}", state.as_str()),
            (None, _) => format!("plugin '{id}' {}", state.as_str()),
        };
        if state == PluginState::Failed {
            self.runlog.warn("gateway", &msg);
        } else {
            self.runlog.info("gateway", &msg);
        }
        let _ = self.events.send(PluginStateEvent {
            id: id.to_owned(),
            state,
            reason,
            pid,
            retry_at_ms,
            ts_ms: self.clock.now().as_millis(),
            needs,
        });
    }

    fn push_tail(&self, id: &str, line: String) {
        let mut t = self.table.lock_unpoisoned("supervisor table lock");
        if let Some(slot) = t.slots.get_mut(id) {
            if slot.tail.len() == STDERR_TAIL_LINES {
                slot.tail.pop_front();
            }
            slot.tail.push_back(line);
        }
    }

    fn last_stderr_line(&self, id: &str) -> Option<String> {
        self.table
            .lock_unpoisoned("supervisor table lock")
            .slots
            .get(id)
            .and_then(|s| s.tail.back().cloned())
    }
}

enum Attempt {
    Stopped,
    Failed(String),
}

fn describe_exit(status: &ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("exited {code}"),
        None => {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt as _;
                if let Some(sig) = status.signal() {
                    return format!("exited by signal {sig}");
                }
            }
            "exited".to_owned()
        }
    }
}

async fn supervise(
    inner: Arc<SupInner>,
    config: PluginConfig,
    mut stop: watch::Receiver<bool>,
    first_tx: oneshot::Sender<FirstOutcome>,
) {
    let id = config.id.clone();
    let mut first = Some(first_tx);
    let signal_first = |first: &mut Option<oneshot::Sender<FirstOutcome>>, o: FirstOutcome| {
        if let Some(tx) = first.take() {
            let _ = tx.send(o);
        }
    };
    let mut failures: VecDeque<u64> = VecDeque::new();

    let contributes = if let Some(ext) = inner
        .builtins
        .lock_unpoisoned("supervisor builtins lock")
        .iter()
        .find(|b| b.id == config.id)
        .cloned()
    {
        match ext.contributes() {
            Ok(contributes) => contributes.unwrap_or_default(),
            Err(err) => {
                let reason = format!("built-in manifest refused: {err}");
                inner.set_state(&id, PluginState::Failed, Some(reason), None, None, None);
                signal_first(&mut first, FirstOutcome::Failed);
                return;
            }
        }
    } else {
        match plugin_contributes_for_config(&config) {
            Ok(contributes) => contributes.unwrap_or_default(),
            Err(err) => {
                let reason = format!("plugin manifest refused: {err}");
                inner.set_state(&id, PluginState::Failed, Some(reason), None, None, None);
                signal_first(&mut first, FirstOutcome::Failed);
                return;
            }
        }
    };
    inner
        .router
        .declare_hooks(inner.instance(&id), contributes.events.hooks.clone());

    loop {
        // Readiness gate: an adapter that cannot work yet (not paired, secret missing) is not
        // spawned. It waits in `needs_setup` and starts by itself once the check passes.
        let mut announced = false;
        loop {
            let ready = inner.readiness(&config).await;
            if ready.ready {
                break;
            }
            if !announced {
                announced = true;
                // One that ran before is away, not absent: no other account speaks in its place.
                let ran_before = inner
                    .env_ctx()
                    .data_dir
                    .is_some_and(|dir| crate::lock::plugin_lock_path(&dir, &id).exists());
                if ran_before {
                    inner.router.plugin_starts(inner.instance(&id));
                }
                inner.set_state_needs(
                    &id,
                    PluginState::NeedsSetup,
                    Some(ready.reason()),
                    None,
                    None,
                    None,
                    ready.needs.clone(),
                );
                signal_first(&mut first, FirstOutcome::NeedsSetup);
            }
            tokio::select! {
                biased;
                () = wait_stop(&mut stop) => {
                    inner.set_state(&id, PluginState::Stopped, None, None, None, None);
                    return;
                }
                () = tokio::time::sleep(READINESS_POLL) => {}
            }
        }

        inner.router.plugin_starts(inner.instance(&id));

        // Second guard: a plugin started outside the gateway keeps its own lock.
        let _plugin_lock: Option<FileLock> = match inner.env_ctx().data_dir.as_deref() {
            Some(data_dir) => match acquire_plugin_lock(data_dir, &id) {
                Ok(lock) => Some(lock),
                Err(LockError::Held(_)) => {
                    inner.set_state(
                        &id,
                        PluginState::RunningElsewhere,
                        Some("running in another MonoHarness".to_owned()),
                        None,
                        None,
                        None,
                    );
                    signal_first(&mut first, FirstOutcome::RunningElsewhere);
                    tokio::select! {
                        biased;
                        () = wait_stop(&mut stop) => {
                            inner.set_state(&id, PluginState::Stopped, None, None, None, None);
                            return;
                        }
                        () = tokio::time::sleep(READINESS_POLL) => continue,
                    }
                }
                Err(err @ LockError::Io { .. }) => {
                    let reason = format!("plugin lock failed: {err}");
                    if !fail_and_backoff(&inner, &id, &mut stop, &mut failures, reason, &mut first)
                        .await
                    {
                        return;
                    }
                    continue;
                }
            },
            None => None,
        };

        match run_once(&inner, &config, &contributes, &mut stop, &mut first).await {
            Attempt::Stopped => {
                inner.set_state(&id, PluginState::Stopped, None, None, None, None);
                signal_first(&mut first, FirstOutcome::Failed);
                return;
            }
            Attempt::Failed(reason) => {
                drop(_plugin_lock);
                if !fail_and_backoff(&inner, &id, &mut stop, &mut failures, reason, &mut first)
                    .await
                {
                    return;
                }
            }
        }
    }
}

/// Records a failure and waits out the backoff. Returns `false` when the loop must end
/// (gave up, or the user stopped the plugin meanwhile).
async fn fail_and_backoff(
    inner: &Arc<SupInner>,
    id: &str,
    stop: &mut watch::Receiver<bool>,
    failures: &mut VecDeque<u64>,
    reason: String,
    first: &mut Option<oneshot::Sender<FirstOutcome>>,
) -> bool {
    let now = inner.clock.now().as_millis();
    failures.push_back(now);
    while failures
        .front()
        .is_some_and(|t| now.saturating_sub(*t) > inner.policy.window_ms)
    {
        failures.pop_front();
    }
    let n = failures.len();
    if n >= inner.policy.max_failures {
        inner.set_state(id, PluginState::Failed, Some(reason), None, None, None);
        if let Some(tx) = first.take() {
            let _ = tx.send(FirstOutcome::Failed);
        }
        inner.runlog.error(
            "gateway",
            &format!(
                "plugin '{id}' failed {n} times within {} s; giving up until started manually",
                inner.policy.window_ms / 1_000
            ),
        );
        return false;
    }
    let delay = inner.policy.delay_for(n);
    let deadline = now.saturating_add(delay);
    inner.set_state(
        id,
        PluginState::Failed,
        Some(reason),
        None,
        None,
        Some(deadline),
    );
    if let Some(tx) = first.take() {
        let _ = tx.send(FirstOutcome::Failed);
    }
    inner.runlog.info(
        "gateway",
        &format!("plugin '{id}' restarting in {} ms", delay),
    );
    tokio::select! {
        biased;
        () = wait_stop(stop) => {
            inner.set_state(id, PluginState::Stopped, None, None, None, None);
            false
        }
        () = inner.clock.sleep_until(monoharness_protocol::Time::from_millis(deadline)) => true,
    }
}

/// ONNX Runtime, which runs the memory model, reports the computer (device id,
/// processor, memory, operating system) and the number of runs to Microsoft
/// unless this variable is set before the library starts. Call it first in
/// `main`: child processes inherit it.
#[allow(unsafe_code)]
pub fn forbid_library_telemetry() {
    // SAFETY: `main` calls it before the process has a second thread, so nobody
    // reads the environment at the same time.
    unsafe {
        std::env::set_var("ORT_DISABLE_TELEMETRY", "1");
    }
}

/// Registers the sandbox restriction to run in the child after fork, before
/// exec. Isolated so the single `unsafe` pre-exec registration (required by
/// std) stays in one audited place.
#[cfg(unix)]
#[allow(unsafe_code)]
fn apply_sandbox_pre_exec(
    cmd: &mut Command,
    write_root: Option<std::path::PathBuf>,
) -> std::io::Result<()> {
    // SAFETY: closure only issues landlock syscalls via the crate's restrict
    // path before exec; it captures only the owned write-root path.
    unsafe {
        cmd.pre_exec(move || restrict_plugin_sandbox(write_root.as_deref()));
    }
    Ok(())
}

/// Non-Unix: `pre_exec` does not exist, so no sandboxed spawn is possible.
/// Refuse (fail-closed) instead of spawning the plugin unsandboxed.
#[cfg(not(unix))]
fn apply_sandbox_pre_exec(
    _cmd: &mut Command,
    _write_root: Option<std::path::PathBuf>,
) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "sandbox pre-exec unavailable on this platform",
    ))
}

/// Applies Landlock mediation in the child before exec (pre-exec context):
/// read/execute system trees, write only the plugin instance state dir (and
/// `/dev/null`), network fully denied. Any failure aborts the spawn
/// (fail-closed: the plugin is refused to start, never run unsandboxed).
#[cfg(target_os = "linux")]
fn restrict_plugin_sandbox(write_root: Option<&std::path::Path>) -> std::io::Result<()> {
    use landlock::*;
    fn map_err(e: landlock::RulesetError) -> std::io::Error {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("landlock sandbox unavailable: {e}"),
        )
    }
    let abi = ABI::V5;
    let mut write_paths: Vec<std::path::PathBuf> = vec![std::path::PathBuf::from("/dev/null")];
    if let Some(root) = write_root {
        write_paths.push(root.to_path_buf());
    }
    let status = Ruleset::default()
        .handle_access(AccessFs::from_all(abi))
        .map_err(map_err)?
        .handle_access(AccessNet::from_all(abi))
        .map_err(map_err)?
        .set_compatibility(CompatLevel::HardRequirement)
        .create()
        .map_err(map_err)?
        .add_rules(path_beneath_rules(
            ["/", "/etc", "/dev"],
            AccessFs::from_read(abi) | AccessFs::Execute,
        ))
        .map_err(map_err)?
        .add_rules(path_beneath_rules(&write_paths, AccessFs::from_all(abi)))
        .map_err(map_err)?
        .restrict_self()
        .map_err(map_err)?;
    match status.ruleset {
        RulesetStatus::NotEnforced => Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "landlock sandbox not enforced by kernel",
        )),
        RulesetStatus::FullyEnforced | RulesetStatus::PartiallyEnforced => Ok(()),
    }
}

/// Non-Linux stub: Landlock exists only on Linux, so the sandbox cannot be
/// enforced here. Fail closed (refuse the spawn) instead of running the
/// plugin unsandboxed, matching the unenforced-kernel path above.
#[cfg(not(target_os = "linux"))]
fn restrict_plugin_sandbox(_write_root: Option<&std::path::Path>) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "landlock sandbox unavailable on this platform",
    ))
}

/// Blocking directory creation for the async supervisor loop: always run
/// via `spawn_blocking` so the executor threads are never stalled on disk I/O.
fn create_dir_all_blocking(path: &std::path::Path) {
    let _ = std::fs::create_dir_all(path);
}

async fn run_once(
    inner: &Arc<SupInner>,
    config: &PluginConfig,
    contributes: &crate::plugins::PluginContributes,
    stop: &mut watch::Receiver<bool>,
    first: &mut Option<oneshot::Sender<FirstOutcome>>,
) -> Attempt {
    let id = config.id.as_str();
    inner.set_state(id, PluginState::Starting, None, None, None, None);

    let mut child: Option<tokio::process::Child> = None;
    let mut stderr_task: Option<JoinHandle<()>> = None;
    let mut stdio = None;
    if let BodyTransportConfig::Stdio { command, args } = &config.transport {
        let own = inner.env_ctx().only_for(&inner.router, config);
        let envs = build_plugin_env(id, &own);
        let mut cmd = Command::new(command);
        cmd.args(args)
            .envs(envs)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if config.sandbox {
            let write_root = inner
                .env_ctx()
                .data_dir
                .as_ref()
                .map(|d| d.join("plugins").join(id));
            if let Some(root) = &write_root {
                let root = root.clone();
                let _ = tokio::task::spawn_blocking(move || create_dir_all_blocking(&root)).await;
            }
            if let Err(e) = apply_sandbox_pre_exec(&mut cmd, write_root) {
                return Attempt::Failed(format!("sandbox '{id}' unavailable: {e}"));
            }
        }
        let mut c = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return Attempt::Failed(format!("spawn '{command}' failed: {e}")),
        };
        let (Some(stdin), Some(stdout)) = (c.stdin.take(), c.stdout.take()) else {
            let _ = c.start_kill();
            return Attempt::Failed("child missing piped stdio".to_owned());
        };
        if let Some(stderr) = c.stderr.take() {
            let inner2 = Arc::clone(inner);
            let id2 = id.to_owned();
            stderr_task = Some(tokio::spawn(async move {
                let source = format!("plugin:{id2}");
                let mut reader = BufReader::new(stderr);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    // A line without an end is written down in pieces.
                    let mut piece = (&mut reader).take(MOST_IN_A_LINE);
                    match piece.read_until(b'\n', &mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let text = String::from_utf8_lossy(&buf);
                            let line = text.trim_end_matches(['\n', '\r']).to_owned();
                            inner2.runlog.info(&source, &line);
                            inner2.push_tail(&id2, inner2.runlog_mask(&line));
                        }
                    }
                }
            }));
        }
        child = Some(c);
        stdio = Some((stdin, stdout));
    }
    let pid = child.as_ref().and_then(tokio::process::Child::id);

    let expected_body_id = inner
        .soul_id
        .as_ref()
        .map(|soul| BodyId::new(format!("{id}@{soul}")));
    let connect = async {
        match (&config.transport, stdio.take()) {
            (BodyTransportConfig::Stdio { .. }, Some((stdin, stdout))) => {
                inner
                    .router
                    .connect_ndjson_stream_for_soul(
                        stdout,
                        stdin,
                        expected_body_id.clone(),
                        None,
                        Some(id),
                    )
                    .await
            }
            (BodyTransportConfig::UnixSocket { path }, _) => {
                let own_id = expected_body_id.clone();
                inner.router.connect_unix_socket(path, own_id, id).await
            }
            (BodyTransportConfig::Stdio { .. }, None) => Err(
                crate::waist2::BodyRpcError::Transport("missing stdio".to_owned()),
            ),
        }
    };
    let body_id: BodyId = tokio::select! {
        biased;
        () = wait_stop(stop) => {
            kill_child(&mut child).await;
            return Attempt::Stopped;
        }
        res = connect => match res {
            Ok(b) => b,
            Err(err) => {
                kill_child(&mut child).await;
                drain_stderr(stderr_task).await;
                let mut reason = format!("connect failed: {err}");
                if let Some(last) = inner.last_stderr_line(id) {
                    reason.push_str(&format!(" ({last})"));
                }
                return Attempt::Failed(reason);
            }
        },
    };

    inner
        .router
        .plugin_connected(&inner.instance(id), &body_id, contributes);
    inner.set_state(
        id,
        PluginState::Running,
        None,
        pid,
        Some(body_id.as_str().to_owned()),
        None,
    );
    if let Some(tx) = first.take() {
        let _ = tx.send(FirstOutcome::Running);
    }

    loop {
        let wait_child = async {
            match child.as_mut() {
                Some(c) => c.wait().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            () = wait_stop(stop) => {
                graceful_stop(inner, &body_id, &mut child).await;
                drain_stderr(stderr_task).await;
                return Attempt::Stopped;
            }
            status = wait_child => {
                drain_stderr(stderr_task).await;
                let mut reason = match status {
                    Ok(st) => describe_exit(&st),
                    Err(e) => format!("wait failed: {e}"),
                };
                if let Some(last) = inner.last_stderr_line(id) {
                    reason.push_str(&format!(": {last}"));
                }
                return Attempt::Failed(reason);
            }
            () = tokio::time::sleep(BODY_POLL_INTERVAL) => {
                if inner.router.is_body_connected(&body_id) {
                    continue;
                }
                // Body RPC gone. If the process is exiting on its own, report it as an exit.
                let exit = match child.as_mut() {
                    Some(c) => tokio::time::timeout(Duration::from_millis(300), c.wait())
                        .await
                        .ok(),
                    None => None,
                };
                let mut reason = match exit {
                    Some(Ok(st)) => describe_exit(&st),
                    _ => {
                        kill_child(&mut child).await;
                        "body rpc disconnected".to_owned()
                    }
                };
                drain_stderr(stderr_task).await;
                if let Some(last) = inner.last_stderr_line(id) {
                    reason.push_str(&format!(": {last}"));
                }
                return Attempt::Failed(reason);
            }
        }
    }
}

impl SupInner {
    fn runlog_mask(&self, line: &str) -> String {
        // Reuse the runtime log's masking so the buffered tail never holds secrets either.
        self.runlog.mask(line)
    }
}

async fn wait_stop(rx: &mut watch::Receiver<bool>) {
    // Also resolves when the supervisor (sender) is gone.
    let _ = rx.wait_for(|v| *v).await;
}

async fn kill_child(child: &mut Option<tokio::process::Child>) {
    if let Some(c) = child.as_mut() {
        let _ = c.start_kill();
        let _ = tokio::time::timeout(STOP_GRACE, c.wait()).await;
    }
}

async fn drain_stderr(task: Option<JoinHandle<()>>) {
    if let Some(t) = task {
        let _ = tokio::time::timeout(STDERR_DRAIN, t).await;
    }
}

async fn graceful_stop(
    inner: &Arc<SupInner>,
    body_id: &BodyId,
    child: &mut Option<tokio::process::Child>,
) {
    let _ = tokio::time::timeout(
        STOP_GRACE,
        inner
            .router
            .shutdown_body(body_id, "supervisor_stop", 1_500),
    )
    .await;
    if let Some(c) = child.as_mut()
        && tokio::time::timeout(STOP_GRACE, c.wait()).await.is_err()
    {
        let _ = c.start_kill();
        let _ = tokio::time::timeout(STOP_GRACE, c.wait()).await;
    }
    inner
        .router
        .handle_body_disconnect_async(body_id, "stopped by owner")
        .await;
}

/// Loads `[contributes]` from a plugin's binary directory when present on disk.
///
/// # Errors
/// Says what is wrong with the manifest when it does not parse.
pub fn plugin_contributes_for_config(
    config: &PluginConfig,
) -> Result<Option<crate::plugins::PluginContributes>, String> {
    if let BodyTransportConfig::Stdio { command, .. } = &config.transport
        && let Some(dir) = std::path::Path::new(command).parent()
        && let Some(c) = crate::plugins::load_plugin_contributes(dir)?
    {
        return Ok(Some(c));
    }
    let dir = crate::marketplace::plugin_install_root().join(&config.id);
    crate::plugins::load_plugin_contributes(&dir)
}
