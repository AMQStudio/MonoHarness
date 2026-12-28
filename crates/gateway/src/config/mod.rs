//! Versioned `monoharness.toml` configuration, XDG/`MONOHARNESS_HOME`/`--config` resolution,
//! range validation, and `toml_edit` format-preserving updates after backup.

use core::fmt;
use monoharness_reason::model::registry::Price;
use std::collections::BTreeMap;

mod embed;
pub mod mcp;
mod model;
mod people;
mod plugins;
mod valve;

pub use mcp::{McpServerConfig, McpTransport};

use std::path::{Path, PathBuf};

use monoharness_protocol::{ActorId, BodyId, CURRENT_PROTOCOL_VERSION, PlaceId, ProtocolVersion};
use monoharness_reason::ProviderSecrets;
use monoharness_store::{ConfigLoadError, LoadedCoreConfig, load_core_config_or_default};
use monoharness_valve::{ApprovalMode, PlaceAccessRule, RbacConfig, RoleDefinition, RoleTier};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, Item, Table, value};

use crate::cues::{DEFAULT_PROGRESS_NOTE_MS, DEFAULT_WORKING_CUE_MS};
use crate::secrets::{SecretsLoadError, load_provider_secrets, validate_no_inline_secrets_in_toml};

/// Current supported `monoharness.toml` schema version.
pub const CURRENT_CONFIG_VERSION: u32 = 1;

/// The registry beside a configuration that names none.
const MODELS_FILENAME: &str = "models.toml";
/// Canonical config filename.
pub const CONFIG_FILENAME: &str = "monoharness.toml";

/// Canonical secrets filename stored alongside config (never logged).
pub const SECRETS_FILENAME: &str = "secrets.toml";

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
    /// Indicates this extension is built into the MonoHarness binary (not removable/listed).
    pub builtin: bool,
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
            builtin: false,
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
            builtin: false,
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
    /// Optional wall-clock limit for one model call in milliseconds. `0` (the default) means
    /// no total wall-clock limit while keeping the silence/idle cap active (`DEFAULT_SILENCE_TIMEOUT_MS`),
    /// so a call ends when it finishes, fails/goes silent, or the user stops it.
    #[schemars(range(min = 0, max = 600_000), extend("x-subsection" = "Timeouts & Cues"))]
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
            model_timeout_ms: 0,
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
    /// Main model alias (`[model] alias`); resolved through the registry. Empty = unset.
    pub model: String,
    pub daily_token_budget: Option<u64>,
    pub max_output_tokens: Option<u32>,
    pub output_limits: monoharness_reason::OutputLimitProfile,
    pub output_limit_param: String,
    pub extra_headers: Vec<(String, String)>,
    pub usage_paths: monoharness_reason::UsageFieldPaths,
    pub temperature: Option<f32>,
    /// Optional explicit reasoning effort override (`low`, `medium`, `high`, `max`).
    /// `None` (`"auto"`) leaves the provider default.
    pub reasoning_effort: Option<monoharness_reason::ReasoningEffort>,
    /// `[model.purposes.<purpose>]` alias overrides keyed by purpose (`reason`, `classify`,
    /// `consolidate`). Empty by default: every purpose uses the `[model] alias`.
    pub purposes: BTreeMap<String, PurposeModelConfig>,
    /// User-entered `[model.prices."<alias>"]`, keyed by model alias.
    pub prices: BTreeMap<String, Price>,
}

/// `[registry]`: location of the provider/model registry (`models.toml`, the single source of
/// providers, aliases and routes) plus the failover policy shared by every alias.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RegistryConfig {
    /// Registry file, resolved against the config directory. A loaded configuration that names
    /// none uses `models.toml` beside it; `None` = the gateway serves only an injected provider.
    pub path: Option<PathBuf>,
    /// `[registry.fallback]` breaker and retry policy for route failover within one alias.
    pub fallback: ModelFallbackConfig,
}

/// Route-failover and circuit-breaker configuration (`[registry.fallback]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFallbackConfig {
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
            failure_threshold: 3,
            cooldown_secs: 60,
            backoff_base_ms: 500,
            max_retries: 2,
        }
    }
}

/// `[model.purposes.<purpose>]`: the model alias serving that purpose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurposeModelConfig {
    pub model: String,
}

impl ModelConfig {}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            model: String::new(),
            daily_token_budget: None,
            max_output_tokens: None,
            output_limits: monoharness_reason::OutputLimitProfile::default(),
            output_limit_param: monoharness_reason::DEFAULT_OUTPUT_LIMIT_PARAM.to_owned(),
            extra_headers: Vec::new(),
            usage_paths: monoharness_reason::UsageFieldPaths::default(),
            temperature: None,
            reasoning_effort: None,
            purposes: BTreeMap::new(),
            prices: BTreeMap::new(),
        }
    }
}

/// Soul identity, deterministic PRNG seed, and optional prior file path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct SoulConfig {
    /// # Soul Name
    /// Persistent display name used by the agent.
    #[schemars(extend("x-subsection" = "All assistants", "x-tier" = "primary", "x-apply" = "live"))]
    pub name: String,
    /// # Notice Language
    /// Language for gateway-generated user notices (en or id).
    #[schemars(extend(
        "x-subsection" = "All assistants",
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
    #[schemars(extend("x-subsection" = "All assistants", "x-tier" = "primary", "x-apply" = "live"))]
    pub timezone: String,
    /// # Deterministic Seed
    /// Deterministic PRNG seed for replay.
    #[schemars(range(min = 0, max = i64::MAX), extend("x-subsection" = "All assistants"))]
    pub seed: u64,
    /// # Core Config File
    /// Optional CoreConfig JSON file overriding built-in core parameters.
    #[schemars(extend("x-subsection" = "All assistants", "x-path" = "exists"))]
    pub core_config: Option<PathBuf>,
    /// # Custom Instructions
    /// Optional system instructions applied to the default soul's turns.
    #[schemars(extend("x-subsection" = "All assistants", "x-tier" = "primary", "x-apply" = "live"))]
    pub instructions: Option<String>,
}

/// The name of the assistant that is there from the start.
pub const DEFAULT_SOUL_NAME: &str = "Mono";

impl Default for SoulConfig {
    fn default() -> Self {
        Self {
            name: DEFAULT_SOUL_NAME.to_owned(),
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
    /// # Answer Everyone
    /// Whether assistants also answer people you have not added, in connected apps such as WhatsApp. Off, their messages are kept but not answered.
    #[schemars(extend("x-subsection" = "Enforcement", "x-tier" = "primary", "x-apply" = "live"))]
    pub answer_everyone: bool,
    /// # Never Answer
    /// People and groups that you answer yourself: phone numbers, the names they write under, or the full name of a group.
    #[schemars(extend("x-subsection" = "Enforcement", "x-tier" = "primary", "x-apply" = "live"))]
    pub never_answer: Vec<String>,
    /// # Always Answer
    /// While not everyone is answered: people and groups that are answered nevertheless. Phone numbers, the names they write under, or the full name of a group.
    #[schemars(extend("x-subsection" = "Enforcement", "x-tier" = "primary", "x-apply" = "live"))]
    pub always_answer: Vec<String>,
    /// # Guest In
    /// Groups of other people where the assistant joins in without being called: it answers what it knows when nobody else does, and stays silent otherwise. The full names of the groups.
    #[schemars(extend("x-subsection" = "Enforcement", "x-apply" = "live"))]
    pub guest_in: Vec<String>,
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
    /// # Owner Takeover Minutes
    /// Minutes the assistant steps back when the owner replies or takes over a connected-app chat.
    #[schemars(range(min = 1, max = 1_440), extend("x-subsection" = "Enforcement", "x-apply" = "live"))]
    pub owner_takeover_minutes: u32,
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

    /// Everybody who is answered although the owner did not add them, also where the assistant is
    /// only a guest.
    #[must_use]
    pub fn answered(&self) -> Vec<String> {
        [self.always_answer.as_slice(), &self.guest_in].concat()
    }

    /// The quiet time as set, with the usual one for what is not.
    #[must_use]
    pub fn quiet_window(&self) -> monoharness_valve::QuietWindow {
        let usual = monoharness_valve::QuietWindow::default();
        let at = |set: &Option<String>| parse_quiet_time(set.as_deref()?).ok();
        monoharness_valve::QuietWindow {
            start: at(&self.quiet_hours_start).unwrap_or(usual.start),
            end: at(&self.quiet_hours_end).unwrap_or(usual.end),
        }
    }
}

/// Parses `"22"`, `"22:00"` or `"06:30"` into minutes after midnight.
pub(crate) fn parse_quiet_time(raw: &str) -> Result<u16, String> {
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
    let mut min: u8 = 0;
    if let Some(m) = m_str {
        min = m
            .parse()
            .map_err(|_| format!("invalid minute in '{trimmed}' (expected HH:MM)"))?;
        if min > 59 {
            return Err(format!(
                "minute out of range in '{trimmed}' (expected 00..=59)"
            ));
        }
    }
    Ok(u16::from(hour) * 60 + u16::from(min))
}

impl Default for ValveSectionConfig {
    fn default() -> Self {
        let toggles = ValveRuleToggles::default();
        Self {
            mode: "enforcing".to_owned(),
            max_chain_wakes: 8,
            answer_everyone: false,
            never_answer: Vec::new(),
            always_answer: Vec::new(),
            guest_in: Vec::new(),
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
            owner_takeover_minutes: monoharness_valve::DEFAULT_OWNER_TAKEOVER_MINUTES,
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
    /// What this person may ask the assistant; without it they are not limited.
    pub limits: Option<PersonLimits>,
}

/// What the owner lets somebody else do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonLimits {
    /// In the owner's words, for the assistant that answers this person.
    pub may: String,
    /// The owner's things the assistant may look at for this person.
    pub sees: Vec<monoharness_valve::Share>,
}

impl PersonLimits {
    /// The owner took back what this person could ask. It holds in a group that may ask it, too.
    #[must_use]
    pub fn is_nothing(&self) -> bool {
        self.may.trim().is_empty() && self.sees.is_empty()
    }
}

/// Body id of an account that is a phone number, whatever app it writes from.
pub const ANY_APP: &str = "*";

/// Body id of an account that is a group: its account id is the place, and it counts for everybody
/// who writes there.
pub const GROUP: &str = "group";

/// Added to the actor id of a person with limits who writes in a group. Others read along there, so
/// the person is not shown what is for them alone.
pub const AMONG_OTHERS: &str = "@group";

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

/// Channel routing and participation defaults in `[channels]`.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct ChannelsConfig {
    /// # Channel Director
    /// Model used to choose who answers in a group channel: `auto` uses the cheapest connected model, `off` disables it, or set a model id.
    #[schemars(extend("x-subsection" = "Channels", "x-tier" = "primary", "x-apply" = "live"))]
    pub director: String,
    /// # Exchange Answer Limit
    /// Maximum replies in one assistant-to-assistant exchange before the main assistant summarizes.
    #[schemars(extend("x-subsection" = "Channels", "x-tier" = "advanced", "x-apply" = "live"))]
    pub exchange_max_answers: u32,
    /// # Exchange Cost Share
    /// Share of an assistant's daily budget one assistant-to-assistant exchange may spend before summarizing.
    #[schemars(extend("x-subsection" = "Channels", "x-tier" = "advanced", "x-apply" = "live"))]
    pub exchange_cost_share: f64,
    /// # Channel Timing Pause (ms)
    /// Quiet time in milliseconds after a message before the channel timing check decides whether an assistant should speak.
    #[schemars(extend("x-subsection" = "Channels", "x-tier" = "advanced", "x-apply" = "live"))]
    pub timing_pause_ms: u64,
}

impl Default for ChannelsConfig {
    fn default() -> Self {
        Self {
            director: "auto".to_owned(),
            exchange_max_answers: 12,
            exchange_cost_share: 0.25,
            timing_pause_ms: 20_000,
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
    /// # EmbeddingGemma 2
    /// EmbeddingGemma 2 on this computer, fetched once (220 MB)
    #[serde(rename = "embeddinggemma2")]
    EmbeddingGemma2,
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
            Self::EmbeddingGemma2 => "embeddinggemma2",
            Self::Hash => "hash",
            Self::EmbeddingGemma2Http => "embeddinggemma2_http",
            Self::EmbeddingGemma2Stdio => "embeddinggemma2_stdio",
            Self::EmbeddingGemma2Remote => "embeddinggemma2_remote",
            Self::OpenAiCompatible => "openai_compatible",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "embeddinggemma2" => Some(Self::EmbeddingGemma2),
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
    /// Folder with the files of the local model; empty for the usual one, which is filled by itself.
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
            backend: EmbedBackendKind::EmbeddingGemma2,
            model_ver: monoharness_reason::EMBEDDING_GEMMA_2_VER.to_owned(),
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
    pub plugin_catalog_url: String,
    pub soul: SoulConfig,
    pub runtime: RuntimeConfig,
    pub model: ModelConfig,
    pub embed: EmbedConfig,
    pub valve: ValveSectionConfig,
    pub identity: IdentityConfig,
    pub web: WebConfig,
    pub channels: ChannelsConfig,
    pub persons: Vec<PersonMappingConfig>,
    pub bodies: Vec<BodyPluginConfig>,
    pub plugins: Vec<PluginConfig>,
    pub mcp_servers: Vec<McpServerConfig>,
    pub rbac: Option<RbacConfig>,
    pub registry: RegistryConfig,
}

/// The config sections the valve policy, its snapshot and the command context are built from.
#[derive(Debug, Clone, Copy)]
pub struct PolicySections<'a> {
    pub valve: &'a ValveSectionConfig,
    pub rbac: &'a Option<RbacConfig>,
    pub persons: &'a [PersonMappingConfig],
    pub soul: &'a SoulConfig,
    /// `[model] daily_token_budget`.
    pub daily_token_budget: Option<u64>,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            version: CURRENT_CONFIG_VERSION,
            protocol_version: CURRENT_PROTOCOL_VERSION,
            data_dir: None,
            plugin_catalog_url: String::new(),
            soul: SoulConfig::default(),
            runtime: RuntimeConfig::default(),
            model: ModelConfig::default(),
            embed: EmbedConfig::default(),
            valve: ValveSectionConfig::default(),
            identity: IdentityConfig::default(),
            web: WebConfig::default(),
            channels: ChannelsConfig::default(),
            persons: Vec::new(),
            bodies: Vec::new(),
            plugins: Vec::new(),
            mcp_servers: Vec::new(),
            rbac: None,
            registry: RegistryConfig::default(),
        }
    }
}

impl GatewayConfig {
    /// What a new installation starts with: assistants do what they are asked without a question
    /// at each step, and risky steps that come from other people or from pages stay blocked.
    #[must_use]
    pub fn for_new_installation() -> Self {
        let mut config = Self::default();
        config.valve.mode = "partial".to_owned();
        config.valve.pending_approval = false;
        config
    }

    /// The sections the valve policy and the command context read.
    #[must_use]
    pub fn policy_sections(&self) -> PolicySections<'_> {
        PolicySections {
            valve: &self.valve,
            rbac: &self.rbac,
            persons: &self.persons,
            soul: &self.soul,
            daily_token_budget: self.model.daily_token_budget,
        }
    }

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
                    "alias": entry.map(|p| p.model.as_str()),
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
                        "input_per_mtok": p.input,
                        "output_per_mtok": p.output,
                    }),
                )
            })
            .collect();
        serde_json::json!({
            "version": self.version,
            "data_dir": self.data_dir.as_ref().map(|p| p.display().to_string()),
            "plugin_catalog_url": self.plugin_catalog_url,
            "soul": self.soul,
            "runtime": self.runtime,
            "valve": self.valve,
            "embed": self.embed,
            "identity": self.identity,
            "web": self.web,
            "channels": self.channels,
            "roles": {
                "fallback": self.rbac.as_ref().and_then(|r| r.fallback_role.as_deref()),
            },
            "model": {
                "alias": self.model.model,
                "daily_token_budget": self.model.daily_token_budget,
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
            },
            "registry": {
                "path": self.registry.path.as_ref().map(|p| p.display().to_string()),
                "fallback": {
                    "failure_threshold": self.registry.fallback.failure_threshold,
                    "cooldown_secs": self.registry.fallback.cooldown_secs,
                    "backoff_base_ms": self.registry.fallback.backoff_base_ms,
                    "max_retries": self.registry.fallback.max_retries,
                },
            },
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
        loaded.config.daily_budget_limit = self.model.daily_token_budget.unwrap_or(0) as f64;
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
}

impl LoadedGatewayEnv {
    /// Verifies that the environment is ready to start the Gateway: first run wrote a default
    /// config, no `[registry] path` is configured, or the registry fails validation (unknown
    /// provider, missing key env, redefined alias).
    pub fn ensure_startup_ready(&self) -> Result<(), ConfigError> {
        if self.created_default {
            return Err(ConfigError::FirstRunCreated {
                config_path: self.paths.config_path.display().to_string(),
                secrets_path: self.paths.secrets_path.display().to_string(),
            });
        }
        match crate::model_registry::load_registry(&self.config.registry, &self.secrets) {
            // Also a registry without a chosen model cannot answer: the web interface then starts
            // without one, so that the person can choose it there.
            Ok(Some(_)) => crate::provider::build_model_routes(&self.config, &self.secrets, None)
                .map(|_| ())
                .map_err(|e| ConfigError::Registry(e.detail)),
            Ok(None) => Err(ConfigError::MissingRegistry {
                config_path: self.paths.config_path.display().to_string(),
            }),
            Err(e) => Err(ConfigError::Registry(e.to_string())),
        }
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
    MissingRegistry {
        config_path: String,
    },
    /// A key from the removed pre-registry model/provider format (no migration exists).
    RemovedKey {
        key: String,
        replacement: &'static str,
    },
    Registry(String),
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
            Self::MissingRegistry { config_path } => write!(
                f,
                "no model registry configured in '{config_path}': set [registry] path to a models.toml \
                 (see docs/model-registry.md) and [model] alias to one of its aliases"
            ),
            Self::RemovedKey { key, replacement } => write!(
                f,
                "config key '{key}' was removed with the model registry: {replacement} \
                 (no migration; see docs/model-registry.md)"
            ),
            Self::Registry(detail) => write!(f, "model registry rejected: {detail}"),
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

/// Initial empty `models.toml` written on first run when no registry file exists yet.
pub const DEFAULT_MODELS_TOML: &str = "\
# MonoHarness model registry (models.toml)
# Add providers and model aliases here or from Settings -> Models in the WebUI.
# API keys belong in secrets.toml ([providers.<id>] api_key) or environment variables.
schema = 1

[providers]

[models]
";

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

    if let Some(reg_path) = &cfg.registry.path {
        let mut registry = Table::new();
        registry["path"] = value(reg_path.display().to_string());
        doc["registry"] = Item::Table(registry);
    }

    let mut model = Table::new();
    if !cfg.model.model.is_empty() {
        model["alias"] = value(cfg.model.model.clone());
    }
    if let Some(budget) = cfg.model.daily_token_budget {
        model["daily_token_budget"] = value(budget as i64);
    }
    doc["model"] = Item::Table(model);

    let mut valve = Table::new();
    valve["mode"] = value(cfg.valve.mode.clone());
    valve["max_chain_wakes"] = value(i64::from(cfg.valve.max_chain_wakes));
    valve["answer_everyone"] = value(cfg.valve.answer_everyone);
    valve["pending_approval"] = value(cfg.valve.pending_approval);
    valve["owner_takeover_minutes"] = value(i64::from(cfg.valve.owner_takeover_minutes));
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
    parse_config_str(&doc.to_string(), path, secrets_path)?;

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
    let config = if paths.config_path.exists() {
        load_config_file(&paths.config_path, &paths.secrets_path)?
    } else {
        let mut default_cfg = GatewayConfig::for_new_installation();
        let config_dir = paths
            .config_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let models_path = own_models_file(config_dir)?;
        default_cfg.registry.path = Some(PathBuf::from(MODELS_FILENAME));
        write_default_config(&paths.config_path, &default_cfg)?;
        default_cfg.registry.path = Some(models_path);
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
    })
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
    let mut config = parse_config_str(&raw, config_path, secrets_path)?;
    let dir = config_path.parent().unwrap_or_else(|| Path::new(""));
    if config.registry.path.is_none()
        && (config.model.model.is_empty() || dir.join(MODELS_FILENAME).exists())
    {
        config.registry.path = Some(own_models_file(dir)?);
    }
    Ok(config)
}

/// `models.toml` beside the configuration, written with no accounts when it is not there. A
/// configuration that names neither a registry nor a model uses it, so an account can be connected.
fn own_models_file(config_dir: &Path) -> Result<PathBuf, ConfigError> {
    let path = config_dir.join(MODELS_FILENAME);
    if !path.exists() {
        let failed = |e: std::io::Error| ConfigError::Io {
            path: path.display().to_string(),
            detail: e.to_string(),
        };
        std::fs::create_dir_all(config_dir).map_err(failed)?;
        std::fs::write(&path, DEFAULT_MODELS_TOML).map_err(failed)?;
    }
    Ok(path)
}

/// Parses and validates `monoharness.toml` text, rejecting inline secrets, newer versions, and
/// out-of-range values while tolerating unknown keys.
pub fn parse_config_str(
    raw: &str,
    config_path: &Path,
    secrets_path: &Path,
) -> Result<GatewayConfig, ConfigError> {
    let parse_error = |e: &dyn fmt::Display| ConfigError::Parse {
        path: config_path.display().to_string(),
        detail: e.to_string(),
    };
    let doc = toml_edit::Document::parse(raw.to_owned()).map_err(|e| parse_error(&e))?;
    let doc_mut = doc.clone().into_mut();
    validate_no_inline_secrets_in_toml(&doc_mut, config_path, secrets_path)?;
    let raw_cfg = toml_edit::de::from_document(doc).map_err(|e| parse_error(&e))?;
    let mut cfg = validate_config(raw_cfg, doc_mut.as_table())?;
    if let (Some(path), Some(dir)) = (
        cfg.registry.path.as_mut().filter(|p| p.is_relative()),
        config_path.parent().filter(|d| !d.as_os_str().is_empty()),
    ) {
        *path = dir.join(&*path);
    }
    Ok(cfg)
}

/// `monoharness.toml` as written, before validation. Unknown keys are ignored.
#[derive(Deserialize)]
struct RawConfig {
    version: Option<i64>,
    data_dir: Option<String>,
    plugin_catalog_url: Option<String>,
    soul: Option<RawSoul>,
    runtime: Option<RawRuntime>,
    models: Removed,
    providers: Removed,
    model: Option<model::RawModel>,
    registry: Option<model::RawRegistry>,
    valve: Option<valve::RawValve>,
    bodies: Option<Vec<plugins::RawBody>>,
    plugins: Option<Entries<plugins::RawPlugin>>,
    mcp_servers: Option<Entries<mcp::RawMcpServer>>,
    embed: Option<embed::RawEmbed>,
    identity: Option<people::RawIdentity>,
    person: Option<Vec<people::RawPerson>>,
    web: Option<RawWeb>,
    channels: Option<RawChannels>,
    roles: Option<valve::RawRoles>,
    places: Option<Entries<valve::RawPlace>>,
    permission_bases: Option<Entries<String>>,
}

#[derive(Deserialize)]
#[serde(expecting = "a table")]
struct RawSoul {
    name: Option<String>,
    language: Option<String>,
    timezone: Option<String>,
    seed: Option<i64>,
    core_config: Option<String>,
    instructions: Option<String>,
}

#[derive(Deserialize)]
#[serde(expecting = "a table")]
struct RawRuntime {
    hook_timeout_ms: Option<i64>,
    action_timeout_ms: Option<i64>,
    model_timeout_ms: Option<i64>,
    model_max_retries: Option<i64>,
    working_cue_ms: Option<i64>,
    progress_note_ms: Option<i64>,
    body_shutdown_grace_ms: Option<i64>,
    burst_debounce_ms: Option<i64>,
    burst_max_wait_ms: Option<i64>,
}

#[derive(Deserialize)]
#[serde(expecting = "a table")]
struct RawWeb {
    dictation: Option<bool>,
}

#[derive(Deserialize)]
#[serde(expecting = "a table")]
struct RawChannels {
    director: Option<String>,
    exchange_max_answers: Option<i64>,
    exchange_cost_share: Option<f64>,
    timing_pause_ms: Option<i64>,
}

fn check_version(version: Option<i64>) -> Result<(), ConfigError> {
    let found = version.ok_or_else(|| ConfigError::MissingField {
        key: "version".to_owned(),
    })?;
    if found != i64::from(CURRENT_CONFIG_VERSION) {
        return Err(ConfigError::UnsupportedVersion {
            found: u32::try_from(found).unwrap_or(if found < 0 { 0 } else { u32::MAX }),
            supported: CURRENT_CONFIG_VERSION,
        });
    }
    Ok(())
}

/// Checks every value of a read document and builds the config. `root` is the same document,
/// for the few checks that depend on how a value is written rather than on the value.
fn validate_config(raw: RawConfig, root: &Table) -> Result<GatewayConfig, ConfigError> {
    check_version(raw.version)?;
    let mut cfg = GatewayConfig::default();

    if let Some(data_dir) = raw.data_dir {
        if data_dir.trim().is_empty() {
            return Err(ConfigError::InvalidValue {
                key: "data_dir".to_owned(),
                value: data_dir,
                expected: "non-empty directory path",
            });
        }
        cfg.data_dir = Some(PathBuf::from(data_dir));
    }
    if let Some(url) = raw.plugin_catalog_url {
        let trimmed = url.trim();
        if !trimmed.is_empty()
            && let Err(err) = crate::marketplace::validate_catalog_url(trimmed)
        {
            return Err(ConfigError::InvalidValue {
                key: "plugin_catalog_url".to_owned(),
                value: url,
                expected: match err {
                    crate::marketplace::MarketplaceError::InvalidUrl(_) => {
                        "https:// URL (or http:// loopback URL)"
                    }
                    _ => "valid catalog URL",
                },
            });
        }
        cfg.plugin_catalog_url = trimmed.to_owned();
    }
    if let Some(soul) = raw.soul {
        validate_soul(soul, &mut cfg.soul)?;
    }
    if let Some(runtime) = raw.runtime {
        validate_runtime(runtime, &mut cfg.runtime)?;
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

    model::validate_model_sections(raw.models, raw.providers, raw.model, raw.registry, &mut cfg)?;
    if let Some(valve) = raw.valve {
        valve::validate_valve(valve, &mut cfg.valve)?;
    }
    plugins::validate_bodies_and_plugins(raw.bodies, raw.plugins, root, &mut cfg)?;
    mcp::validate_mcp_servers(raw.mcp_servers, &mut cfg)?;
    if let Some(embed) = raw.embed {
        embed::validate_embed(embed, &mut cfg.embed)?;
    }
    people::validate_identity_and_people(raw.identity, raw.person, root, &mut cfg)?;
    if let Some(dictation) = raw.web.and_then(|web| web.dictation) {
        cfg.web.dictation = dictation;
    }
    if let Some(ch) = raw.channels {
        if let Some(director) = ch.director {
            let trimmed = director.trim();
            if !trimmed.is_empty() {
                cfg.channels.director = trimmed.to_owned();
            }
        }
        if let Some(max_i64) = ch.exchange_max_answers {
            cfg.channels.exchange_max_answers = u32::try_from(max_i64)
                .ok()
                .filter(|&v| v > 0)
                .ok_or_else(|| ConfigError::OutOfRange {
                    key: "channels.exchange_max_answers",
                    value: max_i64.to_string(),
                    range: "1..=4294967295",
                })?;
        }
        if let Some(share) = ch.exchange_cost_share {
            if !share.is_finite() || share <= 0.0 || share > 1.0 {
                return Err(ConfigError::OutOfRange {
                    key: "channels.exchange_cost_share",
                    value: share.to_string(),
                    range: "(0.0, 1.0]",
                });
            }
            cfg.channels.exchange_cost_share = share;
        }
        if let Some(pause_i64) = ch.timing_pause_ms {
            cfg.channels.timing_pause_ms = u64::try_from(pause_i64)
                .ok()
                .filter(|&v| v > 0)
                .ok_or_else(|| ConfigError::OutOfRange {
                    key: "channels.timing_pause_ms",
                    value: pause_i64.to_string(),
                    range: "1..=9223372036854775807",
                })?;
        }
    }
    valve::validate_rbac(raw.roles, raw.places, raw.permission_bases, root, &mut cfg)?;

    Ok(cfg)
}

fn validate_soul(raw: RawSoul, soul: &mut SoulConfig) -> Result<(), ConfigError> {
    if let Some(name) = raw.name {
        if name.trim().is_empty() {
            return Err(ConfigError::InvalidValue {
                key: "soul.name".to_owned(),
                value: name,
                expected: "non-empty string",
            });
        }
        soul.name = name;
    }
    if let Some(lang) = raw.language {
        let normalized = crate::notices::normalize_soul_language(&lang).ok_or_else(|| {
            ConfigError::InvalidValue {
                key: "soul.language".to_owned(),
                value: lang,
                expected: "'en' or 'id'",
            }
        })?;
        soul.language = normalized.to_owned();
    }
    if let Some(tz) = raw.timezone {
        let tz_trim = tz.trim();
        if tz_trim.is_empty() || jiff::tz::TimeZone::get(tz_trim).is_err() {
            return Err(ConfigError::InvalidValue {
                key: "soul.timezone".to_owned(),
                value: tz,
                expected: "valid IANA timezone name (e.g. 'UTC', 'Asia/Jakarta')",
            });
        }
        soul.timezone = tz_trim.to_owned();
    }
    if let Some(seed_i64) = raw.seed {
        soul.seed = u64::try_from(seed_i64).map_err(|_| ConfigError::OutOfRange {
            key: "soul.seed",
            value: seed_i64.to_string(),
            range: "0..=9223372036854775807",
        })?;
    }
    if let Some(cfg_str) = raw.core_config {
        if cfg_str.trim().is_empty() {
            return Err(ConfigError::InvalidValue {
                key: "soul.core_config".to_owned(),
                value: cfg_str,
                expected: "non-empty CoreConfig JSON file path",
            });
        }
        soul.core_config = Some(PathBuf::from(cfg_str));
    }
    if let Some(instr) = raw.instructions {
        let trimmed = instr.trim();
        soul.instructions = (!trimmed.is_empty()).then_some(instr);
    }
    Ok(())
}

fn validate_runtime(raw: RawRuntime, rt: &mut RuntimeConfig) -> Result<(), ConfigError> {
    if let Some(v) = raw.hook_timeout_ms {
        rt.hook_timeout_ms = check_u64_range("runtime.hook_timeout_ms", v, 1, 60_000, "1..=60000")?;
    }
    if let Some(v) = raw.action_timeout_ms {
        rt.action_timeout_ms =
            check_u64_range("runtime.action_timeout_ms", v, 1, 600_000, "1..=600000")?;
    }
    if let Some(v) = raw.model_timeout_ms {
        rt.model_timeout_ms =
            check_u64_range("runtime.model_timeout_ms", v, 0, 600_000, "0..=600000")?;
    }
    if let Some(v) = raw.model_max_retries {
        rt.model_max_retries =
            check_u64_range("runtime.model_max_retries", v, 0, 10, "0..=10")? as u32;
    }
    if let Some(v) = raw.working_cue_ms {
        rt.working_cue_ms = check_u64_range("runtime.working_cue_ms", v, 1, 60_000, "1..=60000")?;
    }
    if let Some(v) = raw.progress_note_ms {
        rt.progress_note_ms =
            check_u64_range("runtime.progress_note_ms", v, 1, 600_000, "1..=600000")?;
    }
    if let Some(v) = raw.body_shutdown_grace_ms {
        rt.body_shutdown_grace_ms =
            check_u64_range("runtime.body_shutdown_grace_ms", v, 1, 60_000, "1..=60000")?;
    }
    if let Some(v) = raw.burst_debounce_ms {
        rt.burst_debounce_ms =
            check_u64_range("runtime.burst_debounce_ms", v, 0, 10_000, "0..=10000")?;
    }
    if let Some(v) = raw.burst_max_wait_ms {
        rt.burst_max_wait_ms =
            check_u64_range("runtime.burst_max_wait_ms", v, 0, 30_000, "0..=30000")?;
    }
    Ok(())
}

/// A key of a removed config format: only whether it is present is read.
type Removed = Option<serde::de::IgnoredAny>;

/// A TOML table read as `(key, value)` pairs in the order they are written.
struct Entries<T>(Vec<(String, T)>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Entries<T> {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct EntriesVisitor<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for EntriesVisitor<T> {
            type Value = Entries<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a table")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Entries<T>, A::Error> {
                let mut out = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    out.push(entry);
                }
                Ok(Entries(out))
            }
        }
        de.deserialize_map(EntriesVisitor(std::marker::PhantomData))
    }
}

/// A value that is only read on some paths: a wrong type is an error when it is read, not before.
#[derive(Deserialize)]
#[serde(untagged)]
enum Lazy<T> {
    Value(T),
    Other(serde::de::IgnoredAny),
}

impl<T> Lazy<T> {
    fn read(self, key: String, expected: &'static str) -> Result<T, ConfigError> {
        match self {
            Self::Value(v) => Ok(v),
            Self::Other(_) => Err(ConfigError::InvalidType { key, expected }),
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
