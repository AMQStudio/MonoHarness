//! Unified language-model provider trait, request/response envelopes, usage records,
//! and secret-free failure classification.

use crate::disclosure::unwrap_tool_call;
use core::fmt;

use monoharness_core::{Input, ModelPurpose};
use monoharness_protocol::{ClassificationVerdict, EventId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::attachments::ResolvedAttachment;
use crate::parse::{
    FailedWake, ParseOptions, ParsedModelActs, SalvageAttempt, parse_classification_verdict,
    parse_thought_output_with_options, salvage_embedded_acts,
};

pub mod common;
pub mod discovery;
pub mod genai_adapter;
pub mod generate_content;
pub mod messages;
pub mod reasoning_params;
pub mod registry;
pub mod scripted;
pub(crate) mod sse;
mod written_calls;

pub use common::{
    DEFAULT_OUTPUT_LIMIT_PARAM, DEFAULT_SILENCE_TIMEOUT_MS, DEFAULT_STREAM_IDLE_TIMEOUT_MS,
    ExtraHeaderValue, MAX_STREAM_TOTAL_CAP_MS, NO_TIME_LIMIT_MS, OutputLimitProfile,
    PRODUCT_DEFAULT_MAX_OUTPUT_TOKENS, ReasoningEffort, UsageFieldPaths,
    validate_extra_header_name,
};
pub use discovery::{
    DEFAULT_DISCOVERY_TIMEOUT, DiscoveredModel, DiscoveryCache, ModelListError, list_models,
    parse_models_response,
};
pub use genai_adapter::{
    GenAiDialect, GenAiModelConfig, GenAiModelProvider, GenAiTelemetrySnapshot, KeyLookup,
};
pub use generate_content::{GenerateContentModelConfig, GenerateContentModelProvider};
pub use messages::{MessagesModelConfig, MessagesModelProvider};
pub use reasoning_params::{ShapedReasoning, normalize_efforts, shape_reasoning};
pub use registry::Dialect;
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

/// Non-wire metadata carried alongside a rendered transcript [`ModelMessage`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TranscriptMessageMeta {
    /// Event ids represented by this message (for compaction lineage and audience intersection).
    pub event_ids: Vec<EventId>,
    /// True only for the root event that started a logical turn (never for joined messages).
    pub is_turn_start: bool,
    /// True when this message belongs to the running turn's kept person messages (root + joined).
    pub is_turn_message: bool,
    /// True when this message is a non-communicative tool call record.
    pub is_tool_call: bool,
    /// True when this message is a tool result record.
    pub is_tool_result: bool,
    /// Action/call reference pairing a tool call with its result so cuts never separate them.
    pub call_ref: Option<String>,
    /// When this message is a prior compacted summary, the source ids it covered.
    pub prior_source_ids: Vec<EventId>,
}

/// One ordered message in a stateless [`ModelRequest`].
#[derive(Debug, Clone)]
pub struct ModelMessage {
    pub role: MessageRole,
    pub parts: Vec<MessagePart>,
    /// Local-only metadata used by compaction; never serialized to providers.
    pub meta: Option<TranscriptMessageMeta>,
}

impl ModelMessage {
    /// Builds a text-only message for `role`.
    #[must_use]
    pub fn text(role: MessageRole, content: impl Into<String>) -> Self {
        Self {
            role,
            parts: vec![MessagePart::Text(content.into())],
            meta: None,
        }
    }

    /// Builds a text-only message carrying local compaction metadata.
    #[must_use]
    pub fn with_meta(
        role: MessageRole,
        content: impl Into<String>,
        meta: TranscriptMessageMeta,
    ) -> Self {
        Self {
            role,
            parts: vec![MessagePart::Text(content.into())],
            meta: Some(meta),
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
        Self {
            role,
            parts,
            meta: None,
        }
    }
}

/// One native function-tool definition offered to the model.
///
/// Live OpenAI-compatible providers receive real `tools` (not just the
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

/// Arguments schema of a tool whose capability declares none: the capability's own arguments as a
/// string. Everything else an act needs, the runtime fills in.
#[must_use]
pub fn native_tool_parameters() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "payload": { "type": "string", "description": "Arguments as a JSON object string." }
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
    /// Native function tools offered to live chat-completions providers.
    /// Empty keeps the legacy ThoughtBatch contract (scripted/mock providers and
    /// models without native tool support).
    pub native_tools: Vec<NativeToolDef>,
    /// Definitions of the capabilities listed by name. Never sent to the provider; a reply that
    /// calls one is read with them.
    pub on_demand_tools: Vec<NativeToolDef>,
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
            on_demand_tools: Vec::new(),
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
    /// The provider rejected the request itself (HTTP 400/422); never retried or rewritten.
    InvalidRequest,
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
            Self::InvalidRequest => "invalid_request",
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

    /// Returns `true` when this provider supports native function tool definitions
    /// (`ModelRequest::native_tools`).
    fn supports_native_tools(&self) -> bool {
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

    /// Like [`ModelProvider::invoke_streaming_with_reasoning`], plus an observer for raw
    /// upstream activity (including SSE keep-alive comment frames) so long reasoning
    /// calls are not killed by an idle deadline while the provider is still alive. It gets the wire
    /// name of a tool when the model begins to write a call to it.
    /// The default delegates to [`ModelProvider::invoke_streaming_with_reasoning`].
    fn invoke_streaming_with_activity(
        &self,
        request: &ModelRequest,
        on_text: &mut dyn FnMut(&str),
        on_reasoning: &mut dyn FnMut(&str),
        on_activity: &mut dyn FnMut(Option<&str>),
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        let _ = on_activity;
        self.invoke_streaming_with_reasoning(request, on_text, on_reasoning)
    }
}

/// Maps a non-success HTTP status code to a [`ProviderFailureClass`] (shared by HTTP dialects).
#[must_use]
pub(crate) const fn classify_http_status(code: u16) -> ProviderFailureClass {
    match code {
        401 | 403 => ProviderFailureClass::Authentication,
        400 | 422 => ProviderFailureClass::InvalidRequest,
        429 => ProviderFailureClass::RateLimit,
        408 | 504 => ProviderFailureClass::Timeout,
        500..=599 => ProviderFailureClass::Server,
        _ => ProviderFailureClass::InvalidOutput,
    }
}

/// The HTTP status that an error text names. A number inside a longer word is none: the reference
/// `…-5ca66f95b401` says nothing about a key.
#[must_use]
pub fn http_status_in(text: &str) -> Option<u16> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| word.len() == 3)
        .filter_map(|word| word.parse().ok())
        .find(|status| (400..=599).contains(status))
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

/// Computes an AWS-style full-jitter delay in `0..=min(30_000, base * 2^(attempt-1))` ms.
#[must_use]
pub(crate) fn full_jitter_backoff_with_base_ms(attempt: u32, base_ms: u64) -> u64 {
    let cap_ms = backoff_cap_with_base_ms(attempt, base_ms);
    if cap_ms == 0 {
        return 0;
    }
    random_u64() % (cap_ms + 1)
}

/// Exponential backoff ceiling `min(30_000, base * 2^(attempt-1))` ms for 1-based retry `attempt`.
#[must_use]
pub(crate) const fn backoff_cap_with_base_ms(attempt: u32, base_ms: u64) -> u64 {
    let raw_exp = attempt.saturating_sub(1);
    let exp = if raw_exp < 16 { raw_exp } else { 16 };
    let shift = 1_u64 << exp;
    let raw = base_ms.saturating_mul(shift);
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
    backoff_base_ms: u64,
}

impl RetryBudget {
    /// Creates a retry budget starting at `start` with total `timeout_ms` and `max_retries`.
    #[must_use]
    pub(crate) fn new(start: std::time::Instant, timeout_ms: u64, max_retries: u32) -> Self {
        Self {
            deadline: start + std::time::Duration::from_millis(timeout_ms),
            max_retries,
            retries_used: 0,
            backoff_base_ms: RETRY_BASE_DELAY_MS,
        }
    }

    /// Overrides the exponential backoff base delay (provider-declared `backoff_base_ms`).
    #[must_use]
    pub(crate) const fn with_backoff_base_ms(mut self, base_ms: u64) -> Self {
        self.backoff_base_ms = base_ms;
        self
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
        let Some(delay) = self.next_delay_with(retry_after_ms, now, |n| {
            full_jitter_backoff_with_base_ms(n, self.backoff_base_ms)
        }) else {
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

    /// Async-friendly retry delay calculation that checks budget and increments `retries_used`
    /// after the caller awaits `delay`.
    pub(crate) fn plan_retry_delay(
        &self,
        retry_after_ms: Option<u64>,
    ) -> Option<std::time::Duration> {
        let now = std::time::Instant::now();
        self.next_delay_with(retry_after_ms, now, |n| {
            full_jitter_backoff_with_base_ms(n, self.backoff_base_ms)
        })
    }

    /// Records a retry attempt once the async sleep completed while budget remains.
    pub(crate) fn commit_retry(&mut self) -> bool {
        if self.remaining().is_zero() {
            return false;
        }
        self.retries_used += 1;
        true
    }
}

/// A request the retry loop of a blocking HTTP dialect gave up on: what to report, with the
/// latency measured when it gave up.
pub(crate) struct SendFailure {
    pub(crate) class: ProviderFailureClass,
    pub(crate) status: Option<u16>,
    pub(crate) latency_ms: u64,
    pub(crate) detail: String,
}

/// Sends a blocking HTTP model request until it gets a response worth returning, retrying
/// transport errors, retryable HTTP statuses and failed body reads within `retry`. `build`
/// makes the request for the remaining budget. When `streaming` is set and the server answers
/// with `text/event-stream`, `fold_stream` reads the body and reports whether any text was
/// already emitted (a read error after emitted text is not retried).
pub(crate) fn send_with_retries(
    start: std::time::Instant,
    mut retry: RetryBudget,
    streaming: bool,
    mut build: impl FnMut(std::time::Duration) -> reqwest::blocking::RequestBuilder,
    mut fold_stream: impl FnMut(reqwest::blocking::Response) -> (bool, Result<String, (bool, String)>),
) -> Result<(reqwest::StatusCode, String), SendFailure> {
    let failure = |class, status, detail: &str| SendFailure {
        class,
        status,
        latency_ms: start.elapsed().as_millis() as u64,
        detail: detail.to_owned(),
    };
    loop {
        let remaining = retry.remaining();
        if remaining.is_zero() {
            let detail = "model request timeout budget exhausted";
            return Err(failure(ProviderFailureClass::Timeout, None, detail));
        }
        match build(remaining).send() {
            Ok(resp) => {
                let status = resp.status();
                let retry_after_ms = resp
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| parse_retry_after_ms(s, std::time::SystemTime::now()));
                let is_event_stream = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.to_ascii_lowercase().contains("text/event-stream"));
                let (emitted_text, body_result) =
                    if streaming && status.is_success() && is_event_stream {
                        fold_stream(resp)
                    } else {
                        (
                            false,
                            resp.text()
                                .map_err(|err| (err.is_timeout(), err.to_string())),
                        )
                    };
                match body_result {
                    Ok(body) => {
                        if !status.is_success()
                            && is_retryable_http_status(status.as_u16())
                            && retry.wait_for_retry(retry_after_ms)
                        {
                            continue;
                        }
                        return Ok((status, body));
                    }
                    Err((timed_out, detail)) => {
                        let ra = if !status.is_success() {
                            retry_after_ms
                        } else {
                            None
                        };
                        if !emitted_text && retry.wait_for_retry(ra) {
                            continue;
                        }
                        let class = if timed_out {
                            ProviderFailureClass::Timeout
                        } else {
                            ProviderFailureClass::Server
                        };
                        return Err(failure(class, Some(status.as_u16()), &detail));
                    }
                }
            }
            Err(err) => {
                if is_retryable_transport_error(&err) && retry.wait_for_retry(None) {
                    continue;
                }
                let class = if err.is_timeout() {
                    ProviderFailureClass::Timeout
                } else {
                    ProviderFailureClass::Server
                };
                let status = err.status().map(|s| s.as_u16());
                return Err(failure(class, status, &err.to_string()));
            }
        }
    }
}

/// Borrowed native tool call representation shared across provider adapters.
pub(crate) struct NativeToolCallInput<'a> {
    pub name: &'a str,
    pub arguments: Option<&'a Value>,
}

/// Argument keys consumed as act routing/meta fields rather than tool payload.
const NATIVE_ACT_META_KEYS: &[&str] = &[
    "places",
    "people",
    "human_prompt",
    "motivation",
    "confidence_0_20",
    "used_ids",
    "expected",
    "domain",
];

fn native_act_places(
    args: &Value,
    def: Option<&NativeToolDef>,
    communicative_fallback: bool,
) -> Vec<String> {
    let from_args: Vec<String> = args
        .get("places")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if !from_args.is_empty() {
        return from_args;
    }
    let Some(def) = def else {
        return Vec::new();
    };
    if communicative_fallback
        && let Some(place) = def.default_place.as_ref().filter(|s| !s.is_empty())
    {
        return vec![place.clone()];
    }
    if let Some(first) = def.places.first() {
        return vec![first.clone()];
    }
    def.default_place
        .as_ref()
        .filter(|s| !s.is_empty())
        .cloned()
        .into_iter()
        .collect()
}

pub(crate) fn tool_call_arguments_valid(args: &Value) -> bool {
    match args {
        Value::Object(_) => true,
        Value::String(raw) => serde_json::from_str::<Value>(raw).is_ok_and(|v| v.is_object()),
        _ => false,
    }
}

/// Splits the arguments of a call into those for the runtime and those of the tool. A name that
/// the tool declares itself, such as `domain`, belongs to the tool.
fn split_native_args(
    args: &Value,
    def: Option<&NativeToolDef>,
    capability_id: &str,
) -> (Value, serde_json::Map<String, Value>) {
    let declares = |key: &str| {
        let declared = def.map(|d| &d.parameters["properties"][key]);
        capability_id != "chat.speak"
            && key != "human_prompt"
            && declared
                .is_some_and(|p| !p.is_null() && *p != native_tool_parameters()["properties"][key])
    };
    let (own, runtime) = args
        .as_object()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .partition::<serde_json::Map<_, _>, _>(|(key, _)| {
            declares(key) || (key != "payload" && !NATIVE_ACT_META_KEYS.contains(&key.as_str()))
        });
    (Value::Object(runtime), own)
}

fn native_act_payload(
    args: &Value,
    own: serde_json::Map<String, Value>,
    capability_id: &str,
) -> String {
    // Only `chat.speak` carries plain text; every other capability expects a JSON
    // object payload, so a no-argument tool call must send `"{}"` (never `""`).
    let plain_text = capability_id == "chat.speak";
    let empty_payload = || {
        if plain_text {
            String::new()
        } else {
            "{}".to_owned()
        }
    };
    if let Some(payload) = args.get("payload") {
        return match payload {
            Value::String(s) if s.is_empty() => empty_payload(),
            Value::String(s) => {
                // Some models double-encode the payload as a JSON string containing a
                // JSON object (`"{\"path\":...}"`). Unwrap one layer for JSON tools so
                // the gateway receives an object payload instead of ERR_INVALID_PAYLOAD.
                if !plain_text
                    && let Ok(Value::String(inner)) = serde_json::from_str::<Value>(s.trim())
                    && serde_json::from_str::<Value>(inner.trim()).is_ok_and(|v| v.is_object())
                {
                    inner
                } else {
                    s.clone()
                }
            }
            Value::Null => empty_payload(),
            other => other.to_string(),
        };
    }
    if own.is_empty() {
        empty_payload()
    } else {
        Value::Object(own).to_string()
    }
}

/// The arguments of a message under the names that models take from other tools: `text` for the
/// words and `chat` for where they go. Words for somebody else must not appear in this chat.
fn message_arguments(capability_id: &str, args: &Value) -> Value {
    let mut args = args.clone();
    if capability_id != "chat.speak" {
        return args;
    }
    if let Some(named) = args.as_object_mut() {
        if !named.contains_key("payload") {
            let words = ["text", "message", "content"];
            if let Some(words) = words.iter().find_map(|key| named.remove(*key)) {
                named.insert("payload".to_owned(), words);
            }
        }
        if !named.contains_key("places") {
            let chats = ["chat", "place", "to"];
            match chats.iter().find_map(|key| named.remove(*key)) {
                Some(Value::Array(chats)) => named.insert("places".to_owned(), chats.into()),
                Some(chat) => named.insert("places".to_owned(), json!([chat])),
                None => None,
            };
        }
    }
    args
}

/// The arguments of a message that a model put inside its text, as an object or written out.
/// Without this, words for somebody else would appear in the present chat.
fn spoken_arguments(capability_id: &str, args: &Value) -> Option<Value> {
    if capability_id != "chat.speak" {
        return None;
    }
    let payload = args.get("payload")?;
    let written = payload
        .as_str()
        .map(|text| serde_json::from_str(text.trim()));
    let inner = written.map_or_else(|| Some(payload.clone()), Result::ok)?;
    let mut inner = message_arguments(capability_id, &inner);
    let keys = inner.as_object_mut()?;
    // An answer may be a piece of JSON; one that asks for permission or is an object is not.
    let is_meant = payload.is_object() || !args["human_prompt"].is_null() || keys.len() > 1;
    let known = |key: &String| key == "payload" || NATIVE_ACT_META_KEYS.contains(&key.as_str());
    if !is_meant || !keys.get("payload")?.is_string() || !keys.keys().all(known) {
        return None;
    }
    for (key, value) in args.as_object()? {
        keys.entry(key.clone()).or_insert_with(|| value.clone());
    }
    Some(inner)
}

fn native_act_json(
    capability_id: &str,
    args: &Value,
    def: Option<&NativeToolDef>,
    communicative_fallback: bool,
) -> Value {
    let named = message_arguments(capability_id, args);
    let args = &spoken_arguments(capability_id, &named).unwrap_or(named);
    let (args, own) = split_native_args(args, def, capability_id);
    let places = native_act_places(&args, def, communicative_fallback);
    let people: Vec<String> = args
        .get("people")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !places.iter().any(|p| p == s))
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let motivation = args
        .get("motivation")
        .and_then(Value::as_i64)
        .unwrap_or(4)
        .clamp(1, 5);
    let confidence = args
        .get("confidence_0_20")
        .and_then(Value::as_i64)
        .unwrap_or(16)
        .clamp(0, 20);
    let used_ids: Vec<Value> = args
        .get("used_ids")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_u64().map(Value::from))
                .collect()
        })
        .unwrap_or_default();
    let mut act = json!({
        "act": "act",
        "capability_id": capability_id,
        "places": places,
        "people": people,
        "payload": native_act_payload(&args, own, capability_id),
        "motivation": motivation,
        "confidence_0_20": confidence,
        "used_ids": used_ids,
    });
    if let Some(hp) = args.get("human_prompt") {
        match hp {
            Value::String(s) => act["human_prompt"] = json!(s),
            Value::Null => act["human_prompt"] = Value::Null,
            _ => {}
        }
    }
    for key in ["expected", "domain"] {
        if matches!(args.get(key), Some(Value::String(_)) | Some(Value::Null)) {
            act[key] = args[key].clone();
        }
    }
    act
}

/// Classification of native-mode reply text for the anti-leak guard.
pub(crate) enum ActLikeContent {
    Plain,
    ActsEnvelope,
    SalvagedBurst(String),
    Unparseable,
}

pub(crate) fn classify_act_like_content(content: &str, request: &ModelRequest) -> ActLikeContent {
    let trimmed = crate::parse::strip_json_code_fence(content);
    if trimmed.starts_with('{')
        && let Ok(value) = serde_json::from_str::<Value>(trimmed)
        && value.get("acts").is_some()
    {
        return ActLikeContent::ActsEnvelope;
    }
    let default_place = infer_default_place_from_request(request);
    let cap_lookup = |cap_id: &str| lookup_cap_places_from_request(request, cap_id);
    match salvage_embedded_acts(content, default_place.as_deref(), Some(&cap_lookup)) {
        SalvageAttempt::NotActLike => ActLikeContent::Plain,
        SalvageAttempt::SalvagedEnvelope(env) => ActLikeContent::SalvagedBurst(env),
        SalvageAttempt::Unparseable => ActLikeContent::Unparseable,
    }
}

pub(crate) fn synthesize_acts_from_native_tool_calls(
    content: &str,
    tool_calls: &[NativeToolCallInput<'_>],
    defs: &[NativeToolDef],
    on_demand: &[NativeToolDef],
) -> String {
    let mut acts: Vec<Value> = Vec::new();
    let mut has_speak_call = false;
    let mut converted: Vec<Value> = Vec::new();
    let find = |wanted: &str| {
        defs.iter()
            .chain(on_demand)
            .find(|d| d.name == wanted || d.capability_id == wanted)
    };
    for call in tool_calls {
        let mut def = find(call.name);
        let mut capability_id = def
            .map(|d| d.capability_id.clone())
            .unwrap_or_else(|| call.name.to_owned());
        let args_owned: Value = match call.arguments {
            Some(Value::String(s)) => {
                serde_json::from_str(s).unwrap_or_else(|_| json!({ "payload": s }))
            }
            Some(other) => other.clone(),
            None => json!({}),
        };
        let mut args_value: Value = if args_owned.is_object() {
            args_owned
        } else {
            json!({ "payload": args_owned })
        };
        if let Some((target, args)) = unwrap_tool_call(&capability_id, &args_value) {
            // A target nobody listed keeps the wrapper's definition, so the act still names the
            // trigger place and is refused by its own name.
            let listed = find(&target);
            capability_id = listed.map_or(target, |d| d.capability_id.clone());
            def = listed.or(def);
            args_value = args;
        }
        if capability_id == "chat.speak" {
            has_speak_call = true;
        }
        let communicative = capability_id == "chat.speak" || capability_id == "chat.send_media";
        converted.push(native_act_json(
            &capability_id,
            &args_value,
            def,
            communicative,
        ));
    }
    if !has_speak_call
        && !content.trim().is_empty()
        && let Some(speak_def) = defs.iter().find(|d| d.capability_id == "chat.speak")
    {
        let preamble_args = json!({ "payload": content });
        acts.push(native_act_json(
            "chat.speak",
            &preamble_args,
            Some(speak_def),
            true,
        ));
    }
    acts.extend(converted);
    json!({ "acts": acts }).to_string()
}

pub(crate) fn synthesize_single_speak_acts(content: &str, defs: &[NativeToolDef]) -> String {
    let offered = |id: &str| defs.iter().find(|d| d.capability_id == id);
    let act = if let Some(speak) = offered("chat.speak") {
        let args = json!({ "payload": content });
        native_act_json("chat.speak", &args, Some(speak), true)
    } else if let Some(report) = offered("task.report") {
        // A side task speaks to nobody: its final words are its report.
        let args = json!({ "status": "completed", "result": content });
        native_act_json("task.report", &args, Some(report), false)
    } else {
        return content.to_owned();
    };
    json!({ "acts": [act] }).to_string()
}

pub(crate) fn strip_markdown_json_fence(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("```") else {
        return raw.to_owned();
    };
    let after_lang = rest.find('\n').map_or(rest, |idx| &rest[idx + 1..]);
    let Some(inner) = after_lang.trim_end().strip_suffix("```") else {
        return raw.to_owned();
    };
    let inner = inner.trim();
    if inner.starts_with('{') || inner.starts_with('[') {
        inner.to_owned()
    } else {
        raw.to_owned()
    }
}

pub(crate) const THOUGHT_BATCH_PROMPT_SCHEMA: &str = "\n\n[OUTPUT_SCHEMA]\n\
Return ONLY a single raw JSON object (no markdown fences, no commentary) with ONLY the top-level key \"acts\" (array). \
Do NOT add any other top-level keys (never put \"motivation\", \"thought\", or \"reasoning\" at the top level).\n\
Every item in \"acts\" must be one of these exact objects with NO extra or unknown keys:\n\
1) Reply or invoke a capability:\n\
{\"act\":\"act\",\"capability_id\":\"chat.speak\",\"places\":[\"<trigger_place_id>\"],\"people\":[],\"payload\":\"<reply text>\",\"motivation\":4,\"confidence_0_20\":16,\"used_ids\":[]}\n\
Allowed keys ONLY for \"act\":\"act\": act, capability_id, places (non-empty string array), people (actor id array, never place ids), payload (string), motivation (int 1..5), confidence_0_20 (int 0..20), used_ids (int array), optional: expected, domain, human_prompt (string or null).\n\
Whenever you emit an \"act\" action, ALWAYS include \"human_prompt\": ONE short, polite permission question written naturally in the same language as the user's conversation (e.g. \"May I save these notes to notes.md?\") describing what you are about to do; never put capability IDs, hashes, or other technical identifiers in it. Set it null only when there is genuinely nothing to ask permission for.\n\
2) Internal thought / stay silent:\n\
{\"act\":\"think\",\"thought\":\"<text>\",\"motivation\":2,\"confidence_0_20\":14,\"used_ids\":[]}\n\
Allowed keys ONLY for \"act\":\"think\": act, thought, motivation (int 1..5), confidence_0_20 (int 0..20), used_ids (int array), optional: importance, basis, value, cost, domain.\n\
3) Other valid act kinds (strict keys only, no extra fields): \"expect\", \"resolve\", \"revise\", \"consolidate\".\n\
Before any long-running work or approval request, include a short friendly chat.speak preamble act first so the user is never left to silence or a bare approval bar; run independent tool acts together in the same batch. Commands still running after about 10 seconds move to the background automatically - keep the task open, acknowledge via chat.speak, never poll, and wait for the bg_job_completed wake before the final reply. Choose visuals yourself (inline Mermaid/SVG/interactive HTML for read-once explanations; chat.send_media presentation=artifact for durable deliverables).\n\
[/OUTPUT_SCHEMA]";

pub(crate) const CLASSIFY_PROMPT_SCHEMA: &str = "\n\n[OUTPUT_SCHEMA]\n\
Return ONLY a single raw JSON object (no markdown fences, no commentary) with required key \"label\" (non-empty string) \
and optional keys \"score\" (number or null) and \"rationale\" (string or null). Do NOT add any other keys.\n\
Example: {\"label\":\"Short Topic Title\"}\n\
[/OUTPUT_SCHEMA]";

pub(crate) const CONSOLIDATE_PROMPT_SCHEMA: &str = "\n\n[OUTPUT_SCHEMA]\n\
Return ONLY a single raw JSON object (no markdown fences, no commentary) with ONLY the top-level key \"acts\" (array).\n\
Emit one \"consolidate\" act with NO \"motivation\" or \"confidence_0_20\" fields:\n\
{\"acts\":[{\"act\":\"consolidate\",\"output\":{\"consolidate_kind\":\"gist\",\"summary\":\"<lossless summary preserving exact ISO dates, entities, preferences/updates, file paths, line ranges, symbols, command outputs, errors, decisions, and remaining subtasks>\",\"about_ids\":[1,2],\"places\":[\"<place_id>\"],\"people\":[\"<actor_id>\"],\"domain\":null}}]}\n\
[/OUTPUT_SCHEMA]";

pub(crate) fn prompt_schema_hint(
    mode: ResponseSchemaMode,
    purpose: ModelPurpose,
) -> Option<&'static str> {
    match mode {
        ResponseSchemaMode::None => None,
        ResponseSchemaMode::ThoughtBatchStrict => Some(if purpose == ModelPurpose::Consolidate {
            CONSOLIDATE_PROMPT_SCHEMA
        } else {
            THOUGHT_BATCH_PROMPT_SCHEMA
        }),
        ResponseSchemaMode::ClassificationVerdictStrict => Some(CLASSIFY_PROMPT_SCHEMA),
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
        // Schema-free consolidation callers (transcript compaction summary) ask for plain text
        // via `ResponseSchemaMode::None`; surface the raw reply without parsing ThoughtActs.
        ModelPurpose::Consolidate if request.response_schema == ResponseSchemaMode::None => {
            ModelOutput::ThoughtActs(ParsedModelActs {
                protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
                acts: Vec::new(),
                rubrics: Vec::new(),
                fallback_plain_text: false,
            })
        }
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
    fn names_that_a_tool_declares_reach_the_tool() {
        let def = |parameters| NativeToolDef {
            name: "mail_find".to_owned(),
            capability_id: "mail.find".to_owned(),
            description: String::new(),
            parameters,
            places: vec!["cap:mail".to_owned()],
            default_place: None,
        };
        let args =
            json!({ "domain": "example.org", "places": ["inbox"], "n": 2, "human_prompt": "ok?" });
        let own = json!({ "type": "object", "properties": {
            "domain": { "type": "string" }, "places": { "type": "array" }, "n": { "type": "integer" } } });
        let act = native_act_json("mail.find", &args, Some(&def(own)), false);
        assert_eq!(act["places"], json!(["cap:mail"]));
        assert_eq!(act["human_prompt"], "ok?");
        assert_eq!(
            act["payload"],
            r#"{"domain":"example.org","places":["inbox"],"n":2}"#
        );
        let act = native_act_json(
            "mail.find",
            &args,
            Some(&def(native_tool_parameters())),
            false,
        );
        assert_eq!(
            (&act["places"], &act["payload"]),
            (&json!(["inbox"]), &json!(r#"{"n":2}"#))
        );
    }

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
        assert_eq!(backoff_cap_with_base_ms(1, RETRY_BASE_DELAY_MS), 500);
        assert_eq!(backoff_cap_with_base_ms(2, RETRY_BASE_DELAY_MS), 1_000);
        assert_eq!(backoff_cap_with_base_ms(3, RETRY_BASE_DELAY_MS), 2_000);
        assert_eq!(backoff_cap_with_base_ms(7, RETRY_BASE_DELAY_MS), 30_000);
        assert_eq!(backoff_cap_with_base_ms(50, RETRY_BASE_DELAY_MS), 30_000);

        for attempt in 1..=10 {
            let cap = backoff_cap_with_base_ms(attempt, RETRY_BASE_DELAY_MS);
            let jitter = full_jitter_backoff_with_base_ms(attempt, RETRY_BASE_DELAY_MS);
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
    fn words_for_another_chat_written_as_text_go_there_and_are_not_shown() {
        let req = ModelRequest::text(
            EventId::new(1),
            ModelPurpose::Reason,
            "m",
            "- chat.speak schema_hash=h1 places=[web:soul] comm=true",
            "tell Hendra",
        );
        let raw = r#"{"places":["wa:dm:62857"],"text":"Maaf Mas Hendra","human_prompt":"Boleh aku kirim?"}"#;
        let ok = decode_model_response("p", &req, "m".to_owned(), raw.to_owned(), None, 1)
            .expect("salvaged");
        let ModelOutput::ThoughtActs(parsed) = ok.output else {
            panic!("expected acts");
        };
        let [
            monoharness_protocol::ThoughtAct::Act {
                capability_id,
                places,
                payload,
                ..
            },
        ] = parsed.acts.as_slice()
        else {
            panic!("expected one act: {:?}", parsed.acts);
        };
        assert_eq!(capability_id.as_str(), "chat.speak");
        assert_eq!(places[0].as_str(), "wa:dm:62857");
        let said: serde_json::Value = serde_json::from_slice(&payload.0).expect("payload");
        assert_eq!(said["text"], "Maaf Mas Hendra");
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

    #[test]
    fn tool_call_without_envelope_takes_defaults_and_keeps_sent_values() {
        let speak = NativeToolDef {
            capability_id: "chat.speak".to_owned(),
            name: "chat_speak".to_owned(),
            description: "Speak".to_owned(),
            parameters: native_tool_parameters(),
            places: vec!["web:soul".to_owned()],
            default_place: Some("room:main".to_owned()),
        };
        let tool = NativeToolDef {
            capability_id: "notes.write".to_owned(),
            name: "notes_write".to_owned(),
            description: "Write a note".to_owned(),
            places: vec!["saas:notes".to_owned()],
            ..speak.clone()
        };
        let defs = [speak, tool];
        let act = |name: &str, args: Value| -> Value {
            let calls = [NativeToolCallInput {
                name,
                arguments: Some(&args),
            }];
            let envelope = synthesize_acts_from_native_tool_calls("", &calls, &defs, &[]);
            serde_json::from_str::<Value>(&envelope).expect("acts envelope")["acts"][0].clone()
        };

        // Speech goes to the triggering place, a tool to its own place.
        let said = act("chat_speak", json!({ "payload": "hi" }));
        assert_eq!(said["places"], json!(["room:main"]));
        assert_eq!(said["people"], json!([]));
        assert_eq!(said["motivation"], 4);
        assert_eq!(said["confidence_0_20"], 16);
        assert_eq!(said["used_ids"], json!([]));
        let noted = act("notes_write", json!({ "payload": "milk" }));
        assert_eq!(noted["places"], json!(["saas:notes"]));

        let sent = act(
            "chat_speak",
            json!({
                "payload": "hi",
                "places": ["room:other"],
                "people": ["alice"],
                "motivation": 2,
                "confidence_0_20": 3,
                "used_ids": [7]
            }),
        );
        assert_eq!(sent["places"], json!(["room:other"]));
        assert_eq!(sent["people"], json!(["alice"]));
        assert_eq!(sent["motivation"], 2);
        assert_eq!(sent["confidence_0_20"], 3);
        assert_eq!(sent["used_ids"], json!([7]));

        // The names of other tools, as arguments or written out as the words.
        let named = json!({ "chat": "wa:dm:1", "text": "hi" });
        for args in [named.clone(), json!({ "payload": named.to_string() })] {
            let sent = act("chat_speak", args);
            assert_eq!(sent["places"], json!(["wa:dm:1"]), "{sent}");
            assert_eq!(sent["payload"], "hi");
        }
        // Only the words are inside; where they go stays.
        for words in [json!({ "message": "hi" }), json!(r#"{"message":"hi"}"#)] {
            let args = json!({ "places": ["wa:dm:1"], "payload": words, "human_prompt": "May I?" });
            let sent = act("chat_speak", args);
            assert_eq!(sent["places"], json!(["wa:dm:1"]), "{sent}");
            assert_eq!(sent["payload"], "hi", "{sent}");
        }
        let answer = r#"{"message":"hi"}"#;
        let sent = act("chat_speak", json!({ "payload": answer }));
        assert_eq!(sent["payload"], answer, "an answer in JSON stays one");
    }

    #[test]
    fn native_double_encoded_payload_is_unwrapped_for_json_tools() {
        let def = NativeToolDef {
            capability_id: "workspace.write".to_owned(),
            name: "workspace_write".to_owned(),
            description: "Write file".to_owned(),
            parameters: native_tool_parameters(),
            places: vec!["saas:workspace".to_owned()],
            default_place: Some("saas:workspace".to_owned()),
        };
        let inner = json!({"path":"a.html","text":"<h1>x</h1>"}).to_string();
        let double_encoded = json!(inner).to_string();
        let args = json!({ "payload": double_encoded });
        let calls = [NativeToolCallInput {
            name: "workspace_write",
            arguments: Some(&args),
        }];
        let envelope = synthesize_acts_from_native_tool_calls("", &calls, &[def], &[]);
        let parsed: Value = serde_json::from_str(&envelope).expect("acts envelope");
        let payload: Value = serde_json::from_str(
            parsed["acts"][0]["payload"]
                .as_str()
                .expect("payload string"),
        )
        .expect("payload json object");
        assert_eq!(payload["path"], "a.html");
        assert_eq!(payload["text"], "<h1>x</h1>");
    }

    #[test]
    fn native_no_arg_tool_calls_send_empty_json_object_payload() {
        let defs = vec![
            NativeToolDef {
                capability_id: "artifact.list".to_owned(),
                name: "artifact_list".to_owned(),
                description: "List artifacts".to_owned(),
                parameters: native_tool_parameters(),
                places: vec!["web:soul".to_owned()],
                default_place: Some("web:soul".to_owned()),
            },
            NativeToolDef {
                capability_id: "chat.speak".to_owned(),
                name: "chat_speak".to_owned(),
                description: "Speak".to_owned(),
                parameters: native_tool_parameters(),
                places: vec!["web:soul".to_owned()],
                default_place: Some("web:soul".to_owned()),
            },
        ];
        let calls = [
            NativeToolCallInput {
                name: "artifact_list",
                arguments: Some(&json!({})),
            },
            NativeToolCallInput {
                name: "chat_speak",
                arguments: Some(&json!({ "payload": "Halo" })),
            },
        ];
        let envelope = synthesize_acts_from_native_tool_calls("", &calls, &defs, &[]);
        let parsed: Value = serde_json::from_str(&envelope).expect("acts envelope");
        assert_eq!(parsed["acts"][0]["capability_id"], "artifact.list");
        assert_eq!(parsed["acts"][0]["payload"], "{}");
        assert_eq!(parsed["acts"][1]["capability_id"], "chat.speak");
        assert_eq!(parsed["acts"][1]["payload"], "Halo");

        // A no-argument chat.speak keeps the empty plain-text payload.
        let speak_only = [NativeToolCallInput {
            name: "chat_speak",
            arguments: Some(&json!({})),
        }];
        let envelope = synthesize_acts_from_native_tool_calls("", &speak_only, &defs, &[]);
        let parsed: Value = serde_json::from_str(&envelope).expect("acts envelope");
        assert_eq!(parsed["acts"][0]["payload"], "");
    }

    #[test]
    fn plain_words_become_task_report_when_only_report_is_offered() {
        let report_def = NativeToolDef {
            capability_id: "task.report".to_owned(),
            name: "task_report".to_owned(),
            description: "Report".to_owned(),
            parameters: native_tool_parameters(),
            places: vec!["task:act-1".to_owned()],
            default_place: Some("task:act-1".to_owned()),
        };
        let speak_def = NativeToolDef {
            capability_id: "chat.speak".to_owned(),
            name: "chat_speak".to_owned(),
            description: "Speak".to_owned(),
            parameters: native_tool_parameters(),
            places: vec!["web:soul".to_owned()],
            default_place: Some("web:soul".to_owned()),
        };

        let envelope = synthesize_single_speak_acts("Trains leave at noon.", &[report_def]);
        let parsed: Value = serde_json::from_str(&envelope).expect("report envelope");
        assert_eq!(parsed["acts"][0]["capability_id"], "task.report");
        let payload: Value =
            serde_json::from_str(parsed["acts"][0]["payload"].as_str().expect("payload"))
                .expect("json payload");
        assert_eq!(payload["status"], "completed");
        assert_eq!(payload["result"], "Trains leave at noon.");

        let speak_env = synthesize_single_speak_acts("Hello!", &[speak_def]);
        let parsed_speak: Value = serde_json::from_str(&speak_env).expect("speak envelope");
        assert_eq!(parsed_speak["acts"][0]["capability_id"], "chat.speak");

        assert_eq!(synthesize_single_speak_acts("Raw text", &[]), "Raw text");
    }

    #[test]
    fn a_message_written_out_as_arguments_goes_to_its_chat() {
        let speak = NativeToolDef {
            capability_id: "chat.speak".to_owned(),
            name: "chat_speak".to_owned(),
            description: "Speak".to_owned(),
            parameters: native_tool_parameters(),
            places: vec!["web:soul".to_owned()],
            default_place: Some("web:soul".to_owned()),
        };
        let said = |text: &str| -> Value {
            let acts = synthesize_single_speak_acts(text, std::slice::from_ref(&speak));
            serde_json::from_str::<Value>(&acts).expect("acts")["acts"][0].clone()
        };
        let act = said(r#"{"places":["wa:dm:628"],"payload":"Jam 10 bisa, Bu"}"#);
        assert_eq!(act["places"], json!(["wa:dm:628"]));
        assert_eq!(act["payload"], "Jam 10 bisa, Bu");
        // The same inside the call itself, under the name of another tool's argument.
        let inside = json!({ "text": r#"{"text":"","human_prompt":"Boleh aku cek?"}"# });
        let act = native_act_json("chat.speak", &inside, Some(&speak), true);
        assert_eq!(act["payload"], "");
        let example = r#"{"payload":"x","color":"red"}"#;
        assert_eq!(said(example)["payload"], example);
        assert_eq!(said(example)["places"], json!(["web:soul"]));
    }
}
