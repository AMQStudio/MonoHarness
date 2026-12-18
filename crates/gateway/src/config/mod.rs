//! Versioned `monoharness.toml` configuration, XDG/`MONOHARNESS_HOME`/`--config` resolution,
//! range validation, and `toml_edit` format-preserving updates after backup.

use core::fmt;
use std::collections::BTreeMap;

mod embed;
mod migrate;
mod model;
mod people;
mod plugins;
mod valve;

pub use migrate::{LegacyMigration, migrate_legacy_provider_files};
use std::path::{Path, PathBuf};

use monoharness_protocol::{ActorId, BodyId, CURRENT_PROTOCOL_VERSION, PlaceId, ProtocolVersion};
use monoharness_reason::ProviderSecrets;
use monoharness_store::{ConfigLoadError, LoadedCoreConfig, load_core_config_or_default};
use monoharness_valve::{ApprovalMode, PlaceAccessRule, RbacConfig, RoleDefinition, RoleTier};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, Item, Table, TableLike, Value as TomlValue, value};

use crate::cues::{DEFAULT_PROGRESS_NOTE_MS, DEFAULT_WORKING_CUE_MS};
use crate::secrets::{
    SecretsLoadError, load_provider_secrets, load_secrets_toml_file,
    validate_no_inline_secrets_in_toml,
};

/// Current supported `monoharness.toml` schema version.
pub const CURRENT_CONFIG_VERSION: u32 = 1;

/// Canonical config filename.
pub const CONFIG_FILENAME: &str = "monoharness.toml";

/// Canonical secrets filename stored alongside config (never logged).
pub const SECRETS_FILENAME: &str = "secrets.toml";

/// Default OpenAI-compatible chat completions endpoint used when an API key is supplied without
/// an explicit endpoint override in `secrets.toml` or environment variables.
pub const DEFAULT_OPENAI_ENDPOINT: &str = "https://api.openai.com/v1/chat/completions";

/// Selected model provider backend in `monoharness.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelProviderKind {
    OpenAiCompatible,
    Scripted,
}

impl ModelProviderKind {
    /// Canonical string identifier stored in `monoharness.toml`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "openai_compatible",
            Self::Scripted => "scripted",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "openai_compatible" | "openai" => Some(Self::OpenAiCompatible),
            "scripted" => Some(Self::Scripted),
            _ => None,
        }
    }
}

/// Transport kind for an external plugin body declared in `[[bodies]]` or `[plugins.<id>]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodyTransportConfig {
    Stdio { command: String, args: Vec<String> },
    UnixSocket { path: PathBuf },
}

/// Configured external body plugin entry in `monoharness.toml` (`[[bodies]]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyPluginConfig {
    pub id: String,
    pub transport: BodyTransportConfig,
}

/// Unified plugin category declared in `[plugins.<id>].kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    #[default]
    Adapter,
    Capability,
}

impl PluginKind {
    /// Canonical string identifier stored in `monoharness.toml`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Adapter => "adapter",
            Self::Capability => "capability",
        }
    }

    /// Parses `"adapter"` or `"capability"` case-insensitively.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let norm = raw.trim();
        if norm.eq_ignore_ascii_case("adapter") {
            Some(Self::Adapter)
        } else if norm.eq_ignore_ascii_case("capability") {
            Some(Self::Capability)
        } else {
            None
        }
    }
}

/// Unified plugin configuration entry parsed from `[plugins.<id>]` or converted from `[[bodies]]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginConfig {
    pub id: String,
    pub display_name: Option<String>,
    pub enabled: bool,
    pub kind: PluginKind,
    pub transport: BodyTransportConfig,
    pub dependencies: Vec<String>,
    pub optional_dependencies: Vec<String>,
    /// Run this out-of-process plugin inside a Landlock sandbox (mediated
    /// fs/network); spawn fails closed when sandboxing is unavailable.
    pub sandbox: bool,
    /// When `true`, lifecycle mutations (`remove`, `uninstall`, `disable`, `stop`, `restart`)
    /// are locked by platform management while configuration updates remain allowed.
    pub managed: bool,
    /// Indicates the plugin process lifecycle is managed externally by the runtime host.
    pub runtime_managed_lifecycle: bool,
}

impl From<BodyPluginConfig> for PluginConfig {
    fn from(body: BodyPluginConfig) -> Self {
        Self {
            id: body.id,
            display_name: None,
            enabled: true,
            kind: PluginKind::Adapter,
            transport: body.transport,
            dependencies: Vec::new(),
            optional_dependencies: Vec::new(),
            sandbox: false,
            managed: false,
            runtime_managed_lifecycle: false,
        }
    }
}

impl From<&BodyPluginConfig> for PluginConfig {
    fn from(body: &BodyPluginConfig) -> Self {
        Self {
            id: body.id.clone(),
            display_name: None,
            enabled: true,
            kind: PluginKind::Adapter,
            transport: body.transport.clone(),
            dependencies: Vec::new(),
            optional_dependencies: Vec::new(),
            sandbox: false,
            managed: false,
            runtime_managed_lifecycle: false,
        }
    }
}

/// Runtime bounds and lifecycle cue timings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct RuntimeConfig {
    /// # Hook Timeout
    /// Body handshake and hook timeout in milliseconds.
    #[schemars(range(min = 1, max = 60_000), extend("x-subsection" = "Timeouts & Cues"))]
    pub hook_timeout_ms: u64,
    /// # Action Timeout
    /// Action execution timeout in milliseconds.
    #[schemars(range(min = 1, max = 600_000), extend("x-subsection" = "Timeouts & Cues"))]
    pub action_timeout_ms: u64,
    /// # Model Timeout
    /// Model HTTP request timeout in milliseconds.
    #[schemars(range(min = 1, max = 600_000), extend("x-subsection" = "Timeouts & Cues"))]
    pub model_timeout_ms: u64,
    /// # Model Max Retries
    /// Maximum transient HTTP retries per model call (0 disables retry).
    #[schemars(range(min = 0, max = 10), extend("x-subsection" = "Timeouts & Cues"))]
    pub model_max_retries: u32,
    /// # Working Cue Delay
    /// Honest R-47 working cue threshold in milliseconds.
    #[schemars(range(min = 1, max = 60_000), extend("x-subsection" = "Timeouts & Cues"))]
    pub working_cue_ms: u64,
    /// # Progress Note Delay
    /// Honest R-47 progress note threshold in milliseconds.
    #[schemars(range(min = 1, max = 600_000), extend("x-subsection" = "Timeouts & Cues"))]
    pub progress_note_ms: u64,
    /// # Body Shutdown Grace
    /// Grace period in milliseconds when shutting down body plugins.
    #[schemars(range(min = 1, max = 60_000), extend("x-subsection" = "Timeouts & Cues"))]
    pub body_shutdown_grace_ms: u64,
    /// # Burst Debounce
    /// Sliding pre-wake debounce for stacked external chat bubbles in milliseconds (0 disables).
    #[schemars(range(min = 0, max = 10_000), extend("x-subsection" = "Timeouts & Cues"))]
    pub burst_debounce_ms: u64,
    /// # Burst Max Wait
    /// Maximum total wait cap when batching rapid external chat bubbles in milliseconds.
    #[schemars(range(min = 0, max = 30_000), extend("x-subsection" = "Timeouts & Cues"))]
    pub burst_max_wait_ms: u64,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            hook_timeout_ms: 5_000,
            action_timeout_ms: 30_000,
            model_timeout_ms: 120_000,
            model_max_retries: 2,
            working_cue_ms: DEFAULT_WORKING_CUE_MS,
            progress_note_ms: DEFAULT_PROGRESS_NOTE_MS,
            body_shutdown_grace_ms: 5_000,
            burst_debounce_ms: 2_500,
            burst_max_wait_ms: 8_000,
        }
    }
}

/// Model provider settings (secrets and endpoints live strictly in `secrets.toml` / env).
#[derive(Debug, Clone, PartialEq)]
pub struct ModelConfig {
    pub provider: ModelProviderKind,
    pub model: String,
    pub daily_token_budget: u64,
    pub max_output_tokens: Option<u32>,
    pub output_limits: monoharness_reason::OutputLimitProfile,
    pub output_limit_param: String,
    pub extra_headers: Vec<(String, String)>,
    pub usage_paths: monoharness_reason::UsageFieldPaths,
    pub temperature: Option<f32>,
    /// Optional explicit reasoning effort override (`low`, `medium`, `high`, `max`).
    /// `None` (`"auto"`) leaves the provider default.
    pub reasoning_effort: Option<monoharness_reason::ReasoningEffort>,
    /// Catalog provider id when `[model] provider` names a catalog entry (for example
    /// a catalog id); `provider` is then [`ModelProviderKind::OpenAiCompatible`] (HTTP kinds).
    /// `None` keeps the legacy `openai_compatible` behaviour (endpoint from secrets/env).
    pub catalog_provider: Option<String>,
    /// `[model.provider_options] base_url` override for any provider.
    pub provider_base_url: Option<String>,
    /// `[model.purposes.<purpose>]` overrides keyed by purpose (`reason`, `classify`,
    /// `consolidate`). Empty by default: every purpose uses the `[model]` pair.
    pub purposes: BTreeMap<String, PurposeModelConfig>,
    /// User-entered `[model.prices."<provider>/<model>"]`, keyed `"<provider>/<model>"`.
    pub prices: BTreeMap<String, ModelPrice>,
    /// Optional `[model.fallback]` multi-provider failover and circuit-breaker settings.
    pub fallback: ModelFallbackConfig,
    /// Per-model selector & default-effort preferences (`[models.preferences."<provider>/<model>"]`).
    pub preferences: BTreeMap<String, ModelPreference>,
}

/// Per-model UI selector & reasoning-effort preferences (`[models.preferences."<provider>/<model>"]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ModelPreference {
    /// Whether this model is shown in the chat model selector (default `true`).
    #[serde(default = "default_true_pref")]
    pub enabled_in_selector: bool,
    /// Optional default reasoning effort (`"auto"`, `"off"`, `"minimal"`, `"low"`, `"medium"`, `"high"`, `"xhigh"`, `"max"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
}

const fn default_true_pref() -> bool {
    true
}

impl Default for ModelPreference {
    fn default() -> Self {
        Self {
            enabled_in_selector: true,
            default_effort: None,
        }
    }
}

/// Per-provider configuration overrides (`[providers.<id>]` or `[providers.custom.<id>]`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct ProviderEntryConfig {
    /// Explicit enable/disable override (`None` defaults to `true` when configured/custom/managed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Platform-managed lock (`true` rejects mutating/deleting this provider via API).
    #[serde(default)]
    pub managed: bool,
    /// Optional human-friendly display name overriding the catalog label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

/// Multi-provider fallback and circuit-breaker configuration (`[model.fallback]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFallbackConfig {
    /// Ordered `"provider:model"` fallback targets tried after primary transient failures.
    pub targets: Vec<String>,
    /// Consecutive transient failures required to open a provider circuit (default `3`).
    pub failure_threshold: u32,
    /// Cooldown in seconds before an open circuit allows a `HalfOpen` probe (default `60`).
    pub cooldown_secs: u64,
    /// Base delay in milliseconds for exponential backoff on transient retries (default `500`).
    pub backoff_base_ms: u64,
    /// Per-target transient retry count before failing over (default `2`).
    pub max_retries: u32,
}

impl Default for ModelFallbackConfig {
    fn default() -> Self {
        Self {
            targets: Vec::new(),
            failure_threshold: 3,
            cooldown_secs: 60,
            backoff_base_ms: 500,
            max_retries: 2,
        }
    }
}

/// `[model.purposes.<purpose>]`: provider (catalog id, default: the main provider) and model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurposeModelConfig {
    pub catalog_provider: Option<String>,
    pub model: String,
}

/// User-entered price of one model, USD per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelPrice {
    pub input_per_mtok: f64,
    pub output_per_mtok: f64,
}

impl ModelConfig {
    /// Price for `"<provider>/<model>"` from `[model.prices]`, if the user entered one.
    #[must_use]
    pub fn price_for(&self, provider: &str, model: &str) -> Option<ModelPrice> {
        self.prices.get(&format!("{provider}/{model}")).copied()
    }
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            provider: ModelProviderKind::OpenAiCompatible,
            model: "gpt-4o-mini".to_owned(),
            daily_token_budget: 100_000,
            max_output_tokens: None,
            output_limits: monoharness_reason::OutputLimitProfile::default(),
            output_limit_param: monoharness_reason::DEFAULT_OUTPUT_LIMIT_PARAM.to_owned(),
            extra_headers: Vec::new(),
            usage_paths: monoharness_reason::UsageFieldPaths::default(),
            temperature: None,
            reasoning_effort: None,
            catalog_provider: None,
            provider_base_url: None,
            purposes: BTreeMap::new(),
            prices: BTreeMap::new(),
            fallback: ModelFallbackConfig::default(),
            preferences: BTreeMap::new(),
        }
    }
}

/// Soul identity, deterministic PRNG seed, and optional prior file path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct SoulConfig {
    /// # Soul Name
    /// Persistent display name used by the agent.
    #[schemars(extend("x-subsection" = "Soul Identity", "x-tier" = "primary", "x-apply" = "live"))]
    pub name: String,
    /// # Notice Language
    /// Language for gateway-generated user notices (en or id).
    #[schemars(extend(
        "x-subsection" = "Soul Identity",
        "x-tier" = "primary",
        "x-apply" = "live",
        "x-enum" = [
            {"value": "en", "label": "English", "description": "English gateway notices (default)"},
            {"value": "id", "label": "Bahasa Indonesia", "description": "Bahasa Indonesia gateway notices"}
        ]
    ))]
    pub language: String,
    /// # Soul Timezone
    /// IANA timezone for prompt local times and Valve quiet hours (e.g. UTC, Asia/Jakarta).
    #[schemars(extend("x-subsection" = "Soul Identity", "x-tier" = "primary", "x-apply" = "live"))]
    pub timezone: String,
    /// # Deterministic Seed
    /// Deterministic PRNG seed for replay.
    #[schemars(range(min = 0, max = i64::MAX), extend("x-subsection" = "Soul Identity"))]
    pub seed: u64,
    /// # Core Config File
    /// Optional CoreConfig JSON file overriding built-in core parameters.
    #[schemars(extend("x-subsection" = "Soul Identity", "x-path" = "exists"))]
    pub core_config: Option<PathBuf>,
    /// # Custom Instructions
    /// Optional system instructions applied to the default soul's turns.
    #[schemars(extend("x-subsection" = "Soul Identity", "x-tier" = "primary", "x-apply" = "live"))]
    pub instructions: Option<String>,
}

impl Default for SoulConfig {
    fn default() -> Self {
        Self {
            name: "MonoHarness".to_owned(),
            language: crate::notices::DEFAULT_SOUL_LANGUAGE.to_owned(),
            timezone: "UTC".to_owned(),
            seed: 1,
            core_config: None,
            instructions: None,
        }
    }
}

/// The 8 configurable per-rule Valve toggles surfaced under `[valve]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValveRuleToggles {
    pub cedar_abac: bool,
    pub line2_scope: bool,
    pub taint_blocking: bool,
    pub pending_approval: bool,
    pub budget_guard: bool,
    pub chain_brake: bool,
    pub quiet_hours: bool,
    pub proactive_cap: bool,
}

impl Default for ValveRuleToggles {
    fn default() -> Self {
        Self {
            cedar_abac: true,
            line2_scope: true,
            taint_blocking: true,
            pending_approval: true,
            budget_guard: true,
            chain_brake: false,
            quiet_hours: false,
            proactive_cap: true,
        }
    }
}

/// Valve mode and per-rule toggle settings surfaced in `monoharness.toml` (seam for `crates/valve`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ValveSectionConfig {
    /// # Enforcement Mode
    /// Controls whether Valve blocks denied actions (enforcing), relaxes holds (partial), or disables checks (off).
    #[schemars(extend(
        "x-subsection" = "Enforcement",
        "x-tier" = "primary",
        "x-apply" = "live",
        "x-enum" = [
            {"value": "enforcing", "label": "Enforcing", "description": "Full Valve safety enforcement across all doors (recommended)"},
            {"value": "partial", "label": "Partial", "description": "Relaxed holds while keeping core safety boundaries"},
            {"value": "off", "label": "Off", "description": "Disable Valve checks (development/testing only)"}
        ]
    ))]
    pub mode: String,
    /// # Max Chain Wakes
    /// Circuit-breaker limit for consecutive self-triggered wakes.
    #[schemars(range(min = 1, max = 1_000), extend("x-subsection" = "Enforcement", "x-apply" = "live"))]
    pub max_chain_wakes: u32,
    /// # Allow Guests
    /// Admit unregistered senders as guests; RBAC agent.converse decides whether they may use the agent.
    #[schemars(extend("x-subsection" = "Enforcement", "x-tier" = "primary", "x-apply" = "live"))]
    pub guest_access: bool,
    /// # Cedar Access Rules
    /// Evaluates the Cedar policy rules (attribute-based access) on every action; off skips them.
    #[schemars(extend("x-subsection" = "Rule Toggles", "x-tier" = "primary", "x-apply" = "live"))]
    pub cedar_abac: bool,
    /// # Privacy Boundary
    /// Keeps replies inside the audience of the message that caused them (Line 2 visibility boundary).
    #[schemars(extend("x-subsection" = "Rule Toggles", "x-tier" = "primary", "x-apply" = "live"))]
    pub line2_scope: bool,
    /// # Untrusted Input Shield
    /// Quarantines content from untrusted sources at all three doors so it cannot trigger actions.
    #[schemars(extend("x-subsection" = "Rule Toggles", "x-tier" = "primary", "x-apply" = "live"))]
    pub taint_blocking: bool,
    /// # Require Approval for Risky Actions
    /// Holds high-risk actions until the owner approves them instead of running them at once.
    #[schemars(extend("x-subsection" = "Rule Toggles", "x-tier" = "primary", "x-apply" = "live"))]
    pub pending_approval: bool,
    /// # Daily Token Budget Guard
    /// Stops model calls once the daily token budget is used up.
    #[schemars(extend("x-subsection" = "Rule Toggles", "x-tier" = "primary", "x-apply" = "live"))]
    pub budget_guard: bool,
    /// # Auto-Wake Chain Brake
    /// Stops a chain of self-triggered wakes after the limit set by max_chain_wakes.
    #[schemars(extend("x-subsection" = "Rule Toggles", "x-tier" = "primary", "x-apply" = "live"))]
    pub chain_brake: bool,
    /// # Quiet Hours
    /// Holds non-urgent outbound notifications during quiet hours (for example 23:00-07:00).
    #[schemars(extend("x-subsection" = "Rule Toggles", "x-tier" = "primary", "x-apply" = "live"))]
    pub quiet_hours: bool,
    /// # Quiet Hours Start
    /// Local start hour (HH:MM or 0-23, e.g. "22:00") for quiet hours enforcement.
    #[schemars(extend("x-subsection" = "Rule Toggles", "x-apply" = "live", "x-optional" = true))]
    pub quiet_hours_start: Option<String>,
    /// # Quiet Hours End
    /// Local end hour (HH:MM or 0-23, e.g. "06:00") for quiet hours enforcement.
    #[schemars(extend("x-subsection" = "Rule Toggles", "x-apply" = "live", "x-optional" = true))]
    pub quiet_hours_end: Option<String>,
    /// # Daily Proactive Cap
    /// Caps unsolicited proactive notifications per day.
    #[schemars(extend("x-subsection" = "Rule Toggles", "x-tier" = "primary", "x-apply" = "live"))]
    pub proactive_cap: bool,
}

impl ValveSectionConfig {
    /// Returns the 8 per-rule toggle booleans as a typed [`ValveRuleToggles`] struct.
    #[must_use]
    pub const fn rule_toggles(&self) -> ValveRuleToggles {
        ValveRuleToggles {
            cedar_abac: self.cedar_abac,
            line2_scope: self.line2_scope,
            taint_blocking: self.taint_blocking,
            pending_approval: self.pending_approval,
            budget_guard: self.budget_guard,
            chain_brake: self.chain_brake,
            quiet_hours: self.quiet_hours,
            proactive_cap: self.proactive_cap,
        }
    }

    /// Parses optional `quiet_hours_start` (`"HH:MM"` or `"HH"`) into a `0..=23` hour.
    #[must_use]
    pub fn quiet_start_hour(&self) -> Option<u8> {
        self.quiet_hours_start
            .as_deref()
            .and_then(|s| parse_quiet_hour_str(s).ok())
    }

    /// Parses optional `quiet_hours_end` (`"HH:MM"` or `"HH"`) into a `0..=23` hour.
    #[must_use]
    pub fn quiet_end_hour(&self) -> Option<u8> {
        self.quiet_hours_end
            .as_deref()
            .and_then(|s| parse_quiet_hour_str(s).ok())
    }
}

/// Parses `"22"`, `"22:00"`, `"06:30"` into hour `0..=23`.
pub(crate) fn parse_quiet_hour_str(raw: &str) -> Result<u8, String> {
    let trimmed = raw.trim();
    let (h_str, m_str) = match trimmed.split_once(':') {
        Some((h, m)) => (h.trim(), Some(m.trim())),
        None => (trimmed, None),
    };
    let hour: u8 = h_str
        .parse()
        .map_err(|_| format!("invalid hour '{trimmed}' (expected HH:MM or 0..=23)"))?;
    if hour > 23 {
        return Err(format!(
            "hour out of range in '{trimmed}' (expected 0..=23)"
        ));
    }
    if let Some(m) = m_str {
        let min: u8 = m
            .parse()
            .map_err(|_| format!("invalid minute in '{trimmed}' (expected HH:MM)"))?;
        if min > 59 {
            return Err(format!(
                "minute out of range in '{trimmed}' (expected 00..=59)"
            ));
        }
    }
    Ok(hour)
}

impl Default for ValveSectionConfig {
    fn default() -> Self {
        let toggles = ValveRuleToggles::default();
        Self {
            mode: "enforcing".to_owned(),
            max_chain_wakes: 8,
            guest_access: true,
            cedar_abac: toggles.cedar_abac,
            line2_scope: toggles.line2_scope,
            taint_blocking: toggles.taint_blocking,
            pending_approval: toggles.pending_approval,
            budget_guard: toggles.budget_guard,
            chain_brake: toggles.chain_brake,
            quiet_hours: toggles.quiet_hours,
            quiet_hours_start: None,
            quiet_hours_end: None,
            proactive_cap: toggles.proactive_cap,
        }
    }
}

/// Platform `(body_id, account_id)` tuple bound to a [`PersonMappingConfig`] in `[[person]]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonAccountConfig {
    pub body_id: BodyId,
    pub account_id: String,
}

/// Configured `[[person]]` mapping (`C_person`) taking highest precedence over `κ(b, a)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonMappingConfig {
    pub actor_id: ActorId,
    pub name: Option<String>,
    pub is_owner: bool,
    pub accounts: Vec<PersonAccountConfig>,
    pub roles: Vec<String>,
}

/// Cross-body identity linking configuration (`4.3`, `R-44`).
///
/// `heuristic_merge_enabled` is invariant-locked to `false` (`T_μ = +∞`) and
/// `owner_escalation_guard` is invariant-locked to `true`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct IdentityConfig {
    #[schemars(skip)]
    pub heuristic_merge_enabled: bool,
    /// # Link Challenge TTL
    /// Lifetime of an account-link challenge in seconds.
    #[schemars(range(min = 1, max = 86_400), extend("x-subsection" = "Identity Linking"))]
    pub link_challenge_ttl_s: u64,
    /// # Link Max Attempts
    /// Wrong-code attempts allowed before an account-link challenge is voided.
    #[schemars(range(min = 1, max = 20), extend("x-subsection" = "Identity Linking"))]
    pub link_max_attempts: u32,
    #[schemars(skip)]
    pub retroactive_merge: bool,
    #[schemars(skip)]
    pub owner_escalation_guard: bool,
}

impl Default for IdentityConfig {
    fn default() -> Self {
        Self {
            heuristic_merge_enabled: false,
            link_challenge_ttl_s: 600,
            link_max_attempts: 3,
            retroactive_merge: false,
            owner_escalation_guard: true,
        }
    }
}

/// Web UI feature switches in `[web]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct WebConfig {
    /// # Voice Dictation
    /// Show the composer microphone button (browser speech recognition, no server cost).
    #[schemars(extend("x-subsection" = "Composer", "x-tier" = "primary", "x-apply" = "live"))]
    pub dictation: bool,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self { dictation: true }
    }
}

/// Selected pre-queue embedder backend kind in `[embed]` (`4.5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
pub enum EmbedBackendKind {
    /// # None
    /// No pre-queue embedding
    #[serde(rename = "none")]
    None,
    /// # Hash
    /// Deterministic hash embedder (no model needed)
    #[serde(rename = "hash")]
    Hash,
    /// # EmbeddingGemma 2 HTTP
    /// EmbeddingGemma 2 sidecar over HTTP
    #[serde(rename = "embeddinggemma2_http")]
    EmbeddingGemma2Http,
    /// # EmbeddingGemma 2 Stdio
    /// EmbeddingGemma 2 sidecar over stdio
    #[serde(rename = "embeddinggemma2_stdio")]
    EmbeddingGemma2Stdio,
    /// # EmbeddingGemma 2 Remote
    /// Remote embeddings API serving EmbeddingGemma 2
    #[serde(rename = "embeddinggemma2_remote")]
    EmbeddingGemma2Remote,
    /// # OpenAI-Compatible
    /// OpenAI-compatible embeddings endpoint
    #[serde(rename = "openai_compatible")]
    OpenAiCompatible,
}

impl EmbedBackendKind {
    /// Canonical string identifier stored in `monoharness.toml`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Hash => "hash",
            Self::EmbeddingGemma2Http => "embeddinggemma2_http",
            Self::EmbeddingGemma2Stdio => "embeddinggemma2_stdio",
            Self::EmbeddingGemma2Remote => "embeddinggemma2_remote",
            Self::OpenAiCompatible => "openai_compatible",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "none" => Some(Self::None),
            "hash" => Some(Self::Hash),
            "embeddinggemma2_http" | "sidecar_http" => Some(Self::EmbeddingGemma2Http),
            "embeddinggemma2_stdio" | "sidecar_stdio" => Some(Self::EmbeddingGemma2Stdio),
            "embeddinggemma2_remote" | "remote_openai" => Some(Self::EmbeddingGemma2Remote),
            "openai_compatible" | "openai" => Some(Self::OpenAiCompatible),
            _ => None,
        }
    }
}

/// Pre-queue embedding configuration in `[embed]` (`4.5`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct EmbedConfig {
    /// # Embedding Backend
    /// Pre-queue vector embedder backend.
    #[schemars(extend("x-section" = "embeddings", "x-subsection" = "Embeddings"))]
    pub backend: EmbedBackendKind,
    /// # Embedding Model Version
    /// Embedding model version tag recorded alongside stored vectors.
    #[schemars(extend("x-section" = "embeddings", "x-subsection" = "Embeddings"))]
    pub model_ver: String,
    /// # Embedding Dimensions
    /// Vector dimensionality produced by the embedding backend.
    #[schemars(range(min = 1, max = 8_192), extend("x-section" = "embeddings", "x-subsection" = "Embeddings"))]
    pub dim_d: u32,
    /// # Embedding Timeout
    /// Pre-queue embedding request timeout in milliseconds.
    #[schemars(range(min = 1, max = 600_000), extend("x-section" = "embeddings", "x-subsection" = "Embeddings"))]
    pub timeout_ms: u64,
    /// # Embedding Model Path
    /// Local directory containing embedding model weights.
    #[schemars(extend("x-section" = "embeddings", "x-subsection" = "Embeddings", "x-path" = "exists"))]
    pub model_path: Option<PathBuf>,
    /// # Embedding Endpoint URL
    /// HTTP URL of a sidecar or remote embeddings endpoint.
    #[schemars(extend("x-section" = "embeddings", "x-subsection" = "Embeddings"))]
    pub endpoint_url: Option<String>,
    /// # Embedding Sidecar Program
    /// Executable path for the stdio embedding sidecar backend.
    #[schemars(extend("x-section" = "embeddings", "x-subsection" = "Embeddings"))]
    pub program: Option<String>,
    /// # Embedding Sidecar Args
    /// Command-line arguments passed to the stdio embedding sidecar.
    #[schemars(extend("x-section" = "embeddings", "x-subsection" = "Embeddings"))]
    pub args: Vec<String>,
    /// # Remote Embedding Model
    /// Model identifier sent to a remote embeddings API endpoint.
    #[schemars(extend("x-section" = "embeddings", "x-subsection" = "Embeddings"))]
    pub remote_model: Option<String>,
}

impl Default for EmbedConfig {
    fn default() -> Self {
        Self {
            backend: EmbedBackendKind::Hash,
            model_ver: "hash-blake3-v1".to_owned(),
            dim_d: 256,
            timeout_ms: 2_000,
            model_path: None,
            endpoint_url: None,
            program: None,
            args: Vec::new(),
            remote_model: None,
        }
    }
}

/// Validated `monoharness.toml` configuration (`version = 1`).
#[derive(Debug, Clone, PartialEq)]
pub struct GatewayConfig {
    pub version: u32,
    pub protocol_version: ProtocolVersion,
    pub data_dir: Option<PathBuf>,
    pub soul: SoulConfig,
    pub runtime: RuntimeConfig,
    pub model: ModelConfig,
    pub embed: EmbedConfig,
    pub valve: ValveSectionConfig,
    pub identity: IdentityConfig,
    pub web: WebConfig,
    pub persons: Vec<PersonMappingConfig>,
    pub bodies: Vec<BodyPluginConfig>,
    pub plugins: Vec<PluginConfig>,
    pub rbac: Option<RbacConfig>,
    /// Named custom providers from `[providers.custom.<name>]` (also registered with the
    /// process-wide catalog lookup).
    pub custom_providers: Vec<monoharness_reason::model::catalog::CatalogEntry>,
    /// `[providers] enabled = [..]`: local keyless providers the owner turned on in `/provider`.
    pub enabled_providers: Vec<String>,
    /// `[providers.<id>]` and `[providers.custom.<id>]` overrides (`enabled`, `managed`, `display_name`).
    pub provider_configs: BTreeMap<String, ProviderEntryConfig>,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            version: CURRENT_CONFIG_VERSION,
            protocol_version: CURRENT_PROTOCOL_VERSION,
            data_dir: None,
            soul: SoulConfig::default(),
            runtime: RuntimeConfig::default(),
            model: ModelConfig::default(),
            embed: EmbedConfig::default(),
            valve: ValveSectionConfig::default(),
            identity: IdentityConfig::default(),
            web: WebConfig::default(),
            persons: Vec::new(),
            bodies: Vec::new(),
            plugins: Vec::new(),
            rbac: None,
            custom_providers: Vec::new(),
            enabled_providers: Vec::new(),
            provider_configs: BTreeMap::new(),
        }
    }
}

impl GatewayConfig {
    /// Projects non-secret `GatewayConfig` fields into a canonical JSON tree keyed by
    /// `monoharness.toml` dotted paths (used by generic schema default extraction,
    /// `restart_required_keys` diffing, concierge inspection, and TUI value lookup).
    #[must_use]
    pub fn to_json_tree(&self) -> serde_json::Value {
        let mut purposes = serde_json::Map::new();
        for purpose in ["reason", "classify", "consolidate"] {
            let entry = self.model.purposes.get(purpose);
            purposes.insert(
                purpose.to_owned(),
                serde_json::json!({
                    "model": entry.map(|p| p.model.as_str()),
                    "provider": entry.and_then(|p| p.catalog_provider.as_deref()),
                }),
            );
        }
        let extra_headers: serde_json::Map<String, serde_json::Value> = self
            .model
            .extra_headers
            .iter()
            .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
            .collect();
        let prices: serde_json::Map<String, serde_json::Value> = self
            .model
            .prices
            .iter()
            .map(|(k, p)| {
                (
                    k.clone(),
                    serde_json::json!({
                        "input_per_mtok": p.input_per_mtok,
                        "output_per_mtok": p.output_per_mtok,
                    }),
                )
            })
            .collect();
        let active_provider = self
            .model
            .catalog_provider
            .as_deref()
            .unwrap_or_else(|| self.model.provider.as_str());
        serde_json::json!({
            "version": self.version,
            "data_dir": self.data_dir.as_ref().map(|p| p.display().to_string()),
            "soul": self.soul,
            "runtime": self.runtime,
            "valve": self.valve,
            "embed": self.embed,
            "identity": self.identity,
            "web": self.web,
            "providers": {
                "enabled": self.enabled_providers,
            },
            "roles": {
                "fallback": self.rbac.as_ref().and_then(|r| r.fallback_role.as_deref()),
            },
            "model": {
                "provider": active_provider,
                "model": self.model.model,
                "daily_token_budget": self.model.daily_token_budget,
                "provider_options": {
                    "base_url": self.model.provider_base_url,
                },
                "temperature": self.model.temperature,
                "reasoning_effort": self
                    .model
                    .reasoning_effort
                    .map_or("auto", monoharness_reason::ReasoningEffort::as_str),
                "max_output_tokens": self.model.max_output_tokens,
                "output_limits": {
                    "classify": self.model.output_limits.classify,
                    "reason": self.model.output_limits.reason,
                    "consolidate": self.model.output_limits.consolidate,
                },
                "output_limit_param": self.model.output_limit_param,
                "extra_headers": extra_headers,
                "usage_paths": {
                    "input_tokens": self.model.usage_paths.input_tokens,
                    "output_tokens": self.model.usage_paths.output_tokens,
                    "cached_tokens": self.model.usage_paths.cached_tokens,
                    "reasoning_tokens": self.model.usage_paths.reasoning_tokens,
                    "total_tokens": self.model.usage_paths.total_tokens,
                    "cost": self.model.usage_paths.cost,
                },
                "prices": prices,
                "purposes": purposes,
                "fallback": {
                    "targets": self.model.fallback.targets,
                    "failure_threshold": self.model.fallback.failure_threshold,
                    "cooldown_secs": self.model.fallback.cooldown_secs,
                    "backoff_base_ms": self.model.fallback.backoff_base_ms,
                    "max_retries": self.model.fallback.max_retries,
                },
            }
        })
    }

    /// Returns the unified list of configured plugins, merging `[plugins.<id>]` entries
    /// with legacy `[[bodies]]` aliases (`[plugins.<id>]` takes precedence on duplicate `id`).
    #[must_use]
    pub fn effective_plugins(&self) -> Vec<PluginConfig> {
        let mut seen = std::collections::BTreeSet::new();
        let mut out = Vec::with_capacity(self.plugins.len() + self.bodies.len());
        for plugin in &self.plugins {
            if seen.insert(plugin.id.clone()) {
                out.push(plugin.clone());
            }
        }
        for body in &self.bodies {
            if seen.insert(body.id.clone()) {
                out.push(PluginConfig::from(body));
            }
        }
        out
    }
    /// Loads and strictly validates `[soul] core_config` (or returns the built-in default when absent)
    /// using the shared `monoharness-store` loader and merges gateway `[soul]` overrides.
    pub fn load_core_config(&self) -> Result<LoadedCoreConfig, ConfigLoadError> {
        let mut loaded = load_core_config_or_default(self.soul.core_config.as_deref())?;
        loaded.config.seed = self.soul.seed;
        loaded.config.daily_budget_limit = self.model.daily_token_budget as f64;
        loaded.config.validate()?;
        let digest = monoharness_store::compute_config_digest(&loaded.config)?;
        loaded.digest = digest;
        Ok(loaded)
    }
}

/// Resolved filesystem paths for config, secrets, and state data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPaths {
    pub config_path: PathBuf,
    pub secrets_path: PathBuf,
    pub data_dir: PathBuf,
}

/// Result of resolving, bootstrapping (on first run), loading, and validating config + secrets.
#[derive(Debug, Clone)]
pub struct LoadedGatewayEnv {
    pub config: GatewayConfig,
    pub secrets: ProviderSecrets,
    pub paths: ResolvedPaths,
    pub created_default: bool,
    /// Set only on the start that migrated the legacy provider files (the next start finds
    /// nothing left to migrate), so a notice built from it is shown once.
    pub migration: Option<LegacyMigration>,
}

impl LoadedGatewayEnv {
    /// `true` when the configured HTTP provider has what it needs to start: a catalog entry with
    /// a key (or keyless / base URL given), or the legacy API key / endpoint from secrets.
    fn model_credentials_present(&self) -> bool {
        let Some(id) = self.config.model.catalog_provider.as_deref() else {
            return false;
        };
        let Some(entry) = monoharness_reason::model::catalog::find(id) else {
            return false;
        };
        entry.keyless
            || self
                .secrets
                .api_key_for(entry, |n| std::env::var(n).ok())
                .is_some()
    }

    /// Verifies that the environment is ready to start the Gateway.
    ///
    /// On first run (when a default `monoharness.toml` was just created) or when the selected
    /// `openai_compatible` provider has neither an API key nor an endpoint in `secrets.toml`/env,
    /// startup fails loudly with a non-zero exit error explaining what must be configured.
    pub fn ensure_startup_ready(&self) -> Result<(), ConfigError> {
        if self.created_default {
            return Err(ConfigError::FirstRunCreated {
                config_path: self.paths.config_path.display().to_string(),
                secrets_path: self.paths.secrets_path.display().to_string(),
            });
        }
        if self.config.model.provider == ModelProviderKind::OpenAiCompatible
            && !self.model_credentials_present()
        {
            return Err(ConfigError::MissingCredentials {
                provider: self
                    .config
                    .model
                    .catalog_provider
                    .clone()
                    .unwrap_or_else(|| self.config.model.provider.as_str().to_owned()),
                secrets_path: self.paths.secrets_path.display().to_string(),
            });
        }
        Ok(())
    }
}

/// Typed configuration and startup errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    Io {
        path: String,
        detail: String,
    },
    Parse {
        path: String,
        detail: String,
    },
    MissingField {
        key: String,
    },
    UnsupportedVersion {
        found: u32,
        supported: u32,
    },
    InvalidType {
        key: String,
        expected: &'static str,
    },
    OutOfRange {
        key: &'static str,
        value: String,
        range: &'static str,
    },
    InvalidValue {
        key: String,
        value: String,
        expected: &'static str,
    },
    PathResolution(String),
    Secrets(SecretsLoadError),
    FirstRunCreated {
        config_path: String,
        secrets_path: String,
    },
    MissingCredentials {
        provider: String,
        secrets_path: String,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, detail } => write!(f, "config I/O error at '{path}': {detail}"),
            Self::Parse { path, detail } => write!(f, "invalid TOML in '{path}': {detail}"),
            Self::MissingField { key } => write!(f, "missing required config key '{key}'"),
            Self::UnsupportedVersion { found, supported } => write!(
                f,
                "unsupported monoharness.toml version {found} (supported version is {supported})"
            ),
            Self::InvalidType { key, expected } => {
                write!(f, "config key '{key}' has wrong type (expected {expected})")
            }
            Self::OutOfRange { key, value, range } => write!(
                f,
                "config key '{key}' value {value} is out of valid range {range}"
            ),
            Self::InvalidValue {
                key,
                value,
                expected,
            } => write!(
                f,
                "config key '{key}' value '{value}' is invalid (expected {expected})"
            ),
            Self::PathResolution(detail) => write!(f, "failed to resolve config path: {detail}"),
            Self::Secrets(err) => write!(f, "{err}"),
            Self::FirstRunCreated {
                config_path,
                secrets_path,
            } => write!(
                f,
                "first run: wrote default configuration to '{config_path}' without secrets; \
                 add provider credentials to '{secrets_path}' or environment variables and re-run"
            ),
            Self::MissingCredentials {
                provider,
                secrets_path,
            } => write!(
                f,
                "provider '{provider}' requires credentials or endpoint in '{secrets_path}' \
                 or environment variables (MONOHARNESS_MODEL_API_KEY / OPENAI_API_KEY / MONOHARNESS_MODEL_ENDPOINT)"
            ),
        }
    }
}

impl std::error::Error for ConfigError {}

impl From<SecretsLoadError> for ConfigError {
    fn from(err: SecretsLoadError) -> Self {
        Self::Secrets(err)
    }
}

/// Resolves config, secrets, and data paths using precedence:
/// `--config` -> `MONOHARNESS_HOME` -> XDG (`$XDG_CONFIG_HOME/monoharness` or `$HOME/.config/monoharness`).
pub fn resolve_paths_with<F>(
    cli_config: Option<&Path>,
    env_lookup: F,
) -> Result<ResolvedPaths, ConfigError>
where
    F: Fn(&str) -> Option<String>,
{
    let non_empty = |name: &str| {
        env_lookup(name)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };

    if let Some(explicit) = cli_config {
        let parent = explicit
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let secrets_path = parent.join(SECRETS_FILENAME);
        let data_dir = non_empty("MONOHARNESS_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| parent.join("data"));
        return Ok(ResolvedPaths {
            config_path: explicit.to_path_buf(),
            secrets_path,
            data_dir,
        });
    }

    if let Some(home) = non_empty("MONOHARNESS_HOME") {
        let base = PathBuf::from(home);
        return Ok(ResolvedPaths {
            config_path: base.join(CONFIG_FILENAME),
            secrets_path: base.join(SECRETS_FILENAME),
            data_dir: base.join("data"),
        });
    }

    let config_root = if let Some(xdg_cfg) = non_empty("XDG_CONFIG_HOME") {
        PathBuf::from(xdg_cfg)
    } else if let Some(home) = non_empty("HOME") {
        PathBuf::from(home).join(".config")
    } else {
        return Err(ConfigError::PathResolution(
            "none of --config, MONOHARNESS_HOME, XDG_CONFIG_HOME, or HOME is set".to_owned(),
        ));
    };

    let data_root = if let Some(xdg_data) = non_empty("XDG_DATA_HOME") {
        PathBuf::from(xdg_data)
    } else if let Some(home) = non_empty("HOME") {
        PathBuf::from(home).join(".local").join("share")
    } else {
        config_root.clone()
    };

    let cfg_dir = config_root.join("monoharness");
    Ok(ResolvedPaths {
        config_path: cfg_dir.join(CONFIG_FILENAME),
        secrets_path: cfg_dir.join(SECRETS_FILENAME),
        data_dir: data_root.join("monoharness"),
    })
}

/// Resolves paths using process environment variables.
pub fn resolve_paths(cli_config: Option<&Path>) -> Result<ResolvedPaths, ConfigError> {
    resolve_paths_with(cli_config, |k| std::env::var(k).ok())
}

/// Parses `--config <path>` or `--config=<path>` from an argument iterator.
pub fn extract_cli_config_arg<'a>(
    args: impl IntoIterator<Item = &'a str>,
) -> Result<Option<PathBuf>, ConfigError> {
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--config" {
            let val = iter.next().ok_or_else(|| {
                ConfigError::PathResolution("--config requires a path argument".to_owned())
            })?;
            if val.trim().is_empty() {
                return Err(ConfigError::PathResolution(
                    "--config path must not be empty".to_owned(),
                ));
            }
            return Ok(Some(PathBuf::from(val)));
        }
        if let Some(rest) = arg.strip_prefix("--config=") {
            if rest.trim().is_empty() {
                return Err(ConfigError::PathResolution(
                    "--config= path must not be empty".to_owned(),
                ));
            }
            return Ok(Some(PathBuf::from(rest)));
        }
    }
    Ok(None)
}

/// Renders a clean default `monoharness.toml` (`version = 1`) using `toml_edit` with zero secrets.
#[must_use]
pub fn default_config_document(cfg: &GatewayConfig) -> DocumentMut {
    let mut doc = DocumentMut::new();
    doc["version"] = value(i64::from(cfg.version));

    let mut soul = Table::new();
    soul["name"] = value(cfg.soul.name.clone());
    soul["language"] = value(cfg.soul.language.clone());
    soul["seed"] = value(cfg.soul.seed as i64);
    if let Some(cfg_path) = &cfg.soul.core_config {
        soul["core_config"] = value(cfg_path.display().to_string());
    }
    doc["soul"] = Item::Table(soul);

    let mut runtime = Table::new();
    runtime["hook_timeout_ms"] = value(cfg.runtime.hook_timeout_ms as i64);
    runtime["action_timeout_ms"] = value(cfg.runtime.action_timeout_ms as i64);
    runtime["model_timeout_ms"] = value(cfg.runtime.model_timeout_ms as i64);
    runtime["model_max_retries"] = value(i64::from(cfg.runtime.model_max_retries));
    runtime["working_cue_ms"] = value(cfg.runtime.working_cue_ms as i64);
    runtime["progress_note_ms"] = value(cfg.runtime.progress_note_ms as i64);
    runtime["body_shutdown_grace_ms"] = value(cfg.runtime.body_shutdown_grace_ms as i64);
    runtime["burst_debounce_ms"] = value(cfg.runtime.burst_debounce_ms as i64);
    runtime["burst_max_wait_ms"] = value(cfg.runtime.burst_max_wait_ms as i64);
    doc["runtime"] = Item::Table(runtime);

    let mut model = Table::new();
    model["provider"] = value(
        cfg.model
            .catalog_provider
            .as_deref()
            .unwrap_or_else(|| cfg.model.provider.as_str()),
    );
    model["model"] = value(cfg.model.model.clone());
    model["daily_token_budget"] = value(cfg.model.daily_token_budget as i64);
    doc["model"] = Item::Table(model);

    let mut valve = Table::new();
    valve["mode"] = value(cfg.valve.mode.clone());
    valve["max_chain_wakes"] = value(i64::from(cfg.valve.max_chain_wakes));
    valve["guest_access"] = value(cfg.valve.guest_access);
    doc["valve"] = Item::Table(valve);

    doc
}

/// Writes the default `monoharness.toml` (`version = 1`, no secrets) using `toml_edit`.
pub fn write_default_config(path: &Path, cfg: &GatewayConfig) -> Result<(), ConfigError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| ConfigError::Io {
            path: parent.display().to_string(),
            detail: e.to_string(),
        })?;
    }
    let doc = default_config_document(cfg);
    std::fs::write(path, doc.to_string()).map_err(|e| ConfigError::Io {
        path: path.display().to_string(),
        detail: e.to_string(),
    })
}

/// Safely updates an existing `monoharness.toml` with `toml_edit` after writing a `.bak` backup,
/// preserving comments, formatting, and unknown keys, and rejecting inline secrets.
pub fn update_config_with_backup(
    path: &Path,
    secrets_path: &Path,
    updater: impl FnOnce(&mut DocumentMut) -> Result<(), ConfigError>,
) -> Result<(), ConfigError> {
    let raw = std::fs::read_to_string(path).map_err(|e| ConfigError::Io {
        path: path.display().to_string(),
        detail: e.to_string(),
    })?;
    let mut doc = raw.parse::<DocumentMut>().map_err(|e| ConfigError::Parse {
        path: path.display().to_string(),
        detail: e.to_string(),
    })?;

    let backup_path = PathBuf::from(format!("{}.bak", path.display()));
    std::fs::write(&backup_path, &raw).map_err(|e| ConfigError::Io {
        path: backup_path.display().to_string(),
        detail: e.to_string(),
    })?;

    updater(&mut doc)?;
    validate_no_inline_secrets_in_toml(&doc, path, secrets_path)?;
    let _parsed = parse_config_document(&doc)?;

    std::fs::write(path, doc.to_string()).map_err(|e| ConfigError::Io {
        path: path.display().to_string(),
        detail: e.to_string(),
    })
}

/// Loads `monoharness.toml` (creating a default `version = 1` file on first run without secrets)
/// and loads isolated `ProviderSecrets` from `secrets.toml` / environment variables.
pub fn load_or_init_gateway_env<F>(
    cli_config: Option<&Path>,
    env_lookup: F,
) -> Result<LoadedGatewayEnv, ConfigError>
where
    F: Fn(&str) -> Option<String>,
{
    let mut paths = resolve_paths_with(cli_config, &env_lookup)?;
    let mut created_default = false;
    let mut migration = None;
    let config = if paths.config_path.exists() {
        // The legacy `openai_compatible` endpoint/key is migrated once, with `.bak` files.
        migration = migrate_legacy_provider_files(&paths.config_path, &paths.secrets_path)?;
        load_config_file(&paths.config_path, &paths.secrets_path)?
    } else {
        let default_cfg = GatewayConfig::default();
        write_default_config(&paths.config_path, &default_cfg)?;
        created_default = true;
        default_cfg
    };

    if let Some(custom_data_dir) = &config.data_dir {
        paths.data_dir = custom_data_dir.clone();
    }

    let secrets = load_provider_secrets(Some(&paths.secrets_path), env_lookup)?;

    Ok(LoadedGatewayEnv {
        config,
        secrets,
        paths,
        created_default,
        migration,
    })
}

impl LegacyMigration {
    /// The one-line notice for the owner: what changed and where the backups are.
    #[must_use]
    pub fn notice(&self, paths: &ResolvedPaths) -> String {
        let bak = |p: &Path| format!("{}.bak", p.display());
        let mut backups = vec![bak(&paths.config_path)];
        if paths.secrets_path.exists() {
            backups.push(bak(&paths.secrets_path));
        }
        format!(
            "Configuration migrated: the removed openai_compatible provider is now {}'{}'{}. Backups: {}.",
            if self.created_custom {
                "the custom provider "
            } else {
                "provider "
            },
            self.provider,
            if self.key_moved {
                " (API key moved to secrets.toml)"
            } else {
                ""
            },
            backups.join(" and ")
        )
    }
}

/// Loads and strictly validates an existing `monoharness.toml` file.
pub fn load_config_file(
    config_path: &Path,
    secrets_path: &Path,
) -> Result<GatewayConfig, ConfigError> {
    let raw = std::fs::read_to_string(config_path).map_err(|e| ConfigError::Io {
        path: config_path.display().to_string(),
        detail: e.to_string(),
    })?;
    parse_config_str(&raw, config_path, secrets_path)
}

/// Parses and validates `monoharness.toml` text, rejecting inline secrets, newer versions, and
/// out-of-range values while tolerating unknown keys.
pub fn parse_config_str(
    raw: &str,
    config_path: &Path,
    secrets_path: &Path,
) -> Result<GatewayConfig, ConfigError> {
    let doc = raw.parse::<DocumentMut>().map_err(|e| ConfigError::Parse {
        path: config_path.display().to_string(),
        detail: e.to_string(),
    })?;
    validate_no_inline_secrets_in_toml(&doc, config_path, secrets_path)?;
    parse_config_document(&doc)
}

fn parse_config_document(doc: &DocumentMut) -> Result<GatewayConfig, ConfigError> {
    let root = doc.as_table();

    let version_i64 = get_required_i64(root, "version")?;
    let version = u32::try_from(version_i64).map_err(|_| ConfigError::UnsupportedVersion {
        found: if version_i64 < 0 { 0 } else { u32::MAX },
        supported: CURRENT_CONFIG_VERSION,
    })?;
    if version != CURRENT_CONFIG_VERSION {
        return Err(ConfigError::UnsupportedVersion {
            found: version,
            supported: CURRENT_CONFIG_VERSION,
        });
    }

    let mut cfg = GatewayConfig::default();

    if let Some(data_dir) = get_opt_str(root, "data_dir", "data_dir")? {
        if data_dir.trim().is_empty() {
            return Err(ConfigError::InvalidValue {
                key: "data_dir".to_owned(),
                value: data_dir,
                expected: "non-empty directory path",
            });
        }
        cfg.data_dir = Some(PathBuf::from(data_dir));
    }

    if let Some(soul_tbl) = get_opt_table(root, "soul")? {
        if let Some(name) = get_opt_str(soul_tbl, "name", "soul.name")? {
            if name.trim().is_empty() {
                return Err(ConfigError::InvalidValue {
                    key: "soul.name".to_owned(),
                    value: name,
                    expected: "non-empty string",
                });
            }
            cfg.soul.name = name;
        }
        if let Some(lang) = get_opt_str(soul_tbl, "language", "soul.language")? {
            let normalized = crate::notices::normalize_soul_language(&lang).ok_or_else(|| {
                ConfigError::InvalidValue {
                    key: "soul.language".to_owned(),
                    value: lang,
                    expected: "'en' or 'id'",
                }
            })?;
            cfg.soul.language = normalized.to_owned();
        }
        if let Some(tz) = get_opt_str(soul_tbl, "timezone", "soul.timezone")? {
            let tz_trim = tz.trim();
            if tz_trim.is_empty() || jiff::tz::TimeZone::get(tz_trim).is_err() {
                return Err(ConfigError::InvalidValue {
                    key: "soul.timezone".to_owned(),
                    value: tz,
                    expected: "valid IANA timezone name (e.g. 'UTC', 'Asia/Jakarta')",
                });
            }
            cfg.soul.timezone = tz_trim.to_owned();
        }
        if let Some(seed_i64) = get_opt_i64(soul_tbl, "seed", "soul.seed")? {
            cfg.soul.seed = u64::try_from(seed_i64).map_err(|_| ConfigError::OutOfRange {
                key: "soul.seed",
                value: seed_i64.to_string(),
                range: "0..=9223372036854775807",
            })?;
        }
        if let Some(cfg_str) = get_opt_str(soul_tbl, "core_config", "soul.core_config")? {
            if cfg_str.trim().is_empty() {
                return Err(ConfigError::InvalidValue {
                    key: "soul.core_config".to_owned(),
                    value: cfg_str,
                    expected: "non-empty CoreConfig JSON file path",
                });
            }
            cfg.soul.core_config = Some(PathBuf::from(cfg_str));
        }
        if let Some(instr) = get_opt_str(soul_tbl, "instructions", "soul.instructions")? {
            let trimmed = instr.trim();
            cfg.soul.instructions = (!trimmed.is_empty()).then_some(instr);
        }
    }

    if let Some(rt_tbl) = get_opt_table(root, "runtime")? {
        if let Some(v) = get_opt_i64(rt_tbl, "hook_timeout_ms", "runtime.hook_timeout_ms")? {
            cfg.runtime.hook_timeout_ms =
                check_u64_range("runtime.hook_timeout_ms", v, 1, 60_000, "1..=60000")?;
        }
        if let Some(v) = get_opt_i64(rt_tbl, "action_timeout_ms", "runtime.action_timeout_ms")? {
            cfg.runtime.action_timeout_ms =
                check_u64_range("runtime.action_timeout_ms", v, 1, 600_000, "1..=600000")?;
        }
        if let Some(v) = get_opt_i64(rt_tbl, "model_timeout_ms", "runtime.model_timeout_ms")? {
            cfg.runtime.model_timeout_ms =
                check_u64_range("runtime.model_timeout_ms", v, 1, 600_000, "1..=600000")?;
        }
        if let Some(v) = get_opt_i64(rt_tbl, "model_max_retries", "runtime.model_max_retries")? {
            cfg.runtime.model_max_retries =
                check_u64_range("runtime.model_max_retries", v, 0, 10, "0..=10")? as u32;
        }
        if let Some(v) = get_opt_i64(rt_tbl, "working_cue_ms", "runtime.working_cue_ms")? {
            cfg.runtime.working_cue_ms =
                check_u64_range("runtime.working_cue_ms", v, 1, 60_000, "1..=60000")?;
        }
        if let Some(v) = get_opt_i64(rt_tbl, "progress_note_ms", "runtime.progress_note_ms")? {
            cfg.runtime.progress_note_ms =
                check_u64_range("runtime.progress_note_ms", v, 1, 600_000, "1..=600000")?;
        }
        if let Some(v) = get_opt_i64(
            rt_tbl,
            "body_shutdown_grace_ms",
            "runtime.body_shutdown_grace_ms",
        )? {
            cfg.runtime.body_shutdown_grace_ms =
                check_u64_range("runtime.body_shutdown_grace_ms", v, 1, 60_000, "1..=60000")?;
        }
        if let Some(v) = get_opt_i64(rt_tbl, "burst_debounce_ms", "runtime.burst_debounce_ms")? {
            cfg.runtime.burst_debounce_ms =
                check_u64_range("runtime.burst_debounce_ms", v, 0, 10_000, "0..=10000")?;
        }
        if let Some(v) = get_opt_i64(rt_tbl, "burst_max_wait_ms", "runtime.burst_max_wait_ms")? {
            cfg.runtime.burst_max_wait_ms =
                check_u64_range("runtime.burst_max_wait_ms", v, 0, 30_000, "0..=30000")?;
        }
    }

    if cfg.runtime.burst_debounce_ms > 0
        && cfg.runtime.burst_max_wait_ms < cfg.runtime.burst_debounce_ms
    {
        return Err(ConfigError::OutOfRange {
            key: "runtime.burst_max_wait_ms",
            value: cfg.runtime.burst_max_wait_ms.to_string(),
            range: ">= runtime.burst_debounce_ms",
        });
    }

    if cfg.runtime.progress_note_ms < cfg.runtime.working_cue_ms {
        return Err(ConfigError::OutOfRange {
            key: "runtime.progress_note_ms",
            value: cfg.runtime.progress_note_ms.to_string(),
            range: ">= runtime.working_cue_ms",
        });
    }

    model::parse_providers_and_model_sections(root, &mut cfg)?;
    valve::parse_valve_section(root, &mut cfg)?;
    plugins::parse_plugins_and_bodies_sections(root, &mut cfg)?;
    embed::parse_embed_section(root, &mut cfg)?;
    people::parse_identity_and_people_sections(root, &mut cfg)?;
    if let Some(web_tbl) = get_opt_table(root, "web")?
        && let Some(v) = get_opt_bool(web_tbl, "dictation", "web.dictation")?
    {
        cfg.web.dictation = v;
    }
    valve::parse_rbac_sections(root, &mut cfg)?;

    Ok(cfg)
}

fn toml_item_to_json(item: &Item, key: &str) -> Result<serde_json::Value, ConfigError> {
    match item {
        Item::Value(v) => toml_value_to_json(v, key),
        Item::Table(t) => {
            let mut map = serde_json::Map::new();
            for (k, v) in t.iter() {
                map.insert(k.to_owned(), toml_item_to_json(v, &format!("{key}.{k}"))?);
            }
            Ok(serde_json::Value::Object(map))
        }
        Item::ArrayOfTables(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for (idx, t) in arr.iter().enumerate() {
                let mut map = serde_json::Map::new();
                for (k, v) in t.iter() {
                    map.insert(
                        k.to_owned(),
                        toml_item_to_json(v, &format!("{key}[{idx}].{k}"))?,
                    );
                }
                out.push(serde_json::Value::Object(map));
            }
            Ok(serde_json::Value::Array(out))
        }
        Item::None => Ok(serde_json::Value::Null),
    }
}

fn toml_value_to_json(val: &TomlValue, key: &str) -> Result<serde_json::Value, ConfigError> {
    match val {
        TomlValue::String(s) => Ok(serde_json::Value::String(s.value().clone())),
        TomlValue::Integer(i) => Ok(serde_json::Value::Number((*i.value()).into())),
        TomlValue::Float(f) => serde_json::Number::from_f64(*f.value())
            .map(serde_json::Value::Number)
            .ok_or_else(|| ConfigError::InvalidValue {
                key: key.to_owned(),
                value: f.value().to_string(),
                expected: "finite number",
            }),
        TomlValue::Boolean(b) => Ok(serde_json::Value::Bool(*b.value())),
        TomlValue::Datetime(dt) => Ok(serde_json::Value::String(dt.value().to_string())),
        TomlValue::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for (idx, elem) in arr.iter().enumerate() {
                out.push(toml_value_to_json(elem, &format!("{key}[{idx}]"))?);
            }
            Ok(serde_json::Value::Array(out))
        }
        TomlValue::InlineTable(it) => {
            let mut map = serde_json::Map::new();
            for (k, v) in it.iter() {
                map.insert(k.to_owned(), toml_value_to_json(v, &format!("{key}.{k}"))?);
            }
            Ok(serde_json::Value::Object(map))
        }
    }
}

fn check_u64_range(
    key: &'static str,
    val: i64,
    min: u64,
    max: u64,
    range: &'static str,
) -> Result<u64, ConfigError> {
    if val < 0 {
        return Err(ConfigError::OutOfRange {
            key,
            value: val.to_string(),
            range,
        });
    }
    let u = val as u64;
    if u < min || u > max {
        return Err(ConfigError::OutOfRange {
            key,
            value: val.to_string(),
            range,
        });
    }
    Ok(u)
}

fn get_required_i64(table: &dyn TableLike, key: &str) -> Result<i64, ConfigError> {
    let item = table.get(key).ok_or_else(|| ConfigError::MissingField {
        key: key.to_owned(),
    })?;
    item.as_integer().ok_or_else(|| ConfigError::InvalidType {
        key: key.to_owned(),
        expected: "integer",
    })
}

fn get_opt_i64(
    table: &dyn TableLike,
    key: &str,
    full_key: &str,
) -> Result<Option<i64>, ConfigError> {
    match table.get(key) {
        None | Some(Item::None) => Ok(None),
        Some(item) => item
            .as_integer()
            .map(Some)
            .ok_or_else(|| ConfigError::InvalidType {
                key: full_key.to_owned(),
                expected: "integer",
            }),
    }
}

fn get_opt_f64(
    table: &dyn TableLike,
    key: &str,
    full_key: &str,
) -> Result<Option<f64>, ConfigError> {
    match table.get(key) {
        None | Some(Item::None) => Ok(None),
        Some(item) => {
            if let Some(f) = item.as_float() {
                Ok(Some(f))
            } else if let Some(i) = item.as_integer() {
                Ok(Some(i as f64))
            } else {
                Err(ConfigError::InvalidType {
                    key: full_key.to_owned(),
                    expected: "number",
                })
            }
        }
    }
}

fn get_opt_bool(
    table: &dyn TableLike,
    key: &str,
    full_key: &str,
) -> Result<Option<bool>, ConfigError> {
    match table.get(key) {
        None | Some(Item::None) => Ok(None),
        Some(item) => item
            .as_bool()
            .map(Some)
            .ok_or_else(|| ConfigError::InvalidType {
                key: full_key.to_owned(),
                expected: "boolean",
            }),
    }
}

fn get_opt_str(
    table: &dyn TableLike,
    key: &str,
    full_key: &str,
) -> Result<Option<String>, ConfigError> {
    match table.get(key) {
        None | Some(Item::None) => Ok(None),
        Some(item) => {
            item.as_str()
                .map(|s| Some(s.to_owned()))
                .ok_or_else(|| ConfigError::InvalidType {
                    key: full_key.to_owned(),
                    expected: "string",
                })
        }
    }
}

fn get_opt_str_array(
    table: &dyn TableLike,
    key: &str,
    full_key: &str,
) -> Result<Vec<String>, ConfigError> {
    match table.get(key) {
        None | Some(Item::None) => Ok(Vec::new()),
        Some(item) => {
            let arr = item.as_array().ok_or_else(|| ConfigError::InvalidType {
                key: full_key.to_owned(),
                expected: "array of strings",
            })?;
            let mut out = Vec::with_capacity(arr.len());
            for (idx, v) in arr.iter().enumerate() {
                let s = v.as_str().ok_or_else(|| ConfigError::InvalidType {
                    key: format!("{full_key}[{idx}]"),
                    expected: "string",
                })?;
                out.push(s.to_owned());
            }
            Ok(out)
        }
    }
}

fn get_opt_table<'a>(
    table: &'a dyn TableLike,
    key: &str,
) -> Result<Option<&'a dyn TableLike>, ConfigError> {
    match table.get(key) {
        None | Some(Item::None) => Ok(None),
        Some(item) => item
            .as_table_like()
            .map(Some)
            .ok_or_else(|| ConfigError::InvalidType {
                key: key.to_owned(),
                expected: "table",
            }),
    }
}

#[cfg(test)]
mod timezone_and_person_name_tests {
    use super::*;

    #[test]
    fn soul_timezone_defaults_validates_and_parses_person_name() {
        let def = parse_config_str("version = 1\n", Path::new("m.toml"), Path::new("s.toml"))
            .expect("default config");
        assert_eq!(def.soul.timezone, "UTC");

        let ok = parse_config_str(
            r#"
version = 1
[soul]
timezone = "Asia/Jakarta"

[[person]]
actor_id = "per_owner"
name = "Muqsith"
owner = true
roles = ["owner"]
"#,
            Path::new("m.toml"),
            Path::new("s.toml"),
        )
        .expect("valid timezone and person name");
        assert_eq!(ok.soul.timezone, "Asia/Jakarta");
        assert_eq!(ok.persons.len(), 1);
        assert_eq!(ok.persons[0].name.as_deref(), Some("Muqsith"));

        let err = parse_config_str(
            "version = 1\n[soul]\ntimezone = \"Mars/Olympus\"\n",
            Path::new("m.toml"),
            Path::new("s.toml"),
        )
        .expect_err("invalid timezone must fail");
        match err {
            ConfigError::InvalidValue { key, .. } => assert_eq!(key, "soul.timezone"),
            other => panic!("expected InvalidValue on soul.timezone, got {other:?}"),
        }
    }
}
