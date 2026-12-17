//! Unified language-model provider trait, request/response envelopes, usage records,
//! and secret-free failure classification.

use core::fmt;

use monoharness_core::{Input, ModelPurpose};
use monoharness_protocol::{ClassificationVerdict, EventId};
use serde::{Deserialize, Serialize};

use crate::attachments::ResolvedAttachment;
use crate::parse::{
    FailedWake, ParseOptions, ParsedModelActs, SalvageAttempt, parse_classification_verdict,
    parse_thought_output_with_options, salvage_embedded_acts,
};

pub mod catalog;
pub mod discovery;
pub mod generate_content;
pub mod messages;
pub mod openai;
pub mod scripted;
pub(crate) mod sse;

pub use catalog::{CatalogEntry, Dialect, DiscoveryMode};
pub use discovery::{
    DiscoveryError, EffortRegistry, ModelEffortMeta, ModelInfo, ModelList, lookup_in_registry,
    parse_models_dev_registry, read_effort_registry_cache, refresh_effort_registry_if_stale,
};
pub use generate_content::{GenerateContentModelConfig, GenerateContentModelProvider};
pub use messages::{MessagesModelConfig, MessagesModelProvider};
pub use openai::{
    DEFAULT_OUTPUT_LIMIT_PARAM, ExtraHeaderValue, OpenAiModelConfig, OpenAiModelProvider,
    OutputLimitProfile, PRODUCT_DEFAULT_MAX_OUTPUT_TOKENS, ReasoningEffort, UsageFieldPaths,
    supported_efforts_for_model, validate_extra_header_name,
};
pub use scripted::{ScriptedModelProvider, ScriptedReply};

/// Message role inside a [`ModelRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    System,
    Developer,
    User,
    Assistant,
}

impl MessageRole {
    /// Wire role string for OpenAI-compatible chat payloads.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Developer => "developer",
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

/// Content part inside a [`ModelMessage`].
///
/// Multimodal media bytes can ONLY be supplied via [`ResolvedAttachment`], which is
/// constructible solely after `VisibleScope` and context-door checks pass.
#[derive(Debug, Clone)]
pub enum MessagePart {
    Text(String),
    Attachment(ResolvedAttachment),
}

/// One ordered message in a stateless [`ModelRequest`].
#[derive(Debug, Clone)]
pub struct ModelMessage {
    pub role: MessageRole,
    pub parts: Vec<MessagePart>,
}

impl ModelMessage {
    /// Builds a text-only message for `role`.
    #[must_use]
    pub fn text(role: MessageRole, content: impl Into<String>) -> Self {
        Self {
            role,
            parts: vec![MessagePart::Text(content.into())],
        }
    }

    /// Builds a user message containing text and already-authorized attachments.
    #[must_use]
    pub fn with_attachments(
        role: MessageRole,
        text: impl Into<String>,
        attachments: Vec<ResolvedAttachment>,
    ) -> Self {
        let mut parts = Vec::with_capacity(1 + attachments.len());
        parts.push(MessagePart::Text(text.into()));
        for att in attachments {
            parts.push(MessagePart::Attachment(att));
        }
        Self { role, parts }
    }
}

/// One native function-tool definition offered to the model.
///
/// Wave 5: live OpenAI-compatible providers receive real `tools` (not just the
/// legacy `ThoughtBatch` JSON-in-content contract). `name` is the wire-safe
/// sanitized form of `capability_id` (OpenAI restricts function names to
/// `[A-Za-z0-9_-]`), while `capability_id` keeps the canonical dotted id the
/// Core turn pipeline dispatches on.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeToolDef {
    /// Canonical capability id (e.g. `workspace.run`, `chat.speak`).
    pub capability_id: String,
    /// Wire function name (`native_tool_name(capability_id)`).
    pub name: String,
    /// Human/model-facing description (capability description + payload hint).
    pub description: String,
    /// JSON Schema for the tool arguments object.
    pub parameters: serde_json::Value,
    /// Places declared by the capability descriptor (fallback act `places`).
    pub places: Vec<String>,
    /// Triggering place of the current wake (fallback act `places` for
    /// communicative capabilities such as `chat.speak`).
    pub default_place: Option<String>,
}

/// Sanitizes a capability id into a legal OpenAI function name
/// (`[A-Za-z0-9_-]{1,64}`): every other byte (including `.`) becomes `_`.
#[must_use]
pub fn native_tool_name(capability_id: &str) -> String {
    let mut name: String = capability_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    while name.ends_with('_') {
        name.pop();
    }
    if name.is_empty() {
        "tool".to_owned()
    } else {
        name
    }
}

/// Generic JSON Schema shared by every native tool: the Mono turn contract
/// (`payload` plus routing/meta fields) expressed as function arguments.
/// Tool-specific argument JSON (e.g. `workspace.run`'s `{command, ...}`) is
/// carried inside the string `payload`, exactly as in a legacy ThoughtBatch act.
#[must_use]
pub fn native_tool_parameters() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": true,
        "properties": {
            "payload": {
                "type": "string",
                "description": "Capability payload as a string. For chat.speak this is the reply text shown to the user. For JSON-payload tools (workspace.run, workspace.write, skill.read, ...) this is the JSON-encoded arguments object as a string, e.g. {\"command\": \"ls\", \"cwd\": \".\"}."
            },
            "places": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Place ids this act targets: the triggering place for chat.speak/chat.send_media, or the capability's own declared place(s) for tool calls. Never empty."
            },
            "people": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Actor ids the act addresses (never place ids). Empty to address the whole room."
            },
            "human_prompt": {
                "type": ["string", "null"],
                "description": "One short, polite permission question in the user's language describing what you are about to do (e.g. 'May I save these notes to notes.md?'). Null only when there is genuinely nothing to ask."
            },
            "motivation": { "type": "integer", "minimum": 1, "maximum": 5 },
            "confidence_0_20": { "type": "integer", "minimum": 0, "maximum": 20 },
            "used_ids": {
                "type": "array",
                "items": { "type": "integer" },
                "description": "Event ids this act is based on; usually empty."
            }
        },
        "required": []
    })
}

/// Strict structured-output schema selection for [`ModelRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseSchemaMode {
    None,
    ThoughtBatchStrict,
    ClassificationVerdictStrict,
}

/// Stateless model invocation request (`store: false` on remote endpoints).
#[derive(Debug, Clone)]
pub struct ModelRequest {
    pub request_id: EventId,
    pub purpose: ModelPurpose,
    pub model: String,
    pub messages: Vec<ModelMessage>,
    pub response_schema: ResponseSchemaMode,
    pub parse_options: ParseOptions,
    pub timeout_ms: u64,
    pub max_output_tokens: Option<u32>,
    pub temperature: Option<f32>,
    /// Optional per-request reasoning effort override (overrides provider config when `Some`).
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Stable per-conversation or per-place identifier used to fill `{conversation_id}` in
    /// configured extra headers at run time.
    pub conversation_id: Option<String>,
    /// Additional per-request HTTP headers. Never contains credentials; values are not recorded.
    pub extra_headers: Vec<(String, String)>,
    /// Native function tools offered to live chat-completions providers (Wave 5).
    /// Empty keeps the legacy ThoughtBatch contract (scripted/mock providers and
    /// models without native tool support).
    pub native_tools: Vec<NativeToolDef>,
}

impl ModelRequest {
    /// Constructs a stateless text request with default `120_000 ms` timeout and strict schema matching `purpose`.
    #[must_use]
    pub fn text(
        request_id: EventId,
        purpose: ModelPurpose,
        model: impl Into<String>,
        system_prompt: impl Into<String>,
        user_prompt: impl Into<String>,
    ) -> Self {
        let response_schema = match purpose {
            ModelPurpose::Reason | ModelPurpose::Consolidate => {
                ResponseSchemaMode::ThoughtBatchStrict
            }
            ModelPurpose::Classify => ResponseSchemaMode::ClassificationVerdictStrict,
        };
        Self {
            request_id,
            purpose,
            model: model.into(),
            messages: vec![
                ModelMessage::text(MessageRole::System, system_prompt),
                ModelMessage::text(MessageRole::User, user_prompt),
            ],
            response_schema,
            parse_options: ParseOptions::default(),
            timeout_ms: 120_000,
            max_output_tokens: None,
            temperature: None,
            reasoning_effort: None,
            conversation_id: None,
            extra_headers: Vec::new(),
            native_tools: Vec::new(),
        }
    }
}

/// Token accounting reported for every provider call (including cached/reasoning tokens when stated).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: Option<u64>,
    #[serde(default)]
    pub reasoning_tokens: Option<u64>,
    pub total_tokens: u64,
}

/// Five canonical failure classes (`model-providers/spec.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderFailureClass {
    Authentication,
    RateLimit,
    Timeout,
    Server,
    InvalidOutput,
}

impl ProviderFailureClass {
    /// Canonical snake_case label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Authentication => "authentication",
            Self::RateLimit => "rate_limit",
            Self::Timeout => "timeout",
            Self::Server => "server",
            Self::InvalidOutput => "invalid_output",
        }
    }
}

impl fmt::Display for ProviderFailureClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Outcome recorded on every [`ModelCallRecord`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallOutcome {
    Success,
    Failed(ProviderFailureClass),
}

/// Per-call audit record emitted regardless of success or failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCallRecord {
    pub request_id: EventId,
    pub purpose: ModelPurpose,
    pub provider: String,
    pub model: String,
    pub usage: Option<TokenUsage>,
    pub latency_ms: u64,
    pub outcome: CallOutcome,
    #[serde(default)]
    pub strict_schema: bool,
}

/// Structured record of an output-format parse failure (24.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputFormatFailureRecord {
    pub purpose: ModelPurpose,
    pub field: String,
    pub reason: String,
    pub strict_schema: bool,
}

/// Typed decoded output returned on a successful model call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ModelOutput {
    ThoughtActs(ParsedModelActs),
    Verdict(ClassificationVerdict),
}

/// Successful model invocation result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelCallSuccess {
    pub record: ModelCallRecord,
    pub output: ModelOutput,
    pub raw_text: String,
}

impl ModelCallSuccess {
    /// Converts a reasoning/consolidation result into Core's [`Input::ModelResult`].
    #[must_use]
    pub fn into_core_input(self) -> Option<Input> {
        match self.output {
            ModelOutput::ThoughtActs(parsed) => Some(Input::ModelResult {
                request_id: self.record.request_id,
                acts: parsed.acts,
            }),
            ModelOutput::Verdict(_) => None,
        }
    }
}

/// Secret-free recoverable failure returned by a [`ModelProvider`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCallFailure {
    pub class: ProviderFailureClass,
    pub record: Box<ModelCallRecord>,
    pub status_code: Option<u16>,
    pub failed_wake: Option<Box<FailedWake>>,
    pub detail: String,
    #[serde(default)]
    pub raw_text: Option<String>,
}

impl ModelCallFailure {
    /// Converts this failure into Core's [`Input::ModelFailure`] so the loop continues safely.
    #[must_use]
    pub fn to_core_input(&self) -> Input {
        Input::ModelFailure {
            request_id: self.record.request_id,
            reason: self.to_string(),
        }
    }

    /// Returns the structured output-format failure record when `class == InvalidOutput`.
    #[must_use]
    pub fn output_format_record(&self) -> Option<OutputFormatFailureRecord> {
        if self.class != ProviderFailureClass::InvalidOutput {
            return None;
        }
        let (field, reason) = match &self.failed_wake {
            Some(fw) => (fw.field.clone(), fw.reason.clone()),
            None => ("output".to_owned(), self.detail.clone()),
        };
        Some(OutputFormatFailureRecord {
            purpose: self.record.purpose,
            field,
            reason,
            strict_schema: self.record.strict_schema,
        })
    }
}

impl fmt::Display for ModelCallFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "model call failed ({}, model '{}', latency {}ms): {}",
            self.class, self.record.model, self.record.latency_ms, self.detail
        )
    }
}

impl std::error::Error for ModelCallFailure {}

/// Single provider interface implemented by `scripted` and `openai` adapters.
pub trait ModelProvider: Send + Sync {
    /// Provider adapter name (e.g. `"scripted"`, `"openai_compatible"`).
    fn provider_name(&self) -> &str;

    /// Returns `true` for live HTTP/model adapters so optional non-essential background
    /// helpers (such as the async chat titler) never consume finite scripted test replies.
    fn is_live_remote(&self) -> bool {
        false
    }

    /// Executes a stateless model call under `request.timeout_ms`.
    fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure>;

    /// Like [`ModelProvider::invoke`], but a provider that can stream hands every text delta of
    /// the model output to `on_text` while it arrives. The returned value is identical to what
    /// `invoke` returns for the same output (same usage, same parsing); the callback is only an
    /// observer. The default does not stream: it calls `invoke` and never calls `on_text`.
    fn invoke_streaming(
        &self,
        request: &ModelRequest,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        let _ = on_text;
        self.invoke(request)
    }

    /// Like [`ModelProvider::invoke_streaming`], plus a sink for provider reasoning deltas
    /// (provider `reasoning` / thinking chunks, forwarded verbatim). The default ignores
    /// `on_reasoning` and delegates to `invoke_streaming`; only dialects that surface
    /// reasoning chunks override it. Reasoning is an observer-only side channel: it never
    /// enters the returned envelope.
    fn invoke_streaming_with_reasoning(
        &self,
        request: &ModelRequest,
        on_text: &mut dyn FnMut(&str),
        on_reasoning: &mut dyn FnMut(&str),
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        let _ = on_reasoning;
        self.invoke_streaming(request, on_text)
    }
}

/// Maps a non-success HTTP status code to a [`ProviderFailureClass`] (shared by HTTP dialects).
#[must_use]
pub(crate) const fn classify_http_status(code: u16) -> ProviderFailureClass {
    match code {
        401 | 403 => ProviderFailureClass::Authentication,
        429 => ProviderFailureClass::RateLimit,
        408 | 504 => ProviderFailureClass::Timeout,
        500..=599 => ProviderFailureClass::Server,
        _ => ProviderFailureClass::InvalidOutput,
    }
}

/// Base delay (ms) for exponential backoff on transient HTTP failures.
pub(crate) const RETRY_BASE_DELAY_MS: u64 = 500;
/// Maximum backoff cap (ms) for exponential backoff on transient HTTP failures.
pub(crate) const RETRY_MAX_DELAY_MS: u64 = 30_000;

/// Returns `true` when HTTP status `code` is transient and safe to retry (`408`, `429`, `500..=599`).
/// Non-retryable client errors (`400`, `401`, `403`, `404`, `422`) return `false`.
#[must_use]
pub(crate) const fn is_retryable_http_status(code: u16) -> bool {
    matches!(code, 408 | 429 | 500..=599)
}

/// Returns `true` for pre-stream transient `reqwest` transport or timeout errors.
#[must_use]
pub(crate) fn is_retryable_transport_error(err: &reqwest::Error) -> bool {
    err.is_timeout() || err.is_connect() || err.is_request()
}

fn random_u64() -> u64 {
    use std::collections::hash_map::RandomState;
    use std::hash::BuildHasher;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    RandomState::new().hash_one(seq)
}

/// Computes an AWS-style full-jitter delay in `0..=min(30_000, 500 * 2^(attempt-1))` ms.
#[must_use]
pub(crate) fn full_jitter_backoff_ms(attempt: u32) -> u64 {
    let cap_ms = backoff_cap_ms(attempt);
    if cap_ms == 0 {
        return 0;
    }
    random_u64() % (cap_ms + 1)
}

/// Exponential backoff ceiling `min(30_000, 500 * 2^(attempt-1))` ms for 1-based retry `attempt`.
#[must_use]
pub(crate) const fn backoff_cap_ms(attempt: u32) -> u64 {
    let raw_exp = attempt.saturating_sub(1);
    let exp = if raw_exp < 16 { raw_exp } else { 16 };
    let shift = 1_u64 << exp;
    let raw = RETRY_BASE_DELAY_MS.saturating_mul(shift);
    if raw < RETRY_MAX_DELAY_MS {
        raw
    } else {
        RETRY_MAX_DELAY_MS
    }
}

/// Parses an HTTP `Retry-After` header value (integer seconds or IMF-fixdate) into milliseconds.
#[must_use]
pub(crate) fn parse_retry_after_ms(raw: &str, now: std::time::SystemTime) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(secs.saturating_mul(1_000));
    }
    let target_secs = parse_http_date_unix_secs(trimmed)?;
    let now_secs = now
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map_or(0, |d| d.as_secs());
    Some(target_secs.saturating_sub(now_secs).saturating_mul(1_000))
}

fn parse_http_date_unix_secs(raw: &str) -> Option<u64> {
    let parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.len() != 6 {
        return None;
    }
    if !parts[5].eq_ignore_ascii_case("GMT") && !parts[5].eq_ignore_ascii_case("UTC") {
        return None;
    }
    let day = parts[1].parse::<u32>().ok()?;
    let month = match parts[2].to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year = parts[3].parse::<i64>().ok()?;
    if year < 1970 {
        return None;
    }
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let is_leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
            if is_leap { 29 } else { 28 }
        }
        _ => return None,
    };
    if !(1..=max_day).contains(&day) {
        return None;
    }

    let mut hms = parts[4].split(':');
    let hh = hms.next()?.parse::<u64>().ok()?;
    let mm = hms.next()?.parse::<u64>().ok()?;
    let ss = hms.next()?.parse::<u64>().ok()?;
    if hms.next().is_some() || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }

    let days = days_from_civil(year, month, day);
    if days < 0 {
        return None;
    }
    Some((days as u64) * 86_400 + hh * 3_600 + mm * 60 + ss)
}

const fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m_adj = (m as i64) + if m > 2 { -3 } else { 9 };
    let doy = (153 * m_adj + 2) / 5 + (d as i64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Wall-clock-bounded retry budget shared by HTTP model dialects.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RetryBudget {
    deadline: std::time::Instant,
    max_retries: u32,
    retries_used: u32,
}

impl RetryBudget {
    /// Creates a retry budget starting at `start` with total `timeout_ms` and `max_retries`.
    #[must_use]
    pub(crate) fn new(start: std::time::Instant, timeout_ms: u64, max_retries: u32) -> Self {
        Self {
            deadline: start + std::time::Duration::from_millis(timeout_ms),
            max_retries,
            retries_used: 0,
        }
    }

    /// Remaining wall-clock timeout budget before `deadline`.
    #[must_use]
    pub(crate) fn remaining(&self) -> std::time::Duration {
        self.deadline
            .saturating_duration_since(std::time::Instant::now())
    }

    /// Computes the next bounded retry delay at `now`, returning `None` if retries are
    /// exhausted or sleeping would consume the remaining wall-clock budget.
    #[must_use]
    pub(crate) fn next_delay_with(
        &self,
        retry_after_ms: Option<u64>,
        now: std::time::Instant,
        jitter_fn: impl FnOnce(u32) -> u64,
    ) -> Option<std::time::Duration> {
        if self.retries_used >= self.max_retries {
            return None;
        }
        let remaining = self.deadline.saturating_duration_since(now);
        if remaining.is_zero() {
            return None;
        }
        let next_attempt = self.retries_used + 1;
        let delay = match retry_after_ms {
            Some(ms) => std::time::Duration::from_millis(ms),
            None => std::time::Duration::from_millis(jitter_fn(next_attempt)),
        };
        if delay >= remaining {
            return None;
        }
        Some(delay)
    }

    /// Sleeps for the next retry delay and increments the retry counter.
    /// Returns `false` if no retry is allowed within `max_retries` or remaining `timeout_ms`.
    pub(crate) fn wait_for_retry(&mut self, retry_after_ms: Option<u64>) -> bool {
        let now = std::time::Instant::now();
        let Some(delay) = self.next_delay_with(retry_after_ms, now, full_jitter_backoff_ms) else {
            return false;
        };
        if !delay.is_zero() {
            std::thread::sleep(delay);
        }
        if self.remaining().is_zero() {
            return false;
        }
        self.retries_used += 1;
        true
    }
}

fn extract_places_bracket_list(line: &str) -> Vec<String> {
    let Some(start) = line.find("places=[") else {
        return Vec::new();
    };
    let rest = &line[start + "places=[".len()..];
    let Some(end) = rest.find(']') else {
        return Vec::new();
    };
    rest[..end]
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

pub(crate) fn lookup_cap_places_from_request(
    request: &ModelRequest,
    capability_id: &str,
) -> Vec<String> {
    if let Some(def) = request
        .native_tools
        .iter()
        .find(|d| d.capability_id == capability_id)
    {
        if (capability_id == "chat.speak" || capability_id == "chat.send_media")
            && let Some(dp) = def.default_place.as_ref().filter(|s| !s.is_empty())
        {
            return vec![dp.clone()];
        }
        if !def.places.is_empty() {
            return def.places.clone();
        }
        if let Some(dp) = def.default_place.as_ref().filter(|s| !s.is_empty()) {
            return vec![dp.clone()];
        }
    }
    let prefix = format!("- {capability_id} ");
    for msg in &request.messages {
        for part in &msg.parts {
            if let MessagePart::Text(txt) = part {
                for line in txt.lines() {
                    if line.trim_start().starts_with(&prefix) {
                        let places = extract_places_bracket_list(line);
                        if !places.is_empty() {
                            return places;
                        }
                    }
                }
            }
        }
    }
    Vec::new()
}

pub(crate) fn infer_default_place_from_request(request: &ModelRequest) -> Option<String> {
    if let Some(dp) = request
        .native_tools
        .iter()
        .find_map(|d| d.default_place.as_ref().filter(|s| !s.is_empty()).cloned())
    {
        return Some(dp);
    }
    let speak_places = lookup_cap_places_from_request(request, "chat.speak");
    if let Some(first) = speak_places.into_iter().next() {
        return Some(first);
    }
    for msg in &request.messages {
        for part in &msg.parts {
            if let MessagePart::Text(txt) = part {
                for line in txt.lines() {
                    let trimmed = line.trim_start();
                    if trimmed.starts_with("- ") {
                        for p in extract_places_bracket_list(trimmed) {
                            if p != "*" && p != "__concierge__" {
                                return Some(p);
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

/// Shared parser entrypoint used identically by `scripted` and HTTP providers (`9.6`).
pub(crate) fn decode_model_response(
    provider_name: &str,
    request: &ModelRequest,
    resolved_model: String,
    raw_text: String,
    usage: Option<TokenUsage>,
    latency_ms: u64,
) -> Result<ModelCallSuccess, ModelCallFailure> {
    let strict_schema = request.response_schema != ResponseSchemaMode::None;
    let build_record = |outcome: CallOutcome| ModelCallRecord {
        request_id: request.request_id,
        purpose: request.purpose,
        provider: provider_name.to_owned(),
        model: resolved_model.clone(),
        usage,
        latency_ms,
        outcome,
        strict_schema,
    };

    let mut parse_source = raw_text.clone();
    if request.purpose == ModelPurpose::Reason {
        let default_place = infer_default_place_from_request(request);
        let cap_lookup = |cap_id: &str| lookup_cap_places_from_request(request, cap_id);
        match salvage_embedded_acts(&raw_text, default_place.as_deref(), Some(&cap_lookup)) {
            SalvageAttempt::SalvagedEnvelope(envelope) => {
                parse_source = envelope;
            }
            SalvageAttempt::Unparseable => {
                let fw = FailedWake::new(
                    "output",
                    "model output contained unparseable act-like JSON or [ACT: ...] syntax",
                );
                let detail = fw.to_string();
                return Err(ModelCallFailure {
                    class: ProviderFailureClass::InvalidOutput,
                    record: Box::new(build_record(CallOutcome::Failed(
                        ProviderFailureClass::InvalidOutput,
                    ))),
                    status_code: Some(200),
                    failed_wake: Some(Box::new(fw)),
                    detail,
                    raw_text: Some(raw_text),
                });
            }
            SalvageAttempt::NotActLike => {}
        }
    }

    let output = match request.purpose {
        ModelPurpose::Reason | ModelPurpose::Consolidate => {
            match parse_thought_output_with_options(&parse_source, request.parse_options) {
                Ok(parsed) => ModelOutput::ThoughtActs(parsed),
                Err(fw) => {
                    let detail = fw.to_string();
                    return Err(ModelCallFailure {
                        class: ProviderFailureClass::InvalidOutput,
                        record: Box::new(build_record(CallOutcome::Failed(
                            ProviderFailureClass::InvalidOutput,
                        ))),
                        status_code: Some(200),
                        failed_wake: Some(Box::new(fw)),
                        detail,
                        raw_text: Some(raw_text),
                    });
                }
            }
        }
        ModelPurpose::Classify => match parse_classification_verdict(&raw_text) {
            Ok(verdict) => ModelOutput::Verdict(verdict),
            Err(fw) => {
                // Schema-free classify callers (chat titler) asked for plain
                // text via ResponseSchemaMode::None: surface the raw reply
                // as the verdict label instead of failing InvalidOutput.
                // Strict-schema classify callers keep the failure contract.
                let label = raw_text.trim();
                if request.response_schema == ResponseSchemaMode::None && !label.is_empty() {
                    ModelOutput::Verdict(ClassificationVerdict {
                        protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
                        label: label.to_owned(),
                        score: None,
                        rationale: None,
                    })
                } else {
                    let detail = fw.to_string();
                    return Err(ModelCallFailure {
                        class: ProviderFailureClass::InvalidOutput,
                        record: Box::new(build_record(CallOutcome::Failed(
                            ProviderFailureClass::InvalidOutput,
                        ))),
                        status_code: Some(200),
                        failed_wake: Some(Box::new(fw)),
                        detail,
                        raw_text: Some(raw_text),
                    });
                }
            }
        },
    };

    Ok(ModelCallSuccess {
        record: build_record(CallOutcome::Success),
        output,
        raw_text,
    })
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn classify_without_schema_accepts_plain_text_reply() {
        // Chat titler contract (live repro): ResponseSchemaMode::None plus a
        // plain-text reply must succeed with the raw reply as label, never
        // fail InvalidOutput on classification JSON parsing.
        let mut req = ModelRequest::text(
            EventId::new(7),
            ModelPurpose::Classify,
            "muse-ember",
            "sys",
            "user",
        );
        req.response_schema = ResponseSchemaMode::None;
        let out = decode_model_response(
            "openai",
            &req,
            "muse-ember".to_owned(),
            "Probabilitas Bersyarat".to_owned(),
            None,
            1,
        )
        .expect("plain classify reply with None schema must succeed");
        match out.output {
            ModelOutput::Verdict(verdict) => {
                assert_eq!(verdict.label, "Probabilitas Bersyarat");
            }
            other => panic!("expected Verdict, got {other:?}"),
        }

        // Strict-schema classify keeps failing on non-JSON replies.
        let strict = ModelRequest::text(
            EventId::new(8),
            ModelPurpose::Classify,
            "muse-ember",
            "sys",
            "user",
        );
        assert!(
            strict.response_schema != ResponseSchemaMode::None,
            "default classify schema must stay strict"
        );
        assert!(
            decode_model_response(
                "openai",
                &strict,
                "muse-ember".to_owned(),
                "Probabilitas Bersyarat".to_owned(),
                None,
                1,
            )
            .is_err(),
            "strict classify must still reject plain-text replies"
        );
    }

    #[test]
    fn retry_status_classification_matches_transient_policy() {
        for code in [408_u16, 429, 500, 502, 503, 504, 599] {
            assert!(is_retryable_http_status(code), "{code} should retry");
        }
        for code in [200_u16, 400, 401, 403, 404, 422] {
            assert!(!is_retryable_http_status(code), "{code} must not retry");
        }
    }

    #[test]
    fn parse_retry_after_supports_seconds_and_http_date() {
        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert_eq!(parse_retry_after_ms("0", now), Some(0));
        assert_eq!(parse_retry_after_ms(" 3 ", now), Some(3_000));
        assert_eq!(parse_retry_after_ms("", now), None);
        assert_eq!(parse_retry_after_ms("not-a-date", now), None);
        assert_eq!(
            parse_retry_after_ms("Wed, 31 Feb 2024 00:00:00 GMT", now),
            None
        );

        // 2023-11-14 22:13:20 UTC == 1_700_000_000; +12s == 22:13:32 GMT.
        assert_eq!(
            parse_retry_after_ms("Tue, 14 Nov 2023 22:13:32 GMT", now),
            Some(12_000)
        );
        // Past HTTP-date clamps to 0ms delay.
        assert_eq!(
            parse_retry_after_ms("Wed, 21 Oct 2015 07:28:00 GMT", now),
            Some(0)
        );
    }

    #[test]
    fn backoff_cap_and_full_jitter_stay_within_bounds() {
        assert_eq!(backoff_cap_ms(1), 500);
        assert_eq!(backoff_cap_ms(2), 1_000);
        assert_eq!(backoff_cap_ms(3), 2_000);
        assert_eq!(backoff_cap_ms(7), 30_000);
        assert_eq!(backoff_cap_ms(50), 30_000);

        for attempt in 1..=10 {
            let cap = backoff_cap_ms(attempt);
            let jitter = full_jitter_backoff_ms(attempt);
            assert!(
                jitter <= cap,
                "attempt {attempt}: jitter {jitter} exceeded cap {cap}"
            );
        }
    }

    #[test]
    fn retry_budget_respects_max_retries_retry_after_and_deadline() {
        let start = Instant::now();
        let zero = RetryBudget::new(start, 5_000, 0);
        assert_eq!(zero.next_delay_with(None, start, |_| 10), None);

        let mut budget = RetryBudget::new(start, 1_000, 2);
        // Retry-After < remaining is honored.
        assert_eq!(
            budget.next_delay_with(Some(400), start, |_| 10),
            Some(Duration::from_millis(400))
        );
        // Retry-After >= remaining is rejected so we never sleep past deadline or retry with 0ms left.
        assert_eq!(budget.next_delay_with(Some(1_000), start, |_| 10), None);
        assert_eq!(budget.next_delay_with(Some(60_000), start, |_| 10), None);
        // Once deadline has elapsed, no retry is allowed.
        assert_eq!(
            budget.next_delay_with(None, start + Duration::from_millis(1_000), |_| 0),
            None
        );
        // Zero-delay wait consumes 1 retry slot; 2nd also works; 3rd is denied.
        assert!(budget.wait_for_retry(Some(0)));
        assert!(budget.wait_for_retry(Some(0)));
        assert!(!budget.wait_for_retry(Some(0)));
        let _ = SystemTime::now();
    }

    #[test]
    fn decode_model_response_salvages_bracket_acts_and_trailing_json_after_preamble() {
        let mut req = ModelRequest::text(
            EventId::new(1),
            ModelPurpose::Reason,
            "generate-content-test-model",
            "- chat.speak schema_hash=h1 places=[web:concierge] comm=true\n- system.config_set schema_hash=h2 places=[__concierge__,web:concierge] comm=false\n- system.soul_manage schema_hash=h3 places=[__concierge__,web:concierge] comm=false",
            "Atur jam tenang 22:00 sampai 07:00",
        );
        // 1. Legacy [ACT: ...] bracket acts (Re-Audit #4 generate_content repro)
        let bracket_raw = "[ACT: chat.speak Baik, saya atur jam tenang sekarang.] [ACT: system.config_set valve.quiet_hours=true valve.quiet_hours_start=22:00 valve.quiet_hours_end=07:00]";
        let ok = decode_model_response(
            "generate_content",
            &req,
            "generate-content-test-model".to_owned(),
            bracket_raw.to_owned(),
            None,
            10,
        )
        .expect("bracket acts must salvage");
        let ModelOutput::ThoughtActs(parsed) = ok.output else {
            panic!("expected ThoughtActs");
        };
        assert!(!parsed.fallback_plain_text);
        assert_eq!(parsed.acts.len(), 2);
        match &parsed.acts[1] {
            monoharness_protocol::ThoughtAct::Act {
                capability_id,
                places,
                payload,
                ..
            } => {
                assert_eq!(capability_id.as_str(), "system.config_set");
                assert_eq!(places[0].as_str(), "__concierge__");
                let payload_json: serde_json::Value =
                    serde_json::from_slice(&payload.0).expect("valid config_set JSON payload");
                assert_eq!(payload_json["valve.quiet_hours"], true);
                assert_eq!(payload_json["valve.quiet_hours_start"], "22:00");
                assert_eq!(payload_json["valve.quiet_hours_end"], "07:00");
            }
            other => panic!("expected Act, got {other:?}"),
        }

        // 2. Preamble followed by trailing act JSON (Re-Audit #4 Muse/parity repro)
        req.native_tools.push(NativeToolDef {
            name: native_tool_name("system.soul_manage"),
            capability_id: "system.soul_manage".to_owned(),
            description: "Manage soul".to_owned(),
            places: vec!["__concierge__".to_owned()],
            default_place: Some("web:concierge".to_owned()),
            parameters: native_tool_parameters(),
        });
        let trailing_raw = "Baik, saya simpan preferensi bahasa Indonesia sekarang.\n{\"capability_id\":\"system.soul_manage\",\"act\":\"act\",\"payload\":{\"action\":\"add_fact\",\"fact\":\"Selalu jawab dalam bahasa Indonesia\"}}";
        let ok2 = decode_model_response(
            "openai_compatible",
            &req,
            "muse".to_owned(),
            trailing_raw.to_owned(),
            None,
            10,
        )
        .expect("trailing act JSON after preamble must salvage");
        let ModelOutput::ThoughtActs(parsed2) = ok2.output else {
            panic!("expected ThoughtActs");
        };
        assert!(!parsed2.fallback_plain_text);
        assert_eq!(parsed2.acts.len(), 2);
        match &parsed2.acts[0] {
            monoharness_protocol::ThoughtAct::Act { capability_id, .. } => {
                assert_eq!(capability_id.as_str(), "chat.speak");
            }
            other => panic!("expected preamble speak Act, got {other:?}"),
        }
        match &parsed2.acts[1] {
            monoharness_protocol::ThoughtAct::Act {
                capability_id,
                places,
                ..
            } => {
                assert_eq!(capability_id.as_str(), "system.soul_manage");
                assert_eq!(places[0].as_str(), "__concierge__");
            }
            other => panic!("expected soul_manage Act, got {other:?}"),
        }
    }
}
