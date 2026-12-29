//! Single-owner async Tokio runtime around [`monoharness_core::Core`]: Waist-2 bodies, versioned
//! config, isolated secrets, model providers, identity links, attachment custody, pre-queue index.
//! May call `core`, `protocol`, `reason`, `store`, `valve`.
//! Invariants: one queue, one consumer; record first, then act; knows no platform; keeps what must
//! survive a restart as events, never in process memory; the valve runs in every door.

// `deny` (not `forbid`) so the single audited pre-exec sandbox registration
// in supervisor.rs can opt in with a local `#[allow(unsafe_code)]`.
#![deny(unsafe_code)]

pub mod action_registry;
pub mod admin;
pub mod app_archive;
mod arguments;
pub mod attachments;
pub mod board;
pub mod capabilities;
pub mod changes;
pub mod channel_routing;
pub mod channels;
pub mod clock;
pub mod commands;
pub mod concierge;
pub mod config;
pub mod config_keys;
pub mod config_schema;
pub mod cues;
mod gemma_files;
pub mod governance;
pub mod identity;
pub mod interactions;
pub mod lock;
pub mod logging;
pub mod marketplace;
pub mod mcp_client;
pub mod model_registry;
pub mod notices;
mod numbers;
pub mod owner;
pub mod percept_commands;
pub mod plugin_context;
mod plugin_keys;
mod plugin_looks;
pub mod plugins;
pub mod prequeue;
pub mod preview;
pub mod provider;
pub mod provider_presets;
pub mod readiness;
pub mod runlog;
pub mod runtime;
pub mod seams;
pub mod secrets;
pub mod skills;
pub mod souls;
pub mod supervisor;
pub mod sync_util;
pub mod user_memory;
pub mod waist2;

pub use action_registry::{
    ActionApplied, ActionEntry, ActionRisk, PendingChange, UndoRecord, action_registry,
    apply_action, apply_changes_atomic, find_action, read_action_value, undo_changes_checked,
};
pub use admin::{
    ADMIN_SOCKET_FILENAME, AdminClient, AdminServer, admin_socket_path, admin_socket_path_in,
};
pub use attachments::{
    AttachmentCustodyError, AttachmentMasterKey, AttachmentStore, DEFAULT_CUSTODY_TTL_MS,
    GatewayAttachmentBridge, HardForgetAttachmentReport, MAX_UPLOAD_ATTACHMENT_BYTES,
    STAGING_TTL_MS, ScopedAttachmentBlobReader, open_attachment_seam, sha256_hex,
    upload_modality_slot_for_mime,
};
pub use board::{
    BOARD_CONTEXT_MAX_CHARS, BOARD_MAX_BODY_CHARS, BOARD_MAX_ITEMS, BOARD_MAX_PLACE_CHARS,
    BOARD_MAX_SOUL_ID_CHARS, BOARD_MAX_TITLE_CHARS, BoardError, BoardItem, BoardItemKind,
    BoardItemPatch, add_board_item, delete_board_item, format_board_block, list_board_items,
    load_board_for_context, update_board_item,
};
pub use capabilities::{
    CAPABILITY_CACHE_FILENAME, CapabilityCache, CapabilityText, friendly_capability_label,
    friendly_capability_label_with_declared, friendly_plugin_label,
};
pub use channel_routing::{
    AboutTask, ChannelExchangeState, DirectorOutput, ExchangeAction, ExchangeProgressVerdict,
    ExplicitTo, GROUP_WEIGH_HEADER, GROUP_WEIGH_HEADER_VALUE, GroupAnswer, GroupQuestion,
    GroupRole, GroupVerdict, MessageMetaMap, ReplyRef, RouteInfo, RouteWhy, RoutingMember,
    build_director_request, build_exchange_progress_request, build_group_request,
    clip_director_instructions, director_fallback, ends_with_question, exchange_cost_cap_usd,
    match_called_members, members_called_by_assistant,
    names_need_reading, parse_director_output, parse_exchange_progress, parse_group_output,
    route_deterministic,
};
pub use channels::{
    AskedItem, CHANNEL_PLACE_PREFIX, CHANNELS_FILENAME, ChannelError, ChannelLevel, ChannelPatch,
    ChannelRecord, ChannelStore, KeptItem, PAIR_PLACE_PREFIX, ProposalItem, QuietRecord, ReactItem,
    channel_id_from_place_or_id, channel_place, is_channel_place, is_group_place, is_pair_place,
    pair_id, pair_place,
};
pub use clock::{Clock, ClockTimeout, SystemClock, VirtualClock, run_with_clock_timeout};
pub use commands::{CommandOutcome, CommandRegistry, CommandSpec};
pub use concierge::{
    CAP_ASSISTANT_ASK, CAP_ASSISTANT_HAND_OVER, CAP_BOARD_MANAGE, CAP_CONFIG_INSPECT,
    CAP_CONFIG_SET, CAP_HARNESS_CHANGE, CAP_HARNESS_STATE, CAP_INTERACTION_REQUEST,
    CAP_PEOPLE_MANAGE, CAP_PLUGIN_CONFIG, CAP_PLUGIN_MANAGE, CAP_RBAC_MANAGE, CAP_SCHEDULE_MANAGE,
    CAP_SKILL_READ, CAP_SOUL_MANAGE, CAP_STATUS_DIAGNOSE, CAP_SUBSCRIPTION_INFO, CONCIERGE_BODY_ID,
    CONCIERGE_PLACE_ID, ConciergeBody, PEER_NOTE_PREFIX, change_schedule, concierge_capabilities,
    execute_concierge_action, fired_schedule, list_schedules,
};
pub use config::{
    BodyPluginConfig, BodyTransportConfig, CONFIG_FILENAME, CURRENT_CONFIG_VERSION, ConfigError,
    EmbedBackendKind, EmbedConfig, GatewayConfig, IdentityConfig, LoadedGatewayEnv,
    McpServerConfig, McpTransport, ModelConfig, ModelFallbackConfig, PersonAccountConfig,
    PersonMappingConfig, PluginConfig, PluginKind, PolicySections, PurposeModelConfig,
    RegistryConfig, ResolvedPaths, RuntimeConfig, SECRETS_FILENAME, SoulConfig, ValveRuleToggles,
    ValveSectionConfig, default_config_document, extract_cli_config_arg, load_config_file,
    load_or_init_gateway_env, parse_config_str, resolve_paths, resolve_paths_with,
    update_config_with_backup, write_default_config,
};
pub use config_schema::{
    ApplyMode, CONFIG_SCHEMA_VERSION, ConfigSchema, EnumOption, ExcludedSetting, SchemaWalkOptions,
    SectionDescriptor, SettingDescriptor, SettingKind, SettingTier, apply_mode_for_key,
    config_schema, descriptors_from_json_schema, find_setting, json_value_at_key,
    restart_required_keys,
};
pub use cues::{
    CueRecorder, DEFAULT_PROGRESS_NOTE_MS, DEFAULT_WORKING_CUE_MS, LifecycleCueEvent,
    LifecycleCueKind, WaitCueGuard, spawn_wait_cue_monitor,
};
pub use gemma_files::ready_gemma;
pub use governance::{build_valve_config, build_valve_snapshot};
pub use identity::{
    ACTOR_ID_DOMAIN_PREFIX, ActiveActorLink, DEFAULT_LINK_CHALLENGE_TTL_S,
    DEFAULT_LINK_MAX_ATTEMPTS, GUEST_ACTOR_ID_DOMAIN_PREFIX, HEURISTIC_MERGE_ENABLED,
    HEURISTIC_MERGE_THRESHOLD_MU, IdentityError, IdentityLinkEvent, IdentityResolver,
    IssuedLinkChallenge, LINK_NONCE_DOMAIN_PREFIX, OWNER_ESCALATION_GUARD, canonical_kappa,
    derive_guest_actor_id, derive_per_actor_id,
};
pub use interactions::{
    InteractionField, InteractionKind, InteractionManager, InteractionSession, InteractionState,
    SetupStreamEvent, parse_setup_stream_line,
};
pub use lock::{
    DataDirLock, FileLock, GATEWAY_LOCK_FILENAME, LockError, LockHeld, acquire_data_dir_lock,
    acquire_file_lock, acquire_plugin_lock,
};
pub use logging::{DiagnosticRecord, DiagnosticSink, LogLevel};
pub use marketplace::{
    CATALOG_CACHE_FILENAME, CATALOG_FETCH_TIMEOUT_SECS, CatalogLoadResult, GitHubRepoSpec,
    InstallProvenance, MAX_CATALOG_BYTES, MarketplaceError, PLUGIN_CATALOG_SCHEMA_VERSION,
    PluginCatalog, PluginCatalogEntry, SUPPORTED_RELEASE_TARGETS, catalog_cache_path,
    current_release_target, load_catalog_from_url, looks_like_github_target,
    parse_github_repo_spec, parse_sha256sums_entry, release_target_for_platform,
    resolve_localized_text, validate_catalog_url, verify_bytes_with_sha256sums,
};
pub use monoharness_reason::model::http_status_in;
pub use notices::{
    DEFAULT_SOUL_LANGUAGE, GatewayNoticeKind, SUPPORTED_SOUL_LANGUAGES, normalize_soul_language,
    render_notice, render_welcome,
};
pub use owner::{
    AdminError, ConnectError, ConnectReason, ConnectRequest, ERR_CAPABILITY_UNAVAILABLE,
    GatewayOwner, OwnerMode, OwnerParams, ReloadReport, UnseenTurn, write_provider_key,
};
pub use plugin_keys::plugin_key_names;
pub use plugins::{
    ActivityText, AssistantScope, BuiltinExtension, CapabilityKind, ENV_BODY_STATE_DIR,
    ENV_PLUGIN_CONFIG, ENV_PLUGIN_STATE_DIR, ENV_RBAC_ENABLED, HookEvent, HookOnFailure,
    MAX_ICON_SVG_BYTES, MAX_PLUGIN_HOOK_TIMEOUT_MS, PluginBootPlan, PluginCapabilityMeta,
    PluginChangesContributes, PluginChannelContributes, PluginConfigField, PluginContributes,
    PluginEnvContext, PluginEventsContributes, PluginHookSpec, PluginIconResolution,
    PluginManifest, PluginUiContribution, PluginUiContributions, PluginVisualMetadata,
    SkippedPlugin, build_plugin_env, default_plugin_candidate_dirs, find_changes_provider,
    load_plugin_contributes, load_plugin_manifest, load_plugin_manifest_from_dirs,
    load_plugin_ui_contributions, merge_builtin_plugins, parse_plugin_contributes,
    parse_plugin_manifest, parse_plugin_metadata_json, parse_plugin_ui_contributions,
    resolve_plugin_boot_order, resolve_plugin_display_name, resolve_plugin_icon_from_dirs,
    resolve_plugin_icon_in_dir, resolve_plugin_icon_path, validate_icon_svg,
    validate_plugin_icon_path,
};
pub use prequeue::{
    EmbedInitError, PreQueueEnrichReport, PreQueueService, ToolRagHit, ToolRagIndex,
    ToolRagQueryResult, build_embedder_from_config, build_embedder_from_config_async,
};
pub use preview::{
    DraftExtractor, PreviewEnd, PreviewEvent, PreviewHub, PreviewSubscription, draft_text_of,
};
pub use provider::{
    CANCELLED_BY_OWNER, CircuitBreakerRegistry, CircuitCheck, CircuitState, DailyBudgetTracker,
    GatewayModelExecutor, LastWakeContextStats, LiveModel, ModelRoutes, ProviderInitError,
    SOUL_USAGE_FILENAME, SoulHealthTracker, SoulTrouble, TurnRegistry, UsageCounts, UsageRow,
    build_model_routes, build_model_routes_async, build_provider_from_config,
    build_provider_from_config_async, conversation_id_for, purpose_from_name, purpose_name,
};
pub use readiness::{
    PluginSetupStep, Readiness, check_readiness, describe_needs, env_names_from_args,
    probe_plugin_setup,
};
pub use runlog::{LogBuffer, LogEntry, LogLevel as RunLogLevel, RotatingLogFile, RunLog};
pub use runtime::{
    BodyConnectOutcome, GatewayError, GatewayHandle, GatewayOptions, GatewayRuntime, IngressQueue,
    OwnershipStats, PromiseListItem, SoulMemoryStats, TakeoverSnapshot, TurnOutcome,
    apply_soul_config_overlay, director_percept, promise_list_items,
};
pub use seams::{
    AsyncGatewayHook, DoorController, DoorsAdapter, GatewaySeams, SeamError, ValveDoorController,
};
pub use secrets::{
    ApprovalSecrets, AttachmentSecrets, ENV_APPROVAL_ATTESTATION_KEY, ENV_ATTACHMENT_MASTER_KEY,
    GatewaySecrets, SecretPresence, SecretsLoadError, env_secret_presence, is_forbidden_secret_key,
    load_approval_secrets, load_attachment_secrets, load_gateway_secrets, load_plugin_env_secrets,
    load_provider_secrets, load_secrets_toml_file, parse_plugin_env_secrets_str,
    parse_secrets_toml_str, resolve_approval_mac_key, secret_presence_map,
    secret_presence_map_with_env, validate_no_inline_secrets_in_toml,
};
pub use souls::{DelegationTask, SoulRecord, SoulRegistry};
pub use supervisor::{
    FirstOutcome, PluginInfo, PluginState, PluginStateEvent, PluginSupervisor, RestartPolicy,
    SupervisorError,
};
pub use sync_util::{
    BoundedSendOutcome, DEFAULT_BOUNDED_QUEUE_CAP, UnpoisonedMutexExt, UnpoisonedRwLockExt,
    lock_unpoisoned, read_unpoisoned, try_send_bounded, write_unpoisoned,
};
pub use user_memory::{UserFact, UserMemoryStore};
pub use waist2::{
    ActionSettlementTracker, ApprovalPromptRequest, BodyConnection, BodyRouter, BodyRpcError,
    CAPABILITY_APPROVAL_PROMPT, SettlementOutcome,
};
