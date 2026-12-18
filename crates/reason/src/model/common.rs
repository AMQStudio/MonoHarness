//! Provider-agnostic request settings shared by every model provider: reasoning effort,
//! extra-header values, output-token limits, and stream timeouts.

use core::fmt;
use std::str::FromStr;

use reqwest::header::HeaderName;
use serde::{Deserialize, Serialize};

use crate::secrets::SecretString;

/// Default per-chunk / TTFB idle timeout for SSE streaming responses (45s).
pub const DEFAULT_STREAM_IDLE_TIMEOUT_MS: u64 = 45_000;
/// Maximum total duration cap for an actively streaming model call (10m).
pub const MAX_STREAM_TOTAL_CAP_MS: u64 = 600_000;

/// Reasoning effort level sent as `reasoning_effort` on OpenAI-compatible requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl ReasoningEffort {
    /// Canonical lowercase config/UI value (`off|minimal|low|medium|high|xhigh|max`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }

    /// Wire value sent in OpenAI-compatible `reasoning_effort` (`"none"` for `Off`).
    #[must_use]
    pub const fn wire_str(self) -> &'static str {
        match self {
            Self::Off => "none",
            other => other.as_str(),
        }
    }

    /// Short human description for interactive selectors.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Off => "Disable reasoning / thinking",
            Self::Minimal => "Minimal reasoning tokens",
            Self::Low => "Fastest, light reasoning",
            Self::Medium => "Balanced speed and reasoning depth",
            Self::High => "Deep reasoning for complex tasks",
            Self::XHigh => "Extra-high reasoning depth",
            Self::Max => "Maximum reasoning budget",
        }
    }
}

impl fmt::Display for ReasoningEffort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ReasoningEffort {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" => Ok(Self::Off),
            "minimal" => Ok(Self::Minimal),
            "low" => Ok(Self::Low),
            "medium" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            "xhigh" | "x-high" | "extra_high" => Ok(Self::XHigh),
            "max" => Ok(Self::Max),
            other => Err(format!(
                "invalid reasoning effort '{other}' (expected off|minimal|low|medium|high|xhigh|max)"
            )),
        }
    }
}

/// Returns the explicit [`ReasoningEffort`] levels supported by a model (excluding `"auto"`),
/// driven strictly by live discovery metadata (provider `/models` or the cached `models.dev`
/// registry) with zero hardcoded model tables.
///
/// Priority:
/// 1. Explicit `advertised_efforts` discovered from `/models` or the live registry (parsed & deduped).
/// 2. Explicit `supports_reasoning == Some(false)` -> empty (`[]`).
/// 3. Conservative fallback `[Low, Medium, High]` when offline / unadvertised (never guessing `xhigh` or `max`).
#[must_use]
pub fn supported_efforts_for_model(
    advertised_efforts: Option<&[String]>,
    supports_reasoning: Option<bool>,
) -> Vec<ReasoningEffort> {
    if let Some(list) = advertised_efforts {
        let mut out = Vec::new();
        for raw in list {
            if let Ok(eff) = raw.parse::<ReasoningEffort>()
                && !out.contains(&eff)
            {
                out.push(eff);
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    if supports_reasoning == Some(false) {
        return Vec::new();
    }
    vec![
        ReasoningEffort::Low,
        ReasoningEffort::Medium,
        ReasoningEffort::High,
    ]
}

/// Protocol headers that extra headers must never override (`model-providers` spec).
const PROTOCOL_FORBIDDEN_HEADERS: &[&str] =
    &["authorization", "content-type", "content-length", "host"];

/// Validates that an extra HTTP header name is well-formed and does not override a protocol header.
pub fn validate_extra_header_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("extra header name must not be empty".to_owned());
    }
    let lower = trimmed.to_ascii_lowercase();
    if PROTOCOL_FORBIDDEN_HEADERS.contains(&lower.as_str()) {
        return Err(format!(
            "extra header '{trimmed}' cannot override protocol header '{lower}'"
        ));
    }
    HeaderName::from_bytes(trimmed.as_bytes())
        .map_err(|e| format!("invalid extra header name '{trimmed}': {e}"))?;
    Ok(trimmed.to_owned())
}

/// Configured value source for an extra HTTP header.
#[derive(Clone, Debug)]
pub enum ExtraHeaderValue {
    /// Static literal value (redacted in logs/debug).
    Literal(SecretString),
    /// Value read from an environment variable at provider construction time.
    Env(String),
    /// Replaced at call time with the request's stable `conversation_id`.
    ConversationId,
}

impl ExtraHeaderValue {
    /// Parses a config string (`"{conversation_id}"`, `"env:VAR"`, or literal).
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed == "{conversation_id}" {
            Self::ConversationId
        } else if let Some(var) = trimmed.strip_prefix("env:") {
            Self::Env(var.trim().to_owned())
        } else {
            Self::Literal(SecretString::new(raw.to_owned()))
        }
    }
}

/// Configurable JSON dot-paths for reading token usage from provider responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageFieldPaths {
    pub input_tokens: String,
    pub output_tokens: String,
    pub cached_tokens: String,
    pub reasoning_tokens: String,
    pub total_tokens: String,
    pub cost: Option<String>,
}

impl Default for UsageFieldPaths {
    fn default() -> Self {
        Self {
            input_tokens: "prompt_tokens".to_owned(),
            output_tokens: "completion_tokens".to_owned(),
            cached_tokens: "prompt_tokens_details.cached_tokens".to_owned(),
            reasoning_tokens: "completion_tokens_details.reasoning_tokens".to_owned(),
            total_tokens: "total_tokens".to_owned(),
            cost: Some("cost".to_owned()),
        }
    }
}
/// Default JSON parameter name for output-token limits.
pub const DEFAULT_OUTPUT_LIMIT_PARAM: &str = "max_completion_tokens";

/// Product default output-token limit per purpose (`model-providers` spec).
pub const PRODUCT_DEFAULT_MAX_OUTPUT_TOKENS: u32 = 16_384;

/// Per-purpose output-token limits for a model profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputLimitProfile {
    pub reason: u32,
    pub classify: u32,
    pub consolidate: u32,
}

impl Default for OutputLimitProfile {
    fn default() -> Self {
        Self {
            reason: PRODUCT_DEFAULT_MAX_OUTPUT_TOKENS,
            classify: PRODUCT_DEFAULT_MAX_OUTPUT_TOKENS,
            consolidate: PRODUCT_DEFAULT_MAX_OUTPUT_TOKENS,
        }
    }
}

impl OutputLimitProfile {
    /// Returns the configured output-token limit for `purpose`.
    #[must_use]
    pub const fn for_purpose(&self, purpose: monoharness_core::ModelPurpose) -> u32 {
        match purpose {
            monoharness_core::ModelPurpose::Reason => self.reason,
            monoharness_core::ModelPurpose::Classify => self.classify,
            monoharness_core::ModelPurpose::Consolidate => self.consolidate,
        }
    }

    /// Returns the configuration setting name for `purpose`'s limit.
    #[must_use]
    pub const fn setting_name(purpose: monoharness_core::ModelPurpose) -> &'static str {
        match purpose {
            monoharness_core::ModelPurpose::Reason => "output_limits.reason",
            monoharness_core::ModelPurpose::Classify => "output_limits.classify",
            monoharness_core::ModelPurpose::Consolidate => "output_limits.consolidate",
        }
    }
}
