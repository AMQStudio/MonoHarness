//! Declarative single-source-of-truth configuration schema registry for `monoagens.toml`
//! and `secrets.toml`, consumed by Gateway (`config.schema` RPC + `ReloadReport::restart_required`),
//! TUI (`/settings`), and downstream tooling.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::{EmbedBackendKind, GatewayConfig};
use crate::plugin_presets::{PluginPreset, all_plugin_presets};

/// Wire schema version returned by `config.schema`.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// Complete versioned configuration schema payload exposed by `config.schema`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigSchema {
    pub version: u32,
    pub sections: Vec<SectionDescriptor>,
    pub settings: Vec<SettingDescriptor>,
    pub exclusions: Vec<ExcludedSetting>,
    pub plugin_presets: Vec<PluginPreset>,
}

/// Top-level logical section metadata and canonical ordering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SectionDescriptor {
    pub id: String,
    pub label: String,
    pub description: String,
}

/// Single enum option for [`SettingKind::Enum`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnumOption {
    pub value: String,
    pub label: String,
    pub description: String,
}

/// Value type and validation metadata for a configuration key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SettingKind {
    Bool,
    Enum {
        options: Vec<EnumOption>,
    },
    Number {
        min: f64,
        max: f64,
        is_float: bool,
    },
    Text,
    Path {
        #[serde(default)]
        must_exist: bool,
    },
    List,
    Map,
    Secret {
        section: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env_hint: Option<String>,
    },
}

/// UX visibility tier for `/settings` and configuration explorers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingTier {
    /// Everyday user-facing control visible by default.
    Primary,
    /// Technical/tuning knob hidden behind "Show Advanced" or search.
    Advanced,
}

/// Whether modifying a setting takes effect immediately or requires a gateway restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyMode {
    Live,
    RestartRequired,
}

impl ApplyMode {
    /// Human-readable badge string rendered in UI rows and contextual footers.
    #[must_use]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Live => "[Live]",
            Self::RestartRequired => "[Restart required]",
        }
    }

    /// Returns `true` when changes require restarting the gateway process.
    #[must_use]
    pub const fn is_restart_required(self) -> bool {
        matches!(self, Self::RestartRequired)
    }
}

/// Declarative descriptor for one configuration or secret key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingDescriptor {
    pub key: String,
    pub label: String,
    pub description: String,
    pub section: String,
    pub subsection: String,
    pub kind: SettingKind,
    pub tier: SettingTier,
    pub apply_mode: ApplyMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<Value>,
    #[serde(default)]
    pub optional: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_by_view: Option<String>,
    /// Whether changing this setting via the agent concierge requires mandatory out-of-band
    /// Owner Approval (`PendingApproval`) in Valve.
    #[serde(default)]
    pub security_sensitive: bool,
}

/// Configuration or secret key intentionally excluded from generic settings editing, with rationale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcludedSetting {
    pub key: String,
    pub reason: String,
}

fn opt(value: &str, label: &str, description: &str) -> EnumOption {
    EnumOption {
        value: value.to_owned(),
        label: label.to_owned(),
        description: description.to_owned(),
    }
}

fn sec(id: &str, label: &str, description: &str) -> SectionDescriptor {
    SectionDescriptor {
        id: id.to_owned(),
        label: label.to_owned(),
        description: description.to_owned(),
    }
}

fn excl(key: &str, reason: &str) -> ExcludedSetting {
    ExcludedSetting {
        key: key.to_owned(),
        reason: reason.to_owned(),
    }
}

#[allow(clippy::too_many_arguments)]
fn setting(
    key: &str,
    label: &str,
    description: &str,
    section: &str,
    subsection: &str,
    kind: SettingKind,
    tier: SettingTier,
    apply_mode: ApplyMode,
    default_value: Option<Value>,
    optional: bool,
    managed_by_view: Option<&str>,
) -> SettingDescriptor {
    SettingDescriptor {
        key: key.to_owned(),
        label: label.to_owned(),
        description: description.to_owned(),
        section: section.to_owned(),
        subsection: subsection.to_owned(),
        kind,
        tier,
        apply_mode,
        default_value,
        optional,
        managed_by_view: managed_by_view.map(str::to_owned),
        security_sensitive: monoagens_valve::is_security_sensitive_config_key(key),
    }
}

/// Builds the complete canonical Gateway configuration schema.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn config_schema() -> ConfigSchema {
    let d = GatewayConfig::default();

    let sections = vec![
        sec(
            "soul",
            "Soul & Brain",
            "Soul identity, notice language, timezone, and neural core settings.",
        ),
        sec(
            "model",
            "Model",
            "Active provider, model selection, daily token budget, and sampling/usage options.",
        ),
        sec(
            "valve",
            "Valve",
            "Safety enforcement mode, guest access, and per-rule Valve toggles.",
        ),
        sec(
            "rbac",
            "RBAC",
            "Fallback role, role definitions, per-place narrowing, and capability permission tiers.",
        ),
        sec(
            "people",
            "People",
            "Known people, owner identity, role assignments, and linked platform accounts.",
        ),
        sec(
            "providers",
            "Providers & Secrets",
            "Model provider accounts, custom provider endpoints, and isolated secrets.",
        ),
        sec(
            "plugins",
            "Plugins",
            "Supervised adapter and capability plugins.",
        ),
        sec(
            "runtime",
            "Runtime",
            "Hook, action, and model timeouts, lifecycle cues, burst batching, and storage.",
        ),
        sec(
            "embeddings",
            "Embeddings",
            "Pre-queue embedding backend, model version, dimensions, and sidecar parameters.",
        ),
        sec(
            "identity",
            "Identity Linking",
            "Cross-body account-link challenge lifetime and attempt limits.",
        ),
    ];

    let mut settings = Vec::with_capacity(96);

    // ---- Soul ----
    settings.extend([
        setting(
            "soul.name",
            "Soul Name",
            "Persistent display name used by the agent.",
            "soul",
            "Soul Identity",
            SettingKind::Text,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(d.soul.name)),
            false,
            None,
        ),
        setting(
            "soul.language",
            "Notice Language",
            "Language for gateway-generated user notices (en or id).",
            "soul",
            "Soul Identity",
            SettingKind::Enum {
                options: vec![
                    opt("en", "English", "English gateway notices (default)"),
                    opt("id", "Bahasa Indonesia", "Bahasa Indonesia gateway notices"),
                ],
            },
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(d.soul.language)),
            false,
            None,
        ),
        setting(
            "soul.timezone",
            "Soul Timezone",
            "IANA timezone for prompt local times and Valve quiet hours (e.g. UTC, Asia/Jakarta).",
            "soul",
            "Soul Identity",
            SettingKind::Text,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(d.soul.timezone)),
            false,
            None,
        ),
        setting(
            "soul.seed",
            "Deterministic Seed",
            "Deterministic PRNG seed for the neural core.",
            "soul",
            "Soul Identity",
            SettingKind::Number {
                min: 0.0,
                max: i64::MAX as f64,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(d.soul.seed)),
            false,
            None,
        ),
        setting(
            "soul.core_config",
            "Core Config File",
            "Optional CoreConfig JSON file overriding built-in core parameters.",
            "soul",
            "Neural Core",
            SettingKind::Path { must_exist: true },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            None,
            true,
            None,
        ),
        setting(
            "soul.model_path",
            "Neural Weights Path",
            "Optional .safetensors neural gate weights file path.",
            "soul",
            "Neural Core",
            SettingKind::Path { must_exist: true },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            None,
            true,
            None,
        ),
        setting(
            "soul.expected_blake3",
            "Weights BLAKE3 Checksum",
            "Expected 64-character hex BLAKE3 digest of the neural weights file.",
            "soul",
            "Neural Core",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            None,
            true,
            None,
        ),
        setting(
            "soul.online_adaptation",
            "Online Adaptation",
            "Enable online 3-factor Hebbian / LinUCB gate weight adaptation.",
            "soul",
            "Neural Core",
            SettingKind::Bool,
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(false)),
            true,
            None,
        ),
    ]);

    // ---- Model ----
    settings.extend([
        setting(
            "model.provider",
            "Provider",
            "Active model provider catalog ID (or scripted for testing).",
            "model",
            "Provider & Model",
            SettingKind::Text,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(d.model.provider.as_str())),
            false,
            None,
        ),
        setting(
            "model.model",
            "Model",
            "Primary model identifier used for reasoning turns.",
            "model",
            "Provider & Model",
            SettingKind::Text,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(d.model.model)),
            false,
            None,
        ),
        setting(
            "model.daily_token_budget",
            "Daily Token Budget",
            "UTC-day token budget cap enforced by Valve.",
            "model",
            "Budget & Headers",
            SettingKind::Number {
                min: 1.0,
                max: 100_000_000.0,
                is_float: false,
            },
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(d.model.daily_token_budget)),
            false,
            None,
        ),
        setting(
            "model.provider_options.base_url",
            "Base URL Override",
            "Overrides the active provider's base URL (empty restores the provider default).",
            "model",
            "Provider & Model",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            true,
            None,
        ),
        setting(
            "model.temperature",
            "Temperature",
            "Sampling temperature (0.0..=2.0; empty uses the provider default).",
            "model",
            "Provider & Model",
            SettingKind::Number {
                min: 0.0,
                max: 2.0,
                is_float: true,
            },
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            true,
            None,
        ),
        setting(
            "model.max_output_tokens",
            "Max Output Tokens",
            "Hard cap on output tokens for every purpose (empty means no global override).",
            "model",
            "Output Limits",
            SettingKind::Number {
                min: 1.0,
                max: 1_000_000.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            true,
            None,
        ),
        setting(
            "model.output_limits.classify",
            "Classify Token Limit",
            "Maximum output tokens for Classify model calls.",
            "model",
            "Output Limits",
            SettingKind::Number {
                min: 1.0,
                max: 1_000_000.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!(d.model.output_limits.classify)),
            false,
            None,
        ),
        setting(
            "model.output_limits.reason",
            "Reason Token Limit",
            "Maximum output tokens for Reason model calls.",
            "model",
            "Output Limits",
            SettingKind::Number {
                min: 1.0,
                max: 1_000_000.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!(d.model.output_limits.reason)),
            false,
            None,
        ),
        setting(
            "model.output_limits.consolidate",
            "Consolidate Token Limit",
            "Maximum output tokens for Consolidate model calls.",
            "model",
            "Output Limits",
            SettingKind::Number {
                min: 1.0,
                max: 1_000_000.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!(d.model.output_limits.consolidate)),
            false,
            None,
        ),
        setting(
            "model.output_limit_param",
            "Output Limit Wire Key",
            "Wire JSON key for max output tokens (max_tokens or max_completion_tokens).",
            "model",
            "Budget & Headers",
            SettingKind::Enum {
                options: vec![
                    opt("max_tokens", "max_tokens", "Classic chat-completions parameter"),
                    opt(
                        "max_completion_tokens",
                        "max_completion_tokens",
                        "Newer parameter required by reasoning models",
                    ),
                ],
            },
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!(d.model.output_limit_param)),
            false,
            None,
        ),
        setting(
            "model.extra_headers.<name>",
            "Extra HTTP Headers",
            "Additional HTTP headers sent with every model request.",
            "model",
            "Budget & Headers",
            SettingKind::Map,
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!({})),
            true,
            Some("model.extra_headers"),
        ),
        setting(
            "model.usage_paths.input_tokens",
            "Usage Input Tokens Path",
            "JSON path of the input token counter in the provider's usage object.",
            "model",
            "Usage Paths & Prices",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!(d.model.usage_paths.input_tokens)),
            false,
            None,
        ),
        setting(
            "model.usage_paths.output_tokens",
            "Usage Output Tokens Path",
            "JSON path of the output token counter in the provider's usage object.",
            "model",
            "Usage Paths & Prices",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!(d.model.usage_paths.output_tokens)),
            false,
            None,
        ),
        setting(
            "model.usage_paths.cached_tokens",
            "Usage Cached Tokens Path",
            "JSON path of the cached token counter in the provider's usage object.",
            "model",
            "Usage Paths & Prices",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!(d.model.usage_paths.cached_tokens)),
            false,
            None,
        ),
        setting(
            "model.usage_paths.reasoning_tokens",
            "Usage Reasoning Tokens Path",
            "JSON path of the reasoning token counter in the provider's usage object.",
            "model",
            "Usage Paths & Prices",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!(d.model.usage_paths.reasoning_tokens)),
            false,
            None,
        ),
        setting(
            "model.usage_paths.total_tokens",
            "Usage Total Tokens Path",
            "JSON path of the total token counter in the provider's usage object.",
            "model",
            "Usage Paths & Prices",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!(d.model.usage_paths.total_tokens)),
            false,
            None,
        ),
        setting(
            "model.usage_paths.cost",
            "Usage Cost Path",
            "Optional JSON path of the provider-reported request cost.",
            "model",
            "Usage Paths & Prices",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::Live,
            d.model.usage_paths.cost.as_ref().map(|c| json!(c)),
            true,
            None,
        ),
        setting(
            "model.prices.<id>.input_per_mtok",
            "Input Token Price (USD/MTok)",
            "User-configured input token price in USD per million tokens for cost estimates.",
            "model",
            "Usage Paths & Prices",
            SettingKind::Number {
                min: 0.0,
                max: 1_000_000.0,
                is_float: true,
            },
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            true,
            Some("model.prices"),
        ),
        setting(
            "model.prices.<id>.output_per_mtok",
            "Output Token Price (USD/MTok)",
            "User-configured output token price in USD per million tokens for cost estimates.",
            "model",
            "Usage Paths & Prices",
            SettingKind::Number {
                min: 0.0,
                max: 1_000_000.0,
                is_float: true,
            },
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            true,
            Some("model.prices"),
        ),
    ]);

    for (purpose, title) in [
        ("reason", "Reason"),
        ("classify", "Classify"),
        ("consolidate", "Consolidate"),
    ] {
        settings.push(setting(
            &format!("model.purposes.{purpose}.model"),
            &format!("{title} Model"),
            "Model override for this purpose only (empty uses the main model).",
            "model",
            "Per-purpose Models",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            true,
            None,
        ));
        settings.push(setting(
            &format!("model.purposes.{purpose}.provider"),
            &format!("{title} Provider"),
            "Provider override for this purpose (empty uses the main provider).",
            "model",
            "Per-purpose Models",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            true,
            None,
        ));
    }

    // ---- Valve ----
    settings.extend([
        setting(
            "valve.mode",
            "Enforcement Mode",
            "Controls whether Valve blocks denied actions (enforcing), relaxes holds (partial), or disables checks (off).",
            "valve",
            "Enforcement",
            SettingKind::Enum {
                options: vec![
                    opt(
                        "enforcing",
                        "Enforcing",
                        "Every rule applies; denied actions are blocked",
                    ),
                    opt(
                        "partial",
                        "Partial",
                        "Rules apply but some holds are relaxed",
                    ),
                    opt("off", "Off", "No enforcement (testing only)"),
                ],
            },
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(d.valve.mode)),
            false,
            None,
        ),
        setting(
            "valve.max_chain_wakes",
            "Max Chain Wakes",
            "Circuit-breaker limit for consecutive self-triggered wakes.",
            "valve",
            "Enforcement",
            SettingKind::Number {
                min: 1.0,
                max: 1_000.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!(d.valve.max_chain_wakes)),
            false,
            None,
        ),
        setting(
            "valve.guest_access",
            "Allow Guests",
            "Admit unregistered senders as guests; RBAC agent.converse decides whether they may use the agent.",
            "valve",
            "Enforcement",
            SettingKind::Bool,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(d.valve.guest_access)),
            false,
            None,
        ),
        setting(
            "valve.cedar_abac",
            "Cedar Access Rules",
            "Evaluates the Cedar policy rules (attribute-based access) on every action; off skips them.",
            "valve",
            "Rule Toggles",
            SettingKind::Bool,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(d.valve.cedar_abac)),
            false,
            None,
        ),
        setting(
            "valve.line2_scope",
            "Privacy Boundary",
            "Keeps replies inside the audience of the message that caused them (Line 2 visibility boundary).",
            "valve",
            "Rule Toggles",
            SettingKind::Bool,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(d.valve.line2_scope)),
            false,
            None,
        ),
        setting(
            "valve.taint_blocking",
            "Untrusted Input Shield",
            "Quarantines content from untrusted sources at all three doors so it cannot trigger actions.",
            "valve",
            "Rule Toggles",
            SettingKind::Bool,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(d.valve.taint_blocking)),
            false,
            None,
        ),
        setting(
            "valve.pending_approval",
            "Require Approval for Risky Actions",
            "Holds high-risk actions until the owner approves them instead of running them at once.",
            "valve",
            "Rule Toggles",
            SettingKind::Bool,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(d.valve.pending_approval)),
            false,
            None,
        ),
        setting(
            "valve.budget_guard",
            "Daily Token Budget Guard",
            "Stops model calls once the daily token budget is used up.",
            "valve",
            "Rule Toggles",
            SettingKind::Bool,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(d.valve.budget_guard)),
            false,
            None,
        ),
        setting(
            "valve.chain_brake",
            "Auto-Wake Chain Brake",
            "Stops a chain of self-triggered wakes after the limit set by max_chain_wakes.",
            "valve",
            "Rule Toggles",
            SettingKind::Bool,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(d.valve.chain_brake)),
            false,
            None,
        ),
        setting(
            "valve.quiet_hours",
            "Quiet Hours",
            "Holds non-urgent outbound notifications during quiet hours (for example 23:00-07:00).",
            "valve",
            "Rule Toggles",
            SettingKind::Bool,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(d.valve.quiet_hours)),
            false,
            None,
        ),
        setting(
            "valve.proactive_cap",
            "Daily Proactive Cap",
            "Caps unsolicited proactive notifications per day.",
            "valve",
            "Rule Toggles",
            SettingKind::Bool,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(d.valve.proactive_cap)),
            false,
            None,
        ),
    ]);

    // ---- RBAC (managed by dedicated RBAC hub) ----
    let tier_options = || {
        vec![
            opt("guest", "Guest", "Lowest untrusted tier"),
            opt("member", "Member", "Standard participant tier"),
            opt("trusted", "Trusted", "Elevated trusted collaborator tier"),
            opt("admin", "Admin", "Administrative operator tier"),
            opt("owner", "Owner", "Highest owner tier"),
        ]
    };
    let mut base_tier_options = tier_options();
    base_tier_options.push(opt(
        "owner-only",
        "Owner Only",
        "Restricted exclusively to the gateway owner",
    ));

    settings.extend([
        setting(
            "roles.fallback",
            "Fallback Role",
            "Default role assigned to actors without an explicit role assignment.",
            "rbac",
            "Fallback & Roles",
            SettingKind::Text,
            SettingTier::Primary,
            ApplyMode::Live,
            None,
            true,
            Some("rbac"),
        ),
        setting(
            "roles.<name>.base",
            "Role Base Tier",
            "Base privilege tier inherited by this role.",
            "rbac",
            "Fallback & Roles",
            SettingKind::Enum {
                options: tier_options(),
            },
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!("guest")),
            false,
            Some("rbac"),
        ),
        setting(
            "roles.<name>.allow",
            "Role Allow Patterns",
            "Capability patterns explicitly allowed for this role.",
            "rbac",
            "Fallback & Roles",
            SettingKind::List,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!([])),
            false,
            Some("rbac"),
        ),
        setting(
            "roles.<name>.deny",
            "Role Deny Patterns",
            "Capability patterns explicitly denied for this role.",
            "rbac",
            "Fallback & Roles",
            SettingKind::List,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!([])),
            false,
            Some("rbac"),
        ),
        setting(
            "roles.<name>.approval",
            "Role Approval Mode",
            "Approval policy override for this role (yolo, default, or strict).",
            "rbac",
            "Fallback & Roles",
            SettingKind::Enum {
                options: vec![
                    opt("yolo", "Yolo", "Minimize approval prompts"),
                    opt("default", "Default", "Standard risk-based approval prompts"),
                    opt("strict", "Strict", "Require approval more aggressively"),
                ],
            },
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            true,
            Some("rbac"),
        ),
        setting(
            "roles.<name>.label",
            "Role Display Label",
            "Optional human-readable label for this role shown in prompts.",
            "rbac",
            "Fallback & Roles",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            true,
            Some("rbac"),
        ),
        setting(
            "roles.<name>.context",
            "Role Prompt Context",
            "Optional short context note projected into prompts for actors in this role.",
            "rbac",
            "Fallback & Roles",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            true,
            Some("rbac"),
        ),
        setting(
            "roles.<name>.settings.<key>",
            "Role Custom Settings",
            "Arbitrary key/value settings scoped to this role.",
            "rbac",
            "Fallback & Roles",
            SettingKind::Map,
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            true,
            Some("rbac"),
        ),
        setting(
            "places.<place>.allow",
            "Place Allow Patterns",
            "Capability patterns permitted inside a specific place.",
            "rbac",
            "Places & Bases",
            SettingKind::List,
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!([])),
            false,
            Some("rbac"),
        ),
        setting(
            "places.<place>.deny",
            "Place Deny Patterns",
            "Capability patterns denied inside a specific place.",
            "rbac",
            "Places & Bases",
            SettingKind::List,
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!([])),
            false,
            Some("rbac"),
        ),
        setting(
            "permission_bases.<capability>",
            "Capability Minimum Tier",
            "Minimum role tier (or owner-only) required to invoke a capability.",
            "rbac",
            "Places & Bases",
            SettingKind::Enum {
                options: base_tier_options,
            },
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            true,
            Some("rbac"),
        ),
    ]);

    // ---- People (managed by dedicated People / RBAC hubs) ----
    settings.extend([
        setting(
            "person.actor_id",
            "Person Actor ID",
            "Canonical actor identifier for a configured person entry.",
            "people",
            "People",
            SettingKind::Text,
            SettingTier::Primary,
            ApplyMode::Live,
            None,
            false,
            Some("people"),
        ),
        setting(
            "person.name",
            "Person Display Name",
            "Optional friendly name shown for this person in prompts and UI.",
            "people",
            "People",
            SettingKind::Text,
            SettingTier::Primary,
            ApplyMode::Live,
            None,
            true,
            Some("people"),
        ),
        setting(
            "person.owner",
            "Owner Flag",
            "Marks this person as the gateway owner.",
            "people",
            "People",
            SettingKind::Bool,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(false)),
            false,
            Some("people"),
        ),
        setting(
            "person.roles",
            "Person Roles",
            "RBAC roles assigned to this person.",
            "people",
            "People",
            SettingKind::List,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!([])),
            false,
            Some("people"),
        ),
        setting(
            "person.accounts",
            "Linked Accounts",
            "Platform (body_id, account_id) accounts linked to this person.",
            "people",
            "People",
            SettingKind::List,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!([])),
            false,
            Some("people"),
        ),
        setting(
            "person.body_id",
            "Single Account Body ID",
            "Body identifier for a single-account person mapping.",
            "people",
            "People",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            true,
            Some("people"),
        ),
        setting(
            "person.account_id",
            "Single Account ID",
            "Platform account identifier for a single-account person mapping.",
            "people",
            "People",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            true,
            Some("people"),
        ),
    ]);

    // ---- Providers & Secrets ----
    settings.extend([
        setting(
            "providers.enabled",
            "Enabled Local Providers",
            "Keyless local model providers enabled for discovery and selection.",
            "providers",
            "Providers",
            SettingKind::List,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!([])),
            false,
            Some("providers"),
        ),
        setting(
            "providers.custom.<name>.base_url",
            "Custom Provider Base URL",
            "Base API URL for a custom model provider.",
            "providers",
            "Providers",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            false,
            Some("providers"),
        ),
        setting(
            "providers.custom.<name>.dialect",
            "Custom Provider API Dialect",
            "Wire protocol dialect for a custom provider.",
            "providers",
            "Providers",
            SettingKind::Enum {
                options: vec![
                    opt("openai_chat", "OpenAI Chat", "OpenAI Chat Completions API"),
                    opt("messages_api", "Messages API", "Messages-wire HTTP API (/v1/messages)"),
                    opt(
                        "generate_content_api",
                        "GenerateContent API",
                        "GenerateContent-wire HTTP API (:generateContent)",
                    ),
                ],
            },
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!("openai_chat")),
            false,
            Some("providers"),
        ),
        setting(
            "providers.custom.<name>.keyless",
            "Custom Provider Keyless",
            "Whether a custom local provider requires no API key.",
            "providers",
            "Providers",
            SettingKind::Bool,
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!(false)),
            false,
            Some("providers"),
        ),
        setting(
            "providers.<id>.api_key",
            "Provider API Key",
            "API key stored in secrets.toml [providers.<id>] (masked, never logged).",
            "providers",
            "Providers",
            SettingKind::Secret {
                section: "providers".to_owned(),
                env_hint: Some("OPENAI_API_KEY".to_owned()),
            },
            SettingTier::Primary,
            ApplyMode::Live,
            None,
            true,
            Some("providers"),
        ),
        setting(
            "embed_api_key",
            "Embeddings API Key",
            "API key for a remote embeddings backend stored in secrets.toml (masked).",
            "providers",
            "Embeddings Key",
            SettingKind::Secret {
                section: "top".to_owned(),
                env_hint: Some("MONOAGENS_EMBED_API_KEY".to_owned()),
            },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            None,
            true,
            None,
        ),
        setting(
            "env.<NAME>",
            "Plugin Environment Secret",
            "Plugin environment variable secret stored in secrets.toml [env] (mode 0600).",
            "providers",
            "Plugin [env] Secrets",
            SettingKind::Secret {
                section: "env".to_owned(),
                env_hint: None,
            },
            SettingTier::Primary,
            ApplyMode::Live,
            None,
            true,
            Some("providers"),
        ),
    ]);

    // ---- Plugins (managed by dedicated Plugins hub) ----
    settings.extend([
        setting(
            "plugins.<id>.display_name",
            "Plugin Display Name",
            "Optional human-readable display name for this plugin.",
            "plugins",
            "Configured & Catalog",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            true,
            Some("plugins"),
        ),
        setting(
            "plugins.<id>.enabled",
            "Enable on Startup",
            "Start this plugin automatically when the gateway starts.",
            "plugins",
            "Configured & Catalog",
            SettingKind::Bool,
            SettingTier::Primary,
            ApplyMode::Live,
            Some(json!(true)),
            false,
            Some("plugins"),
        ),
        setting(
            "plugins.<id>.kind",
            "Plugin Kind",
            "Whether the plugin connects a chat platform/device (adapter) or provides tools (capability).",
            "plugins",
            "Configured & Catalog",
            SettingKind::Enum {
                options: vec![
                    opt("adapter", "Adapter", "Connects a chat platform or device"),
                    opt("capability", "Capability", "Provides tools to the soul"),
                ],
            },
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!("adapter")),
            false,
            Some("plugins"),
        ),
        setting(
            "plugins.<id>.transport",
            "Plugin Transport",
            "IPC transport used to communicate with the plugin.",
            "plugins",
            "Configured & Catalog",
            SettingKind::Enum {
                options: vec![
                    opt("stdio", "Stdio", "Launch plugin executable over stdin/stdout"),
                    opt(
                        "unix_socket",
                        "Unix Socket",
                        "Connect to an externally hosted plugin over Unix socket",
                    ),
                ],
            },
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!("stdio")),
            false,
            Some("plugins"),
        ),
        setting(
            "plugins.<id>.command",
            "Plugin Command",
            "Executable path launched by the supervisor for stdio plugins.",
            "plugins",
            "Configured & Catalog",
            SettingKind::Path { must_exist: false },
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            false,
            Some("plugins"),
        ),
        setting(
            "plugins.<id>.args",
            "Plugin Arguments",
            "Command-line arguments passed to the plugin process.",
            "plugins",
            "Configured & Catalog",
            SettingKind::List,
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!([])),
            false,
            Some("plugins"),
        ),
        setting(
            "plugins.<id>.socket_path",
            "Plugin Socket Path",
            "Unix domain socket path for an externally hosted plugin.",
            "plugins",
            "Configured & Catalog",
            SettingKind::Path { must_exist: false },
            SettingTier::Advanced,
            ApplyMode::Live,
            None,
            true,
            Some("plugins"),
        ),
        setting(
            "plugins.<id>.dependencies",
            "Plugin Dependencies",
            "Plugins that must be running before this plugin starts.",
            "plugins",
            "Configured & Catalog",
            SettingKind::List,
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!([])),
            false,
            Some("plugins"),
        ),
        setting(
            "plugins.<id>.optional_dependencies",
            "Plugin Optional Dependencies",
            "Plugins started before this plugin when they are configured.",
            "plugins",
            "Configured & Catalog",
            SettingKind::List,
            SettingTier::Advanced,
            ApplyMode::Live,
            Some(json!([])),
            false,
            Some("plugins"),
        ),
    ]);

    // ---- Runtime ----
    settings.extend([
        setting(
            "data_dir",
            "Data Directory",
            "Directory storing the event log, logs, and sockets (empty uses the XDG/default path).",
            "runtime",
            "Storage",
            SettingKind::Path { must_exist: false },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            None,
            true,
            None,
        ),
        setting(
            "runtime.hook_timeout_ms",
            "Hook Timeout",
            "Body handshake and hook timeout in milliseconds.",
            "runtime",
            "Timeouts & Cues",
            SettingKind::Number {
                min: 1.0,
                max: 60_000.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(d.runtime.hook_timeout_ms)),
            false,
            None,
        ),
        setting(
            "runtime.action_timeout_ms",
            "Action Timeout",
            "Action execution timeout in milliseconds.",
            "runtime",
            "Timeouts & Cues",
            SettingKind::Number {
                min: 1.0,
                max: 600_000.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(d.runtime.action_timeout_ms)),
            false,
            None,
        ),
        setting(
            "runtime.model_timeout_ms",
            "Model Timeout",
            "Model HTTP request timeout in milliseconds.",
            "runtime",
            "Timeouts & Cues",
            SettingKind::Number {
                min: 1.0,
                max: 600_000.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(d.runtime.model_timeout_ms)),
            false,
            None,
        ),
        setting(
            "runtime.model_max_retries",
            "Model Max Retries",
            "Maximum transient HTTP retries per model call (0 disables retry).",
            "runtime",
            "Timeouts & Cues",
            SettingKind::Number {
                min: 0.0,
                max: 10.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(d.runtime.model_max_retries)),
            false,
            None,
        ),
        setting(
            "runtime.working_cue_ms",
            "Working Cue Delay",
            "Honest R-47 working cue threshold in milliseconds.",
            "runtime",
            "Timeouts & Cues",
            SettingKind::Number {
                min: 1.0,
                max: 60_000.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(d.runtime.working_cue_ms)),
            false,
            None,
        ),
        setting(
            "runtime.progress_note_ms",
            "Progress Note Delay",
            "Honest R-47 progress note threshold in milliseconds.",
            "runtime",
            "Timeouts & Cues",
            SettingKind::Number {
                min: 1.0,
                max: 600_000.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(d.runtime.progress_note_ms)),
            false,
            None,
        ),
        setting(
            "runtime.body_shutdown_grace_ms",
            "Body Shutdown Grace",
            "Grace period in milliseconds when shutting down body plugins.",
            "runtime",
            "Timeouts & Cues",
            SettingKind::Number {
                min: 1.0,
                max: 60_000.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(d.runtime.body_shutdown_grace_ms)),
            false,
            None,
        ),
        setting(
            "runtime.burst_debounce_ms",
            "Burst Debounce",
            "Sliding pre-wake debounce for stacked external chat bubbles in milliseconds (0 disables).",
            "runtime",
            "Timeouts & Cues",
            SettingKind::Number {
                min: 0.0,
                max: 10_000.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(d.runtime.burst_debounce_ms)),
            false,
            None,
        ),
        setting(
            "runtime.burst_max_wait_ms",
            "Burst Max Wait",
            "Maximum total wait cap when batching rapid external chat bubbles in milliseconds.",
            "runtime",
            "Timeouts & Cues",
            SettingKind::Number {
                min: 0.0,
                max: 30_000.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(d.runtime.burst_max_wait_ms)),
            false,
            None,
        ),
    ]);

    // ---- Embeddings ----
    settings.extend([
        setting(
            "embed.backend",
            "Embedding Backend",
            "Pre-queue vector embedder backend.",
            "embeddings",
            "Embeddings",
            SettingKind::Enum {
                options: vec![
                    opt(
                        EmbedBackendKind::None.as_str(),
                        "None",
                        "No pre-queue embedding",
                    ),
                    opt(
                        EmbedBackendKind::Hash.as_str(),
                        "Hash",
                        "Deterministic hash embedder (no model needed)",
                    ),
                    opt(
                        EmbedBackendKind::EmbeddingGemma2Http.as_str(),
                        "EmbeddingGemma 2 (HTTP)",
                        "EmbeddingGemma 2 sidecar over HTTP",
                    ),
                    opt(
                        EmbedBackendKind::EmbeddingGemma2Stdio.as_str(),
                        "EmbeddingGemma 2 (Stdio)",
                        "EmbeddingGemma 2 sidecar over stdio",
                    ),
                    opt(
                        EmbedBackendKind::EmbeddingGemma2Remote.as_str(),
                        "EmbeddingGemma 2 (Remote)",
                        "Remote OpenAI-style embeddings of EmbeddingGemma 2",
                    ),
                    opt(
                        EmbedBackendKind::OpenAiCompatible.as_str(),
                        "OpenAI-Compatible",
                        "OpenAI-compatible embeddings endpoint",
                    ),
                ],
            },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(d.embed.backend.as_str())),
            false,
            None,
        ),
        setting(
            "embed.model_ver",
            "Embedding Model Version",
            "Embedding model version tag recorded alongside stored vectors.",
            "embeddings",
            "Embeddings",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(d.embed.model_ver)),
            false,
            None,
        ),
        setting(
            "embed.dim_d",
            "Embedding Dimensions",
            "Vector dimensionality produced by the embedding backend.",
            "embeddings",
            "Embeddings",
            SettingKind::Number {
                min: 1.0,
                max: 8_192.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(d.embed.dim_d)),
            false,
            None,
        ),
        setting(
            "embed.timeout_ms",
            "Embedding Timeout",
            "Pre-queue embedding request timeout in milliseconds.",
            "embeddings",
            "Embeddings",
            SettingKind::Number {
                min: 1.0,
                max: 600_000.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(d.embed.timeout_ms)),
            false,
            None,
        ),
        setting(
            "embed.model_path",
            "Embedding Model Path",
            "Local directory containing embedding model weights.",
            "embeddings",
            "Embeddings",
            SettingKind::Path { must_exist: true },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            None,
            true,
            None,
        ),
        setting(
            "embed.endpoint_url",
            "Embedding Endpoint URL",
            "HTTP URL of a sidecar or remote embeddings endpoint.",
            "embeddings",
            "Embeddings",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            None,
            true,
            None,
        ),
        setting(
            "embed.program",
            "Embedding Sidecar Program",
            "Executable path for the stdio embedding sidecar backend.",
            "embeddings",
            "Embeddings",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            None,
            true,
            None,
        ),
        setting(
            "embed.args",
            "Embedding Sidecar Args",
            "Command-line arguments passed to the stdio embedding sidecar.",
            "embeddings",
            "Embeddings",
            SettingKind::List,
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(d.embed.args)),
            false,
            None,
        ),
        setting(
            "embed.remote_model",
            "Remote Embedding Model",
            "Model identifier sent to a remote embeddings API endpoint.",
            "embeddings",
            "Embeddings",
            SettingKind::Text,
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            None,
            true,
            None,
        ),
    ]);

    // ---- Identity Linking ----
    settings.extend([
        setting(
            "identity.link_challenge_ttl_s",
            "Link Challenge TTL",
            "Lifetime of an account-link challenge in seconds.",
            "identity",
            "Identity Linking",
            SettingKind::Number {
                min: 1.0,
                max: 86_400.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(d.identity.link_challenge_ttl_s)),
            false,
            None,
        ),
        setting(
            "identity.link_max_attempts",
            "Link Max Attempts",
            "Wrong-code attempts allowed before an account-link challenge is voided.",
            "identity",
            "Identity Linking",
            SettingKind::Number {
                min: 1.0,
                max: 20.0,
                is_float: false,
            },
            SettingTier::Advanced,
            ApplyMode::RestartRequired,
            Some(json!(d.identity.link_max_attempts)),
            false,
            None,
        ),
    ]);

    let exclusions = vec![
        excl(
            "version",
            "Schema version; changing it would make monoagens.toml unreadable.",
        ),
        excl(
            "bodies",
            "Legacy [[bodies]] alias of [plugins.<id>]; plugins are managed on the Plugins tab.",
        ),
        excl(
            "identity.heuristic_merge_enabled",
            "Invariant-locked to false (identity merges are never heuristic).",
        ),
        excl(
            "identity.owner_escalation_guard",
            "Invariant-locked to true (Absolute Line 1 guard).",
        ),
        excl(
            "identity.retroactive_merge",
            "Unwired: recall does not yet filter by historical link timestamps.",
        ),
        excl(
            "person.id",
            "Legacy alias of person.actor_id; People and RBAC write actor_id.",
        ),
        excl(
            "person.is_owner",
            "Legacy alias of person.owner; owner identity is managed via [[person]].",
        ),
        excl(
            "attachment_master_key",
            "Generated encryption key; rotating it orphans stored attachments (set MONOAGENS_ATTACHMENT_MASTER_KEY).",
        ),
        excl(
            "attestation_key",
            "Generated signing key; rotating it invalidates pending approvals (set MONOAGENS_APPROVAL_ATTESTATION_KEY).",
        ),
    ];

    ConfigSchema {
        version: CONFIG_SCHEMA_VERSION,
        sections,
        settings,
        exclusions,
        plugin_presets: all_plugin_presets(),
    }
}

/// Checks whether a concrete dotted key matches a schema template key containing `<...>` wildcards.
fn matches_key_template(template: &str, key: &str) -> bool {
    let mut t_parts = template.split('.');
    let mut k_parts = key.split('.');
    loop {
        match (t_parts.next(), k_parts.next()) {
            (Some(t), Some(k)) => {
                if t.starts_with('<') && t.ends_with('>') {
                    if k.is_empty() {
                        return false;
                    }
                } else if t != k {
                    return false;
                }
            }
            (None, None) => return true,
            _ => return false,
        }
    }
}

/// Finds a [`SettingDescriptor`] by exact key or `<placeholder>` pattern match.
#[must_use]
pub fn find_setting(key: &str) -> Option<SettingDescriptor> {
    let schema = config_schema();
    if let Some(exact) = schema.settings.iter().find(|s| s.key == key) {
        return Some(exact.clone());
    }
    schema
        .settings
        .into_iter()
        .find(|s| s.key.contains('<') && matches_key_template(&s.key, key))
}

/// Returns the [`ApplyMode`] for `key`, if registered in [`config_schema`].
#[must_use]
pub fn apply_mode_for_key(key: &str) -> Option<ApplyMode> {
    find_setting(key).map(|s| s.apply_mode)
}

/// Compares a single non-secret `GatewayConfig` key between `old` and `new_cfg`.
///
/// Returns `Some(true)` if the key changed, `Some(false)` if unchanged, or `None` if `key`
/// is not a known restart-tracked `GatewayConfig` scalar/list field.
fn diff_gateway_config_key(old: &GatewayConfig, new_cfg: &GatewayConfig, key: &str) -> Option<bool> {
    Some(match key {
        "data_dir" => old.data_dir != new_cfg.data_dir,
        "soul.seed" => old.soul.seed != new_cfg.soul.seed,
        "soul.core_config" => old.soul.core_config != new_cfg.soul.core_config,
        "soul.model_path" => old.soul.model_path != new_cfg.soul.model_path,
        "soul.expected_blake3" => old.soul.expected_blake3 != new_cfg.soul.expected_blake3,
        "soul.online_adaptation" => old.soul.online_adaptation != new_cfg.soul.online_adaptation,
        "runtime.hook_timeout_ms" => old.runtime.hook_timeout_ms != new_cfg.runtime.hook_timeout_ms,
        "runtime.action_timeout_ms" => {
            old.runtime.action_timeout_ms != new_cfg.runtime.action_timeout_ms
        }
        "runtime.model_timeout_ms" => {
            old.runtime.model_timeout_ms != new_cfg.runtime.model_timeout_ms
        }
        "runtime.model_max_retries" => {
            old.runtime.model_max_retries != new_cfg.runtime.model_max_retries
        }
        "runtime.working_cue_ms" => old.runtime.working_cue_ms != new_cfg.runtime.working_cue_ms,
        "runtime.progress_note_ms" => {
            old.runtime.progress_note_ms != new_cfg.runtime.progress_note_ms
        }
        "runtime.body_shutdown_grace_ms" => {
            old.runtime.body_shutdown_grace_ms != new_cfg.runtime.body_shutdown_grace_ms
        }
        "runtime.burst_debounce_ms" => {
            old.runtime.burst_debounce_ms != new_cfg.runtime.burst_debounce_ms
        }
        "runtime.burst_max_wait_ms" => {
            old.runtime.burst_max_wait_ms != new_cfg.runtime.burst_max_wait_ms
        }
        "embed.backend" => old.embed.backend != new_cfg.embed.backend,
        "embed.model_ver" => old.embed.model_ver != new_cfg.embed.model_ver,
        "embed.dim_d" => old.embed.dim_d != new_cfg.embed.dim_d,
        "embed.timeout_ms" => old.embed.timeout_ms != new_cfg.embed.timeout_ms,
        "embed.model_path" => old.embed.model_path != new_cfg.embed.model_path,
        "embed.endpoint_url" => old.embed.endpoint_url != new_cfg.embed.endpoint_url,
        "embed.program" => old.embed.program != new_cfg.embed.program,
        "embed.args" => old.embed.args != new_cfg.embed.args,
        "embed.remote_model" => old.embed.remote_model != new_cfg.embed.remote_model,
        "identity.link_challenge_ttl_s" => {
            old.identity.link_challenge_ttl_s != new_cfg.identity.link_challenge_ttl_s
        }
        "identity.link_max_attempts" => {
            old.identity.link_max_attempts != new_cfg.identity.link_max_attempts
        }
        _ => return None,
    })
}

/// Computes the ordered list of changed configuration keys that require a gateway restart,
/// derived directly from [`ApplyMode::RestartRequired`] in [`config_schema`].
#[must_use]
pub fn restart_required_keys(old: &GatewayConfig, new_cfg: &GatewayConfig) -> Vec<String> {
    let mut changed = Vec::new();
    for desc in config_schema().settings {
        if desc.apply_mode != ApplyMode::RestartRequired {
            continue;
        }
        if matches!(desc.kind, SettingKind::Secret { .. }) {
            // Secrets live in `secrets.toml`, not `GatewayConfig`.
            continue;
        }
        if diff_gateway_config_key(old, new_cfg, &desc.key).unwrap_or(false) {
            changed.push(desc.key);
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn config_schema_json_roundtrip_is_deterministic() {
        let schema = config_schema();
        assert_eq!(schema.version, CONFIG_SCHEMA_VERSION);
        assert!(!schema.sections.is_empty());
        assert!(!schema.settings.is_empty());
        assert!(!schema.exclusions.is_empty());
        assert_eq!(schema.plugin_presets, all_plugin_presets());

        let encoded = serde_json::to_string(&schema).expect("serialize schema");
        let decoded: ConfigSchema = serde_json::from_str(&encoded).expect("deserialize schema");
        assert_eq!(decoded, schema);
    }

    #[test]
    fn schema_has_unique_keys_valid_sections_and_nonempty_metadata() {
        let schema = config_schema();
        let section_ids: BTreeSet<&str> = schema.sections.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(section_ids.len(), schema.sections.len());

        let mut seen_keys = BTreeSet::new();
        for desc in &schema.settings {
            assert!(
                seen_keys.insert(desc.key.as_str()),
                "duplicate setting key '{}'",
                desc.key
            );
            assert!(
                section_ids.contains(desc.section.as_str()),
                "setting '{}' references unknown section '{}'",
                desc.key,
                desc.section
            );
            assert!(!desc.label.trim().is_empty(), "empty label on {}", desc.key);
            assert!(
                !desc.description.trim().is_empty(),
                "empty description on {}",
                desc.key
            );
            assert!(
                !desc.subsection.trim().is_empty(),
                "empty subsection on {}",
                desc.key
            );
            if let SettingKind::Enum { options } = &desc.kind {
                assert!(!options.is_empty(), "empty enum options on {}", desc.key);
            }
            if let SettingKind::Number { min, max, .. } = &desc.kind {
                assert!(min <= max, "invalid range on {}: {min}..={max}", desc.key);
            }
        }

        for ex in &schema.exclusions {
            assert!(
                seen_keys.insert(ex.key.as_str()),
                "key '{}' appears in both settings and exclusions (or twice in exclusions)",
                ex.key
            );
            assert!(
                !ex.reason.trim().is_empty(),
                "exclusion '{}' must have a non-empty reason",
                ex.key
            );
        }
    }

    #[test]
    fn secret_descriptors_never_carry_plaintext_defaults() {
        let schema = config_schema();
        let secrets: Vec<&SettingDescriptor> = schema
            .settings
            .iter()
            .filter(|s| matches!(s.kind, SettingKind::Secret { .. }))
            .collect();
        assert!(
            secrets.len() >= 3,
            "expected at least 3 secret descriptors, got {}",
            secrets.len()
        );
        for s in secrets {
            assert!(
                s.default_value.is_none(),
                "secret descriptor '{}' must never carry a default_value",
                s.key
            );
        }
    }

    #[test]
    fn every_restart_required_descriptor_is_handled_by_diff() {
        let schema = config_schema();
        let cfg = GatewayConfig::default();
        for desc in &schema.settings {
            if desc.apply_mode == ApplyMode::RestartRequired
                && !matches!(desc.kind, SettingKind::Secret { .. })
            {
                assert!(
                    diff_gateway_config_key(&cfg, &cfg, &desc.key).is_some(),
                    "RestartRequired descriptor '{}' is missing from diff_gateway_config_key",
                    desc.key
                );
            }
        }
    }

    #[test]
    fn restart_required_keys_matches_apply_mode_parity() {
        let old = GatewayConfig::default();

        // Live-only changes must produce an empty restart_required list.
        let mut live_only = old.clone();
        live_only.soul.name = "Nova".to_owned();
        live_only.soul.language = "id".to_owned();
        live_only.soul.timezone = "Asia/Jakarta".to_owned();
        live_only.model.model = "gpt-5".to_owned();
        live_only.model.daily_token_budget = 250_000;
        live_only.valve.mode = "partial".to_owned();
        live_only.valve.quiet_hours = true;
        assert!(restart_required_keys(&old, &live_only).is_empty());

        // RestartRequired changes must appear in schema order.
        let mut restart_cfg = old.clone();
        restart_cfg.soul.seed = 42;
        restart_cfg.runtime.action_timeout_ms = 45_000;
        restart_cfg.embed.backend = EmbedBackendKind::Hash;
        restart_cfg.identity.link_challenge_ttl_s = 300;
        assert_eq!(
            restart_required_keys(&old, &restart_cfg),
            vec![
                "soul.seed",
                "runtime.action_timeout_ms",
                "embed.backend",
                "identity.link_challenge_ttl_s",
            ]
        );
    }

    #[test]
    fn primary_vs_advanced_tiers_and_template_lookup() {
        let schema = config_schema();
        let flat_primary: Vec<&str> = schema
            .settings
            .iter()
            .filter(|s| s.tier == SettingTier::Primary && s.managed_by_view.is_none())
            .map(|s| s.key.as_str())
            .collect();
        assert!(
            (15..=20).contains(&flat_primary.len()),
            "expected ~15-20 everyday Primary controls, got {}: {flat_primary:?}",
            flat_primary.len()
        );
        for key in [
            "soul.name",
            "soul.language",
            "soul.timezone",
            "model.provider",
            "model.model",
            "model.daily_token_budget",
            "valve.mode",
            "valve.guest_access",
            "valve.quiet_hours",
        ] {
            let desc = find_setting(key).unwrap_or_else(|| panic!("missing '{key}'"));
            assert_eq!(desc.tier, SettingTier::Primary, "'{key}' must be Primary");
            assert_eq!(desc.apply_mode, ApplyMode::Live, "'{key}' must be Live");
        }
        for key in [
            "soul.seed",
            "model.output_limit_param",
            "model.usage_paths.input_tokens",
            "model.extra_headers.X-Custom",
            "embed.backend",
            "runtime.action_timeout_ms",
            "identity.link_challenge_ttl_s",
        ] {
            let desc = find_setting(key).unwrap_or_else(|| panic!("missing '{key}'"));
            assert_eq!(desc.tier, SettingTier::Advanced, "'{key}' must be Advanced");
        }
        assert_eq!(
            apply_mode_for_key("plugins.telegram.enabled"),
            Some(ApplyMode::Live)
        );
        assert_eq!(
            apply_mode_for_key("runtime.action_timeout_ms"),
            Some(ApplyMode::RestartRequired)
        );
    }

    #[test]
    fn every_setting_descriptor_matches_valve_security_sensitivity_classification() {
        let schema = config_schema();
        assert!(!schema.settings.is_empty());

        for desc in &schema.settings {
            assert_eq!(
                desc.security_sensitive,
                monoagens_valve::is_security_sensitive_config_key(&desc.key),
                "SettingDescriptor.security_sensitive drift on '{}'",
                desc.key
            );
            if matches!(desc.kind, SettingKind::Secret { .. }) {
                assert!(
                    desc.security_sensitive,
                    "Secret setting '{}' MUST be marked security_sensitive",
                    desc.key
                );
            }
        }

        // Golden spot-checks confirming security-sensitive vs safe non-endpoint preferences.
        for sensitive in [
            "valve.mode",
            "valve.guest_access",
            "valve.max_chain_wakes",
            "valve.cedar_abac",
            "valve.line2_scope",
            "valve.taint_blocking",
            "valve.pending_approval",
            "valve.budget_guard",
            "valve.chain_brake",
            "valve.proactive_cap",
            "model.provider",
            "model.provider_options.base_url",
            "model.purposes.reason.provider",
            "providers.enabled",
            "providers.custom.<name>.base_url",
            "embed.backend",
            "embed.endpoint_url",
            "embed.program",
            "embed.args",
            "embed.model_path",
            "roles.fallback",
            "person.owner",
            "identity.link_challenge_ttl_s",
            "plugins.<id>.enabled",
            "data_dir",
            "soul.core_config",
            "soul.model_path",
            "soul.expected_blake3",
            "soul.online_adaptation",
        ] {
            let desc = find_setting(sensitive)
                .unwrap_or_else(|| panic!("missing descriptor '{sensitive}'"));
            assert!(
                desc.security_sensitive,
                "expected '{sensitive}' to be security_sensitive"
            );
        }

        for safe in [
            "soul.name",
            "soul.language",
            "soul.timezone",
            "soul.seed",
            "model.model",
            "model.temperature",
            "model.daily_token_budget",
            "model.max_output_tokens",
            "model.output_limit_param",
            "model.output_limits.reason",
            "model.extra_headers.<name>",
            "model.usage_paths.input_tokens",
            "model.prices.<id>.input_per_mtok",
            "model.purposes.reason.model",
            "valve.quiet_hours",
            "runtime.action_timeout_ms",
            "embed.model_ver",
            "embed.dim_d",
            "embed.timeout_ms",
            "embed.remote_model",
        ] {
            let desc =
                find_setting(safe).unwrap_or_else(|| panic!("missing descriptor '{safe}'"));
            assert!(
                !desc.security_sensitive,
                "expected '{safe}' to be a safe non-endpoint preference"
            );
        }
    }
}
