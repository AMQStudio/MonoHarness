//! Model provider wiring (`scripted` / stateless OpenAI-compatible HTTP `store: false`),
//! daily token budget tracking, and bounded async execution over `crates/reason`.

use crate::sync_util::{UnpoisonedMutexExt, UnpoisonedRwLockExt, try_send_bounded};
use core::fmt;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use monoharness_core::{ContextPlan, Input, ModelPurpose, Store};
use monoharness_protocol::{ActionId, ActorId, AttachmentHandle, BodyId, EventId, PlaceId, Time};
use monoharness_reason::model::registry::{
    Registry, RegistryHandle, parse_route_model_name, route_model_name,
};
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
use crate::config::{GatewayConfig, PersonMappingConfig};
use crate::cues::{CueRecorder, spawn_wait_cue_monitor};
use crate::logging::{DiagnosticSink, LogLevel};
use crate::runtime::IngressQueue;
mod usage;
pub use self::usage::*;
mod circuit;
pub use self::circuit::*;
mod compaction;
mod native_tools;
pub(crate) use self::native_tools::declared_parameters;
use self::native_tools::*;
mod failover;
use self::failover::*;
mod soul_health;
pub use self::soul_health::{SOUL_USAGE_FILENAME, SoulHealthTracker, SoulTrouble};

mod execute;
mod prepare;
mod routes;

use self::execute::{
    AttemptMeterCtx, BlockingSafeProvider, InFlightCall, ProviderSlot, WorkerOutcome,
};
pub use self::execute::{
    CANCELLED_BY_OWNER, TurnRegistry, conversation_id_for, lowest_side_call_effort,
};
pub use self::prepare::LastWakeContextStats;
pub(crate) use self::prepare::{RenderRuntimeConfig, resolve_body_display_label};
pub(crate) use self::routes::provider_for_registry;
pub use self::routes::{
    LiveModel, ModelRoutes, ProviderInitError, build_model_routes, build_model_routes_async,
    build_provider_from_config, build_provider_from_config_async, purpose_from_name,
    select_cheapest_model,
};
use self::routes::{Route, effective_model_timeout_ms, wire_effort};
#[cfg(test)]
use self::routes::{RouteSpec, alias_route};

type WaitPlaces =
    Arc<Mutex<std::collections::HashMap<(u64, Option<String>), monoharness_protocol::PlaceId>>>;

/// Executes `Effect::Model` requests on `spawn_blocking` under `model_timeout_ms`, records
/// every call (model, purpose, tokens incl. cached, latency, outcome) and updates daily budget.
#[derive(Clone)]
pub struct GatewayModelExecutor {
    live: LiveModel,
    timeout_ms: u64,
    silence_timeout_ms: u64,
    max_output_tokens: Option<u32>,
    temperature: Option<f32>,
    working_cue_ms: u64,
    progress_note_ms: u64,
    budget: DailyBudgetTracker,
    soul_budgets: crate::runtime::SoulBudgets,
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
    /// What runs the plugins that one assistant has for itself, by assistant.
    soul_supervisors: crate::runtime::SoulSupervisors,
    discovery_cache: Arc<RwLock<Option<Arc<monoharness_reason::DiscoveryCache>>>>,
    last_wake_stats: Arc<Mutex<Option<LastWakeContextStats>>>,
    last_prompt_tokens: Arc<Mutex<HashMap<(String, String), u64>>>,
    pending_compactions: Arc<Mutex<HashMap<(String, EventId), compaction::CompactedTranscript>>>,
    circuit_breakers: CircuitBreakerRegistry,
    attachment_store: Arc<RwLock<Option<Arc<Mutex<crate::attachments::AttachmentStore>>>>>,
    channels: Arc<RwLock<Option<Arc<Mutex<crate::channels::ChannelStore>>>>>,
    soul_health: SoulHealthTracker,
    watches: Watches,
    apps_to_have: AppsToHave,
}

/// The chats of connected apps each assistant watches with a schedule, by its id.
pub(crate) type Watches = Arc<RwLock<BTreeMap<String, Vec<String>>>>;

/// What the catalog offers: the id of each app with one line about it.
pub(crate) type AppsToHave = Arc<RwLock<Vec<(String, String)>>>;

#[cfg(test)]
mod tests;
