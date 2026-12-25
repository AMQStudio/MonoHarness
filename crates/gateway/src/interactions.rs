//! Universal surface-agnostic `InteractionPrompt` protocol for zero-settings conversational
//! setup and plugin onboarding.
//!
//! Gateway never hardcodes plugin-specific flows (messaging, OAuth, IoT, robotics, voice).
//! Instead, any concierge capability or self-describing plugin emits one of 5 generic
//! [`InteractionKind`] primitives rendered natively by each client surface (TUI inline boxes,
//! Web/Desktop rich cards, or adaptive messaging adapters).
//!
//! Security invariant: [`InteractionKind::SecretInput`] submissions are written directly to
//! `secrets.toml` (`0600`) inside Gateway and NEVER stored in [`InteractionSession`], event
//! logs, run logs, or LLM receipts.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::oneshot;

/// Maximum number of recent completed/cancelled interactions kept in memory.
const MAX_STORED_INTERACTIONS: usize = 50;

/// One structured field inside [`InteractionKind::Form`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InteractionField {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub default_value: Option<String>,
}

/// The 5 universal interactive UI primitives supported across all client surfaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InteractionKind {
    /// Masked secret entry written directly to `secrets.toml` (`0600`) — never echoed to LLM.
    SecretInput {
        /// Target section: `"env"` (`[env]` table), `"top"` (top-level key), or `"provider"`.
        section: String,
        /// Target key or provider identifier.
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        help_url: Option<String>,
    },
    /// Live streaming QR code and/or short pairing code (messaging, IoT, hardware, device auth).
    QrOrCode {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        qr_data: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_in_secs: Option<u64>,
    },
    /// External OAuth or browser authorization URL with optional device code.
    #[serde(rename = "oauth_link")]
    OAuthLink {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
    /// Structured selection or key/value form (from JSON Schema or explicit options).
    Form { fields: Vec<InteractionField> },
    /// Live progress or confirmation prompt with optional cancel.
    LiveStatus {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        progress_pct: Option<u8>,
        #[serde(default)]
        can_confirm: bool,
    },
}

/// Lifecycle state of an [`InteractionSession`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum InteractionState {
    Pending,
    Active,
    Completed { summary: String },
    Cancelled,
    Failed { error: String },
}

impl InteractionState {
    /// Returns `true` while the interaction is awaiting user input or streaming progress.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        matches!(self, Self::Pending | Self::Active)
    }
}

/// A single surface-agnostic interactive card managed by Gateway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InteractionSession {
    pub id: String,
    pub title: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    pub kind: InteractionKind,
    pub state: InteractionState,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    /// Non-secret structured submission result (always `None` for [`InteractionKind::SecretInput`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// A value that the person can give instead, such as a phone number for a code to type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks: Option<InteractionField>,
    /// The assistant whose plugin the card is about; `None` is the main one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soul_id: Option<String>,
    /// Internal hint: plugin id to start/reload automatically after successful completion.
    #[serde(skip)]
    pub auto_start_plugin: Option<String>,
}

/// Standard NDJSON event emitted on stdout by any self-describing plugin setup subprocess.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum SetupStreamEvent {
    QrOrCode {
        #[serde(default)]
        qr_data: Option<String>,
        #[serde(default)]
        code: Option<String>,
        #[serde(default)]
        expires_in_secs: Option<u64>,
    },
    #[serde(rename = "oauth_link")]
    OAuthLink {
        url: String,
        #[serde(default)]
        code: Option<String>,
    },
    LiveStatus {
        message: String,
        #[serde(default)]
        progress_pct: Option<u8>,
        #[serde(default)]
        can_confirm: bool,
    },
    Completed {
        #[serde(default = "default_completed_summary")]
        summary: String,
    },
    Failed {
        error: String,
    },
}

fn default_completed_summary() -> String {
    "Setup completed".to_owned()
}

/// Parses one stdout line from a plugin setup subprocess into a [`SetupStreamEvent`].
#[must_use]
pub fn parse_setup_stream_line(line: &str) -> Option<SetupStreamEvent> {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    serde_json::from_str::<SetupStreamEvent>(trimmed).ok()
}

#[derive(Default)]
struct InteractionStore {
    next_id: u64,
    order: Vec<String>,
    sessions: HashMap<String, InteractionSession>,
    cancels: HashMap<String, oneshot::Sender<()>>,
    runs: HashMap<String, SetupRun>,
}

/// The command of a plugin that connects it, and what follows when it succeeded.
#[derive(Clone)]
pub struct SetupRun {
    pub command: String,
    pub args: Vec<String>,
    pub envs: Vec<(String, String)>,
    /// The plugin that starts once it is connected.
    pub starts: Option<Starter>,
}

/// Starts a plugin once it is connected.
#[derive(Clone)]
pub struct Starter {
    pub plugin: String,
    /// What runs the plugin, asked for when it is needed: an assistant may still be loading before.
    pub supervisor: std::sync::Arc<dyn Fn() -> Option<crate::PluginSupervisor> + Send + Sync>,
}

impl SetupRun {
    /// The same command with the values that a person gave, as `--name value`.
    fn with(&self, params: &serde_json::Map<String, Value>) -> Self {
        let mut run = self.clone();
        for (name, value) in params {
            let plain = name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
            if let Some(value) = value.as_str().map(str::trim)
                && plain
                && !name.is_empty()
                && !value.is_empty()
            {
                run.args.push(format!("--{name}"));
                run.args.push(value.to_owned());
            }
        }
        run
    }
}

/// Thread-safe registry of active and recent [`InteractionSession`]s owned by [`crate::GatewayOwner`].
#[derive(Clone, Default)]
pub struct InteractionManager {
    inner: Arc<Mutex<InteractionStore>>,
}

impl InteractionManager {
    /// Creates an empty [`InteractionManager`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates and stores a new open [`InteractionSession`].
    pub fn create(
        &self,
        title: impl Into<String>,
        prompt: impl Into<String>,
        plugin_id: Option<String>,
        kind: InteractionKind,
        auto_start_plugin: Option<String>,
        now_ms: u64,
    ) -> InteractionSession {
        let mut store = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        store.next_id = store.next_id.saturating_add(1);
        // The log keeps the cards of earlier runs, so the count alone would come again.
        let id = format!("ix-{now_ms}-{}", store.next_id);
        let session = InteractionSession {
            id: id.clone(),
            title: title.into(),
            prompt: prompt.into(),
            plugin_id,
            kind,
            state: InteractionState::Pending,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            result: None,
            asks: None,
            soul_id: None,
            auto_start_plugin,
        };
        store.order.push(id.clone());
        store.sessions.insert(id, session.clone());
        prune_closed(&mut store);
        session
    }

    /// Says that the card `id` is about a plugin of the assistant `soul_id`.
    pub fn is_for(&self, id: &str, soul_id: Option<String>) {
        let mut store = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(session) = store.sessions.get_mut(id) {
            session.soul_id = soul_id;
        }
    }

    /// Registers a cancellation channel for an attached background subprocess.
    pub fn attach_cancel(&self, id: &str, tx: oneshot::Sender<()>) {
        let mut store = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        store.cancels.insert(id.to_owned(), tx);
    }

    /// Runs the command that answers the card `id`. `asks` is what the person can give instead.
    pub fn run_setup(
        &self,
        id: &str,
        run: SetupRun,
        params: &serde_json::Map<String, Value>,
        asks: Option<InteractionField>,
    ) {
        {
            let mut store = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            store.runs.insert(id.to_owned(), run.clone());
            if let Some(session) = store.sessions.get_mut(id) {
                session.asks = asks;
            }
        }
        spawn_setup_subprocess(self.clone(), id.to_owned(), run.with(params));
    }

    /// Starts the command of an unanswered card again, for a new code or with other values.
    /// The one that runs is stopped. `None` when the card is closed or has no command.
    pub fn run_again(
        &self,
        id: &str,
        params: &serde_json::Map<String, Value>,
        now_ms: u64,
    ) -> Option<InteractionSession> {
        let (run, session) = {
            let mut store = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let run = store.runs.get(id)?.clone();
            let session = store.sessions.get_mut(id)?;
            if !session.state.is_open() && !matches!(session.state, InteractionState::Failed { .. })
            {
                return None;
            }
            session.state = InteractionState::Pending;
            session.kind = InteractionKind::LiveStatus {
                message: String::new(),
                progress_pct: None,
                can_confirm: false,
            };
            session.updated_at_ms = now_ms;
            (run, session.clone())
        };
        spawn_setup_subprocess(self.clone(), id.to_owned(), run.with(params));
        Some(session)
    }

    /// Lists interactions (open interactions first, then most recently updated).
    #[must_use]
    pub fn list(&self) -> Vec<InteractionSession> {
        let store = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut items: Vec<InteractionSession> = store
            .order
            .iter()
            .filter_map(|id| store.sessions.get(id).cloned())
            .collect();
        items.sort_by(|a, b| {
            b.state
                .is_open()
                .cmp(&a.state.is_open())
                .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
        });
        items
    }

    /// Returns a snapshot of one interaction by id.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<InteractionSession> {
        let store = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        store.sessions.get(id).cloned()
    }

    /// Updates a live streaming interaction's [`InteractionKind`] and marks it [`InteractionState::Active`].
    pub fn update_live(&self, id: &str, kind: InteractionKind, now_ms: u64) -> bool {
        let mut store = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = store.sessions.get_mut(id) else {
            return false;
        };
        if !s.state.is_open() {
            return false;
        }
        s.kind = kind;
        s.state = InteractionState::Active;
        s.updated_at_ms = now_ms;
        true
    }

    /// Marks an interaction completed, storing only non-secret `result` (`None` for secrets).
    pub fn complete(
        &self,
        id: &str,
        summary: impl Into<String>,
        result: Option<Value>,
        now_ms: u64,
    ) -> Option<InteractionSession> {
        let mut store = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let _ = store.cancels.remove(id);
        let s = store.sessions.get_mut(id)?;
        let safe_result = if matches!(s.kind, InteractionKind::SecretInput { .. }) {
            None
        } else {
            result
        };
        s.state = InteractionState::Completed {
            summary: summary.into(),
        };
        s.result = safe_result;
        s.updated_at_ms = now_ms;
        Some(s.clone())
    }

    /// Marks an interaction failed with `error`.
    pub fn fail(
        &self,
        id: &str,
        error: impl Into<String>,
        now_ms: u64,
    ) -> Option<InteractionSession> {
        let mut store = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let _ = store.cancels.remove(id);
        let s = store.sessions.get_mut(id)?;
        if !s.state.is_open() {
            return Some(s.clone());
        }
        s.state = InteractionState::Failed {
            error: error.into(),
        };
        s.updated_at_ms = now_ms;
        Some(s.clone())
    }

    /// Cancels an interaction and signals any attached background setup subprocess to terminate.
    pub fn cancel(&self, id: &str, now_ms: u64) -> Option<InteractionSession> {
        let (session, cancel_tx) = {
            let mut store = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let tx = store.cancels.remove(id);
            let s = store.sessions.get_mut(id)?;
            if s.state.is_open() {
                s.state = InteractionState::Cancelled;
                s.updated_at_ms = now_ms;
            }
            (s.clone(), tx)
        };
        if let Some(tx) = cancel_tx {
            let _ = tx.send(());
        }
        Some(session)
    }
}

fn prune_closed(store: &mut InteractionStore) {
    while store.order.len() > MAX_STORED_INTERACTIONS {
        if let Some(pos) = store
            .order
            .iter()
            .position(|id| store.sessions.get(id).is_some_and(|s| !s.state.is_open()))
        {
            let removed = store.order.remove(pos);
            store.sessions.remove(&removed);
            store.cancels.remove(&removed);
            store.runs.remove(&removed);
        } else {
            break;
        }
    }
}

fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// How long a setup command may take to end after its last word.
const ENDS_WITHIN: std::time::Duration = std::time::Duration::from_secs(10);

/// Runs a plugin's setup command and streams its NDJSON events into the card until it is
/// completed, failed or cancelled.
fn spawn_setup_subprocess(manager: InteractionManager, interaction_id: String, run: SetupRun) {
    let SetupRun {
        command,
        args,
        envs,
        starts,
    } = run;
    let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();
    manager.attach_cancel(&interaction_id, cancel_tx);

    tokio::spawn(async move {
        let mut cmd = Command::new(&command);
        cmd.args(&args)
            .envs(envs)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                manager.fail(
                    &interaction_id,
                    format!("failed to spawn setup process '{command}': {e}"),
                    now_epoch_ms(),
                );
                return;
            }
        };

        let Some(stdout) = child.stdout.take() else {
            manager.fail(
                &interaction_id,
                "setup process did not expose stdout".to_owned(),
                now_epoch_ms(),
            );
            return;
        };
        let mut lines = BufReader::new(stdout).lines();
        let mut explicit_terminal = false;
        let mut succeeded = false;

        loop {
            tokio::select! {
                _ = &mut cancel_rx => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    // The phone may be linked already while the card still waits to hear of it.
                    if let Some(Starter { plugin, supervisor }) = starts
                        && let Some(supervisor) = supervisor()
                        && supervisor.readiness(&plugin).await.is_some_and(|r| r.ready)
                    {
                        manager.complete(&interaction_id, "Setup completed", None, now_epoch_ms());
                        let _ = supervisor.start(&plugin).await;
                    }
                    return;
                }
                line_res = lines.next_line() => {
                    match line_res {
                        Ok(Some(line)) => {
                            if let Some(ev) = parse_setup_stream_line(&line) {
                                let ts = now_epoch_ms();
                                match ev {
                                    SetupStreamEvent::QrOrCode { qr_data, code, expires_in_secs } => {
                                        manager.update_live(
                                            &interaction_id,
                                            InteractionKind::QrOrCode { qr_data, code, expires_in_secs },
                                            ts,
                                        );
                                    }
                                    SetupStreamEvent::OAuthLink { url, code } => {
                                        manager.update_live(
                                            &interaction_id,
                                            InteractionKind::OAuthLink { url, code },
                                            ts,
                                        );
                                    }
                                    SetupStreamEvent::LiveStatus { message, progress_pct, can_confirm } => {
                                        manager.update_live(
                                            &interaction_id,
                                            InteractionKind::LiveStatus { message, progress_pct, can_confirm },
                                            ts,
                                        );
                                    }
                                    SetupStreamEvent::Completed { summary } => {
                                        explicit_terminal = true;
                                        succeeded = true;
                                        manager.complete(&interaction_id, summary, None, ts);
                                        break;
                                    }
                                    SetupStreamEvent::Failed { error } => {
                                        explicit_terminal = true;
                                        manager.fail(&interaction_id, error, ts);
                                        break;
                                    }
                                }
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            explicit_terminal = true;
                            manager.fail(&interaction_id, format!("setup stream read error: {e}"), now_epoch_ms());
                            break;
                        }
                    }
                }
            }
        }

        let ended = tokio::time::timeout(ENDS_WITHIN, child.wait()).await;
        let status = match ended {
            Ok(status) => status,
            Err(_) => {
                let _ = child.kill().await;
                child.wait().await
            }
        };
        if !explicit_terminal {
            match status {
                Ok(s) if s.success() => {
                    succeeded = true;
                    manager.complete(&interaction_id, "Setup completed", None, now_epoch_ms());
                }
                Ok(s) => {
                    manager.fail(
                        &interaction_id,
                        format!("setup process exited with code {}", s.code().unwrap_or(-1)),
                        now_epoch_ms(),
                    );
                }
                Err(e) => {
                    manager.fail(
                        &interaction_id,
                        format!("setup process wait error: {e}"),
                        now_epoch_ms(),
                    );
                }
            }
        }

        if succeeded
            && let Some(Starter { plugin, supervisor }) = starts
            && let Some(supervisor) = supervisor()
        {
            let _ = supervisor.start(&plugin).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_input_never_stores_result_bytes() {
        let mgr = InteractionManager::new();
        let sess = mgr.create(
            "Configure Token",
            "Enter your bot token",
            Some("telegram".to_owned()),
            InteractionKind::SecretInput {
                section: "env".to_owned(),
                key: "TELEGRAM_BOT_TOKEN".to_owned(),
                help_url: None,
            },
            Some("telegram".to_owned()),
            100,
        );
        let done = mgr
            .complete(
                &sess.id,
                "Secret saved (redacted)",
                Some(serde_json::json!({"value": "TOP_SECRET_VALUE"})),
                200,
            )
            .expect("completed");
        assert_eq!(
            done.result, None,
            "SecretInput must never retain submitted value"
        );
        let serialized = serde_json::to_string(&done).expect("serialize");
        assert!(!serialized.contains("TOP_SECRET_VALUE"));
    }

    #[test]
    fn parse_setup_stream_events_handles_all_generic_primitives() {
        let qr = parse_setup_stream_line(
            r#"{"event":"qr_or_code","qr_data":"2@abc","code":"ABCD-1234","expires_in_secs":60}"#,
        );
        assert!(matches!(
            qr,
            Some(SetupStreamEvent::QrOrCode {
                qr_data: Some(_),
                code: Some(_),
                expires_in_secs: Some(60)
            })
        ));

        let oauth = parse_setup_stream_line(
            r#"{"event":"oauth_link","url":"https://auth.example/device","code":"WXYZ-99"}"#,
        );
        assert!(matches!(oauth, Some(SetupStreamEvent::OAuthLink { .. })));

        let status = parse_setup_stream_line(
            r#"{"event":"live_status","message":"Calibrating robot IMU","progress_pct":75}"#,
        );
        assert!(matches!(
            status,
            Some(SetupStreamEvent::LiveStatus {
                progress_pct: Some(75),
                ..
            })
        ));

        let done = parse_setup_stream_line(r#"{"event":"completed","summary":"Linked!"}"#);
        assert!(matches!(done, Some(SetupStreamEvent::Completed { .. })));
    }
}
