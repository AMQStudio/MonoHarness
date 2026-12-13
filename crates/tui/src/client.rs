//! The only way the TUI reaches the gateway: the [`GatewayClient`] trait with two
//! implementations.
//!
//! * [`InProcessClient`]: this TUI won the data-dir lock and hosts the gateway. It calls the
//!   [`GatewayOwner`] directly and also serves the admin socket so another TUI can attach.
//! * [`SocketClient`]: the lock is held by `monoharness serve` (or another TUI); every call goes
//!   over `<data_dir>/gateway.sock`, and the chat body (`body-tui`) is attached through the same
//!   socket with `body.attach`.
//!
//! TUI code never matches on which implementation it has. Pushed information (chat replies,
//! plugin state, log entries, lifecycle cues, owner loss) reaches the event loop through the
//! `tx` channel given at connect time as [`RuntimeEvent`] values.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use monoharness_core::EventRecord;
use monoharness_gateway::{
    AdminError, AdminServer, ApprovalPromptRequest, CAPABILITY_APPROVAL_PROMPT, Clock, CommandSpec,
    ConfigSchema, DataDirLock, DiagnosticSink, GatewayHandle, GatewayOwner, GatewayRuntime,
    LifecycleCueEvent, LogEntry, PluginInfo, PluginState, PluginStateEvent, PreviewEvent, RunLog,
    RunLogLevel, SystemClock, admin_socket_path,
};
use monoharness_protocol::{
    ActionExecuteParams, ActionExecuteResult, ActorId, ApprovalResolveParams, BodyDiscoverParams,
    BodyDiscoverResult, BodyHeartbeatResult, BodyId, BodyShutdownResult, CURRENT_PROTOCOL_VERSION,
    CapabilityDescriptor, CapabilityFlags, CapabilityId, Percept, PlaceId, Receipt, ReceiptOutcome,
    RpcId, TerminationReason, Time, Waist2Error, Waist2Method, Waist2Request, Waist2Response,
    sort_capabilities,
};
use monoharness_reason::{LocalEmbedSidecar, ModelProvider, ProviderSecrets};
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt,
    BufReader as TokioBufReader,
};
use tokio::net::UnixStream;
use tokio::net::unix::OwnedWriteHalf;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::settings::PluginUiState;
use crate::state::PendingApprovalCard;

/// Boxed future returned by every [`GatewayClient`] method (keeps the trait object-safe).
pub type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
/// Error of a client call (same shape as an admin JSON-RPC error).
pub type ClientError = AdminError;
/// Result of a client call.
pub type ClientResult<T> = Result<T, ClientError>;

/// Name of the TUI chat body and its place.
pub const TUI_BODY_ID: &str = "body-tui";
/// Place owned by the TUI chat body.
pub const TUI_PLACE: &str = "cli:terminal";

/// Non-intrusive release update notice populated by the startup background check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateNotice {
    pub version: String,
    pub url: String,
}

/// Something pushed to the TUI event loop by a client or the chat body.
#[derive(Debug)]
pub enum RuntimeEvent {
    /// `chat.speak` reached the TUI body; `action_id` identifies the action so the reply can be
    /// mapped back to the turn that caused it.
    AssistantReply {
        chat_id: Option<String>,
        text: String,
        duration_ms: u64,
        soul_id: Option<String>,
        action_id: Option<String>,
    },
    ApprovalPrompt(PendingApprovalCard),
    TurnError {
        turn: u64,
        error: String,
        soul_id: Option<String>,
    },
    TurnFinished {
        turn: u64,
        effects_spawned: usize,
        soul_id: Option<String>,
    },
    PluginState {
        /// Owning soul when the gateway tags the event (None = legacy/default).
        soul_id: Option<String>,
        id: String,
        state: PluginUiState,
    },
    ChatTitleReady {
        chat_id: String,
        title: String,
        keywords: Vec<String>,
        is_topic_shift: bool,
    },
    /// `/doctor` finished; the report text is ready.
    Doctor(String),
    /// A runtime log entry (gateway, plugin or local).
    Log(LogEntry),
    /// A lifecycle cue (`working_cue` / `progress_note`).
    Cue(LifecycleCueEvent),
    /// The gateway owner went away (socket closed).
    OwnerGone,
    /// Result of a `/model`, `/provider` or `/usage` request.
    Catalog(crate::catalog_ui::CatalogEvent),
    /// Result of a `/reset` modal gateway call.
    Reset(crate::reset_modal::ResetEvent),
    /// Result of a governance / observability admin call (`crate::views`).
    Gov(crate::views::GovResponse),
    /// Conversation features: draft preview, trace/explain results, editor, cancel.
    Conv(crate::conv::ConvEvent),
    /// Result of a settings write, plugin action or pairing line (`crate::settings_runtime`).
    Settings(crate::settings_runtime::SettingsEvent),
    /// Active & recent surface-agnostic interactions from Gateway (`interactions.list`).
    Interactions(Vec<monoharness_gateway::InteractionSession>),
    /// Result of a `promises.list` poll (active promise expectations).
    Promises(Vec<monoharness_gateway::PromiseListItem>),
    /// Result of a souls/grants/delegations admin operation. See SoulsEvent.
    Souls(SoulsEvent),
    /// A newer GitHub release version was detected by the background update check.
    UpdateAvailable(UpdateNotice),
}

/// Page of the owner's event log.
#[derive(Debug, Clone, Default)]
pub struct EventsPage {
    /// Total number of events in the log.
    pub total: usize,
    /// Events at the requested offset and after.
    pub events: Vec<EventRecord>,
    pub budget_used: u64,
    pub budget_limit: u64,
    /// Cost so far in USD; `None` while any price is unknown (the status bar hides it).
    pub cost_usd: Option<f64>,
}

/// One soul in souls.list (never carries secret values).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SoulSummary {
    pub soul_id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default = "default_soul_state")]
    pub state: String,
    #[serde(default)]
    pub epoch: u64,
    #[serde(default)]
    pub created_by: String,
}

fn default_soul_state() -> String {
    "active".to_owned()
}

impl SoulSummary {
    /// Whether turns may be routed to this soul.
    #[must_use]
    pub fn is_routable(&self) -> bool {
        self.state == "active"
    }
}

/// Full soul view from souls.get and souls.create/update/delete responses.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SoulView {
    pub soul_id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default = "default_soul_state")]
    pub state: String,
    #[serde(default)]
    pub epoch: u64,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub created_at_ms: u64,
    #[serde(default)]
    pub grant_id: Option<String>,
    /// Redacted stored config patch (gateway replaces secret-looking keys).
    #[serde(default)]
    pub config: Value,
}

impl SoulView {
    #[must_use]
    pub fn summary(&self) -> SoulSummary {
        SoulSummary {
            soul_id: self.soul_id.clone(),
            display_name: self.display_name.clone(),
            is_default: self.is_default,
            state: self.state.clone(),
            epoch: self.epoch,
            created_by: self.created_by.clone(),
        }
    }

    #[must_use]
    pub fn is_routable(&self) -> bool {
        self.state == "active"
    }
}

/// Decoded souls.list page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoulListPage {
    pub default_soul_id: String,
    pub tenant_id: String,
    pub souls: Vec<SoulSummary>,
}

/// souls.create params. The idempotency key is generated once per form attempt and
/// reused verbatim on retry after an ambiguous failure.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CreateSoulParams {
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub soul_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_patch: Option<Value>,
    pub idempotency_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grant_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
}

/// souls.update params (audited, epoch-checked per-soul mutation path).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct UpdateSoulParams {
    pub soul_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_patch: Option<Value>,
    pub expected_epoch: u64,
    pub idempotency_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grant_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
}

/// souls.delete params.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DeleteSoulParams {
    pub soul_id: String,
    pub expected_epoch: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grant_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
}

/// souls.grant params (owner-only issuance).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct GrantSoulParams {
    pub bot_soul_id: String,
    pub operations: Vec<String>,
    pub max_creates: u64,
    pub rate_per_hour: u64,
    pub expires_at_ms: u64,
}

/// One owner grant decoded from souls.grant responses (additive fields tolerated).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct GrantView {
    pub grant_id: String,
    #[serde(default)]
    pub bot_soul_id: String,
    #[serde(default)]
    pub operations: Vec<String>,
    #[serde(default)]
    pub max_creates: u64,
    #[serde(default)]
    pub rate_per_hour: u64,
    #[serde(default)]
    pub expires_at_ms: u64,
    #[serde(default)]
    pub revoked: bool,
    #[serde(default)]
    pub issued_by: String,
}

/// delegations.submit params (owner submits on behalf of sender_soul_id).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SubmitDelegationParams {
    pub sender_soul_id: String,
    pub target_soul_id: String,
    pub text: String,
    pub idempotency_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grant_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to_task_id: Option<String>,
}

/// One delegation task decoded from delegations responses.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct DelegationTaskView {
    pub task_id: String,
    #[serde(default)]
    pub tenant_id: String,
    #[serde(default)]
    pub sender_soul_id: String,
    #[serde(default)]
    pub receiver_soul_id: String,
    #[serde(default)]
    pub requester: String,
    #[serde(default)]
    pub grant_id: Option<String>,
    #[serde(default)]
    pub approval_id: Option<String>,
    #[serde(default)]
    pub hop_count: u64,
    #[serde(default)]
    pub visited_souls: Vec<String>,
    #[serde(default)]
    pub state: String,
    /// Present only on get/submit views (list views omit message text).
    #[serde(default, rename = "message", deserialize_with = "de::opt_string_or")]
    pub message_text: Option<String>,
    #[serde(
        default,
        rename = "result",
        deserialize_with = "de::opt_result_summary"
    )]
    pub result_summary: Option<String>,
    /// Raw `error: {code, message}` object (accessors below split it).
    #[serde(default, rename = "error")]
    pub error: Option<Value>,
    #[serde(default)]
    pub reply_to_task_id: Option<String>,
    #[serde(default)]
    pub cancel_requested: bool,
    #[serde(default)]
    pub routable: bool,
    #[serde(default)]
    pub created_at_ms: u64,
    #[serde(default)]
    pub updated_at_ms: u64,
}

mod de {
    use serde::{Deserialize, Deserializer};
    use serde_json::Value;

    pub fn opt_string_or<'de, D>(d: D) -> Result<Option<String>, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(Option::<String>::deserialize(d).ok().flatten())
    }

    pub fn opt_result_summary<'de, D>(d: D) -> Result<Option<String>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let v = Option::<Value>::deserialize(d).ok().flatten();
        Ok(v.as_ref()
            .and_then(|v| v.get("summary"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .or_else(|| v.as_ref().and_then(Value::as_str).map(ToOwned::to_owned)))
    }
}

impl DelegationTaskView {
    /// Error code from the raw error object, when present.
    #[must_use]
    pub fn error_code(&self) -> Option<&str> {
        self.error
            .as_ref()
            .and_then(|e| e.get("code"))
            .and_then(Value::as_str)
    }

    /// Error message from the raw error object, when present.
    #[must_use]
    pub fn error_message(&self) -> Option<&str> {
        self.error
            .as_ref()
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
    }
}

/// Async result of a souls/grants/delegations admin operation.
#[derive(Debug, Clone)]
pub enum SoulsEvent {
    SoulCreated(SoulView),
    SoulUpdated(SoulView),
    SoulDeleted(SoulView),
    GrantIssued(GrantView),
    GrantRevoked(String),
    DelegationSubmitted(DelegationTaskView),
    DelegationCancelled(DelegationTaskView),
    OpFailed {
        op: &'static str,
        code: i32,
        message: String,
    },
}

/// Short operator label for a souls admin error code (message stays server-authored).
#[must_use]
pub fn souls_error_label(code: i32) -> &'static str {
    match code {
        -32010 => "soul not found",
        -32011 => "soul operation forbidden",
        -32012 => "soul bound reached",
        -32013 => "tenant mismatch",
        -32014 => "default soul cannot be deleted",
        -32015 => "stale grant or epoch",
        -32020 => "delegation task not found",
        -32601 => "method not supported by this gateway",
        _ => "gateway error",
    }
}

/// Inserts soul_id into JSON params when present (explicit routing, never implied).
pub fn with_soul_id(mut params: Value, soul_id: Option<&str>) -> Value {
    if let Some(s) = soul_id
        && let Some(obj) = params.as_object_mut()
    {
        obj.insert("soul_id".to_owned(), json!(s));
    }
    params
}

fn decode_soul_page(v: &Value) -> ClientResult<SoulListPage> {
    let souls: Vec<SoulSummary> =
        serde_json::from_value(v.get("souls").cloned().unwrap_or(json!([])))
            .map_err(|e| ClientError::server(format!("bad souls.list payload: {e}")))?;
    Ok(SoulListPage {
        default_soul_id: v
            .get("default_soul_id")
            .and_then(Value::as_str)
            .unwrap_or("soul")
            .to_owned(),
        tenant_id: v
            .get("tenant_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        souls,
    })
}

fn decode_soul_view(v: &Value) -> ClientResult<SoulView> {
    serde_json::from_value(v.clone())
        .map_err(|e| ClientError::server(format!("bad soul view payload: {e}")))
}

fn decode_grant_view(v: &Value) -> ClientResult<GrantView> {
    serde_json::from_value(v.clone())
        .map_err(|e| ClientError::server(format!("bad grant payload: {e}")))
}

fn decode_grants(v: &Value) -> ClientResult<Vec<GrantView>> {
    serde_json::from_value(v.get("grants").cloned().unwrap_or(json!([])))
        .map_err(|e| ClientError::server(format!("bad grants payload: {e}")))
}

fn decode_task_view(v: &Value) -> ClientResult<DelegationTaskView> {
    serde_json::from_value(v.clone())
        .map_err(|e| ClientError::server(format!("bad delegation task payload: {e}")))
}

fn decode_tasks(v: &Value) -> ClientResult<Vec<DelegationTaskView>> {
    serde_json::from_value(v.get("tasks").cloned().unwrap_or(json!([])))
        .map_err(|e| ClientError::server(format!("bad delegations payload: {e}")))
}

/// Outcome of a gateway slash command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandReply {
    Handled(String),
    Denied(String),
    Forward {
        body_id: String,
        command: String,
        args: String,
    },
    Unknown,
}

/// How this client reaches the gateway (display only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientKind {
    /// This TUI hosts the gateway.
    Hosting,
    /// Attached to another process over the admin socket.
    Attached,
}

/// The TUI's single door to the gateway.
pub trait GatewayClient: Send + Sync {
    fn kind(&self) -> ClientKind;
    fn owner_actor(&self) -> ActorId;
    fn now(&self) -> Time;
    /// Key used to sign out-of-band approval resolutions.
    fn approval_mac_key(&self) -> [u8; 32];
    /// Provider and model name for the background chat titler: the classify purpose's route,
    /// swapped live by `config.apply` (`None` when attached).
    fn titler_route(&self, soul_id: Option<String>) -> Option<(Arc<dyn ModelProvider>, String)>;
    /// Makes simulated (lab) actors known to the valve; a no-op when attached.
    fn register_actors(&self, soul_id: Option<String>, actors: &[ActorId]);
    /// Why the chat body is unavailable (attached while another TUI owns the terminal place).
    fn chat_unavailable_reason(&self) -> Option<String>;
    /// Writes a local log entry (masked, filed and pushed back as [`RuntimeEvent::Log`]).
    fn log(&self, level: RunLogLevel, source: &str, message: &str);

    fn status(&self) -> Fut<'_, ClientResult<Value>>;
    fn config_get(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<Value>>;
    /// `config.schema`: declarative configuration schema registry.
    fn config_schema(&self) -> Fut<'_, ClientResult<ConfigSchema>> {
        Box::pin(async move { Ok(monoharness_gateway::config_schema()) })
    }
    fn config_apply(&self, patch: Value) -> Fut<'_, ClientResult<Value>>;
    /// `config.reload`: reloads `monoharness.toml`, RBAC, plugins, and provider live without writing.
    fn config_reload(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<Value>> {
        let _ = soul_id;
        Box::pin(async move {
            Err(ClientError::server(
                "config.reload: not supported by this client",
            ))
        })
    }
    /// `providers.list`: catalog providers with key state (never key material).
    fn providers_list(&self) -> Fut<'_, ClientResult<Value>>;
    /// `models.discover`: the cached list (`refresh = false`, instant) or a fresh one.
    fn models_discover(&self, provider: String, refresh: bool) -> Fut<'_, ClientResult<Value>>;
    /// `providers.test`: connection test with `api_key` (or the stored key); saves nothing.
    fn providers_test(
        &self,
        provider: String,
        api_key: Option<String>,
    ) -> Fut<'_, ClientResult<Value>>;
    /// `secrets.set`: stores a provider key in `secrets.toml` (write-only).
    fn secrets_set(
        &self,
        provider: String,
        api_key: String,
        soul_id: Option<String>,
    ) -> Fut<'_, ClientResult<Value>>;
    /// `usage.get`: tokens per purpose today, budget left and cost when priced.
    fn usage_get(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<Value>>;
    fn plugins_list(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<Vec<PluginInfo>>>;
    fn plugins_start(&self, soul_id: Option<String>, id: String) -> Fut<'_, ClientResult<()>>;
    fn plugins_stop(&self, soul_id: Option<String>, id: String) -> Fut<'_, ClientResult<()>>;
    fn plugins_restart(&self, soul_id: Option<String>, id: String) -> Fut<'_, ClientResult<()>>;
    /// Submits a turn; returns how many effects the owner step spawned.
    fn submit_turn(
        &self,
        percept: Percept,
        soul_id: Option<String>,
    ) -> Fut<'_, ClientResult<usize>>;
    fn cancel_turn(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<bool>>;
    fn events_since(
        &self,
        soul_id: Option<String>,
        from: usize,
    ) -> Fut<'_, ClientResult<EventsPage>>;
    fn resolve_approval(&self, params: ApprovalResolveParams) -> Fut<'_, ClientResult<()>>;
    fn commands(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<Vec<CommandSpec>>>;
    fn run_command(
        &self,
        raw: String,
        actor: Option<String>,
        place: Option<String>,
        soul_id: Option<String>,
    ) -> Fut<'_, ClientResult<CommandReply>>;
    /// Stops what this client owns (hosting: plugins, socket, gateway; attached: the connection).
    fn shutdown(&self) -> Fut<'_, ()>;
    /// `secrets.set` for a plugin `[env]` secret (`section = "env"`) or a top-level secret
    /// (`section = "top"`: `model_api_key`, `model_endpoint`, `embed_api_key`); `None` removes it.
    /// Write-only: the value is never echoed back.
    fn secrets_set_named(
        &self,
        soul_id: Option<String>,
        section: String,
        name: String,
        value: Option<String>,
    ) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move {
            let _ = (soul_id, section, name, value);
            Err(ClientError::server(
                "secrets.set: not supported by this client",
            ))
        })
    }
    /// Governance and observability admin methods (`approvals.list`, `people.list`, `links.*`,
    /// `policy.get`, `events.*`, `activity.list`, `lab.*`) and `status`: the same JSON over the
    /// socket or in process. Clients that cannot reach a gateway answer an error.
    fn gov_call(&self, method: String, params: Value) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move {
            let _ = params;
            Err(ClientError::server(format!(
                "{method}: not supported by this client"
            )))
        })
    }
    /// Subscribes the TUI to the owner-only draft preview of its own turns (`preview.subscribe`);
    /// drafts arrive as `RuntimeEvent::Conv(ConvEvent::Preview(..))`. Returns the subscription id.
    fn preview_subscribe(
        &self,
        soul_id: Option<String>,
        tx: mpsc::UnboundedSender<RuntimeEvent>,
    ) -> Fut<'_, ClientResult<u64>> {
        Box::pin(async move {
            let _ = (soul_id, tx);
            Err(ClientError::server(
                "preview.subscribe: not supported by this client",
            ))
        })
    }
    /// Ends a draft preview subscription.
    fn preview_unsubscribe(&self, id: u64) -> Fut<'_, ClientResult<()>> {
        Box::pin(async move {
            let _ = id;
            Ok(())
        })
    }
    /// Embeds `text` with the gateway's embedder (`None` without one), for chat-title topic shift.
    fn embed_text(&self, soul_id: Option<String>, text: String) -> Fut<'_, Option<Vec<f32>>> {
        Box::pin(async move {
            let _ = (soul_id, text);
            None
        })
    }
    /// Lists active and recent surface-agnostic interactions (`interactions.list`).
    fn interactions_list(
        &self,
        soul_id: Option<String>,
    ) -> Fut<'_, ClientResult<Vec<monoharness_gateway::InteractionSession>>> {
        let _ = soul_id;
        Box::pin(async move { Ok(Vec::new()) })
    }
    /// Submits a user response to an open interaction (`interactions.submit`).
    fn interactions_submit(&self, params: Value) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move {
            let _ = params;
            Err(ClientError::server(
                "interactions.submit: not supported by this client",
            ))
        })
    }
    /// Cancels an active interaction (`interactions.cancel`).
    fn interactions_cancel(&self, id: String) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move {
            let _ = id;
            Err(ClientError::server(
                "interactions.cancel: not supported by this client",
            ))
        })
    }
    /// souls.list: tenant soul registry (default soul first-class; legacy gateways
    /// answer -32601 and the TUI stays in single-soul mode).
    fn souls_list(&self) -> Fut<'_, ClientResult<SoulListPage>> {
        Box::pin(async move {
            Err(ClientError::server(
                "souls.list: not supported by this client",
            ))
        })
    }
    /// souls.get for one soul (summary + redacted config + epoch).
    fn souls_get(&self, soul_id: String) -> Fut<'_, ClientResult<SoulView>> {
        Box::pin(async move {
            let _ = soul_id;
            Err(ClientError::server(
                "souls.get: not supported by this client",
            ))
        })
    }
    /// souls.create (idempotent by params.idempotency_key + requester).
    fn souls_create(&self, params: CreateSoulParams) -> Fut<'_, ClientResult<SoulView>> {
        Box::pin(async move {
            let _ = params;
            Err(ClientError::server(
                "souls.create: not supported by this client",
            ))
        })
    }
    /// souls.update (audited, epoch-checked per-soul mutation path).
    fn souls_update(&self, params: UpdateSoulParams) -> Fut<'_, ClientResult<SoulView>> {
        Box::pin(async move {
            let _ = params;
            Err(ClientError::server(
                "souls.update: not supported by this client",
            ))
        })
    }
    /// souls.delete (default soul always refused by the gateway).
    fn souls_delete(&self, params: DeleteSoulParams) -> Fut<'_, ClientResult<SoulView>> {
        Box::pin(async move {
            let _ = params;
            Err(ClientError::server(
                "souls.delete: not supported by this client",
            ))
        })
    }
    /// souls.grant (owner-only issuance).
    fn souls_grant(&self, params: GrantSoulParams) -> Fut<'_, ClientResult<GrantView>> {
        Box::pin(async move {
            let _ = params;
            Err(ClientError::server(
                "souls.grant: not supported by this client",
            ))
        })
    }
    /// souls.grant_revoke (owner-only).
    fn souls_grant_revoke(&self, grant_id: String) -> Fut<'_, ClientResult<()>> {
        Box::pin(async move {
            let _ = grant_id;
            Err(ClientError::server(
                "souls.grant_revoke: not supported by this client",
            ))
        })
    }
    /// Grant list for the panel; gateways without it answer an error the panel shows
    /// as explicitly unavailable (never fabricated rows).
    fn souls_grants_list(
        &self,
        bot_soul_id: Option<String>,
    ) -> Fut<'_, ClientResult<Vec<GrantView>>> {
        Box::pin(async move {
            let _ = bot_soul_id;
            Err(ClientError::server(
                "souls.grant_list: not supported by this client",
            ))
        })
    }
    /// delegations.submit (owner submits on behalf of sender_soul_id).
    fn delegations_submit(
        &self,
        params: SubmitDelegationParams,
    ) -> Fut<'_, ClientResult<DelegationTaskView>> {
        Box::pin(async move {
            let _ = params;
            Err(ClientError::server(
                "delegations.submit: not supported by this client",
            ))
        })
    }
    /// delegations.get (includes message/result text for authorized callers).
    fn delegations_get(&self, task_id: String) -> Fut<'_, ClientResult<DelegationTaskView>> {
        Box::pin(async move {
            let _ = task_id;
            Err(ClientError::server(
                "delegations.get: not supported by this client",
            ))
        })
    }
    /// delegations.list scoped by soul_id when present.
    fn delegations_list(
        &self,
        soul_id: Option<String>,
        limit: u64,
    ) -> Fut<'_, ClientResult<Vec<DelegationTaskView>>> {
        Box::pin(async move {
            let _ = (soul_id, limit);
            Err(ClientError::server(
                "delegations.list: not supported by this client",
            ))
        })
    }
    /// delegations.cancel.
    fn delegations_cancel(&self, task_id: String) -> Fut<'_, ClientResult<DelegationTaskView>> {
        Box::pin(async move {
            let _ = task_id;
            Err(ClientError::server(
                "delegations.cancel: not supported by this client",
            ))
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Shared JSON decoding
// ---------------------------------------------------------------------------------------------

fn decode_events_page(v: &Value) -> ClientResult<EventsPage> {
    let events: Vec<EventRecord> =
        serde_json::from_value(v.get("events").cloned().unwrap_or(json!([])))
            .map_err(|e| ClientError::server(format!("bad events payload: {e}")))?;
    Ok(EventsPage {
        total: v
            .get("total")
            .and_then(Value::as_u64)
            .map_or(0, |n| n as usize),
        events,
        budget_used: v
            .pointer("/budget/used")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        budget_limit: v
            .pointer("/budget/limit")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cost_usd: v.pointer("/budget/cost_usd").and_then(Value::as_f64),
    })
}

fn decode_commands(v: &Value) -> ClientResult<Vec<CommandSpec>> {
    serde_json::from_value(v.get("commands").cloned().unwrap_or(json!([])))
        .map_err(|e| ClientError::server(format!("bad commands payload: {e}")))
}

fn decode_config_schema_rpc(
    res: ClientResult<Value>,
    on_fallback: impl FnOnce(),
) -> ClientResult<ConfigSchema> {
    match res {
        Ok(val) => serde_json::from_value(val)
            .map_err(|e| ClientError::server(format!("bad config.schema payload: {e}"))),
        Err(err) if err.code == -32601 => {
            on_fallback();
            Ok(monoharness_gateway::config_schema())
        }
        Err(err) => Err(err),
    }
}

fn decode_plugins(v: &Value) -> ClientResult<Vec<PluginInfo>> {
    serde_json::from_value(v.get("plugins").cloned().unwrap_or(json!([])))
        .map_err(|e| ClientError::server(format!("bad plugins payload: {e}")))
}

fn decode_command_reply(v: &Value) -> CommandReply {
    let s = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    match v.get("outcome").and_then(Value::as_str) {
        Some("handled") => CommandReply::Handled(s("reply_text")),
        Some("denied") => CommandReply::Denied(s("reason")),
        Some("forward") => CommandReply::Forward {
            body_id: s("body_id"),
            command: s("command"),
            args: s("args"),
        },
        _ => CommandReply::Unknown,
    }
}

/// Maps a supervisor state event to the sidebar state.
#[must_use]
pub fn plugin_ui_state(state: PluginState, reason: Option<&str>, retrying: bool) -> PluginUiState {
    match state {
        PluginState::Stopped => PluginUiState::Stopped,
        PluginState::Starting => PluginUiState::Starting,
        PluginState::Running => PluginUiState::Running,
        PluginState::RunningElsewhere => PluginUiState::RunningElsewhere,
        PluginState::NeedsSetup => {
            PluginUiState::NeedsSetup(reason.unwrap_or("needs setup").to_owned())
        }
        PluginState::Failed => {
            let r = reason.unwrap_or("failed");
            PluginUiState::Failed(if retrying {
                format!("{r} (restarting)")
            } else {
                r.to_owned()
            })
        }
    }
}

fn plugin_event(ev: &PluginStateEvent, soul_id: Option<String>) -> RuntimeEvent {
    RuntimeEvent::PluginState {
        soul_id,
        id: ev.id.clone(),
        state: plugin_ui_state(ev.state, ev.reason.as_deref(), ev.retry_at_ms.is_some()),
    }
}

/// Initial sidebar states for [`PluginInfo`] rows.
#[must_use]
pub fn plugin_info_state(info: &PluginInfo) -> PluginUiState {
    plugin_ui_state(
        info.state,
        info.reason.as_deref(),
        info.retry_at_ms.is_some(),
    )
}

// ---------------------------------------------------------------------------------------------
// TUI chat body (Waist 2)
// ---------------------------------------------------------------------------------------------

/// Serves the TUI chat body over an NDJSON stream: answers `body/discover`, heartbeat,
/// shutdown and `action/execute` (`chat.speak`, approval prompts) and forwards what the user
/// must see to `tx`.
pub async fn serve_tui_body<R, W>(
    reader: R,
    mut writer: W,
    tx: mpsc::UnboundedSender<RuntimeEvent>,
    clock: Arc<dyn Clock>,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut reader = TokioBufReader::new(reader);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if let Some(resp) = handle_tui_waist2_line(&line, &tx, clock.now())
                    && (writer.write_all(resp.as_bytes()).await.is_err()
                        || writer.write_all(b"\n").await.is_err()
                        || writer.flush().await.is_err())
                {
                    break;
                }
            }
        }
    }
}

fn tui_body_capabilities() -> Vec<CapabilityDescriptor> {
    let place = || vec![PlaceId::new(TUI_PLACE)];
    let chat_flags = CapabilityFlags {
        communicative: true,
        identity_changing: false,
        irreversible: false,
        pin_static_core: true,
        gateway_internal: false,
    };
    let approval_flags = CapabilityFlags {
        communicative: true,
        identity_changing: false,
        irreversible: false,
        pin_static_core: false,
        gateway_internal: true,
    };
    let mut caps = vec![
        CapabilityDescriptor {
            id: CapabilityId::new("chat.speak"),
            description: "Render chat reply in interactive TUI".to_owned(),
            places: place(),
            flags: chat_flags,
            typical_latency_ms: 0,
            capability_schema_hash: monoharness_protocol::CapabilitySchemaHash::new(
                "tui-chat-speak",
            ),
            sensed_effect: None,
        },
        CapabilityDescriptor {
            id: CapabilityId::new(CAPABILITY_APPROVAL_PROMPT),
            description: "Render interactive Valve approval card in TUI".to_owned(),
            places: place(),
            flags: approval_flags,
            typical_latency_ms: 0,
            capability_schema_hash: monoharness_protocol::CapabilitySchemaHash::new(
                "tui-approval-prompt",
            ),
            sensed_effect: None,
        },
    ];
    sort_capabilities(&mut caps);
    caps
}

/// Answers one Waist-2 request line from the gateway; returns the response line to write.
#[must_use]
pub fn handle_tui_waist2_line(
    line: &str,
    tx: &mpsc::UnboundedSender<RuntimeEvent>,
    now: Time,
) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let req: Waist2Request<Value> = serde_json::from_str(trimmed).ok()?;
    let id = req.id?;

    let result_val = match req.method {
        Waist2Method::BodyDiscover => {
            let params: BodyDiscoverParams = match serde_json::from_value(req.params) {
                Ok(p) => p,
                Err(e) => {
                    return serialize_waist2_err(
                        id,
                        Waist2Error::invalid_receipt_transition(e.to_string()),
                    );
                }
            };
            let res = BodyDiscoverResult {
                body_id: params.body_id.unwrap_or_else(|| BodyId::new(TUI_BODY_ID)),
                protocol_version: CURRENT_PROTOCOL_VERSION,
                capabilities: tui_body_capabilities(),
                places: vec![PlaceId::new(TUI_PLACE)],
            };
            serde_json::to_value(res).ok()?
        }
        Waist2Method::BodyHeartbeat => serde_json::to_value(BodyHeartbeatResult {
            acknowledged_at_ms: now,
        })
        .ok()?,
        Waist2Method::BodyShutdown => {
            serde_json::to_value(BodyShutdownResult { accepted: true }).ok()?
        }
        Waist2Method::ActionExecute => {
            let params: ActionExecuteParams = match serde_json::from_value(req.params) {
                Ok(p) => p,
                Err(e) => {
                    return serialize_waist2_err(
                        id,
                        Waist2Error::invalid_receipt_transition(e.to_string()),
                    );
                }
            };
            let (accepted, receipt) = if params.capability_id.as_str() == "chat.speak" {
                let text = extract_chat_speak_text(params.payload.as_bytes());
                let _ = tx.send(RuntimeEvent::AssistantReply {
                    chat_id: None,
                    text,
                    duration_ms: 0,
                    action_id: Some(params.action_id.as_str().to_owned()),
                    soul_id: payload_soul_id(params.payload.as_bytes()),
                });
                (
                    true,
                    Receipt {
                        action_id: params.action_id,
                        capability_id: params.capability_id,
                        outcome: ReceiptOutcome::Done,
                        reason_code: None,
                        detail: None,
                        termination_reason: Some(TerminationReason::Normal),
                        progress: Some(1.0),
                        delivered_units: Some(1),
                        h_act: params.h_act,
                        timestamp_ms: now,
                    },
                )
            } else if params.capability_id.as_str() == CAPABILITY_APPROVAL_PROMPT {
                match serde_json::from_slice::<ApprovalPromptRequest>(params.payload.as_bytes()) {
                    Ok(prompt) => {
                        let raw: Value = serde_json::from_slice(params.payload.as_bytes())
                            .unwrap_or(Value::Null);
                        let jstr =
                            |k: &str| raw.get(k).and_then(Value::as_str).map(ToOwned::to_owned);
                        let _ = tx.send(RuntimeEvent::ApprovalPrompt(PendingApprovalCard {
                            action_id: prompt.action_id,
                            h_act: prompt.h_act,
                            state_epoch: prompt.state_epoch,
                            capability_id: prompt.capability_id.as_str().to_owned(),
                            summary: prompt.summary,
                            selected_approve: true,
                            soul_id: jstr("soul_id"),
                            operation: jstr("operation"),
                            target_soul_id: jstr("target_soul_id"),
                        }));
                        (
                            true,
                            Receipt {
                                action_id: params.action_id,
                                capability_id: params.capability_id,
                                outcome: ReceiptOutcome::Done,
                                reason_code: None,
                                detail: None,
                                termination_reason: Some(TerminationReason::Normal),
                                progress: Some(1.0),
                                delivered_units: Some(1),
                                h_act: params.h_act,
                                timestamp_ms: now,
                            },
                        )
                    }
                    Err(err) => (
                        false,
                        Receipt {
                            action_id: params.action_id,
                            capability_id: params.capability_id,
                            outcome: ReceiptOutcome::Refused,
                            reason_code: Some("ERR_INVALID_PAYLOAD".to_owned()),
                            detail: Some(format!("invalid approval.prompt payload: {err}")),
                            termination_reason: Some(TerminationReason::Normal),
                            progress: Some(0.0),
                            delivered_units: Some(0),
                            h_act: params.h_act,
                            timestamp_ms: now,
                        },
                    ),
                }
            } else {
                let cap_name = params.capability_id.as_str().to_owned();
                (
                    false,
                    Receipt {
                        action_id: params.action_id,
                        capability_id: params.capability_id,
                        outcome: ReceiptOutcome::Refused,
                        reason_code: Some("ERR_UNSUPPORTED_CAPABILITY".to_owned()),
                        detail: Some(format!(
                            "body-tui does not support capability '{cap_name}' (only chat.speak and approval.prompt)"
                        )),
                        termination_reason: Some(TerminationReason::Normal),
                        progress: Some(0.0),
                        delivered_units: Some(0),
                        h_act: params.h_act,
                        timestamp_ms: now,
                    },
                )
            };
            serde_json::to_value(ActionExecuteResult {
                accepted,
                receipt: Some(receipt),
            })
            .ok()?
        }
        _ => {
            return serialize_waist2_err(
                id,
                Waist2Error::invalid_receipt_transition("unsupported method"),
            );
        }
    };

    serde_json::to_string(&Waist2Response::ok(Some(id), result_val)).ok()
}

fn serialize_waist2_err(id: RpcId, err: Waist2Error) -> Option<String> {
    serde_json::to_string(&Waist2Response::<Value>::err(Some(id), err)).ok()
}

/// Owning soul tagged in a gateway-generated body payload (additive JSON; the Waist-2
/// envelope is unchanged). None on legacy payloads.
fn payload_soul_id(bytes: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(bytes).ok()?;
    json_soul_id(&v)
}

/// soul_id from a notification/payload JSON value (top level or one nesting level, for
/// externally-tagged preview events).
fn json_soul_id(v: &Value) -> Option<String> {
    if let Some(s) = v.get("soul_id").and_then(Value::as_str) {
        return Some(s.to_owned());
    }
    if let Some(obj) = v.as_object() {
        for val in obj.values() {
            if let Some(s) = val.get("soul_id").and_then(Value::as_str) {
                return Some(s.to_owned());
            }
        }
    }
    None
}

fn extract_chat_speak_text(bytes: &[u8]) -> String {
    if let Ok(val) = serde_json::from_slice::<Value>(bytes)
        && let Some(t) = val.get("text").and_then(|v| v.as_str())
    {
        return t.to_owned();
    }
    String::from_utf8_lossy(bytes).to_string()
}

// ---------------------------------------------------------------------------------------------
// In-process client
// ---------------------------------------------------------------------------------------------

/// Everything [`InProcessClient::new`] needs (built by the boot code in `runtime.rs`).
pub struct InProcessParts {
    pub owner: Arc<GatewayOwner>,
    pub runtime: GatewayRuntime,
    pub lock: DataDirLock,
    pub admin: Option<AdminServer>,
    pub owner_actor: ActorId,
    pub mac_key: [u8; 32],
    pub clock: Arc<SystemClock>,
    pub dynamic_actors: Arc<Mutex<BTreeSet<ActorId>>>,
    pub embed_sidecar: Option<LocalEmbedSidecar>,
}

/// The TUI hosts the gateway: direct calls into the [`GatewayOwner`].
pub struct InProcessClient {
    owner: Arc<GatewayOwner>,
    handle: GatewayHandle,
    runtime: tokio::sync::Mutex<Option<GatewayRuntime>>,
    admin: Mutex<Option<AdminServer>>,
    _lock: DataDirLock,
    owner_actor: ActorId,
    mac_key: [u8; 32],
    clock: Arc<SystemClock>,
    dynamic_actors: Arc<Mutex<BTreeSet<ActorId>>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    /// Forwarders of draft preview subscriptions, by subscription id.
    preview_tasks: Mutex<HashMap<u64, JoinHandle<()>>>,
    _embed_sidecar: Option<LocalEmbedSidecar>,
}

impl InProcessClient {
    /// Wires the chat body (over an in-memory duplex stream) and the forwarders for plugin
    /// state, log entries and cues into `tx`.
    pub async fn new(
        parts: InProcessParts,
        tx: mpsc::UnboundedSender<RuntimeEvent>,
    ) -> Result<Self, String> {
        let handle = parts.runtime.handle();
        let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
        let (gw_read, gw_write) = tokio::io::split(gw_stream);
        let (body_read, body_write) = tokio::io::split(body_stream);
        let clock_dyn: Arc<dyn Clock> = parts.clock.clone();
        let mut tasks = vec![tokio::spawn(serve_tui_body(
            body_read,
            body_write,
            tx.clone(),
            clock_dyn,
        ))];
        handle
            .connect_ndjson_body(gw_read, gw_write, Some(BodyId::new(TUI_BODY_ID)))
            .await
            .map_err(|e| format!("failed to connect body-tui over Waist 2: {e}"))?;
        // `connect_ndjson_body` only queues body-tui's `BodyState`; a round trip through the
        // core owner task (which drains the ingress queue first) proves it is applied before
        // the first turn can be submitted.
        let _ = handle.read_events().await;

        // Forward plugin state, log entries and cues.
        let mut plugin_rx = parts.owner.supervisor().subscribe();
        let txp = tx.clone();
        tasks.push(tokio::spawn(async move {
            loop {
                match plugin_rx.recv().await {
                    Ok(ev) => {
                        if txp.send(plugin_event(&ev, None)).is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }));
        let mut log_rx = parts.owner.runlog().subscribe();
        let txl = tx.clone();
        tasks.push(tokio::spawn(async move {
            loop {
                match log_rx.recv().await {
                    Ok(entry) => {
                        if txl.send(RuntimeEvent::Log(entry)).is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }));
        let mut cue_rx = handle.cues().subscribe();
        let txc = tx;
        tasks.push(tokio::spawn(async move {
            while let Some(cue) = cue_rx.recv().await {
                if txc.send(RuntimeEvent::Cue(cue)).is_err() {
                    break;
                }
            }
        }));

        Ok(Self {
            owner: parts.owner,
            handle,
            runtime: tokio::sync::Mutex::new(Some(parts.runtime)),
            admin: Mutex::new(parts.admin),
            _lock: parts.lock,
            owner_actor: parts.owner_actor,
            mac_key: parts.mac_key,
            clock: parts.clock,
            dynamic_actors: parts.dynamic_actors,
            tasks: Mutex::new(tasks),
            preview_tasks: Mutex::new(HashMap::new()),
            _embed_sidecar: parts.embed_sidecar,
        })
    }

    /// The owner behind this client (tests and boot code).
    #[must_use]
    pub fn owner(&self) -> &Arc<GatewayOwner> {
        &self.owner
    }

    /// The gateway handle (tests).
    #[must_use]
    pub fn handle(&self) -> &GatewayHandle {
        &self.handle
    }
}

impl GatewayClient for InProcessClient {
    fn kind(&self) -> ClientKind {
        ClientKind::Hosting
    }

    fn owner_actor(&self) -> ActorId {
        self.owner_actor.clone()
    }

    fn now(&self) -> Time {
        self.clock.now()
    }

    fn approval_mac_key(&self) -> [u8; 32] {
        self.mac_key
    }

    fn titler_route(&self, soul_id: Option<String>) -> Option<(Arc<dyn ModelProvider>, String)> {
        if let Some(sid) = soul_id.as_deref()
            && self.owner.require_soul_known(Some(sid)).is_err()
        {
            return None;
        }
        self.handle
            .metered_classify_route_for_soul(soul_id.as_deref())
    }

    fn register_actors(&self, soul_id: Option<String>, actors: &[ActorId]) {
        let _ = soul_id;
        let mut guard = self.dynamic_actors.lock().expect("dynamic actors lock");
        for a in actors {
            guard.insert(a.clone());
        }
    }

    fn chat_unavailable_reason(&self) -> Option<String> {
        None
    }

    fn log(&self, level: RunLogLevel, source: &str, message: &str) {
        self.owner.runlog().log(level, source, message);
    }

    fn status(&self) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move { Ok(self.owner.status()) })
    }

    fn config_get(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move {
            match soul_id {
                Some(id) => self.owner.config_get_soul(&json!({ "soul_id": id })),
                None => self.owner.config_get(),
            }
        })
    }

    fn config_schema(&self) -> Fut<'_, ClientResult<ConfigSchema>> {
        Box::pin(async move {
            serde_json::from_value(self.owner.config_schema())
                .map_err(|e| ClientError::server(format!("bad config.schema payload: {e}")))
        })
    }

    fn config_apply(&self, patch: Value) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move {
            let report = self.owner.config_apply(&patch).await?;
            Ok(json!({ "ok": true, "reloaded": report }))
        })
    }

    fn config_reload(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<Value>> {
        let _ = soul_id;
        Box::pin(async move {
            let report = self.owner.config_reload().await?;
            Ok(json!({ "ok": true, "reloaded": report }))
        })
    }

    fn providers_list(&self) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move { self.owner.providers_list() })
    }

    fn models_discover(&self, provider: String, refresh: bool) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move { self.owner.models_discover(&provider, refresh).await })
    }

    fn providers_test(
        &self,
        provider: String,
        api_key: Option<String>,
    ) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move {
            self.owner
                .providers_test(&provider, api_key.as_deref())
                .await
        })
    }

    fn secrets_set(
        &self,
        provider: String,
        api_key: String,
        soul_id: Option<String>,
    ) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move {
            self.owner.require_soul_known(soul_id.as_deref())?;
            self.owner.secrets_set(&provider, &api_key).await
        })
    }

    fn usage_get(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move { self.owner.usage_get_soul(soul_id.as_deref()) })
    }

    fn secrets_set_named(
        &self,
        soul_id: Option<String>,
        section: String,
        name: String,
        value: Option<String>,
    ) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move {
            self.owner.require_soul_known(soul_id.as_deref())?;
            self.owner
                .secrets_set_named(&section, &name, value.as_deref())
        })
    }

    fn plugins_list(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<Vec<PluginInfo>>> {
        Box::pin(async move { decode_plugins(&self.owner.plugins_list_soul(soul_id.as_deref())?) })
    }

    fn plugins_start(&self, soul_id: Option<String>, id: String) -> Fut<'_, ClientResult<()>> {
        Box::pin(async move {
            self.owner
                .plugins_action_soul("start", &id, soul_id.as_deref())
                .await
        })
    }

    fn plugins_stop(&self, soul_id: Option<String>, id: String) -> Fut<'_, ClientResult<()>> {
        Box::pin(async move {
            self.owner
                .plugins_action_soul("stop", &id, soul_id.as_deref())
                .await
        })
    }

    fn plugins_restart(&self, soul_id: Option<String>, id: String) -> Fut<'_, ClientResult<()>> {
        Box::pin(async move {
            self.owner
                .plugins_action_soul("restart", &id, soul_id.as_deref())
                .await
        })
    }

    fn submit_turn(
        &self,
        percept: Percept,
        soul_id: Option<String>,
    ) -> Fut<'_, ClientResult<usize>> {
        Box::pin(async move {
            self.owner.require_soul_known(soul_id.as_deref())?;
            let v = match soul_id.as_deref() {
                Some(sid) if sid != monoharness_gateway::souls::DEFAULT_SOUL_ID => {
                    self.owner.turn_submit_percept_to_soul(percept, sid).await?
                }
                _ => self.owner.turn_submit_percept(percept).await?,
            };
            Ok(v.get("effects_spawned")
                .and_then(Value::as_u64)
                .map_or(0, |n| n as usize))
        })
    }

    fn cancel_turn(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<bool>> {
        Box::pin(async move {
            Ok(self
                .owner
                .turn_cancel_soul(soul_id.as_deref())?
                .get("cancelled")
                .and_then(Value::as_bool)
                .unwrap_or(false))
        })
    }

    fn events_since(
        &self,
        soul_id: Option<String>,
        from: usize,
    ) -> Fut<'_, ClientResult<EventsPage>> {
        Box::pin(async move {
            decode_events_page(
                &self
                    .owner
                    .events_since_soul(from, soul_id.as_deref())
                    .await?,
            )
        })
    }

    fn resolve_approval(&self, params: ApprovalResolveParams) -> Fut<'_, ClientResult<()>> {
        Box::pin(async move { self.owner.approvals_resolve(params).await.map(|_| ()) })
    }

    fn interactions_list(
        &self,
        soul_id: Option<String>,
    ) -> Fut<'_, ClientResult<Vec<monoharness_gateway::InteractionSession>>> {
        let _ = soul_id;
        Box::pin(async move { Ok(self.owner.interactions().list()) })
    }

    fn interactions_submit(&self, params: Value) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move { self.owner.interactions_submit(&params).await })
    }

    fn interactions_cancel(&self, id: String) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move { self.owner.interactions_cancel(&id) })
    }

    fn commands(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<Vec<CommandSpec>>> {
        let _ = soul_id;
        Box::pin(async move { decode_commands(&self.owner.commands_list()) })
    }

    fn run_command(
        &self,
        raw: String,
        actor: Option<String>,
        place: Option<String>,
        soul_id: Option<String>,
    ) -> Fut<'_, ClientResult<CommandReply>> {
        Box::pin(async move {
            Ok(decode_command_reply(
                &self
                    .owner
                    .command_run_soul(&raw, actor.as_deref(), place.as_deref(), soul_id.as_deref())
                    .await?,
            ))
        })
    }

    fn gov_call(&self, method: String, params: Value) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move {
            let soul_id = params.get("soul_id").and_then(Value::as_str);
            self.owner.require_soul_known(soul_id)?;
            if method == "status" {
                return Ok(self.owner.status());
            }
            if method == "capabilities.list" {
                return self.owner.capabilities_list_soul(soul_id);
            }
            if method == "marketplace.catalog" {
                return self.owner.marketplace_catalog();
            }
            if method == "marketplace.info" {
                let id = params
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| ClientError::invalid_params("missing string param 'id'"))?;
                let locale = params.get("locale").and_then(Value::as_str);
                return self.owner.marketplace_info(id, locale);
            }
            if method == "marketplace.install" {
                let target = params
                    .get("id")
                    .or_else(|| params.get("repo"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ClientError::invalid_params("missing string param 'id' or 'repo'")
                    })?;
                return self
                    .owner
                    .marketplace_install(
                        target,
                        params.get("version").and_then(Value::as_str),
                        params
                            .get("from_source")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        params
                            .get("allow_unverified")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    )
                    .await;
            }
            if method == "config.apply" {
                if let Some(sid) = soul_id
                    && sid != monoharness_gateway::souls::DEFAULT_SOUL_ID
                {
                    return Err(ClientError::new(
                        -32011,
                        "config.apply is default-soul only; use souls.update for per-soul changes",
                    ));
                }
                let patch = params.get("patch").cloned().unwrap_or(Value::Null);
                let report = self.owner.config_apply(&patch).await?;
                return Ok(json!({ "ok": true, "reloaded": report }));
            }
            monoharness_gateway::governance::governance_call(&self.owner, &method, &params).await
        })
    }

    fn preview_subscribe(
        &self,
        soul_id: Option<String>,
        tx: mpsc::UnboundedSender<RuntimeEvent>,
    ) -> Fut<'_, ClientResult<u64>> {
        Box::pin(async move {
            let mut sub = self.handle.preview().subscribe();
            let id = sub.id();
            let task = tokio::spawn(async move {
                while let Some(ev) = sub.recv().await {
                    if tx
                        .send(RuntimeEvent::Conv(crate::conv::ConvEvent::Preview {
                            soul_id: soul_id.clone(),
                            event: ev,
                        }))
                        .is_err()
                    {
                        break;
                    }
                }
            });
            self.preview_tasks
                .lock()
                .expect("preview tasks lock")
                .insert(id, task);
            Ok(id)
        })
    }

    fn preview_unsubscribe(&self, id: u64) -> Fut<'_, ClientResult<()>> {
        Box::pin(async move {
            // Aborting the forwarder drops the subscription, which removes it from the hub.
            if let Some(t) = self
                .preview_tasks
                .lock()
                .expect("preview tasks lock")
                .remove(&id)
            {
                t.abort();
            }
            self.handle.preview().unsubscribe(id);
            Ok(())
        })
    }

    fn embed_text(&self, soul_id: Option<String>, text: String) -> Fut<'_, Option<Vec<f32>>> {
        if let Some(s) = &soul_id {
            let page = self
                .owner
                .souls_list()
                .ok()
                .and_then(|v| decode_soul_page(&v).ok());
            if page.as_ref().is_none_or(|p| p.default_soul_id != *s) {
                return Box::pin(async move { None });
            }
        }
        Box::pin(async move {
            let pq = self.handle.pre_queue_service()?.clone();
            tokio::task::spawn_blocking(move || pq.embed_text_blocking(&text))
                .await
                .ok()
                .flatten()
        })
    }

    fn souls_list(&self) -> Fut<'_, ClientResult<SoulListPage>> {
        Box::pin(async move { decode_soul_page(&self.owner.souls_list()?) })
    }

    fn souls_get(&self, soul_id: String) -> Fut<'_, ClientResult<SoulView>> {
        Box::pin(
            async move { decode_soul_view(&self.owner.souls_get(&json!({ "soul_id": soul_id }))?) },
        )
    }

    fn souls_create(&self, params: CreateSoulParams) -> Fut<'_, ClientResult<SoulView>> {
        Box::pin(async move {
            let v = serde_json::to_value(&params)
                .map_err(|e| ClientError::server(format!("encode souls.create: {e}")))?;
            decode_soul_view(&self.owner.souls_create(&v)?)
        })
    }

    fn souls_update(&self, params: UpdateSoulParams) -> Fut<'_, ClientResult<SoulView>> {
        Box::pin(async move {
            let v = serde_json::to_value(&params)
                .map_err(|e| ClientError::server(format!("encode souls.update: {e}")))?;
            decode_soul_view(&self.owner.souls_update(&v)?)
        })
    }

    fn souls_delete(&self, params: DeleteSoulParams) -> Fut<'_, ClientResult<SoulView>> {
        Box::pin(async move {
            let v = serde_json::to_value(&params)
                .map_err(|e| ClientError::server(format!("encode souls.delete: {e}")))?;
            decode_soul_view(&self.owner.souls_delete(&v)?)
        })
    }

    fn souls_grant(&self, params: GrantSoulParams) -> Fut<'_, ClientResult<GrantView>> {
        Box::pin(async move {
            let v = serde_json::to_value(&params)
                .map_err(|e| ClientError::server(format!("encode souls.grant: {e}")))?;
            decode_grant_view(&self.owner.souls_grant(&v)?)
        })
    }

    fn souls_grant_revoke(&self, grant_id: String) -> Fut<'_, ClientResult<()>> {
        Box::pin(async move {
            self.owner
                .souls_grant_revoke(&json!({ "grant_id": grant_id }))
                .map(|_| ())
        })
    }

    fn souls_grants_list(
        &self,
        _bot_soul_id: Option<String>,
    ) -> Fut<'_, ClientResult<Vec<GrantView>>> {
        Box::pin(async move { decode_grants(&self.owner.souls_grant_list()?) })
    }

    fn delegations_submit(
        &self,
        params: SubmitDelegationParams,
    ) -> Fut<'_, ClientResult<DelegationTaskView>> {
        Box::pin(async move {
            let v = serde_json::to_value(&params)
                .map_err(|e| ClientError::server(format!("encode delegations.submit: {e}")))?;
            decode_task_view(&self.owner.delegations_submit(&v).await?)
        })
    }

    fn delegations_get(&self, task_id: String) -> Fut<'_, ClientResult<DelegationTaskView>> {
        Box::pin(async move {
            decode_task_view(&self.owner.delegations_get(&json!({ "task_id": task_id }))?)
        })
    }

    fn delegations_list(
        &self,
        soul_id: Option<String>,
        limit: u64,
    ) -> Fut<'_, ClientResult<Vec<DelegationTaskView>>> {
        Box::pin(async move {
            let p = with_soul_id(json!({ "limit": limit }), soul_id.as_deref());
            decode_tasks(&self.owner.delegations_list(&p)?)
        })
    }

    fn delegations_cancel(&self, task_id: String) -> Fut<'_, ClientResult<DelegationTaskView>> {
        Box::pin(async move {
            decode_task_view(
                &self
                    .owner
                    .delegations_cancel(&json!({ "task_id": task_id }))?,
            )
        })
    }

    fn shutdown(&self) -> Fut<'_, ()> {
        Box::pin(async move {
            self.owner.supervisor().shutdown().await;
            if let Some(admin) = self.admin.lock().expect("admin lock").take() {
                admin.shutdown();
            }
            for t in self.tasks.lock().expect("tasks lock").drain(..) {
                t.abort();
            }
            if let Some(rt) = self.runtime.lock().await.take() {
                rt.shutdown().await;
            }
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Socket client
// ---------------------------------------------------------------------------------------------

type Pending = Arc<Mutex<HashMap<i64, oneshot::Sender<ClientResult<Value>>>>>;

/// Attached to the lock holder over `<data_dir>/gateway.sock`.
pub struct SocketClient {
    writer: tokio::sync::Mutex<OwnedWriteHalf>,
    pending: Pending,
    next_id: AtomicI64,
    owner_actor: ActorId,
    mac_key: [u8; 32],
    clock: Arc<SystemClock>,
    local_log: RunLog,
    chat_error: Option<String>,
    /// Set once body-tui's capabilities are registered with the owner (turns wait for it).
    body_ready: AtomicBool,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl SocketClient {
    /// Connects to the admin socket in `data_dir`, subscribes to logs, plugin state and cues
    /// and attaches the chat body. A refused body attach does not fail the connection; it is
    /// reported by [`GatewayClient::chat_unavailable_reason`].
    pub async fn connect(
        data_dir: &Path,
        owner_actor: ActorId,
        mac_key: [u8; 32],
        secrets: &ProviderSecrets,
        tx: mpsc::UnboundedSender<RuntimeEvent>,
    ) -> Result<Self, String> {
        let path = admin_socket_path(data_dir);
        let stream = UnixStream::connect(&path).await.map_err(|e| {
            crate::locale::strings(&crate::locale::UiLocale::en(), None)
                .cannot_reach_owner(&path.display().to_string(), &e.to_string())
        })?;
        let (rd, wr) = stream.into_split();
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let clock = Arc::new(SystemClock::new());
        let clock_dyn: Arc<dyn Clock> = clock.clone();

        let local_log = RunLog::new(
            Arc::clone(&clock_dyn),
            DiagnosticSink::new(secrets),
            Some(data_dir.join("logs").join("tui.log")),
        );

        let mut tasks = Vec::new();
        // Reader: demultiplex responses and pushed notifications.
        let pending_r = Arc::clone(&pending);
        let txr = tx.clone();
        tasks.push(tokio::spawn(async move {
            let mut reader = TokioBufReader::new(rd);
            let mut line = String::new();
            loop {
                line.clear();
                match (&mut reader)
                    .take(4 * 1024 * 1024)
                    .read_line(&mut line)
                    .await
                {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
                    continue;
                };
                if let Some(method) = v.get("method").and_then(Value::as_str) {
                    let params = v.get("params").cloned().unwrap_or(Value::Null);
                    let ev = match method {
                        "logs.entry" => serde_json::from_value(params).ok().map(RuntimeEvent::Log),
                        "plugins.state" => {
                            let soul = json_soul_id(&params);
                            serde_json::from_value::<PluginStateEvent>(params)
                                .ok()
                                .map(|e| plugin_event(&e, soul))
                        }
                        "cues.event" => serde_json::from_value(params).ok().map(RuntimeEvent::Cue),
                        "preview.event" => {
                            let soul = json_soul_id(&params);
                            serde_json::from_value::<PreviewEvent>(params)
                                .ok()
                                .map(|e| {
                                    RuntimeEvent::Conv(crate::conv::ConvEvent::Preview {
                                        soul_id: soul,
                                        event: e,
                                    })
                                })
                        }
                        _ => None,
                    };
                    if let Some(ev) = ev {
                        let _ = txr.send(ev);
                    }
                    continue;
                }
                let Some(id) = v.get("id").and_then(Value::as_i64) else {
                    continue;
                };
                let result = if let Some(err) = v.get("error") {
                    Err(ClientError::new(
                        err.get("code")
                            .and_then(Value::as_i64)
                            .and_then(|c| i32::try_from(c).ok())
                            .unwrap_or(-32000),
                        err.get("message").and_then(Value::as_str).unwrap_or(""),
                    ))
                } else {
                    Ok(v.get("result").cloned().unwrap_or(Value::Null))
                };
                if let Some(tx) = pending_r.lock().expect("pending lock").remove(&id) {
                    let _ = tx.send(result);
                }
            }
            // Owner gone: fail everything still waiting and tell the event loop.
            let drained: Vec<_> = pending_r.lock().expect("pending lock").drain().collect();
            for (_, tx) in drained {
                let _ = tx.send(Err(ClientError::server("gateway owner went away")));
            }
            let _ = txr.send(RuntimeEvent::OwnerGone);
        }));

        // Local log entries are pushed to the overlay like remote ones.
        let mut local_rx = local_log.subscribe();
        let txl = tx.clone();
        tasks.push(tokio::spawn(async move {
            loop {
                match local_rx.recv().await {
                    Ok(entry) => {
                        if txl.send(RuntimeEvent::Log(entry)).is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }));

        let client = Self {
            writer: tokio::sync::Mutex::new(wr),
            pending,
            next_id: AtomicI64::new(1),
            owner_actor,
            mac_key,
            clock: clock.clone(),
            local_log,
            chat_error: None,
            body_ready: AtomicBool::new(false),
            tasks: Mutex::new(tasks),
        };

        // Subscriptions: the response arrives first; entries stream afterwards.
        client
            .call("logs.subscribe", json!({ "backlog": 500 }))
            .await
            .map_err(|e| e.to_string())?;
        client
            .call("plugins.subscribe", json!({}))
            .await
            .map_err(|e| e.to_string())?;
        client
            .call("cues.subscribe", json!({}))
            .await
            .map_err(|e| e.to_string())?;

        // Attach the chat body on its own connection.
        let chat_error = match Self::attach_body(&path, tx, clock_dyn).await {
            Ok(task) => {
                client.tasks.lock().expect("tasks lock").push(task);
                None
            }
            Err(e) => Some(e),
        };
        Ok(Self {
            chat_error,
            ..client
        })
    }

    async fn attach_body(
        path: &Path,
        tx: mpsc::UnboundedSender<RuntimeEvent>,
        clock: Arc<dyn Clock>,
    ) -> Result<JoinHandle<()>, String> {
        let stream = UnixStream::connect(path)
            .await
            .map_err(|e| format!("body attach: {e}"))?;
        let (rd, mut wr) = stream.into_split();
        let req = json!({
            "jsonrpc": "2.0", "id": 1, "method": "body.attach",
            "params": { "body_id": TUI_BODY_ID, "places": [TUI_PLACE] },
        });
        wr.write_all(format!("{req}\n").as_bytes())
            .await
            .map_err(|e| format!("body attach: {e}"))?;
        let mut reader = TokioBufReader::new(rd);
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .await
            .map_err(|e| format!("body attach: {e}"))?;
        let v: Value =
            serde_json::from_str(line.trim()).map_err(|e| format!("body attach: {e}"))?;
        if let Some(err) = v.get("error") {
            return Err(err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("body attach refused")
                .to_owned());
        }
        Ok(tokio::spawn(async move {
            serve_tui_body(reader, wr, tx.clone(), clock).await;
            let _ = tx.send(RuntimeEvent::OwnerGone);
        }))
    }

    /// Queues a turn until the owner has body-tui's capabilities registered: `body.attach` is
    /// answered before the owner has run `body/discover`, so the first turn could otherwise
    /// reach the core without `chat.speak`.
    async fn await_chat_body(&self) {
        if self.chat_error.is_some() || self.body_ready.load(Ordering::SeqCst) {
            return;
        }
        for _ in 0..400 {
            let registered = self
                .call("status", json!({}))
                .await
                .ok()
                .and_then(|s| s.get("bodies").and_then(Value::as_array).cloned())
                .is_some_and(|b| b.iter().any(|v| v.as_str() == Some(TUI_BODY_ID)));
            if registered {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        // A request answered by the core owner task is processed after the queued `BodyState`.
        let _ = self.call("events.since", json!({ "from": u64::MAX })).await;
        self.body_ready.store(true, Ordering::SeqCst);
    }

    /// Calls an admin method.
    pub async fn call(&self, method: &str, params: Value) -> ClientResult<Value> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().expect("pending lock").insert(id, tx);
        let req = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        {
            let mut w = self.writer.lock().await;
            let io = |e: std::io::Error| ClientError::server(format!("admin io: {e}"));
            w.write_all(format!("{req}\n").as_bytes())
                .await
                .map_err(io)?;
            w.flush().await.map_err(io)?;
        }
        rx.await
            .unwrap_or_else(|_| Err(ClientError::server("gateway owner went away")))
    }
}

impl GatewayClient for SocketClient {
    fn kind(&self) -> ClientKind {
        ClientKind::Attached
    }

    fn owner_actor(&self) -> ActorId {
        self.owner_actor.clone()
    }

    fn now(&self) -> Time {
        self.clock.now()
    }

    fn approval_mac_key(&self) -> [u8; 32] {
        self.mac_key
    }

    fn titler_route(&self, _soul_id: Option<String>) -> Option<(Arc<dyn ModelProvider>, String)> {
        None
    }

    fn register_actors(&self, _soul_id: Option<String>, _actors: &[ActorId]) {}

    fn chat_unavailable_reason(&self) -> Option<String> {
        self.chat_error.clone()
    }

    fn log(&self, level: RunLogLevel, source: &str, message: &str) {
        self.local_log.log(level, source, message);
    }

    fn status(&self) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move { self.call("status", json!({})).await })
    }

    fn config_get(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move {
            self.call("config.get", with_soul_id(json!({}), soul_id.as_deref()))
                .await
        })
    }

    fn config_schema(&self) -> Fut<'_, ClientResult<ConfigSchema>> {
        Box::pin(async move {
            decode_config_schema_rpc(self.call("config.schema", json!({})).await, || {
                self.local_log.log(
                    RunLogLevel::Info,
                    "client",
                    "gateway does not support config.schema (-32601); using compiled-in schema",
                );
            })
        })
    }

    fn config_apply(&self, patch: Value) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move { self.call("config.apply", json!({ "patch": patch })).await })
    }

    fn config_reload(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move {
            self.call("config.reload", with_soul_id(json!({}), soul_id.as_deref()))
                .await
        })
    }

    fn providers_list(&self) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move { self.call("providers.list", json!({})).await })
    }

    fn models_discover(&self, provider: String, refresh: bool) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move {
            self.call(
                "models.discover",
                json!({ "provider": provider, "refresh": refresh }),
            )
            .await
        })
    }

    fn providers_test(
        &self,
        provider: String,
        api_key: Option<String>,
    ) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move {
            self.call(
                "providers.test",
                json!({ "provider": provider, "api_key": api_key }),
            )
            .await
        })
    }

    fn secrets_set(
        &self,
        provider: String,
        api_key: String,
        soul_id: Option<String>,
    ) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move {
            self.call(
                "secrets.set",
                with_soul_id(
                    json!({ "provider": provider, "api_key": api_key }),
                    soul_id.as_deref(),
                ),
            )
            .await
        })
    }

    fn usage_get(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move {
            self.call("usage.get", with_soul_id(json!({}), soul_id.as_deref()))
                .await
        })
    }

    fn secrets_set_named(
        &self,
        soul_id: Option<String>,
        section: String,
        name: String,
        value: Option<String>,
    ) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move {
            let params = if section == "env" {
                json!({ "env": name, "value": value })
            } else {
                json!({ "key": name, "value": value })
            };
            self.call("secrets.set", with_soul_id(params, soul_id.as_deref()))
                .await
        })
    }

    fn plugins_list(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<Vec<PluginInfo>>> {
        Box::pin(async move {
            decode_plugins(
                &self
                    .call("plugins.list", with_soul_id(json!({}), soul_id.as_deref()))
                    .await?,
            )
        })
    }

    fn plugins_start(&self, soul_id: Option<String>, id: String) -> Fut<'_, ClientResult<()>> {
        Box::pin(async move {
            self.call(
                "plugins.start",
                with_soul_id(json!({ "id": id }), soul_id.as_deref()),
            )
            .await
            .map(|_| ())
        })
    }

    fn plugins_stop(&self, soul_id: Option<String>, id: String) -> Fut<'_, ClientResult<()>> {
        Box::pin(async move {
            self.call(
                "plugins.stop",
                with_soul_id(json!({ "id": id }), soul_id.as_deref()),
            )
            .await
            .map(|_| ())
        })
    }

    fn plugins_restart(&self, soul_id: Option<String>, id: String) -> Fut<'_, ClientResult<()>> {
        Box::pin(async move {
            self.call(
                "plugins.restart",
                with_soul_id(json!({ "id": id }), soul_id.as_deref()),
            )
            .await
            .map(|_| ())
        })
    }

    fn submit_turn(
        &self,
        percept: Percept,
        soul_id: Option<String>,
    ) -> Fut<'_, ClientResult<usize>> {
        Box::pin(async move {
            self.await_chat_body().await;
            let p = serde_json::to_value(&percept)
                .map_err(|e| ClientError::server(format!("failed to encode percept: {e}")))?;
            let v = self
                .call(
                    "turn.submit",
                    with_soul_id(json!({ "percept": p }), soul_id.as_deref()),
                )
                .await?;
            Ok(v.get("effects_spawned")
                .and_then(Value::as_u64)
                .map_or(0, |n| n as usize))
        })
    }

    fn cancel_turn(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<bool>> {
        Box::pin(async move {
            Ok(self
                .call("turn.cancel", with_soul_id(json!({}), soul_id.as_deref()))
                .await?
                .get("cancelled")
                .and_then(Value::as_bool)
                .unwrap_or(false))
        })
    }

    fn events_since(
        &self,
        soul_id: Option<String>,
        from: usize,
    ) -> Fut<'_, ClientResult<EventsPage>> {
        Box::pin(async move {
            decode_events_page(
                &self
                    .call(
                        "events.since",
                        with_soul_id(json!({ "from": from }), soul_id.as_deref()),
                    )
                    .await?,
            )
        })
    }

    fn resolve_approval(&self, params: ApprovalResolveParams) -> Fut<'_, ClientResult<()>> {
        Box::pin(async move {
            let p = serde_json::to_value(&params)
                .map_err(|e| ClientError::server(format!("failed to encode approval: {e}")))?;
            self.call("approvals.resolve", p).await.map(|_| ())
        })
    }

    fn interactions_list(
        &self,
        soul_id: Option<String>,
    ) -> Fut<'_, ClientResult<Vec<monoharness_gateway::InteractionSession>>> {
        Box::pin(async move {
            let v = self
                .call(
                    "interactions.list",
                    with_soul_id(json!({}), soul_id.as_deref()),
                )
                .await?;
            let list: Vec<monoharness_gateway::InteractionSession> = v
                .get("interactions")
                .cloned()
                .and_then(|arr| serde_json::from_value(arr).ok())
                .unwrap_or_default();
            Ok(list)
        })
    }

    fn interactions_submit(&self, params: Value) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move { self.call("interactions.submit", params).await })
    }

    fn interactions_cancel(&self, id: String) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move { self.call("interactions.cancel", json!({ "id": id })).await })
    }

    fn commands(&self, soul_id: Option<String>) -> Fut<'_, ClientResult<Vec<CommandSpec>>> {
        Box::pin(async move {
            decode_commands(
                &self
                    .call("commands.list", with_soul_id(json!({}), soul_id.as_deref()))
                    .await?,
            )
        })
    }

    fn run_command(
        &self,
        raw: String,
        actor: Option<String>,
        place: Option<String>,
        soul_id: Option<String>,
    ) -> Fut<'_, ClientResult<CommandReply>> {
        Box::pin(async move {
            Ok(decode_command_reply(
                &self
                    .call(
                        "commands.run",
                        with_soul_id(
                            json!({ "text": raw, "actor": actor, "place": place }),
                            soul_id.as_deref(),
                        ),
                    )
                    .await?,
            ))
        })
    }

    fn gov_call(&self, method: String, params: Value) -> Fut<'_, ClientResult<Value>> {
        Box::pin(async move { self.call(&method, params).await })
    }

    fn preview_subscribe(
        &self,
        soul_id: Option<String>,
        tx: mpsc::UnboundedSender<RuntimeEvent>,
    ) -> Fut<'_, ClientResult<u64>> {
        Box::pin(async move {
            // Drafts arrive on this connection as preview.event notifications (see the reader).
            let _ = tx;
            let v = self
                .call(
                    "preview.subscribe",
                    with_soul_id(json!({}), soul_id.as_deref()),
                )
                .await?;
            v.get("subscription")
                .and_then(Value::as_u64)
                .ok_or_else(|| ClientError::server("preview.subscribe: no subscription id"))
        })
    }

    fn preview_unsubscribe(&self, id: u64) -> Fut<'_, ClientResult<()>> {
        Box::pin(async move {
            self.call("preview.unsubscribe", json!({ "subscription": id }))
                .await
                .map(|_| ())
        })
    }

    fn souls_list(&self) -> Fut<'_, ClientResult<SoulListPage>> {
        Box::pin(async move { decode_soul_page(&self.call("souls.list", json!({})).await?) })
    }

    fn souls_get(&self, soul_id: String) -> Fut<'_, ClientResult<SoulView>> {
        Box::pin(async move {
            decode_soul_view(
                &self
                    .call("souls.get", json!({ "soul_id": soul_id }))
                    .await?,
            )
        })
    }

    fn souls_create(&self, params: CreateSoulParams) -> Fut<'_, ClientResult<SoulView>> {
        Box::pin(async move {
            let v = serde_json::to_value(&params)
                .map_err(|e| ClientError::server(format!("encode souls.create: {e}")))?;
            decode_soul_view(&self.call("souls.create", v).await?)
        })
    }

    fn souls_update(&self, params: UpdateSoulParams) -> Fut<'_, ClientResult<SoulView>> {
        Box::pin(async move {
            let v = serde_json::to_value(&params)
                .map_err(|e| ClientError::server(format!("encode souls.update: {e}")))?;
            decode_soul_view(&self.call("souls.update", v).await?)
        })
    }

    fn souls_delete(&self, params: DeleteSoulParams) -> Fut<'_, ClientResult<SoulView>> {
        Box::pin(async move {
            let v = serde_json::to_value(&params)
                .map_err(|e| ClientError::server(format!("encode souls.delete: {e}")))?;
            decode_soul_view(&self.call("souls.delete", v).await?)
        })
    }

    fn souls_grant(&self, params: GrantSoulParams) -> Fut<'_, ClientResult<GrantView>> {
        Box::pin(async move {
            let v = serde_json::to_value(&params)
                .map_err(|e| ClientError::server(format!("encode souls.grant: {e}")))?;
            decode_grant_view(&self.call("souls.grant", v).await?)
        })
    }

    fn souls_grant_revoke(&self, grant_id: String) -> Fut<'_, ClientResult<()>> {
        Box::pin(async move {
            self.call("souls.grant_revoke", json!({ "grant_id": grant_id }))
                .await
                .map(|_| ())
        })
    }

    fn souls_grants_list(
        &self,
        bot_soul_id: Option<String>,
    ) -> Fut<'_, ClientResult<Vec<GrantView>>> {
        Box::pin(async move {
            decode_grants(
                &self
                    .call(
                        "souls.grant_list",
                        with_soul_id(json!({}), bot_soul_id.as_deref()),
                    )
                    .await?,
            )
        })
    }

    fn delegations_submit(
        &self,
        params: SubmitDelegationParams,
    ) -> Fut<'_, ClientResult<DelegationTaskView>> {
        Box::pin(async move {
            let v = serde_json::to_value(&params)
                .map_err(|e| ClientError::server(format!("encode delegations.submit: {e}")))?;
            decode_task_view(&self.call("delegations.submit", v).await?)
        })
    }

    fn delegations_get(&self, task_id: String) -> Fut<'_, ClientResult<DelegationTaskView>> {
        Box::pin(async move {
            decode_task_view(
                &self
                    .call("delegations.get", json!({ "task_id": task_id }))
                    .await?,
            )
        })
    }

    fn delegations_list(
        &self,
        soul_id: Option<String>,
        limit: u64,
    ) -> Fut<'_, ClientResult<Vec<DelegationTaskView>>> {
        Box::pin(async move {
            decode_tasks(
                &self
                    .call(
                        "delegations.list",
                        with_soul_id(json!({ "limit": limit }), soul_id.as_deref()),
                    )
                    .await?,
            )
        })
    }

    fn delegations_cancel(&self, task_id: String) -> Fut<'_, ClientResult<DelegationTaskView>> {
        Box::pin(async move {
            decode_task_view(
                &self
                    .call("delegations.cancel", json!({ "task_id": task_id }))
                    .await?,
            )
        })
    }

    fn shutdown(&self) -> Fut<'_, ()> {
        Box::pin(async move {
            for t in self.tasks.lock().expect("tasks lock").drain(..) {
                t.abort();
            }
        })
    }
}

#[cfg(test)]
mod tui_body_tests {
    use super::*;

    #[test]
    fn tui_body_refuses_unknown_capability_instead_of_faking_done() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let req = Waist2Request::new(
            Some(monoharness_protocol::RpcId::Int(1)),
            Waist2Method::ActionExecute,
            ActionExecuteParams {
                headers: monoharness_protocol::Waist2Headers::new("exec-1"),
                action_id: monoharness_protocol::ActionId::new("act-web-1"),
                capability_id: CapabilityId::new("web.search"),
                places: vec![PlaceId::new(TUI_PLACE)],
                audience: monoharness_protocol::Audience::new([
                    monoharness_protocol::ActorId::new("owner"),
                ]),
                payload: monoharness_protocol::OpaquePayload::from_bytes(br#"{"query":"bitcoin"}"#),
                timeout_ms: Some(1_000),
                h_act: None,
            },
        );
        let line = serde_json::to_string(&req).expect("req json");
        let resp_line =
            handle_tui_waist2_line(&line, &tx, Time::from_millis(1_000)).expect("response line");
        let resp: monoharness_protocol::Waist2Response<ActionExecuteResult> =
            serde_json::from_str(&resp_line).expect("parse response");
        let res = resp.result.expect("result");
        assert!(!res.accepted);
        let receipt = res.receipt.expect("receipt");
        assert_eq!(receipt.outcome, ReceiptOutcome::Refused);
        assert_eq!(
            receipt.reason_code.as_deref(),
            Some("ERR_UNSUPPORTED_CAPABILITY")
        );
    }

    #[test]
    fn config_schema_rpc_decodes_json_and_falls_back_on_method_not_found() {
        let expected = monoharness_gateway::config_schema();
        let encoded = serde_json::to_value(&expected).expect("serialize schema");
        let mut fell_back = false;
        let decoded = decode_config_schema_rpc(Ok(encoded), || fell_back = true)
            .expect("decode valid schema");
        assert!(!fell_back);
        assert_eq!(decoded, expected);

        let fallback =
            decode_config_schema_rpc(Err(ClientError::new(-32601, "Method not found")), || {
                fell_back = true
            })
            .expect("fallback on -32601");
        assert!(fell_back);
        assert_eq!(fallback, expected);

        let other_err =
            decode_config_schema_rpc(Err(ClientError::server("internal error")), || {
                panic!("must not fall back on non--32601 errors")
            });
        assert!(other_err.is_err());
    }
}
