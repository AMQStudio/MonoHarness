//! OpenAI-compatible stateless HTTP (`store: false`) model provider.

use core::fmt;
use std::str::FromStr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use monoharness_protocol::ModalitySlot;
use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::{
    CallOutcome, MessagePart, ModelCallFailure, ModelCallRecord, ModelCallSuccess, ModelProvider,
    ModelRequest, NativeToolDef, ProviderFailureClass, ResponseSchemaMode, RetryBudget, TokenUsage,
    classify_http_status, decode_model_response, is_retryable_http_status,
    is_retryable_transport_error, parse_retry_after_ms,
};
use crate::parse::{strict_classification_verdict_schema, strict_thought_batch_schema};
use crate::secrets::{SecretString, redact_secrets};

/// Default per-chunk / TTFB idle timeout for SSE streaming responses (45s).
pub const DEFAULT_STREAM_IDLE_TIMEOUT_MS: u64 = 45_000;
/// Maximum total duration cap for an actively streaming model call (10m).
pub const MAX_STREAM_TOTAL_CAP_MS: u64 = 600_000;

struct DeadlineReader<R> {
    inner: R,
    deadline: Instant,
}

impl<R: std::io::Read> std::io::Read for DeadlineReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if Instant::now() >= self.deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "streaming total timeout cap exhausted",
            ));
        }
        self.inner.read(buf)
    }
}

fn io_error_is_timeout(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::TimedOut
        || err
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<reqwest::Error>())
            .is_some_and(reqwest::Error::is_timeout)
}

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

fn lookup_json_path<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut cur = root;
    for seg in trimmed.split('.') {
        cur = cur.as_object()?.get(seg)?;
    }
    Some(cur)
}

fn lookup_u64_path(root: &Value, path: &str) -> Option<u64> {
    lookup_json_path(root, path).and_then(Value::as_u64)
}

fn lookup_f64_path(root: &Value, path: &str) -> Option<f64> {
    lookup_json_path(root, path).and_then(Value::as_f64)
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

/// Configuration for [`OpenAiModelProvider`].
#[derive(Clone)]
pub struct OpenAiModelConfig {
    pub endpoint_url: String,
    pub api_key: Option<SecretString>,
    pub default_timeout_ms: u64,
    /// Per-chunk / idle read timeout for SSE streaming responses (defaults to 45s).
    pub stream_idle_timeout_ms: u64,
    pub reasoning_effort: Option<ReasoningEffort>,
    pub extra_headers: Vec<(String, ExtraHeaderValue)>,
    pub usage_paths: UsageFieldPaths,
    pub output_limit_param: String,
    pub output_limits: OutputLimitProfile,
    pub profile_name: Option<String>,
    pub user_agent: Option<String>,
    pub max_retries: u32,
    /// When `true`, an HTTP 400/422 response to a payload carrying optional/strict OpenAI
    /// extensions (`store`, `response_format`, `reasoning_effort`, `stream_options`,
    /// `max_completion_tokens`, and if still rejected `max_tokens`/`temperature`) progressively
    /// strips those fields, retries once per stage, and latches the working compatibility level
    /// for subsequent calls. Defaults to `false` on [`OpenAiModelConfig::new`].
    pub compat_fallback_on_400: bool,
}

impl fmt::Debug for OpenAiModelConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let header_names: Vec<&str> = self.extra_headers.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("OpenAiModelConfig")
            .field("endpoint_url", &self.endpoint_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("default_timeout_ms", &self.default_timeout_ms)
            .field("stream_idle_timeout_ms", &self.stream_idle_timeout_ms)
            .field("reasoning_effort", &self.reasoning_effort)
            .field("extra_header_names", &header_names)
            .field("usage_paths", &self.usage_paths)
            .field("output_limit_param", &self.output_limit_param)
            .field("output_limits", &self.output_limits)
            .field("profile_name", &self.profile_name)
            .field("user_agent", &self.user_agent)
            .field("max_retries", &self.max_retries)
            .field("compat_fallback_on_400", &self.compat_fallback_on_400)
            .finish()
    }
}

impl OpenAiModelConfig {
    /// Creates an OpenAI-compatible provider config targeting `endpoint_url`.
    #[must_use]
    pub fn new(endpoint_url: impl Into<String>, api_key: Option<SecretString>) -> Self {
        Self {
            endpoint_url: endpoint_url.into(),
            api_key,
            default_timeout_ms: 120_000,
            stream_idle_timeout_ms: DEFAULT_STREAM_IDLE_TIMEOUT_MS,
            reasoning_effort: None,
            extra_headers: Vec::new(),
            usage_paths: UsageFieldPaths::default(),
            output_limit_param: DEFAULT_OUTPUT_LIMIT_PARAM.to_owned(),
            output_limits: OutputLimitProfile::default(),
            profile_name: None,
            user_agent: None,
            max_retries: 0,
            compat_fallback_on_400: false,
        }
    }
}

#[derive(Deserialize)]
struct ChatCompletionsResponse {
    model: Option<String>,
    choices: Vec<ChatChoice>,
    usage: Option<Value>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatMessageResp,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct ChatMessageResp {
    content: Option<Value>,
    refusal: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<RawToolCallResp>>,
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    reasoning_details: Option<Vec<Value>>,
}

/// One native `tool_calls` entry from a blocking or SSE-folded envelope. Accepts both
/// the canonical `{id, function:{name, arguments}}` shape and flat `{id, name, arguments}`.
#[derive(Debug, Deserialize)]
struct RawToolCallResp {
    #[serde(default)]
    #[allow(dead_code)]
    id: Option<String>,
    #[serde(default)]
    function: Option<RawToolFunctionResp>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct RawToolFunctionResp {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<Value>,
}

impl RawToolCallResp {
    fn name(&self) -> Option<&str> {
        self.function
            .as_ref()
            .and_then(|f| f.name.as_deref())
            .or(self.name.as_deref())
    }

    fn arguments(&self) -> Option<&Value> {
        self.function
            .as_ref()
            .and_then(|f| f.arguments.as_ref())
            .or(self.arguments.as_ref())
    }
}

/// Cumulative HTTP retry and provider-reported usage telemetry from [`OpenAiModelProvider`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OpenAiTelemetrySnapshot {
    pub retries_total: u64,
    pub rate_limit_hits: u64,
    pub cumulative_cost_usd: f64,
    pub quota_headers_seen: Vec<String>,
    /// Per-call usage captured for the report's mean/p95 token and latency figures.
    pub call_count: u64,
    pub cumulative_tokens_in: u64,
    pub cumulative_tokens_out: u64,
    pub cumulative_reasoning_tokens: u64,
    /// Sum of provider-reported cached input tokens.
    #[serde(default)]
    pub cumulative_cached_tokens: u64,
    /// Calls whose provider response reported no cached-token count at all (`unknown`, never `0`).
    #[serde(default)]
    pub cached_tokens_unknown_calls: u64,
    pub call_tokens_in: Vec<u64>,
    pub call_tokens_out: Vec<u64>,
    pub call_reasoning_tokens: Vec<u64>,
    /// Per-call cached input tokens; `None` means the provider reported `unknown`.
    #[serde(default)]
    pub call_cached_tokens: Vec<Option<u64>>,
    pub call_latencies_ms: Vec<u64>,
    #[serde(default)]
    pub runaways_reason: u64,
    #[serde(default)]
    pub runaways_classify: u64,
    #[serde(default)]
    pub runaways_consolidate: u64,
}

impl OpenAiTelemetrySnapshot {
    /// Returns the number of calls that hit the output limit for `purpose`.
    #[must_use]
    pub const fn runaways_for(&self, purpose: monoharness_core::ModelPurpose) -> u64 {
        match purpose {
            monoharness_core::ModelPurpose::Reason => self.runaways_reason,
            monoharness_core::ModelPurpose::Classify => self.runaways_classify,
            monoharness_core::ModelPurpose::Consolidate => self.runaways_consolidate,
        }
    }
}

/// Stateless OpenAI-compatible HTTP [`ModelProvider`] sending `store: false` and strict schemas.
#[derive(Debug)]
pub struct OpenAiModelProvider {
    config: OpenAiModelConfig,
    client: Client,
    stream_client: Client,
    parsed_headers: HeaderMap,
    conversation_headers: Vec<HeaderName>,
    header_secrets: Vec<SecretString>,
    retries_total: AtomicU64,
    rate_limit_hits: AtomicU64,
    /// Latched compatibility level when `compat_fallback_on_400` succeeds after HTTP 400/422:
    /// - `0`: full OpenAI payload
    /// - `1`: strip `store`, `reasoning_effort`, `stream_options` and rename
    ///   `max_completion_tokens` -> `max_tokens` (keeps strict `response_format`)
    /// - `2`: downgrade `response_format` to `json_object` and inject `[OUTPUT_SCHEMA]` prompt
    /// - `3`: also strip `response_format`, `max_tokens`, and `temperature` (keeps `[OUTPUT_SCHEMA]`)
    compat_level: AtomicU8,
    telemetry: Mutex<OpenAiTelemetrySnapshot>,
}

impl OpenAiModelProvider {
    /// Builds a blocking HTTP provider with bounded request timeouts.
    pub fn new(config: OpenAiModelConfig) -> Result<Self, String> {
        if config.endpoint_url.trim().is_empty() {
            return Err("OpenAI-compatible endpoint_url must not be empty".to_owned());
        }
        let mut parsed_headers = HeaderMap::new();
        let mut conversation_headers = Vec::new();
        let mut header_secrets = Vec::new();
        for (name, val) in &config.extra_headers {
            let trimmed = validate_extra_header_name(name)?;
            let h_name = HeaderName::from_bytes(trimmed.as_bytes())
                .map_err(|e| format!("invalid extra header name '{trimmed}': {e}"))?;
            match val {
                ExtraHeaderValue::Literal(secret) => {
                    let h_val = HeaderValue::from_str(secret.expose())
                        .map_err(|e| format!("invalid extra header value for '{trimmed}': {e}"))?;
                    header_secrets.push(secret.clone());
                    parsed_headers.insert(h_name, h_val);
                }
                ExtraHeaderValue::Env(var) => {
                    let env_val = std::env::var(var).map_err(|_| {
                        format!("extra header '{trimmed}' env var '{var}' is not set")
                    })?;
                    let secret = SecretString::new(env_val);
                    let h_val = HeaderValue::from_str(secret.expose())
                        .map_err(|e| format!("invalid extra header value for '{trimmed}': {e}"))?;
                    header_secrets.push(secret);
                    parsed_headers.insert(h_name, h_val);
                }
                ExtraHeaderValue::ConversationId => {
                    conversation_headers.push(h_name);
                }
            }
        }
        let mut builder = Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_millis(config.default_timeout_ms.max(1)));
        // In reqwest::blocking, ClientBuilder::timeout bounds connect+headers and
        // each individual Response::read() call (per-chunk idle timeout), while
        // DeadlineReader enforces the overall MAX_STREAM_TOTAL_CAP_MS cap.
        let mut stream_builder = Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_millis(config.stream_idle_timeout_ms.max(1)));
        if let Some(ua) = config
            .user_agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            builder = builder.user_agent(ua);
            stream_builder = stream_builder.user_agent(ua);
        }
        let client = builder
            .build()
            .map_err(|err| format!("failed to build HTTP client: {err}"))?;
        let stream_client = stream_builder
            .build()
            .map_err(|err| format!("failed to build streaming HTTP client: {err}"))?;
        Ok(Self {
            config,
            client,
            stream_client,
            parsed_headers,
            conversation_headers,
            header_secrets,
            retries_total: AtomicU64::new(0),
            rate_limit_hits: AtomicU64::new(0),
            compat_level: AtomicU8::new(0),
            telemetry: Mutex::new(OpenAiTelemetrySnapshot::default()),
        })
    }

    /// Returns cumulative retries, rate-limit hits, and usage telemetry.
    #[must_use]
    pub fn telemetry_snapshot(&self) -> OpenAiTelemetrySnapshot {
        let mut snap = self.telemetry.lock().map(|g| g.clone()).unwrap_or_default();
        snap.retries_total = self.retries_total.load(Ordering::Relaxed);
        snap.rate_limit_hits = self.rate_limit_hits.load(Ordering::Relaxed);
        snap
    }

    fn scrub(&self, text: &str) -> String {
        let mut secrets: Vec<&SecretString> = Vec::new();
        if let Some(key) = &self.config.api_key {
            secrets.push(key);
        }
        for val in &self.header_secrets {
            secrets.push(val);
        }
        redact_secrets(text, &secrets)
    }

    fn make_failure(
        &self,
        request: &ModelRequest,
        class: ProviderFailureClass,
        status_code: Option<u16>,
        latency_ms: u64,
        raw_detail: &str,
    ) -> ModelCallFailure {
        ModelCallFailure {
            class,
            record: Box::new(ModelCallRecord {
                request_id: request.request_id,
                purpose: request.purpose,
                provider: self.provider_name().to_owned(),
                model: request.model.clone(),
                usage: None,
                latency_ms,
                outcome: CallOutcome::Failed(class),
                strict_schema: request.response_schema != crate::model::ResponseSchemaMode::None,
            }),
            status_code,
            failed_wake: None,
            detail: self.scrub(raw_detail),
            raw_text: None,
        }
    }
}

impl ModelProvider for OpenAiModelProvider {
    fn provider_name(&self) -> &str {
        "openai_compatible"
    }

    fn is_live_remote(&self) -> bool {
        true
    }

    fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
        self.invoke_inner(request, None, None)
    }

    fn invoke_streaming(
        &self,
        request: &ModelRequest,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        self.invoke_inner(request, Some(on_text), None)
    }

    fn invoke_streaming_with_reasoning(
        &self,
        request: &ModelRequest,
        on_text: &mut dyn FnMut(&str),
        on_reasoning: &mut dyn FnMut(&str),
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        self.invoke_inner(request, Some(on_text), Some(on_reasoning))
    }
}

impl OpenAiModelProvider {
    /// Shared body of `invoke` and `invoke_streaming`: with a sink the request asks for SSE
    /// (`stream: true`, usage in the final chunk) and the chunks are folded back into the
    /// blocking envelope, so everything after the read is the same code path.
    #[allow(clippy::too_many_lines)]
    fn invoke_inner<'a, 'b>(
        &self,
        request: &ModelRequest,
        mut stream: Option<&'a mut (dyn FnMut(&str) + 'b)>,
        mut reasoning: Option<&'a mut (dyn FnMut(&str) + 'b)>,
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        let start = Instant::now();
        let timeout_ms = if request.timeout_ms > 0 {
            request.timeout_ms
        } else {
            self.config.default_timeout_ms
        };
        if timeout_ms == 0 {
            return Err(self.make_failure(
                request,
                ProviderFailureClass::Timeout,
                None,
                0,
                "request timeout_ms must be > 0",
            ));
        }

        let messages_json: Vec<Value> = request
            .messages
            .iter()
            .map(|msg| {
                let has_attachment = msg
                    .parts
                    .iter()
                    .any(|p| matches!(p, MessagePart::Attachment(_)));
                let content = if !has_attachment && msg.parts.len() == 1 {
                    match &msg.parts[0] {
                        MessagePart::Text(t) => json!(t),
                        MessagePart::Attachment(_) => unreachable!(),
                    }
                } else {
                    let parts: Vec<Value> = msg
                        .parts
                        .iter()
                        .map(|part| match part {
                            MessagePart::Text(t) => json!({
                                "type": "text",
                                "text": t,
                            }),
                            MessagePart::Attachment(att) => match att.modality_slot() {
                                ModalitySlot::Image => json!({
                                    "type": "image_url",
                                    "image_url": { "url": att.to_data_uri() },
                                }),
                                ModalitySlot::AudioVoice => json!({
                                    "type": "input_audio",
                                    "input_audio": {
                                        "data": att.encode_base64(),
                                        "format": "wav",
                                    },
                                }),
                                ModalitySlot::Video | ModalitySlot::SensorBlob => json!({
                                    "type": "text",
                                    "text": format!(
                                        "[attachment:{} slot={:?} bytes={}]",
                                        att.handle_id(),
                                        att.modality_slot(),
                                        att.byte_len()
                                    ),
                                }),
                            },
                        })
                        .collect();
                    Value::Array(parts)
                };
                json!({
                    "role": msg.role.as_str(),
                    "content": content,
                })
            })
            .collect();

        let mut payload = json!({
            "model": request.model,
            "messages": messages_json,
            "store": false,
        });

        let effective_limit = request
            .max_output_tokens
            .unwrap_or_else(|| self.config.output_limits.for_purpose(request.purpose));
        let limit_param = if self.config.output_limit_param.trim().is_empty() {
            DEFAULT_OUTPUT_LIMIT_PARAM
        } else {
            self.config.output_limit_param.trim()
        };

        // Wave 5 native tool-calling: when the gateway offered `native_tools`, send real
        // OpenAI `tools` and let the model answer with `delta.content` + `tool_calls`
        // instead of escaping a ThoughtBatch JSON document into content. The response
        // is converted back into the same acts envelope below, so the Core turn loop
        // (stream preamble -> execute ALL tool calls -> feed receipts back -> repeat
        // until a step returns zero tool calls) is unchanged.
        let use_native_tools = !request.native_tools.is_empty();
        let mut native_tools_active = use_native_tools;
        if let Some(obj) = payload.as_object_mut() {
            match request.response_schema {
                ResponseSchemaMode::None => {}
                ResponseSchemaMode::ThoughtBatchStrict if use_native_tools => {
                    let tools: Vec<Value> = request
                        .native_tools
                        .iter()
                        .map(|def| {
                            json!({
                                "type": "function",
                                "function": {
                                    "name": def.name,
                                    "description": def.description,
                                    "parameters": def.parameters,
                                },
                            })
                        })
                        .collect();
                    obj.insert("tools".to_owned(), Value::Array(tools));
                    obj.insert("tool_choice".to_owned(), json!("auto"));
                }
                ResponseSchemaMode::ThoughtBatchStrict => {
                    obj.insert(
                        "response_format".to_owned(),
                        json!({
                            "type": "json_schema",
                            "json_schema": {
                                "name": "monoharness_thought_batch",
                                "strict": true,
                                "schema": strict_thought_batch_schema(),
                            }
                        }),
                    );
                }
                ResponseSchemaMode::ClassificationVerdictStrict => {
                    obj.insert(
                        "response_format".to_owned(),
                        json!({
                            "type": "json_schema",
                            "json_schema": {
                                "name": "monoharness_classification_verdict",
                                "strict": true,
                                "schema": strict_classification_verdict_schema(),
                            }
                        }),
                    );
                }
            }
            if stream.is_some() {
                obj.insert("stream".to_owned(), json!(true));
                obj.insert(
                    "stream_options".to_owned(),
                    json!({ "include_usage": true }),
                );
            }
            obj.insert(limit_param.to_owned(), json!(effective_limit));
            if let Some(temp) = request.temperature {
                obj.insert("temperature".to_owned(), json!(temp));
            }
            if let Some(effort) = request.reasoning_effort.or(self.config.reasoning_effort) {
                obj.insert("reasoning_effort".to_owned(), json!(effort.wire_str()));
                // Some reasoning relays only return plaintext reasoning
                // summaries for the nested `reasoning` object; strict
                // OpenAI-compatible servers reject it and compat level 1
                // removes both fields (see apply_compat_level).
                obj.insert(
                    "reasoning".to_owned(),
                    json!({ "effort": effort.wire_str() }),
                );
            }
        }

        let mut active_compat_level = if self.config.compat_fallback_on_400 {
            self.compat_level.load(Ordering::Relaxed)
        } else {
            0
        };
        if active_compat_level > 0 {
            apply_compat_level(
                &mut payload,
                request.response_schema,
                request.purpose,
                active_compat_level,
            );
        }

        let is_streaming = stream.is_some();
        let use_idle_stream_client =
            is_streaming && (timeout_ms >= 5_000 || self.config.stream_idle_timeout_ms < 5_000);
        let budget_ms = if use_idle_stream_client {
            timeout_ms
                .saturating_mul(3)
                .clamp(timeout_ms, MAX_STREAM_TOTAL_CAP_MS)
        } else {
            timeout_ms
        };
        let stream_deadline = start + Duration::from_millis(budget_ms);

        let mut retry = RetryBudget::new(start, budget_ms, self.config.max_retries);
        let conv_header_val = request
            .conversation_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|cid| HeaderValue::from_str(cid).ok());
        let mut streamed_sse = false;
        let (status, raw_body) = loop {
            let remaining = retry.remaining();
            if remaining.is_zero() {
                return Err(self.make_failure(
                    request,
                    ProviderFailureClass::Timeout,
                    None,
                    start.elapsed().as_millis() as u64,
                    "model request timeout budget exhausted",
                ));
            }
            let mut headers = self.parsed_headers.clone();
            if let Some(val) = &conv_header_val {
                for h_name in &self.conversation_headers {
                    headers.insert(h_name.clone(), val.clone());
                }
            }
            for (name, value) in &request.extra_headers {
                let Ok(trimmed) = validate_extra_header_name(name) else {
                    continue;
                };
                let Ok(h_name) = HeaderName::from_bytes(trimmed.as_bytes()) else {
                    continue;
                };
                let Ok(h_val) = HeaderValue::from_str(value) else {
                    continue;
                };
                headers.insert(h_name, h_val);
            }
            let mut req = if use_idle_stream_client {
                self.stream_client
                    .post(&self.config.endpoint_url)
                    .headers(headers)
                    .json(&payload)
            } else {
                self.client
                    .post(&self.config.endpoint_url)
                    .timeout(remaining)
                    .headers(headers)
                    .json(&payload)
            };
            if let Some(key) = &self.config.api_key {
                let clean = key.expose().trim();
                if !clean.is_empty() {
                    req = req.bearer_auth(clean);
                }
            }

            match req.send() {
                Ok(resp) => {
                    let status = resp.status();
                    let retry_after_ms = resp
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| parse_retry_after_ms(s, SystemTime::now()));
                    if let Ok(mut t) = self.telemetry.lock() {
                        for (hk, hv) in resp.headers() {
                            let hks = hk.as_str().to_ascii_lowercase();
                            if (hks.contains("ratelimit")
                                || hks.contains("quota")
                                || hks.contains("allowance"))
                                && let Ok(vs) = hv.to_str()
                            {
                                let entry = format!("{hks}={vs}");
                                if !t.quota_headers_seen.contains(&entry)
                                    && t.quota_headers_seen.len() < 16
                                {
                                    t.quota_headers_seen.push(entry);
                                }
                            }
                        }
                    }
                    if status.as_u16() == 429 {
                        self.rate_limit_hits.fetch_add(1, Ordering::Relaxed);
                    }
                    let mut emitted_text = false;
                    // A server that ignores `stream: true` answers a plain JSON body: read it as such.
                    let is_event_stream = resp
                        .headers()
                        .get(reqwest::header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|v| v.to_ascii_lowercase().contains("text/event-stream"));
                    let body_result: Result<String, (bool, String)> = match stream.as_deref_mut() {
                        Some(sink) if status.is_success() && is_event_stream => {
                            streamed_sse = true;
                            let mut folder = match reasoning.as_deref_mut() {
                                Some(rsink) => crate::model::sse::ChatStreamFolder::with_reasoning(
                                    sink,
                                    Some(rsink),
                                ),
                                None => crate::model::sse::ChatStreamFolder::new(sink),
                            };
                            let reader = DeadlineReader {
                                inner: resp,
                                deadline: stream_deadline,
                            };
                            let read = crate::model::sse::read_sse(reader, |d| folder.feed(d));
                            let folded = folder.finish();
                            emitted_text = folded.emitted_text;
                            match read {
                                Ok(()) => Ok(folded.envelope.to_string()),
                                Err(e) => Err((io_error_is_timeout(&e), e.to_string())),
                            }
                        }
                        _ => resp.text().map_err(|e| (e.is_timeout(), e.to_string())),
                    };
                    match body_result {
                        Ok(body) => {
                            let code = status.as_u16();
                            if status.is_success() && active_compat_level > 0 {
                                self.compat_level
                                    .fetch_max(active_compat_level, Ordering::Relaxed);
                            }
                            // Relay/model rejected native `tools`: strip them once, restore the
                            // strict ThoughtBatch `response_format`, and retry legacy-style in
                            // this same call (the turn loop then still continues on receipts).
                            if native_tools_active && matches!(code, 400 | 422) {
                                native_tools_active = false;
                                if let Some(obj) = payload.as_object_mut() {
                                    obj.remove("tools");
                                    obj.remove("tool_choice");
                                    if request.response_schema
                                        == ResponseSchemaMode::ThoughtBatchStrict
                                    {
                                        obj.insert(
                                            "response_format".to_owned(),
                                            json!({
                                                "type": "json_schema",
                                                "json_schema": {
                                                    "name": "monoharness_thought_batch",
                                                    "strict": true,
                                                    "schema": strict_thought_batch_schema(),
                                                }
                                            }),
                                        );
                                    }
                                }
                                inject_prompt_schema_if_needed(
                                    &mut payload,
                                    request.response_schema,
                                    request.purpose,
                                );
                                continue;
                            }
                            if self.config.compat_fallback_on_400 && matches!(code, 400 | 422) {
                                let mut stepped = false;
                                while active_compat_level < MAX_COMPAT_LEVEL {
                                    active_compat_level += 1;
                                    if apply_compat_level(
                                        &mut payload,
                                        request.response_schema,
                                        request.purpose,
                                        active_compat_level,
                                    ) {
                                        stepped = true;
                                        break;
                                    }
                                }
                                if stepped {
                                    continue;
                                }
                            }
                            if !status.is_success()
                                && is_retryable_http_status(code)
                                && retry.wait_for_retry(retry_after_ms)
                            {
                                self.retries_total.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            break (status, body);
                        }
                        Err((timed_out, detail)) => {
                            let ra = if !status.is_success() {
                                retry_after_ms
                            } else {
                                None
                            };
                            if !emitted_text && retry.wait_for_retry(ra) {
                                self.retries_total.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            let latency_ms = start.elapsed().as_millis() as u64;
                            let class = if timed_out {
                                ProviderFailureClass::Timeout
                            } else {
                                ProviderFailureClass::Server
                            };
                            return Err(self.make_failure(
                                request,
                                class,
                                Some(status.as_u16()),
                                latency_ms,
                                &detail,
                            ));
                        }
                    }
                }
                Err(err) => {
                    if is_retryable_transport_error(&err) && retry.wait_for_retry(None) {
                        self.retries_total.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    let latency_ms = start.elapsed().as_millis() as u64;
                    let class = if err.is_timeout() {
                        ProviderFailureClass::Timeout
                    } else {
                        ProviderFailureClass::Server
                    };
                    return Err(self.make_failure(
                        request,
                        class,
                        err.status().map(|s| s.as_u16()),
                        latency_ms,
                        &err.to_string(),
                    ));
                }
            }
        };
        let latency_ms = start.elapsed().as_millis() as u64;

        if !status.is_success() {
            let code = status.as_u16();
            return Err(self.make_failure(
                request,
                classify_http_status(code),
                Some(code),
                latency_ms,
                &format!("HTTP {code}: {raw_body}"),
            ));
        }

        let parsed: ChatCompletionsResponse = serde_json::from_str(&raw_body).map_err(|err| {
            self.make_failure(
                request,
                ProviderFailureClass::InvalidOutput,
                Some(status.as_u16()),
                latency_ms,
                &format!("malformed OpenAI JSON envelope: {err}"),
            )
        })?;

        let resolved_model = parsed
            .model
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| request.model.clone());

        let usage = parsed.usage.map(|u| {
            let paths = &self.config.usage_paths;
            let input_tokens = lookup_u64_path(&u, &paths.input_tokens).unwrap_or(0);
            let output_tokens = lookup_u64_path(&u, &paths.output_tokens).unwrap_or(0);
            let cached_tokens = lookup_u64_path(&u, &paths.cached_tokens);
            let reasoning_tokens = lookup_u64_path(&u, &paths.reasoning_tokens);
            let cost = paths.cost.as_deref().and_then(|p| lookup_f64_path(&u, p));
            if let Ok(mut t) = self.telemetry.lock() {
                t.call_count = t.call_count.saturating_add(1);
                t.cumulative_tokens_in = t.cumulative_tokens_in.saturating_add(input_tokens);
                t.cumulative_tokens_out = t.cumulative_tokens_out.saturating_add(output_tokens);
                t.cumulative_reasoning_tokens = t
                    .cumulative_reasoning_tokens
                    .saturating_add(reasoning_tokens.unwrap_or(0));
                match cached_tokens {
                    Some(c) => {
                        t.cumulative_cached_tokens = t.cumulative_cached_tokens.saturating_add(c);
                    }
                    None => {
                        t.cached_tokens_unknown_calls =
                            t.cached_tokens_unknown_calls.saturating_add(1);
                    }
                }
                t.call_tokens_in.push(input_tokens);
                t.call_tokens_out.push(output_tokens);
                t.call_reasoning_tokens.push(reasoning_tokens.unwrap_or(0));
                t.call_cached_tokens.push(cached_tokens);
                t.call_latencies_ms.push(latency_ms);
                if let Some(c) = cost {
                    t.cumulative_cost_usd += c;
                }
            }
            let total_tokens =
                lookup_u64_path(&u, &paths.total_tokens).unwrap_or(input_tokens + output_tokens);
            TokenUsage {
                input_tokens,
                output_tokens,
                cached_tokens,
                reasoning_tokens,
                total_tokens,
            }
        });

        let choice = parsed.choices.into_iter().next().ok_or_else(|| {
            self.make_failure(
                request,
                ProviderFailureClass::InvalidOutput,
                Some(status.as_u16()),
                latency_ms,
                "OpenAI response contained zero choices",
            )
        })?;

        if let Some(refusal) = choice.message.refusal
            && !refusal.trim().is_empty()
        {
            return Err(self.make_failure(
                request,
                ProviderFailureClass::InvalidOutput,
                Some(status.as_u16()),
                latency_ms,
                &format!("model refusal: {refusal}"),
            ));
        }

        if !streamed_sse && let Some(rsink) = reasoning {
            if let Some(r) = choice
                .message
                .reasoning
                .as_deref()
                .or(choice.message.reasoning_content.as_deref())
                .filter(|s| !s.is_empty())
            {
                rsink(r);
            } else if let Some(details) = choice.message.reasoning_details.as_deref() {
                for entry in details {
                    if let Some(t) = entry
                        .get("text")
                        .or_else(|| entry.get("summary"))
                        .and_then(Value::as_str)
                        && !t.is_empty()
                    {
                        rsink(t);
                    }
                }
            }
        }

        let at_limit = choice.finish_reason.as_deref() == Some("length")
            || usage
                .as_ref()
                .is_some_and(|u| u.output_tokens >= u64::from(effective_limit));
        if at_limit && let Ok(mut t) = self.telemetry.lock() {
            match request.purpose {
                monoharness_core::ModelPurpose::Reason => {
                    t.runaways_reason = t.runaways_reason.saturating_add(1);
                }
                monoharness_core::ModelPurpose::Classify => {
                    t.runaways_classify = t.runaways_classify.saturating_add(1);
                }
                monoharness_core::ModelPurpose::Consolidate => {
                    t.runaways_consolidate = t.runaways_consolidate.saturating_add(1);
                }
            }
        }

        let content_text = extract_message_text(choice.message.content.as_ref());
        // Wave 5: a step may legitimately carry tool calls with empty content text.
        let native_tool_calls: Vec<&RawToolCallResp> = choice
            .message
            .tool_calls
            .as_ref()
            .map(|calls| calls.iter().filter(|c| c.name().is_some()).collect())
            .unwrap_or_default();
        let has_native_tool_calls = native_tools_active && !native_tool_calls.is_empty();
        let visible_empty = content_text.as_deref().is_none_or(|s| s.trim().is_empty());
        if at_limit && visible_empty && !has_native_tool_calls {
            let setting = OutputLimitProfile::setting_name(request.purpose);
            let profile = self
                .config
                .profile_name
                .as_deref()
                .unwrap_or(&resolved_model);
            return Err(self.make_failure(
                request,
                ProviderFailureClass::InvalidOutput,
                Some(status.as_u16()),
                latency_ms,
                &format!(
                    "reasoning used the whole limit ({effective_limit} tokens); raise '{setting}' for model profile '{profile}'"
                ),
            ));
        }

        let mut content_text = match content_text {
            Some(text) => text,
            None if has_native_tool_calls => String::new(),
            None => {
                return Err(self.make_failure(
                    request,
                    ProviderFailureClass::InvalidOutput,
                    Some(status.as_u16()),
                    latency_ms,
                    "OpenAI choice message missing text content",
                ));
            }
        };
        if active_compat_level >= 2 {
            content_text = strip_markdown_json_fence(&content_text);
        }
        // Convert a native tool-calling step (`delta.content` preamble + `tool_calls`)
        // into the ThoughtBatch acts envelope the Core turn pipeline consumes. A step
        // with zero tool calls and plain text becomes one final `chat.speak` act, so
        // the loop exits cleanly with exactly one complete assistant reply.
        if native_tools_active && request.purpose == monoharness_core::ModelPurpose::Reason {
            match classify_act_like_content(&content_text, request) {
                ActLikeContent::Plain => {
                    if has_native_tool_calls {
                        content_text = synthesize_acts_from_native_tool_calls(
                            &content_text,
                            &native_tool_calls,
                            &request.native_tools,
                        );
                    } else if !content_text.trim().is_empty() {
                        content_text =
                            synthesize_single_speak_acts(&content_text, &request.native_tools);
                    }
                }
                ActLikeContent::ActsEnvelope => {
                    if has_native_tool_calls {
                        // Real tool calls win; act-like reply text must not leak
                        // as a preamble speak alongside them.
                        content_text = synthesize_acts_from_native_tool_calls(
                            "",
                            &native_tool_calls,
                            &request.native_tools,
                        );
                    }
                    // Zero-tool-call envelope text passes through to the strict
                    // ThoughtBatch decoder below unchanged.
                }
                ActLikeContent::SalvagedBurst(salvaged) => {
                    if has_native_tool_calls {
                        content_text = synthesize_acts_from_native_tool_calls(
                            "",
                            &native_tool_calls,
                            &request.native_tools,
                        );
                    } else {
                        content_text = salvaged;
                    }
                }
                ActLikeContent::Unparseable => {
                    // Act-like content we cannot salvage must never be wrapped
                    // as a user-visible speak; fail InvalidOutput (with a
                    // failed_wake) so the gateway repair-retry can re-ask.
                    let mut failure = self.make_failure(
                        request,
                        ProviderFailureClass::InvalidOutput,
                        Some(status.as_u16()),
                        latency_ms,
                        "native reply text contained unparseable act-like JSON; refusing to leak it as chat text",
                    );
                    failure.failed_wake = Some(Box::new(crate::model::FailedWake::new(
                        "output",
                        "reply text was act-like JSON that could not be parsed as a ThoughtBatch",
                    )));
                    failure.raw_text = Some(content_text.clone());
                    return Err(failure);
                }
            }
        }

        decode_model_response(
            self.provider_name(),
            request,
            resolved_model,
            content_text,
            usage,
            latency_ms,
        )
        .map_err(|mut failure| {
            failure.detail = self.scrub(&failure.detail);
            failure
        })
    }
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

fn native_act_payload(args: &Value) -> String {
    if let Some(payload) = args.get("payload") {
        return match payload {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        };
    }
    // Model put tool arguments directly on the call (e.g. {"command": "ls"}):
    // everything except act meta keys becomes the capability payload object.
    let remaining: serde_json::Map<String, Value> = args
        .as_object()
        .map(|obj| {
            obj.iter()
                .filter(|(k, _)| !NATIVE_ACT_META_KEYS.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default();
    if remaining.is_empty() {
        String::new()
    } else {
        Value::Object(remaining).to_string()
    }
}

fn native_act_json(
    capability_id: &str,
    args: &Value,
    def: Option<&NativeToolDef>,
    communicative_fallback: bool,
) -> Value {
    let places = native_act_places(args, def, communicative_fallback);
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
        "payload": native_act_payload(args),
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

/// Classification of native-mode reply text for the anti-leak guard (Wave 5.1).
enum ActLikeContent {
    /// Ordinary prose (including mermaid fences and non-act JSON answers):
    /// may become a final `chat.speak`.
    Plain,
    /// A single `{"acts":[...]}` envelope: pass through to strict decoding.
    ActsEnvelope,
    /// A burst of top-level act JSON objects salvaged into `{"acts":[...]}`.
    SalvagedBurst(String),
    /// Starts like act JSON but cannot be parsed: fail, never speak.
    Unparseable,
}

/// Detects act-like reply text on the native path: single `{"acts":[...]}`
/// envelopes, concatenated bursts, preamble + trailing act JSON, or legacy
/// `[ACT: ...]` syntax. Salvaged payloads become a `{"acts":[...]}` envelope;
/// unparseable act-like text is `Unparseable` so the caller fails InvalidOutput
/// instead of synthesizing a speak act that would leak raw JSON/acts.
fn classify_act_like_content(content: &str, request: &ModelRequest) -> ActLikeContent {
    let trimmed = crate::parse::strip_json_code_fence(content);
    if trimmed.starts_with('{')
        && let Ok(value) = serde_json::from_str::<Value>(trimmed)
        && value.get("acts").is_some()
    {
        return ActLikeContent::ActsEnvelope;
    }
    let default_place = crate::model::infer_default_place_from_request(request);
    let cap_lookup =
        |cap_id: &str| crate::model::lookup_cap_places_from_request(request, cap_id);
    match crate::parse::salvage_embedded_acts(
        content,
        default_place.as_deref(),
        Some(&cap_lookup),
    ) {
        crate::parse::SalvageAttempt::NotActLike => ActLikeContent::Plain,
        crate::parse::SalvageAttempt::SalvagedEnvelope(env) => ActLikeContent::SalvagedBurst(env),
        crate::parse::SalvageAttempt::Unparseable => ActLikeContent::Unparseable,
    }
}

/// Converts one native step (`content` preamble + `tool_calls`) into a ThoughtBatch
/// JSON document. The preamble (when non-empty and the batch has no `chat.speak`
/// call of its own) becomes the first act so it streams to the user immediately;
/// every tool call becomes one act, preserving call order within the step.
fn synthesize_acts_from_native_tool_calls(
    content: &str,
    tool_calls: &[&RawToolCallResp],
    defs: &[NativeToolDef],
) -> String {
    let mut acts: Vec<Value> = Vec::new();
    let mut has_speak_call = false;
    let mut converted: Vec<Value> = Vec::new();
    for call in tool_calls {
        let Some(wire_name) = call.name() else {
            continue;
        };
        let def = defs.iter().find(|d| d.name == wire_name);
        let capability_id = def
            .map(|d| d.capability_id.clone())
            .unwrap_or_else(|| wire_name.to_owned());
        if capability_id == "chat.speak" {
            has_speak_call = true;
        }
        let args_owned: Value = match call.arguments() {
            Some(Value::String(s)) => {
                serde_json::from_str(s).unwrap_or_else(|_| json!({ "payload": s }))
            }
            Some(other) => other.clone(),
            None => json!({}),
        };
        let args_value: Value = if args_owned.is_object() {
            args_owned
        } else {
            json!({ "payload": args_owned })
        };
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

/// Wraps a plain-text final answer (zero tool calls) as one `chat.speak` act.
fn synthesize_single_speak_acts(content: &str, defs: &[NativeToolDef]) -> String {
    let Some(speak_def) = defs.iter().find(|d| d.capability_id == "chat.speak") else {
        return content.to_owned();
    };
    let args = json!({ "payload": content });
    let act = native_act_json("chat.speak", &args, Some(speak_def), true);
    json!({ "acts": [act] }).to_string()
}

fn extract_message_text(content: Option<&Value>) -> Option<String> {
    match content? {
        Value::String(s) => Some(s.clone()),
        Value::Array(parts) => {
            let mut buf = String::new();
            for part in parts {
                if let Some(txt) = part.get("text").and_then(Value::as_str) {
                    buf.push_str(txt);
                }
            }
            if buf.is_empty() { None } else { Some(buf) }
        }
        _ => None,
    }
}

const MAX_COMPAT_LEVEL: u8 = 3;

const THOUGHT_BATCH_PROMPT_SCHEMA: &str = "\n\n[OUTPUT_SCHEMA]\n\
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
Before any long-running work or approval request, include a short friendly chat.speak preamble act first so the user is never left to silence or a bare approval bar; run independent tool acts together in the same batch. Commands still running after about 10 seconds move to the background automatically - acknowledge via chat.speak and never poll. Choose visuals yourself (inline Mermaid/SVG/interactive HTML for read-once explanations; chat.send_media presentation=artifact for durable deliverables).\n\
[/OUTPUT_SCHEMA]";

const CLASSIFY_PROMPT_SCHEMA: &str = "\n\n[OUTPUT_SCHEMA]\n\
Return ONLY a single raw JSON object (no markdown fences, no commentary) with required key \"label\" (non-empty string) \
and optional keys \"score\" (number or null) and \"rationale\" (string or null). Do NOT add any other keys.\n\
Example: {\"label\":\"Short Topic Title\"}\n\
[/OUTPUT_SCHEMA]";

const CONSOLIDATE_PROMPT_SCHEMA: &str = "\n\n[OUTPUT_SCHEMA]\n\
Return ONLY a single raw JSON object (no markdown fences, no commentary) with ONLY the top-level key \"acts\" (array).\n\
Emit one \"consolidate\" act with NO \"motivation\" or \"confidence_0_20\" fields:\n\
{\"acts\":[{\"act\":\"consolidate\",\"output\":{\"consolidate_kind\":\"gist\",\"summary\":\"<lossless summary preserving exact ISO dates, entities, preferences/updates, file paths, line ranges, symbols, command outputs, errors, decisions, and remaining subtasks>\",\"about_ids\":[1,2],\"places\":[\"<place_id>\"],\"people\":[\"<actor_id>\"],\"domain\":null}}]}\n\
[/OUTPUT_SCHEMA]";

fn inject_prompt_schema_if_needed(
    payload: &mut Value,
    mode: ResponseSchemaMode,
    purpose: monoharness_core::ModelPurpose,
) -> bool {
    let hint = match mode {
        ResponseSchemaMode::None => return false,
        ResponseSchemaMode::ThoughtBatchStrict => {
            if purpose == monoharness_core::ModelPurpose::Consolidate {
                CONSOLIDATE_PROMPT_SCHEMA
            } else {
                THOUGHT_BATCH_PROMPT_SCHEMA
            }
        }
        ResponseSchemaMode::ClassificationVerdictStrict => CLASSIFY_PROMPT_SCHEMA,
    };
    let Some(messages) = payload.get_mut("messages").and_then(Value::as_array_mut) else {
        return false;
    };
    let already_present = messages.iter().any(|m| {
        m.get("content")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("[OUTPUT_SCHEMA]"))
    });
    if already_present {
        return false;
    }
    if let Some(sys_msg) = messages
        .iter_mut()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("system"))
        && let Some(content) = sys_msg.get("content").and_then(Value::as_str)
    {
        let combined = format!("{content}{hint}");
        sys_msg["content"] = Value::String(combined);
        return true;
    }
    messages.insert(
        0,
        json!({
            "role": "system",
            "content": hint.trim_start(),
        }),
    );
    true
}

fn strip_markdown_json_fence(raw: &str) -> String {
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

/// Applies progressive OpenAI-compatible payload simplification for third-party relays
/// that reject newer/strict OpenAI fields with HTTP 400/422.
///
/// - Level 1: removes `store`, `reasoning_effort`, `reasoning`, `stream_options`, and renames
///   `max_completion_tokens` -> `max_tokens` while keeping strict `response_format`.
/// - Level 2: downgrades `response_format` (`json_schema` -> `json_object`) and injects
///   `[OUTPUT_SCHEMA]` instructions into the system prompt so the model still knows the exact schema.
/// - Level 3: removes `response_format`, `max_tokens`, and `temperature` while keeping `[OUTPUT_SCHEMA]`.
///
/// Returns `true` if any field or message was modified.
fn apply_compat_level(
    payload: &mut Value,
    mode: ResponseSchemaMode,
    purpose: monoharness_core::ModelPurpose,
    level: u8,
) -> bool {
    let mut changed = false;
    if let Some(obj) = payload.as_object_mut() {
        if level >= 1 {
            for key in [
                "store",
                "reasoning_effort",
                "reasoning",
                "stream_options",
                "tools",
                "tool_choice",
            ] {
                if obj.remove(key).is_some() {
                    changed = true;
                }
            }
            if let Some(limit) = obj.remove("max_completion_tokens") {
                obj.entry("max_tokens".to_owned()).or_insert(limit);
                changed = true;
            }
        }
        if level == 2
            && obj
                .get("response_format")
                .and_then(|rf| rf.get("type"))
                .and_then(Value::as_str)
                == Some("json_schema")
        {
            obj.insert(
                "response_format".to_owned(),
                json!({ "type": "json_object" }),
            );
            changed = true;
        }
        if level >= 3 {
            for key in ["response_format", "max_tokens", "temperature"] {
                if obj.remove(key).is_some() {
                    changed = true;
                }
            }
        }
    }
    if level >= 2 && inject_prompt_schema_if_needed(payload, mode, purpose) {
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    use monoharness_core::ModelPurpose;
    use monoharness_protocol::EventId;

    use super::*;

    fn spawn_single_capture_server(captured: Arc<Mutex<String>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = Vec::new();
                let mut tmp = [0_u8; 4096];
                let mut expected_body_len: Option<usize> = None;
                let mut header_end: Option<usize> = None;
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let hdr = String::from_utf8_lossy(&buf[..pos]);
                        for line in hdr.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                expected_body_len = v.trim().parse::<usize>().ok();
                            }
                        }
                    }
                    if let (Some(he), Some(bl)) = (header_end, expected_body_len)
                        && buf.len() >= he + bl
                    {
                        break;
                    }
                }
                let body = header_end.map_or_else(String::new, |he| {
                    String::from_utf8_lossy(&buf[he..]).into_owned()
                });
                *captured.lock().expect("lock") = body;
                let resp_body = r#"{"model":"test-model","choices":[{"message":{"content":"{\"acts\":[]}"},"finish_reason":"stop"}]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        format!("http://{addr}/v1/chat/completions")
    }

    #[test]
    fn per_request_reasoning_effort_overrides_provider_config() {
        let cap1 = Arc::new(Mutex::new(String::new()));
        let url1 = spawn_single_capture_server(Arc::clone(&cap1));
        let mut cfg = OpenAiModelConfig::new(url1, None);
        cfg.reasoning_effort = Some(ReasoningEffort::High);
        let provider = OpenAiModelProvider::new(cfg).expect("provider");

        // Request override = Low overrides config High.
        let mut req = ModelRequest::text(
            EventId::new(1),
            ModelPurpose::Reason,
            "test-model",
            "sys",
            "usr",
        );
        req.reasoning_effort = Some(ReasoningEffort::Low);
        let _ = provider.invoke(&req).expect("invoke override");
        let parsed1: Value = serde_json::from_str(&cap1.lock().unwrap()).expect("json1");
        assert_eq!(parsed1["reasoning_effort"], "low");
        assert_eq!(parsed1["reasoning"]["effort"], "low");

        // Request override = None falls back to config High.
        let cap2 = Arc::new(Mutex::new(String::new()));
        let url2 = spawn_single_capture_server(Arc::clone(&cap2));
        let mut cfg2 = OpenAiModelConfig::new(url2, None);
        cfg2.reasoning_effort = Some(ReasoningEffort::High);
        let provider2 = OpenAiModelProvider::new(cfg2).expect("provider2");
        let req2 = ModelRequest::text(
            EventId::new(2),
            ModelPurpose::Reason,
            "test-model",
            "sys",
            "usr",
        );
        assert_eq!(req2.reasoning_effort, None);
        let _ = provider2.invoke(&req2).expect("invoke fallback");
        let parsed2: Value = serde_json::from_str(&cap2.lock().unwrap()).expect("json2");
        assert_eq!(parsed2["reasoning_effort"], "high");
        assert_eq!(parsed2["reasoning"]["effort"], "high");
    }

    #[test]
    fn http_400_on_strict_extensions_auto_falls_back_and_latches_compat_minimal() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let req_count = Arc::new(AtomicUsize::new(0));
        let req_count_srv = Arc::clone(&req_count);

        let srv = std::thread::spawn(move || {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none()
                        && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let hdr = String::from_utf8_lossy(&raw[..pos]);
                        for line in hdr.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && raw.len() >= end + content_len
                    {
                        break;
                    }
                }
                req_count_srv.fetch_add(1, Ordering::SeqCst);
                let body_str = header_end
                    .map(|end| String::from_utf8_lossy(&raw[end..]).into_owned())
                    .unwrap_or_default();
                let parsed: Value = serde_json::from_str(&body_str).unwrap_or(Value::Null);
                let is_strict_schema = parsed
                    .get("response_format")
                    .and_then(|rf| rf.get("type"))
                    .and_then(Value::as_str)
                    == Some("json_schema");
                let has_strict = parsed.get("store").is_some()
                    || is_strict_schema
                    || parsed.get("reasoning_effort").is_some()
                    || parsed.get("max_completion_tokens").is_some();
                if has_strict {
                    let err = r#"{"error":{"type":"invalid_request","message":"The request is invalid or unsupported."}}"#;
                    let resp = format!(
                        "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err}",
                        err.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                } else {
                    assert!(
                        parsed.get("max_tokens").is_some(),
                        "expected max_tokens fallback: {parsed}"
                    );
                    assert_eq!(parsed["response_format"]["type"], "json_object");
                    let sys = parsed["messages"][0]["content"].as_str().unwrap_or("");
                    assert!(
                        sys.contains("[OUTPUT_SCHEMA]"),
                        "expected prompt schema injection: {sys}"
                    );
                    // Also verify fenced JSON unwrapping at compat level >= 2.
                    let ok = r#"{"model":"test-model","choices":[{"message":{"content":"```json\n{\"acts\":[]}\n```"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{ok}",
                        ok.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
            }
        });

        let mut cfg = OpenAiModelConfig::new(format!("http://{addr}/v1/chat/completions"), None);
        cfg.reasoning_effort = Some(ReasoningEffort::High);
        cfg.compat_fallback_on_400 = true;
        let provider = OpenAiModelProvider::new(cfg).expect("provider");

        let mut req1 = ModelRequest::text(
            EventId::new(1),
            ModelPurpose::Reason,
            "test-model",
            "sys",
            "hello",
        );
        req1.response_schema = ResponseSchemaMode::ThoughtBatchStrict;
        // Stage 0 (400) -> Stage 1 keeps json_schema (400) -> Stage 2 downgrades to json_object + injects prompt schema (200).
        let ok1 = provider.invoke(&req1).expect("compat fallback succeeds");
        assert!(ok1.raw_text.contains("acts"));
        assert_eq!(req_count.load(Ordering::SeqCst), 3);

        // Second call uses latched compat level 2 immediately (1 HTTP request, zero 400s!).
        let ok2 = provider
            .invoke(&req1)
            .expect("latched compat succeeds on first try");
        assert!(ok2.raw_text.contains("acts"));
        assert_eq!(req_count.load(Ordering::SeqCst), 4);

        let _ = srv.join();
    }

    #[test]
    fn http_400_stage2_drops_max_tokens_and_temperature_and_latches() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let req_count = Arc::new(AtomicUsize::new(0));
        let req_count_srv = Arc::clone(&req_count);

        let srv = std::thread::spawn(move || {
            for _ in 0..5 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none()
                        && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let hdr = String::from_utf8_lossy(&raw[..pos]);
                        for line in hdr.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && raw.len() >= end + content_len
                    {
                        break;
                    }
                }
                req_count_srv.fetch_add(1, Ordering::SeqCst);
                let body_str = header_end
                    .map(|end| String::from_utf8_lossy(&raw[end..]).into_owned())
                    .unwrap_or_default();
                let parsed: Value = serde_json::from_str(&body_str).unwrap_or(Value::Null);
                let has_extra = parsed.get("store").is_some()
                    || parsed.get("response_format").is_some()
                    || parsed.get("max_completion_tokens").is_some()
                    || parsed.get("max_tokens").is_some()
                    || parsed.get("temperature").is_some();
                if has_extra {
                    let err = r#"{"error":{"type":"invalid_request","message":"The request is invalid or unsupported."}}"#;
                    let resp = format!(
                        "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err}",
                        err.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                } else {
                    let sys = parsed["messages"][0]["content"].as_str().unwrap_or("");
                    assert!(
                        sys.contains("[OUTPUT_SCHEMA]"),
                        "stage 3 must preserve [OUTPUT_SCHEMA]"
                    );
                    let ok = r#"{"model":"test-model","choices":[{"message":{"content":"{\"acts\":[]}"},"finish_reason":"stop"}]}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{ok}",
                        ok.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
            }
        });

        let mut cfg = OpenAiModelConfig::new(format!("http://{addr}/v1/chat/completions"), None);
        cfg.compat_fallback_on_400 = true;
        let provider = OpenAiModelProvider::new(cfg).expect("provider");

        let mut req = ModelRequest::text(
            EventId::new(10),
            ModelPurpose::Reason,
            "test-model",
            "sys",
            "hello",
        );
        req.temperature = Some(0.2);
        // Stage 0 -> 1 -> 2 -> 3 (4 requests on first call), then latched at Stage 3.
        let ok1 = provider.invoke(&req).expect("stage 3 fallback succeeds");
        assert!(ok1.raw_text.contains("acts"));
        assert_eq!(req_count.load(Ordering::SeqCst), 4);

        // Next call skips directly to stage 3 immediately (1 HTTP request total).
        let ok2 = provider.invoke(&req).expect("latched stage 3 succeeds");
        assert!(ok2.raw_text.contains("acts"));
        assert_eq!(req_count.load(Ordering::SeqCst), 5);

        let _ = srv.join();
    }

    #[test]
    fn supported_efforts_respects_advertised_api_metadata_and_fallback() {
        // Explicit discovered efforts win (e.g., off/high/max only).
        let custom = vec!["off".to_owned(), "high".to_owned(), "max".to_owned()];
        assert_eq!(
            supported_efforts_for_model(Some(&custom), Some(true)),
            vec![
                ReasoningEffort::Off,
                ReasoningEffort::High,
                ReasoningEffort::Max
            ]
        );
        // Explicit supports_reasoning = false returns empty.
        assert!(supported_efforts_for_model(None, Some(false)).is_empty());
        // Unknown / offline model gets conservative standard subset (never guesses xhigh/max).
        assert_eq!(
            supported_efforts_for_model(None, None),
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High
            ]
        );
    }

    #[test]
    fn streaming_uses_idle_read_timeout_and_survives_past_single_window() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");

        // Server sends 4 SSE chunks spaced 120ms apart (total ~480ms > 300ms timeout_ms),
        // each chunk well under 300ms stream_idle_timeout_ms and total under 900ms cap.
        let srv = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(headers.as_bytes());
                let _ = stream.flush();

                let c1 = format!(
                    "data: {}\n\n",
                    json!({"id":"1","choices":[{"delta":{"content":"{\"protocol_version\":{"}}]})
                );
                let c2 = format!(
                    "data: {}\n\n",
                    json!({"id":"1","choices":[{"delta":{"content":"\"major\":1,\"minor\":0},"}}]})
                );
                let c3 = format!(
                    "data: {}\n\n",
                    json!({"id":"1","choices":[{"delta":{"content":"\"acts\":[]"}}]})
                );
                let c4 = format!(
                    "data: {}\n\ndata: [DONE]\n\n",
                    json!({"id":"1","choices":[{"delta":{"content":"}"},"finish_reason":"stop"}]})
                );
                for chunk in [c1, c2, c3, c4] {
                    thread::sleep(Duration::from_millis(120));
                    let frame = format!("{:x}\r\n{}\r\n", chunk.len(), chunk);
                    let _ = stream.write_all(frame.as_bytes());
                    let _ = stream.flush();
                }
                let _ = stream.write_all(b"0\r\n\r\n");
                let _ = stream.flush();
            }
        });

        let mut cfg = OpenAiModelConfig::new(format!("http://{addr}/v1/chat/completions"), None);
        cfg.stream_idle_timeout_ms = 300;
        let provider = OpenAiModelProvider::new(cfg).expect("provider");
        let mut req = ModelRequest::text(
            EventId::new(100),
            ModelPurpose::Reason,
            "test-model",
            "sys",
            "usr",
        );
        req.timeout_ms = 300;
        let mut seen = String::new();
        let res = provider.invoke_streaming(&req, &mut |delta| seen.push_str(delta));
        assert!(
            res.is_ok(),
            "active stream should survive past 300ms total: {res:?}"
        );
        assert!(!seen.is_empty(), "expected streamed delta chunks");
        let _ = srv.join();
    }

    #[test]
    fn streaming_times_out_when_idle_between_chunks_exceeds_idle_limit() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");

        let srv = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(headers.as_bytes());
                let first =
                    "data: {\"id\":\"1\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n";
                let frame = format!("{:x}\r\n{}\r\n", first.len(), first);
                let _ = stream.write_all(frame.as_bytes());
                let _ = stream.flush();
                // Stall longer than stream_idle_timeout_ms (200ms).
                thread::sleep(Duration::from_millis(500));
            }
        });

        let mut cfg = OpenAiModelConfig::new(format!("http://{addr}/v1/chat/completions"), None);
        cfg.stream_idle_timeout_ms = 200;
        let provider = OpenAiModelProvider::new(cfg).expect("provider");
        let mut req = ModelRequest::text(
            EventId::new(101),
            ModelPurpose::Reason,
            "test-model",
            "sys",
            "usr",
        );
        req.timeout_ms = 300;
        let err = provider
            .invoke_streaming(&req, &mut |_delta| {})
            .expect_err("stalled stream must fail with timeout");
        assert_eq!(err.class, ProviderFailureClass::Timeout);
        let _ = srv.join();
    }

    #[test]
    fn streaming_survives_past_2x_idle_timeout_with_steady_chunks() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");

        // 6 chunks spaced 100ms apart (~600ms total > 2 * 250ms stream_idle_timeout_ms),
        // while each inter-chunk gap stays well under 250ms.
        let srv = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(headers.as_bytes());
                let _ = stream.flush();

                let parts = [
                    "{\"protocol_version\":{",
                    "\"major\":1,",
                    "\"minor\":0},",
                    "\"acts\"",
                    ":[]",
                    "}",
                ];
                for (idx, piece) in parts.iter().enumerate() {
                    thread::sleep(Duration::from_millis(100));
                    let chunk = if idx + 1 == parts.len() {
                        format!(
                            "data: {}\n\ndata: [DONE]\n\n",
                            json!({"id":"1","choices":[{"delta":{"content":piece},"finish_reason":"stop"}]})
                        )
                    } else {
                        format!(
                            "data: {}\n\n",
                            json!({"id":"1","choices":[{"delta":{"content":piece}}]})
                        )
                    };
                    let frame = format!("{:x}\r\n{}\r\n", chunk.len(), chunk);
                    let _ = stream.write_all(frame.as_bytes());
                    let _ = stream.flush();
                }
                let _ = stream.write_all(b"0\r\n\r\n");
                let _ = stream.flush();
            }
        });

        let mut cfg = OpenAiModelConfig::new(format!("http://{addr}/v1/chat/completions"), None);
        cfg.stream_idle_timeout_ms = 250;
        let provider = OpenAiModelProvider::new(cfg).expect("provider");
        let mut req = ModelRequest::text(
            EventId::new(102),
            ModelPurpose::Reason,
            "test-model",
            "sys",
            "usr",
        );
        req.timeout_ms = 250;
        let mut seen = String::new();
        let res = provider.invoke_streaming(&req, &mut |delta| seen.push_str(delta));
        assert!(
            res.is_ok(),
            "steady stream > 2x idle timeout must succeed: {res:?}"
        );
        let _ = srv.join();
    }
    fn spawn_capture_server_responses(
        responses: Vec<String>,
        captured: Arc<Mutex<Vec<String>>>,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        thread::spawn(move || {
            for resp_body in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buf = Vec::new();
                let mut tmp = [0_u8; 4096];
                let mut expected_body_len: Option<usize> = None;
                let mut header_end: Option<usize> = None;
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let hdr = String::from_utf8_lossy(&buf[..pos]);
                        for line in hdr.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                expected_body_len = v.trim().parse::<usize>().ok();
                            }
                        }
                    }
                    if let (Some(he), Some(bl)) = (header_end, expected_body_len)
                        && buf.len() >= he + bl
                    {
                        break;
                    }
                }
                let body = header_end.map_or_else(String::new, |he| {
                    String::from_utf8_lossy(&buf[he..]).into_owned()
                });
                captured.lock().expect("lock").push(body);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        format!("http://{addr}/v1/chat/completions")
    }

    fn native_test_defs() -> Vec<NativeToolDef> {
        vec![
            NativeToolDef {
                capability_id: "chat.speak".to_owned(),
                name: "chat_speak".to_owned(),
                description: "Reply to the user".to_owned(),
                parameters: json!({ "type": "object" }),
                places: vec!["web:soul".to_owned()],
                default_place: Some("web:soul".to_owned()),
            },
            NativeToolDef {
                capability_id: "workspace.run".to_owned(),
                name: "workspace_run".to_owned(),
                description: "Run a shell command".to_owned(),
                parameters: json!({ "type": "object" }),
                places: vec!["cap:workspace".to_owned()],
                default_place: Some("web:soul".to_owned()),
            },
        ]
    }

    #[test]
    fn native_tools_offered_and_tool_calls_become_acts_with_live_preamble() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let args = "{\"payload\":\"{\\\"command\\\":\\\"ls\\\"}\",\"places\":[\"cap:workspace\"]}";
        let resp_body = json!({
            "model": "test-model",
            "choices": [{
                "message": {
                    "content": "Let me check the workspace.",
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": { "name": "workspace_run", "arguments": args },
                    }],
                },
                "finish_reason": "tool_calls",
            }],
        })
        .to_string();
        let url = spawn_capture_server_responses(vec![resp_body], Arc::clone(&captured));
        let provider = OpenAiModelProvider::new(OpenAiModelConfig::new(url, None)).expect("provider");
        let mut req = ModelRequest::text(
            EventId::new(11),
            ModelPurpose::Reason,
            "test-model",
            "sys",
            "list files",
        );
        req.native_tools = native_test_defs();
        let res = provider.invoke(&req).expect("native invoke");
        let bodies = captured.lock().unwrap();
        let sent: Value = serde_json::from_str(&bodies[0]).expect("request json");
        assert_eq!(sent["tools"][0]["function"]["name"], "chat_speak");
        assert_eq!(sent["tools"][1]["function"]["name"], "workspace_run");
        assert!(sent.get("response_format").is_none(), "native mode must not send strict response_format: {sent}");
        match res.output {
            crate::model::ModelOutput::ThoughtActs(parsed) => {
                assert_eq!(parsed.acts.len(), 2, "preamble + one tool act expected");
                match &parsed.acts[0] {
                    monoharness_protocol::ThoughtAct::Act { capability_id, payload, .. } => {
                        assert_eq!(capability_id.as_str(), "chat.speak");
                        assert_eq!(payload.as_bytes(), b"Let me check the workspace.");
                    }
                    other => panic!("first act must be preamble chat.speak, got {other:?}"),
                }
                match &parsed.acts[1] {
                    monoharness_protocol::ThoughtAct::Act { capability_id, payload, places, .. } => {
                        assert_eq!(capability_id.as_str(), "workspace.run");
                        assert!(String::from_utf8_lossy(payload.as_bytes()).contains("ls"));
                        assert_eq!(places.first().map(|p| p.as_str()), Some("cap:workspace"));
                    }
                    other => panic!("second act must be workspace.run, got {other:?}"),
                }
            }
            other => panic!("expected ThoughtActs, got {other:?}"),
        }
    }

    #[test]
    fn native_plain_text_final_answer_wraps_single_speak_act() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let resp_body = json!({
            "model": "test-model",
            "choices": [{ "message": { "content": "The sky is blue." }, "finish_reason": "stop" }],
        })
        .to_string();
        let url = spawn_capture_server_responses(vec![resp_body], Arc::clone(&captured));
        let provider = OpenAiModelProvider::new(OpenAiModelConfig::new(url, None)).expect("provider");
        let mut req = ModelRequest::text(
            EventId::new(12),
            ModelPurpose::Reason,
            "test-model",
            "sys",
            "what color is the sky?",
        );
        req.native_tools = native_test_defs();
        let res = provider.invoke(&req).expect("native invoke");
        match res.output {
            crate::model::ModelOutput::ThoughtActs(parsed) => {
                assert_eq!(parsed.acts.len(), 1);
                match &parsed.acts[0] {
                    monoharness_protocol::ThoughtAct::Act { capability_id, payload, .. } => {
                        assert_eq!(capability_id.as_str(), "chat.speak");
                        assert_eq!(payload.as_bytes(), b"The sky is blue.");
                    }
                    other => panic!("expected single chat.speak act, got {other:?}"),
                }
            }
            other => panic!("expected ThoughtActs, got {other:?}"),
        }
    }

    #[test]
    fn native_burst_act_json_salvages_to_acts_and_never_leaks_as_speak() {
        let burst = "{\"act\":\"act\",\"capability_id\":\"workspace.run\",\"places\":[\"web:soul\"],\"people\":[],\"payload\":\"{\\\"command\\\":\\\"ls\\\"}\",\"motivation\":4,\"confidence_0_20\":16,\"used_ids\":[]}{\"act\":\"act\",\"capability_id\":\"workspace.run\",\"places\":[\"web:soul\"],\"people\":[],\"payload\":\"{\\\"command\\\":\\\"pwd\\\"}\",\"motivation\":4,\"confidence_0_20\":16,\"used_ids\":[]}";
        let captured = Arc::new(Mutex::new(Vec::new()));
        let resp_body = json!({
            "model": "test-model",
            "choices": [{ "message": { "content": burst }, "finish_reason": "stop" }],
        })
        .to_string();
        let url = spawn_capture_server_responses(vec![resp_body], Arc::clone(&captured));
        let provider = OpenAiModelProvider::new(OpenAiModelConfig::new(url, None)).expect("provider");
        let mut req = ModelRequest::text(EventId::new(21), ModelPurpose::Reason, "test-model", "sys", "list files");
        req.native_tools = native_test_defs();
        let res = provider.invoke(&req).expect("burst salvage invoke");
        match res.output {
            crate::model::ModelOutput::ThoughtActs(parsed) => {
                assert_eq!(parsed.acts.len(), 2, "burst must salvage into two acts");
                for act in &parsed.acts {
                    match act {
                        monoharness_protocol::ThoughtAct::Act { capability_id, payload, .. } => {
                            assert_ne!(capability_id.as_str(), "chat.speak", "burst JSON must never leak as speak");
                            assert!(!String::from_utf8_lossy(payload.as_bytes()).contains("capability_id"));
                        }
                        other => panic!("expected salvaged tool act, got {other:?}"),
                    }
                }
            }
            other => panic!("expected ThoughtActs, got {other:?}"),
        }
    }

    #[test]
    fn native_unparseable_act_like_json_fails_invalid_output_instead_of_speaking() {
        let broken = "{\"act\":\"act\",\"think\":\"stalled\",\"capability_id\":\"skill.read\",\"payload\":";
        let captured = Arc::new(Mutex::new(Vec::new()));
        let resp_body = json!({
            "model": "test-model",
            "choices": [{ "message": { "content": broken }, "finish_reason": "stop" }],
        })
        .to_string();
        let url = spawn_capture_server_responses(vec![resp_body], Arc::clone(&captured));
        let provider = OpenAiModelProvider::new(OpenAiModelConfig::new(url, None)).expect("provider");
        let mut req = ModelRequest::text(EventId::new(22), ModelPurpose::Reason, "test-model", "sys", "read the skill");
        req.native_tools = native_test_defs();
        let err = provider.invoke(&req).expect_err("unparseable act-like JSON must fail, not speak");
        assert_eq!(err.class, crate::model::ProviderFailureClass::InvalidOutput);
        assert!(err.failed_wake.is_some(), "InvalidOutput must carry failed_wake so gateway repair-retry triggers");
    }

    #[test]
    fn native_mermaid_plain_text_still_becomes_final_speak() {
        let content = "```mermaid\ngraph TD\n  A[Start] --> B[End]\n```";
        let captured = Arc::new(Mutex::new(Vec::new()));
        let resp_body = json!({
            "model": "test-model",
            "choices": [{ "message": { "content": content }, "finish_reason": "stop" }],
        })
        .to_string();
        let url = spawn_capture_server_responses(vec![resp_body], Arc::clone(&captured));
        let provider = OpenAiModelProvider::new(OpenAiModelConfig::new(url, None)).expect("provider");
        let mut req = ModelRequest::text(EventId::new(23), ModelPurpose::Reason, "test-model", "sys", "draw the flow");
        req.native_tools = native_test_defs();
        let res = provider.invoke(&req).expect("mermaid invoke");
        match res.output {
            crate::model::ModelOutput::ThoughtActs(parsed) => {
                assert_eq!(parsed.acts.len(), 1);
                match &parsed.acts[0] {
                    monoharness_protocol::ThoughtAct::Act { capability_id, payload, .. } => {
                        assert_eq!(capability_id.as_str(), "chat.speak");
                        assert_eq!(payload.as_bytes(), content.as_bytes());
                    }
                    other => panic!("expected single chat.speak act, got {other:?}"),
                }
            }
            other => panic!("expected ThoughtActs, got {other:?}"),
        }
    }

    #[test]
    fn native_tools_stripped_once_on_400_then_legacy_thought_batch_succeeds() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let acts_content = "{\"acts\":[{\"act\":\"act\",\"capability_id\":\"chat.speak\",\"places\":[\"web:soul\"],\"people\":[],\"payload\":\"hi\",\"motivation\":4,\"confidence_0_20\":16,\"used_ids\":[]}]}";
        let ok_body = json!({
            "model": "test-model",
            "choices": [{ "message": { "content": acts_content }, "finish_reason": "stop" }],
        })
        .to_string();
        // First response is a bare 400 (status line differs), second is the legacy OK.
        let bad = "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: 27\r\nConnection: close\r\n\r\n{\"error\":\"tools unsupported\"}";
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let cap2 = Arc::clone(&captured);
        thread::spawn(move || {
            for resp in [bad.to_owned(), format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", ok_body.len(), ok_body)] {
                let Ok((mut stream, _)) = listener.accept() else { return };
                let mut buf = Vec::new();
                let mut tmp = [0_u8; 4096];
                let mut expected: Option<usize> = None;
                let mut header_end: Option<usize> = None;
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 { break; }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        let hdr = String::from_utf8_lossy(&buf[..pos]);
                        for line in hdr.lines() {
                            if let Some((k, v)) = line.split_once(':') && k.trim().eq_ignore_ascii_case("content-length") {
                                expected = v.trim().parse::<usize>().ok();
                            }
                        }
                    }
                    if let (Some(he), Some(bl)) = (header_end, expected) && buf.len() >= he + bl { break; }
                }
                let body = header_end.map_or_else(String::new, |he| String::from_utf8_lossy(&buf[he..]).into_owned());
                cap2.lock().expect("lock").push(body);
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        let url = format!("http://{addr}/v1/chat/completions");
        let provider = OpenAiModelProvider::new(OpenAiModelConfig::new(url, None)).expect("provider");
        let mut req = ModelRequest::text(EventId::new(13), ModelPurpose::Reason, "test-model", "sys", "hi");
        req.native_tools = native_test_defs();
        let res = provider.invoke(&req).expect("legacy fallback invoke");
        let bodies = captured.lock().unwrap();
        assert_eq!(bodies.len(), 2, "expected tools attempt + legacy retry");
        let second: Value = serde_json::from_str(&bodies[1]).expect("second request json");
        assert!(second.get("tools").is_none(), "retry must strip tools: {second}");
        assert!(second.get("response_format").is_some(), "retry must restore strict response_format");
        match res.output {
            crate::model::ModelOutput::ThoughtActs(parsed) => assert_eq!(parsed.acts.len(), 1),
            other => panic!("expected ThoughtActs, got {other:?}"),
        }
    }

    #[test]
    fn image_attachment_sent_as_image_url_on_followup_turn() {
        use monoharness_protocol::{ActorId, AttachmentHandle, Audience, Time, VisibleScope};
        let png_bytes: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3];
        let mut store = crate::attachments::InMemoryAttachmentStore::new();
        store.insert("att:web:img1", png_bytes.clone());
        let handle = AttachmentHandle {
            handle_id: "att:web:img1".to_owned(),
            modality_slot: ModalitySlot::Image,
            byte_len: png_bytes.len() as u64,
            expires_at_ms: Time::from_millis(500_000),
            embed_model_ver: crate::embed::EMBEDDING_GEMMA_2_VER.to_owned(),
            filename: Some("bukti.png".to_owned()),
        };
        let alice = ActorId::new("per_owner");
        let soul = ActorId::new("soul");
        let scope = VisibleScope::new(Audience::new([alice.clone(), soul.clone()]), None);
        let resolved = crate::attachments::resolve_authorized_attachment(
            &handle,
            crate::attachments::AttachmentAccessContext {
                visible_scope: &scope,
                door_decision: &monoharness_core::DoorDecision::Allow,
                item_audience: &Audience::new([alice, soul]),
                item_event_id: Some(EventId::new(41)),
                now: Time::from_millis(10_000),
            },
            &store,
            Some("image/png"),
        )
        .expect("image resolves");
        let captured = Arc::new(Mutex::new(String::new()));
        let url = spawn_single_capture_server(Arc::clone(&captured));
        let provider = OpenAiModelProvider::new(OpenAiModelConfig::new(url, None)).expect("provider");
        let mut req = ModelRequest::text(EventId::new(42), ModelPurpose::Reason, "test-model", "sys", "first");
        req.messages = vec![
            crate::model::ModelMessage::text(crate::model::MessageRole::System, "sys"),
            crate::model::ModelMessage::with_attachments(
                crate::model::MessageRole::User,
                "what is in this image?",
                vec![resolved],
            ),
            crate::model::ModelMessage::text(crate::model::MessageRole::Assistant, "A red square."),
            crate::model::ModelMessage::text(crate::model::MessageRole::User, "And what color was it spelled out?"),
        ];
        let _ = provider.invoke(&req).expect("invoke with follow-up image");
        let body = captured.lock().unwrap().clone();
        assert!(body.contains("\"image_url\""), "follow-up request must carry native image_url: {body}");
        assert!(body.contains("data:image/png;base64,"), "image_url must be a data URI: {body}");
    }

    #[test]
    fn native_preamble_plus_trailing_act_json_salvages_and_never_leaks_json() {
        let leaked = "Baik, saya akan menyimpan preferensi dan profil Anda.\n{\"act\":\"act\",\"capability_id\":\"system.soul_manage\",\"places\":[\"web:concierge\"],\"people\":[],\"payload\":\"{\\\"action\\\":\\\"add_fact\\\",\\\"fact\\\":\\\"Selalu jawab singkat\\\"}\"}";
        let captured = Arc::new(Mutex::new(Vec::new()));
        let resp_body = json!({
            "model": "test-model",
            "choices": [{
                "message": {
                    "content": leaked,
                    "reasoning_details": [{ "type": "reasoning.summary", "summary": "Checked user preference and called soul_manage." }]
                },
                "finish_reason": "stop"
            }],
        })
        .to_string();
        let url = spawn_capture_server_responses(vec![resp_body], Arc::clone(&captured));
        let provider = OpenAiModelProvider::new(OpenAiModelConfig::new(url, None)).expect("provider");
        let mut req = ModelRequest::text(EventId::new(24), ModelPurpose::Reason, "test-model", "sys", "ingat saya suka jawaban singkat");
        req.native_tools = native_test_defs();
        let mut texts = Vec::new();
        let mut reasonings = Vec::new();
        let res = provider
            .invoke_streaming_with_reasoning(
                &req,
                &mut |t| texts.push(t.to_owned()),
                &mut |r| reasonings.push(r.to_owned()),
            )
            .expect("preamble + trailing act JSON must salvage");
        assert_eq!(reasonings, vec!["Checked user preference and called soul_manage."]);
        match res.output {
            crate::model::ModelOutput::ThoughtActs(parsed) => {
                assert_eq!(parsed.acts.len(), 2);
                match &parsed.acts[0] {
                    monoharness_protocol::ThoughtAct::Act { capability_id, payload, .. } => {
                        assert_eq!(capability_id.as_str(), "chat.speak");
                        let s = String::from_utf8_lossy(payload.as_bytes());
                        assert!(!s.contains("capability_id"), "chat.speak must not leak raw JSON: {s}");
                    }
                    other => panic!("expected speak act, got {other:?}"),
                }
                match &parsed.acts[1] {
                    monoharness_protocol::ThoughtAct::Act { capability_id, .. } => {
                        assert_eq!(capability_id.as_str(), "system.soul_manage");
                    }
                    other => panic!("expected salvaged soul_manage act, got {other:?}"),
                }
            }
            other => panic!("expected ThoughtActs, got {other:?}"),
        }
    }
}
