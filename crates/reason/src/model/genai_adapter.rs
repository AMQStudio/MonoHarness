//! Unified `rust-genai` (`genai 0.7`) provider adapter with Pi AI cross-provider
//! interoperability rules behind MonoHarness's [`ModelProvider`] trait.
//!
//! Zero `genai::*` types appear in any public signature of this module or crate.

use core::fmt;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use futures_util::StreamExt;
use genai::adapter::AdapterKind;
use genai::chat::{
    ChatMessage, ChatOptions, ChatRequest, ChatResponse, ChatResponseFormat, ChatRole,
    ChatStreamEvent, ContentPart, JsonSpec, ReasoningEffort as GenAiReasoningEffort, StopReason,
    Tool, ToolCall, ToolChoice, Usage,
};
use genai::resolver::{AuthData, Endpoint};
use genai::webc::{Error as WebcError, StreamTimeout};
use genai::{Client, Error as GenaiError, Headers, ModelIden, ServiceTarget, WebConfig};
use serde_json::{Value, json};

use crate::model::catalog::{self, Dialect};
use crate::model::openai::{
    DEFAULT_OUTPUT_LIMIT_PARAM, DEFAULT_STREAM_IDLE_TIMEOUT_MS, MAX_STREAM_TOTAL_CAP_MS,
};
use crate::model::{
    ActLikeContent, CallOutcome, ExtraHeaderValue, MessagePart, MessageRole, ModelCallFailure,
    ModelCallRecord, ModelCallSuccess, ModelProvider, ModelRequest, NativeToolCallInput,
    OutputLimitProfile, ProviderFailureClass, ReasoningEffort, ResponseSchemaMode, RetryBudget,
    TokenUsage, classify_act_like_content, classify_http_status, decode_model_response,
    is_retryable_http_status, parse_retry_after_ms, prompt_schema_hint, strip_markdown_json_fence,
    synthesize_acts_from_native_tool_calls, synthesize_single_speak_acts,
    tool_call_arguments_valid, validate_extra_header_name,
};
use crate::parse::{
    anyof_response_schema, strict_classification_verdict_schema, strict_thought_batch_schema,
};
use crate::secrets::{SecretString, redact_secrets};

const MAX_COMPAT_LEVEL: u8 = 3;

/// Wire dialect routed through [`GenAiModelProvider`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GenAiDialect {
    /// OpenAI Chat Completions (`{base}/chat/completions`, Bearer auth).
    OpenAiChat,
    /// Messages API (`{base}/messages`, key-header + version-header auth).
    MessagesApi,
    /// GenerateContent REST API (`{base}/models/{model}:generateContent`, `x-goog-api-key`).
    GenerateContentApi,
}

impl GenAiDialect {
    /// Canonical Mono provider adapter name preserved for telemetry, tests, and logs.
    #[must_use]
    pub const fn provider_name(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai_compatible",
            Self::MessagesApi => "messages_api",
            Self::GenerateContentApi => "generate_content_api",
        }
    }

    fn to_adapter_kind(self) -> AdapterKind {
        let catalog_dialect = match self {
            Self::OpenAiChat => return AdapterKind::OpenAI,
            Self::MessagesApi => Dialect::MessagesApi,
            Self::GenerateContentApi => Dialect::GenerateContentApi,
        };
        catalog::entries()
            .iter()
            .find(|e| e.dialect == catalog_dialect)
            .and_then(|e| AdapterKind::from_lower_str(&e.id))
            .unwrap_or(AdapterKind::OpenAI)
    }
}

/// Configuration for [`GenAiModelProvider`] using strictly MonoHarness types.
#[derive(Clone)]
pub struct GenAiModelConfig {
    pub dialect: GenAiDialect,
    pub base_url: String,
    pub api_key: Option<SecretString>,
    /// Optional custom key header for `MessagesApi` (defaults to `"x-api-key"`).
    pub key_header: Option<String>,
    pub default_timeout_ms: u64,
    pub stream_idle_timeout_ms: u64,
    pub reasoning_effort: Option<ReasoningEffort>,
    pub extra_headers: Vec<(String, ExtraHeaderValue)>,
    pub output_limit_param: String,
    pub output_limits: OutputLimitProfile,
    pub profile_name: Option<String>,
    pub user_agent: Option<String>,
    pub max_retries: u32,
    pub compat_fallback_on_400: bool,
    /// When `true`, sends nested `{"reasoning": {"effort": ...}}` in `extra_body`
    /// instead of the flat `reasoning_effort` field (some gateways accept the unified
    /// nested form; sending both is redundant and can conflict).
    pub send_reasoning_body: bool,
    /// When `true`, `response_format` is never sent (schema is injected into the prompt).
    pub omit_response_format: bool,
    /// When `true`, reasoning-active requests omit the output-token limit so the
    /// provider's default output budget applies instead of a small fixed cap.
    pub omit_output_limit_for_reasoning: bool,
}

impl fmt::Debug for GenAiModelConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let header_names: Vec<&str> = self.extra_headers.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("GenAiModelConfig")
            .field("dialect", &self.dialect)
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("key_header", &self.key_header)
            .field("default_timeout_ms", &self.default_timeout_ms)
            .field("stream_idle_timeout_ms", &self.stream_idle_timeout_ms)
            .field("reasoning_effort", &self.reasoning_effort)
            .field("extra_header_names", &header_names)
            .field("output_limit_param", &self.output_limit_param)
            .field("output_limits", &self.output_limits)
            .field("profile_name", &self.profile_name)
            .field("user_agent", &self.user_agent)
            .field("max_retries", &self.max_retries)
            .field("compat_fallback_on_400", &self.compat_fallback_on_400)
            .field("send_reasoning_body", &self.send_reasoning_body)
            .field(
                "omit_output_limit_for_reasoning",
                &self.omit_output_limit_for_reasoning,
            )
            .finish()
    }
}

impl GenAiModelConfig {
    /// Creates a config targeting `base_url` with the given `dialect` and optional `api_key`.
    #[must_use]
    pub fn new(
        dialect: GenAiDialect,
        base_url: impl Into<String>,
        api_key: Option<SecretString>,
    ) -> Self {
        Self {
            dialect,
            base_url: base_url.into(),
            api_key,
            key_header: None,
            default_timeout_ms: 120_000,
            stream_idle_timeout_ms: DEFAULT_STREAM_IDLE_TIMEOUT_MS,
            reasoning_effort: None,
            extra_headers: Vec::new(),
            output_limit_param: DEFAULT_OUTPUT_LIMIT_PARAM.to_owned(),
            output_limits: OutputLimitProfile::default(),
            profile_name: None,
            user_agent: None,
            max_retries: 0,
            compat_fallback_on_400: false,
            send_reasoning_body: false,
            omit_response_format: false,
            omit_output_limit_for_reasoning: false,
        }
    }
}

/// Shared Tokio runtime used by [`GenAiModelProvider`] so synchronous [`ModelProvider`]
/// methods can safely run async `genai` calls from either plain `std::thread`s or
/// inside an existing Tokio runtime without panicking on nested `block_on`.
fn genai_runtime() -> Result<&'static tokio::runtime::Runtime, String> {
    static RUNTIME: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("mono-genai-io")
                .enable_all()
                .build()
                .map_err(|err| format!("failed to build tokio runtime for genai provider: {err}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

#[derive(Clone)]
struct ResolvedStaticHeader {
    name: String,
    value: SecretString,
}

/// Unified [`ModelProvider`] backed by `rust-genai` (`genai 0.7`) with Pi AI
/// cross-provider interoperability guarantees.
pub struct GenAiModelProvider {
    config: GenAiModelConfig,
    base_no_slash: String,
    client: Client,
    static_headers: Vec<ResolvedStaticHeader>,
    conversation_headers: Vec<String>,
    header_secrets: Vec<SecretString>,
    compat_level: AtomicU8,
    retries_total: AtomicU64,
    rate_limit_hits: AtomicU64,
}

impl fmt::Debug for GenAiModelProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GenAiModelProvider")
            .field("config", &self.config)
            .field("base_no_slash", &self.base_no_slash)
            .field("compat_level", &self.compat_level.load(Ordering::Relaxed))
            .field("retries_total", &self.retries_total.load(Ordering::Relaxed))
            .field(
                "rate_limit_hits",
                &self.rate_limit_hits.load(Ordering::Relaxed),
            )
            .finish()
    }
}

impl GenAiModelProvider {
    /// Constructs a new [`GenAiModelProvider`] validating headers, endpoint, and HTTP client config.
    pub fn new(config: GenAiModelConfig) -> Result<Self, String> {
        let base_no_slash = normalize_base_url(config.dialect, &config.base_url);
        if base_no_slash.is_empty() {
            return Err(format!(
                "{} base_url must not be empty",
                config.dialect.provider_name()
            ));
        }

        let mut static_headers = Vec::new();
        let mut conversation_headers = Vec::new();
        let mut header_secrets = Vec::new();

        for (name, val) in &config.extra_headers {
            let trimmed = validate_extra_header_name(name)?;
            match val {
                ExtraHeaderValue::Literal(secret) => {
                    validate_http_header_value(&trimmed, secret.expose())?;
                    header_secrets.push(secret.clone());
                    static_headers.push(ResolvedStaticHeader {
                        name: trimmed,
                        value: secret.clone(),
                    });
                }
                ExtraHeaderValue::Env(var) => {
                    let env_val = std::env::var(var).map_err(|_| {
                        format!("extra header '{trimmed}' env var '{var}' is not set")
                    })?;
                    let secret = SecretString::new(env_val);
                    validate_http_header_value(&trimmed, secret.expose())?;
                    header_secrets.push(secret.clone());
                    static_headers.push(ResolvedStaticHeader {
                        name: trimmed,
                        value: secret,
                    });
                }
                ExtraHeaderValue::ConversationId => {
                    conversation_headers.push(trimmed);
                }
            }
        }

        let mut web_config = WebConfig::default().with_connect_timeout(Duration::from_secs(15));
        if let Some(ua) = config
            .user_agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let mut defaults = reqwest::header::HeaderMap::new();
            let val = reqwest::header::HeaderValue::from_str(ua)
                .map_err(|e| format!("invalid user_agent '{ua}': {e}"))?;
            defaults.insert(reqwest::header::USER_AGENT, val);
            web_config = web_config.with_default_headers(defaults);
        }

        let client = Client::builder()
            .with_web_config(web_config)
            .build()
            .map_err(|err| format!("failed to build genai client: {err}"))?;

        Ok(Self {
            config,
            base_no_slash,
            client,
            static_headers,
            conversation_headers,
            header_secrets,
            compat_level: AtomicU8::new(0),
            retries_total: AtomicU64::new(0),
            rate_limit_hits: AtomicU64::new(0),
        })
    }

    /// Total retries performed across calls on this provider instance.
    #[must_use]
    pub fn retries_total(&self) -> u64 {
        self.retries_total.load(Ordering::Relaxed)
    }

    /// Total HTTP 429 rate-limit responses observed on this provider instance.
    #[must_use]
    pub fn rate_limit_hits(&self) -> u64 {
        self.rate_limit_hits.load(Ordering::Relaxed)
    }

    fn make_failure(
        &self,
        request: &ModelRequest,
        class: ProviderFailureClass,
        status_code: Option<u16>,
        latency_ms: u64,
        raw_detail: &str,
    ) -> ModelCallFailure {
        make_failure_with_secrets(
            self.provider_name(),
            request,
            class,
            status_code,
            latency_ms,
            raw_detail,
            &self.config.api_key,
            &self.header_secrets,
        )
    }
}

impl ModelProvider for GenAiModelProvider {
    fn provider_name(&self) -> &str {
        self.config.dialect.provider_name()
    }

    fn is_live_remote(&self) -> bool {
        true
    }

    fn supports_native_tools(&self) -> bool {
        true
    }

    fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
        self.invoke_inner(request, None, None, None)
    }

    fn invoke_streaming(
        &self,
        request: &ModelRequest,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        self.invoke_inner(request, Some(on_text), None, None)
    }

    fn invoke_streaming_with_reasoning(
        &self,
        request: &ModelRequest,
        on_text: &mut dyn FnMut(&str),
        on_reasoning: &mut dyn FnMut(&str),
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        self.invoke_inner(request, Some(on_text), Some(on_reasoning), None)
    }

    fn invoke_streaming_with_activity(
        &self,
        request: &ModelRequest,
        on_text: &mut dyn FnMut(&str),
        on_reasoning: &mut dyn FnMut(&str),
        on_activity: &mut dyn FnMut(),
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        self.invoke_inner(
            request,
            Some(on_text),
            Some(on_reasoning),
            Some(on_activity),
        )
    }
}

enum StreamBridgeMsg {
    Text(String),
    Reasoning(String),
    /// Any wire frame arrived (including SSE keep-alive comment frames),
    /// proving the upstream call is still alive.
    Activity,
    Done(Result<ModelCallSuccess, ModelCallFailure>),
}

#[derive(Clone)]
struct ExecutionContext {
    provider_name: &'static str,
    dialect: GenAiDialect,
    base_no_slash: String,
    api_key: Option<SecretString>,
    key_header: Option<String>,
    send_reasoning_body: bool,
    omit_response_format: bool,
    omit_output_limit_for_reasoning: bool,
    client: Client,
    resolved_headers: Vec<(String, String)>,
    header_secrets: Vec<SecretString>,
    profile_name: Option<String>,
    output_limit_param: String,
    output_limits: OutputLimitProfile,
    config_reasoning_effort: Option<ReasoningEffort>,
    default_timeout_ms: u64,
    stream_idle_timeout_ms: u64,
    max_retries: u32,
    compat_fallback_on_400: bool,
    initial_compat_level: u8,
}

struct ExtractedCompletion {
    resolved_model: String,
    content_text: String,
    tool_calls: Vec<ToolCall>,
    usage: Option<TokenUsage>,
    stop_reason: Option<StopReason>,
}

enum AttemptResult {
    Success(ExtractedCompletion),
    StreamAborted { emitted_text: bool, detail: String },
    PlainJsonInSse { emitted_text: bool },
    Error { emitted_text: bool, err: GenaiError },
    TimedOut { emitted_text: bool, detail: String },
}

impl GenAiModelProvider {
    fn invoke_inner<'a, 'b>(
        &self,
        request: &ModelRequest,
        mut on_text: Option<&'a mut (dyn FnMut(&str) + 'b)>,
        mut on_reasoning: Option<&'a mut (dyn FnMut(&str) + 'b)>,
        mut on_activity: Option<&'a mut (dyn FnMut() + 'b)>,
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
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

        let rt = genai_runtime().map_err(|err| {
            self.make_failure(request, ProviderFailureClass::Server, None, 0, &err)
        })?;

        let resolved_headers = self.collect_request_headers(request);
        let ctx = ExecutionContext {
            provider_name: self.config.dialect.provider_name(),
            dialect: self.config.dialect,
            base_no_slash: self.base_no_slash.clone(),
            api_key: self.config.api_key.clone(),
            key_header: self.config.key_header.clone(),
            send_reasoning_body: self.config.send_reasoning_body,
            omit_response_format: self.config.omit_response_format,
            omit_output_limit_for_reasoning: self.config.omit_output_limit_for_reasoning,
            client: self.client.clone(),
            resolved_headers,
            header_secrets: self.header_secrets.clone(),
            profile_name: self.config.profile_name.clone(),
            output_limit_param: self.config.output_limit_param.clone(),
            output_limits: self.config.output_limits.clone(),
            config_reasoning_effort: self.config.reasoning_effort,
            default_timeout_ms: self.config.default_timeout_ms,
            stream_idle_timeout_ms: self.config.stream_idle_timeout_ms,
            max_retries: self.config.max_retries,
            compat_fallback_on_400: self.config.compat_fallback_on_400,
            initial_compat_level: if self.config.compat_fallback_on_400 {
                self.compat_level.load(Ordering::Relaxed)
            } else {
                0
            },
        };

        let request_owned = request.clone();
        let wants_streaming = on_text.is_some();
        let wants_activity = on_activity.is_some();
        let (tx, rx) = std::sync::mpsc::channel::<StreamBridgeMsg>();

        // Clone atomic counters via Arc? No, we return the delta counts or update after completion.
        // Using a lightweight shared struct or updating via return is unnecessary if we pass
        // a tiny counter pair or return them. Wait: let's update provider counters cleanly!
        let retries_delta = std::sync::Arc::new(AtomicU64::new(0));
        let rate_limits_delta = std::sync::Arc::new(AtomicU64::new(0));
        let latched_compat = std::sync::Arc::new(AtomicU8::new(ctx.initial_compat_level));
        let retries_ref = std::sync::Arc::clone(&retries_delta);
        let rate_limits_ref = std::sync::Arc::clone(&rate_limits_delta);
        let latched_ref = std::sync::Arc::clone(&latched_compat);

        rt.handle().spawn(async move {
            let result = execute_request_async(
                ctx,
                request_owned,
                timeout_ms,
                wants_streaming,
                wants_activity,
                &tx,
                &retries_ref,
                &rate_limits_ref,
                &latched_ref,
            )
            .await;
            let _ = tx.send(StreamBridgeMsg::Done(result));
        });

        let mut outcome: Option<Result<ModelCallSuccess, ModelCallFailure>> = None;
        while let Ok(msg) = rx.recv() {
            match msg {
                StreamBridgeMsg::Text(chunk) => {
                    if let Some(cb) = on_text.as_deref_mut() {
                        cb(&chunk);
                    }
                }
                StreamBridgeMsg::Reasoning(chunk) => {
                    if let Some(cb) = on_reasoning.as_deref_mut() {
                        cb(&chunk);
                    }
                }
                StreamBridgeMsg::Activity => {
                    if let Some(cb) = on_activity.as_deref_mut() {
                        cb();
                    }
                }
                StreamBridgeMsg::Done(res) => {
                    outcome = Some(res);
                    break;
                }
            }
        }

        let r_delta = retries_delta.load(Ordering::Relaxed);
        if r_delta > 0 {
            self.retries_total.fetch_add(r_delta, Ordering::Relaxed);
        }
        let rl_delta = rate_limits_delta.load(Ordering::Relaxed);
        if rl_delta > 0 {
            self.rate_limit_hits.fetch_add(rl_delta, Ordering::Relaxed);
        }
        let final_compat = latched_compat.load(Ordering::Relaxed);
        if final_compat > 0 && self.config.compat_fallback_on_400 {
            self.compat_level.fetch_max(final_compat, Ordering::Relaxed);
        }

        outcome.unwrap_or_else(|| {
            Err(self.make_failure(
                request,
                ProviderFailureClass::Server,
                None,
                0,
                "genai async task terminated unexpectedly",
            ))
        })
    }

    fn collect_request_headers(&self, request: &ModelRequest) -> Vec<(String, String)> {
        let mut out = Vec::with_capacity(
            self.static_headers.len()
                + self.conversation_headers.len()
                + request.extra_headers.len(),
        );
        for h in &self.static_headers {
            out.push((h.name.clone(), h.value.expose().to_owned()));
        }
        if let Some(cid) = request
            .conversation_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            for name in &self.conversation_headers {
                if validate_http_header_value(name, cid).is_ok() {
                    out.push((name.clone(), cid.to_owned()));
                }
            }
        }
        for (name, value) in &request.extra_headers {
            let Ok(trimmed) = validate_extra_header_name(name) else {
                continue;
            };
            if validate_http_header_value(&trimmed, value).is_ok() {
                out.push((trimmed, value.clone()));
            }
        }
        out
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_request_async(
    ctx: ExecutionContext,
    request: ModelRequest,
    timeout_ms: u64,
    wants_streaming: bool,
    wants_activity: bool,
    tx: &std::sync::mpsc::Sender<StreamBridgeMsg>,
    retries_delta: &AtomicU64,
    rate_limits_delta: &AtomicU64,
    latched_compat: &AtomicU8,
) -> Result<ModelCallSuccess, ModelCallFailure> {
    let start = Instant::now();
    let use_idle_stream_budget =
        wants_streaming && (timeout_ms >= 5_000 || ctx.stream_idle_timeout_ms < 5_000);
    let budget_ms = if use_idle_stream_budget {
        timeout_ms
            .saturating_mul(3)
            .clamp(timeout_ms, MAX_STREAM_TOTAL_CAP_MS)
    } else {
        timeout_ms
    };
    let mut retry = RetryBudget::new(start, budget_ms, ctx.max_retries);

    let use_native_tools = !request.native_tools.is_empty()
        && request.response_schema == ResponseSchemaMode::ThoughtBatchStrict;
    let mut native_tools_active = use_native_tools;
    let mut active_compat_level = ctx.initial_compat_level;
    let mut inject_prompt_schema =
        active_compat_level >= 2 || (ctx.omit_response_format && !native_tools_active);
    let mut streaming = wants_streaming;
    let activity_tx =
        wants_activity.then(|| std::sync::Arc::new(std::sync::Mutex::new(tx.clone())));

    let mut output_limit = request
        .max_output_tokens
        .unwrap_or_else(|| ctx.output_limits.for_purpose(request.purpose));
    let mut limit_omitted =
        ctx.omit_output_limit_for_reasoning && reasoning_active_for_request(&ctx, &request);
    let mut escalated = false;

    let fail = |class: ProviderFailureClass, status: Option<u16>, detail: &str| {
        make_failure_with_secrets(
            ctx.provider_name,
            &request,
            class,
            status,
            start.elapsed().as_millis() as u64,
            detail,
            &ctx.api_key,
            &ctx.header_secrets,
        )
    };

    let extracted = loop {
        let remaining = retry.remaining();
        if remaining.is_zero() {
            return Err(fail(
                ProviderFailureClass::Timeout,
                None,
                "model request timeout budget exhausted",
            ));
        }

        let target = build_service_target(&ctx, &request, streaming);
        let chat_req = build_genai_chat_request(
            &request,
            ctx.dialect.to_adapter_kind(),
            native_tools_active,
            inject_prompt_schema,
        );
        let chat_opts = build_genai_chat_options(
            &ctx,
            &request,
            native_tools_active,
            active_compat_level,
            remaining,
            streaming,
            limit_omitted,
            output_limit,
            if streaming { activity_tx.clone() } else { None },
        );

        let attempt = if streaming {
            run_streaming_attempt(&ctx.client, target, chat_req, chat_opts, remaining, tx).await
        } else {
            run_blocking_attempt(&ctx.client, target, chat_req, chat_opts, remaining).await
        };

        match attempt {
            AttemptResult::Success(done) => {
                // Only the main reasoning loop may latch a provider-wide compat downgrade:
                // a 400 on a classify/title call must never strip tools/reasoning for it.
                if active_compat_level > 0
                    && request.purpose == monoharness_core::ModelPurpose::Reason
                {
                    latched_compat.fetch_max(active_compat_level, Ordering::Relaxed);
                }
                let at_limit = done
                    .stop_reason
                    .as_ref()
                    .is_some_and(StopReason::is_max_tokens);
                let visible_empty = done.content_text.trim().is_empty();
                let has_tool_calls = native_tools_active && !done.tool_calls.is_empty();
                let invalid_tool_call = native_tools_active
                    && done
                        .tool_calls
                        .iter()
                        .any(|c| !tool_call_arguments_valid(&c.fn_arguments));
                // Escalate once on truncation (`finish_reason: length`/`max_tokens`),
                // including the reasoning-burned-the-whole-budget empty case and
                // truncated/partial tool-call arguments. Retrying with the same limit
                // is futile; raise the limit or omit it.
                if at_limit
                    && (visible_empty || !streaming || has_tool_calls || invalid_tool_call)
                    && !escalated
                {
                    if ctx.omit_output_limit_for_reasoning
                        && reasoning_active_for_request(&ctx, &request)
                    {
                        if !limit_omitted {
                            limit_omitted = true;
                            escalated = true;
                            retries_delta.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                    } else {
                        let next = output_limit.saturating_mul(2).clamp(65_536, 131_072);
                        if next > output_limit {
                            output_limit = next;
                            escalated = true;
                            retries_delta.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                    }
                }
                break done;
            }
            AttemptResult::PlainJsonInSse { emitted_text } => {
                if !emitted_text && streaming {
                    streaming = false;
                    continue;
                }
                return Err(fail(
                    ProviderFailureClass::InvalidOutput,
                    Some(200),
                    "stream response was JSON instead of SSE after text was emitted",
                ));
            }
            AttemptResult::StreamAborted {
                emitted_text,
                detail,
            } => {
                if !emitted_text && let Some(delay) = retry.plan_retry_delay(None) {
                    tokio::time::sleep(delay).await;
                    if retry.commit_retry() {
                        retries_delta.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                }
                return Err(fail(ProviderFailureClass::Server, None, &detail));
            }
            AttemptResult::TimedOut {
                emitted_text,
                detail,
            } => {
                if !emitted_text && let Some(delay) = retry.plan_retry_delay(None) {
                    tokio::time::sleep(delay).await;
                    if retry.commit_retry() {
                        retries_delta.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                }
                return Err(fail(ProviderFailureClass::Timeout, None, &detail));
            }
            AttemptResult::Error { emitted_text, err } => {
                let norm = normalize_genai_error(&err);
                if norm.status_code == Some(429) {
                    rate_limits_delta.fetch_add(1, Ordering::Relaxed);
                }

                // Native tools rejected by server (400/422): strip tools once and retry
                // with strict ThoughtBatch schema + prompt schema guidance.
                if !emitted_text
                    && native_tools_active
                    && matches!(norm.status_code, Some(400 | 422))
                {
                    native_tools_active = false;
                    inject_prompt_schema = true;
                    continue;
                }

                // Progressive OpenAI-compatible 400/422 compat downgrade.
                if !emitted_text
                    && ctx.compat_fallback_on_400
                    && ctx.dialect == GenAiDialect::OpenAiChat
                    && matches!(norm.status_code, Some(400 | 422))
                    && active_compat_level < MAX_COMPAT_LEVEL
                {
                    active_compat_level += 1;
                    if active_compat_level >= 2 {
                        inject_prompt_schema = true;
                    }
                    continue;
                }

                // Transient error retry with full-jitter backoff + Retry-After honoring.
                if !emitted_text
                    && norm.retryable
                    && let Some(delay) = retry.plan_retry_delay(norm.retry_after_ms)
                {
                    tokio::time::sleep(delay).await;
                    if retry.commit_retry() {
                        retries_delta.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                }

                return Err(fail(norm.class, norm.status_code, &norm.detail));
            }
        }
    };

    let latency_ms = start.elapsed().as_millis() as u64;
    let effective_limit = (!limit_omitted).then_some(output_limit);

    finalize_completion(
        &ctx,
        &request,
        extracted,
        native_tools_active,
        active_compat_level,
        effective_limit,
        latency_ms,
    )
}

/// Reasoning is active for a request when it is a Reason call whose effective effort is
/// not explicitly `off` (an unset effort may still reason by model default).
fn reasoning_active_for_request(ctx: &ExecutionContext, request: &ModelRequest) -> bool {
    request.purpose == monoharness_core::ModelPurpose::Reason
        && request.reasoning_effort.or(ctx.config_reasoning_effort) != Some(ReasoningEffort::Off)
}

async fn run_blocking_attempt(
    client: &Client,
    target: ServiceTarget,
    chat_req: ChatRequest,
    chat_opts: ChatOptions,
    remaining: Duration,
) -> AttemptResult {
    let fut = client.exec_chat(target, chat_req, Some(&chat_opts));
    match tokio::time::timeout(remaining, fut).await {
        Ok(Ok(resp)) => AttemptResult::Success(extract_from_chat_response(resp)),
        Ok(Err(err)) => AttemptResult::Error {
            emitted_text: false,
            err,
        },
        Err(_) => AttemptResult::TimedOut {
            emitted_text: false,
            detail: format!("model request timed out after {}ms", remaining.as_millis()),
        },
    }
}

async fn run_streaming_attempt(
    client: &Client,
    target: ServiceTarget,
    chat_req: ChatRequest,
    chat_opts: ChatOptions,
    remaining: Duration,
    tx: &std::sync::mpsc::Sender<StreamBridgeMsg>,
) -> AttemptResult {
    let default_model = target.model.model_name.to_string();
    let stream_fut = async move {
        let mut chat_stream_res = client
            .exec_chat_stream(target, chat_req, Some(&chat_opts))
            .await?;
        let mut draft_text = String::new();
        let mut draft_reasoning = String::new();
        let mut emitted_text = false;
        let mut terminal_end = None;

        while let Some(item) = chat_stream_res.stream.next().await {
            match item {
                Ok(ChatStreamEvent::Start) => {}
                Ok(ChatStreamEvent::Heartbeat) => {
                    let _ = tx.send(StreamBridgeMsg::Activity);
                }
                Ok(ChatStreamEvent::Chunk(chunk)) => {
                    if !chunk.content.is_empty() {
                        draft_text.push_str(&chunk.content);
                        emitted_text = true;
                        if tx.send(StreamBridgeMsg::Text(chunk.content)).is_err() {
                            // Caller dropped receiver -> abort stream cleanly.
                            return Ok(AttemptResult::StreamAborted {
                                emitted_text,
                                detail: "stream receiver dropped".to_owned(),
                            });
                        }
                    }
                }
                Ok(ChatStreamEvent::ReasoningChunk(chunk)) => {
                    if !chunk.content.is_empty() {
                        draft_reasoning.push_str(&chunk.content);
                        if tx.send(StreamBridgeMsg::Reasoning(chunk.content)).is_err() {
                            return Ok(AttemptResult::StreamAborted {
                                emitted_text,
                                detail: "stream receiver dropped".to_owned(),
                            });
                        }
                    }
                }
                Ok(ChatStreamEvent::ThoughtSignatureChunk(_)) => {
                    // Pi AI isolation: thought signatures are never leaked into Mono text or
                    // cross-provider history.
                }
                Ok(ChatStreamEvent::ToolCallChunk(_)) => {
                    // Reconstructed cleanly in `StreamEnd::captured_into_tool_calls()`.
                }
                Ok(ChatStreamEvent::End(mut end)) => {
                    let usage = end.captured_usage.as_ref().and_then(map_genai_usage);
                    let stop_reason = end.captured_stop_reason.take();
                    let captured_text = end.captured_first_text().map(ToOwned::to_owned);
                    let tool_calls = end.captured_into_tool_calls().unwrap_or_default();
                    let content_text = match captured_text {
                        Some(t) if !t.is_empty() => t,
                        _ => std::mem::take(&mut draft_text),
                    };
                    terminal_end = Some(ExtractedCompletion {
                        resolved_model: default_model,
                        content_text,
                        tool_calls,
                        usage,
                        stop_reason,
                    });
                    break;
                }
                Err(err) => {
                    // Mechanism 6: reset draft buffers cleanly on mid-flight error so half-streamed
                    // output is never decoded or leaked.
                    draft_text.clear();
                    draft_reasoning.clear();
                    if is_plain_json_non_sse_error(&err) {
                        return Ok(AttemptResult::PlainJsonInSse { emitted_text });
                    }
                    return Ok(AttemptResult::Error { emitted_text, err });
                }
            }
        }

        match terminal_end {
            Some(done) => Ok(AttemptResult::Success(done)),
            None => {
                draft_text.clear();
                draft_reasoning.clear();
                Ok(AttemptResult::StreamAborted {
                    emitted_text,
                    detail: "model stream ended unexpectedly before terminal End event".to_owned(),
                })
            }
        }
    };

    match tokio::time::timeout(remaining, stream_fut).await {
        Ok(Ok(res)) => res,
        Ok(Err(err)) => {
            if is_plain_json_non_sse_error(&err) {
                AttemptResult::PlainJsonInSse {
                    emitted_text: false,
                }
            } else {
                AttemptResult::Error {
                    emitted_text: false,
                    err,
                }
            }
        }
        Err(_) => AttemptResult::TimedOut {
            emitted_text: false,
            detail: format!("model stream timed out after {}ms", remaining.as_millis()),
        },
    }
}

fn extract_from_chat_response(resp: ChatResponse) -> ExtractedCompletion {
    let resolved_model = resp.provider_model_iden.model_name.to_string();
    let usage = map_genai_usage(&resp.usage);
    let stop_reason = resp.stop_reason.clone();
    let content_text = resp.content.joined_texts().unwrap_or_default();
    let tool_calls = resp.into_tool_calls();
    ExtractedCompletion {
        resolved_model,
        content_text,
        tool_calls,
        usage,
        stop_reason,
    }
}

fn finalize_completion(
    ctx: &ExecutionContext,
    request: &ModelRequest,
    extracted: ExtractedCompletion,
    native_tools_active: bool,
    active_compat_level: u8,
    effective_limit: Option<u32>,
    latency_ms: u64,
) -> Result<ModelCallSuccess, ModelCallFailure> {
    let fail = |class: ProviderFailureClass, status: Option<u16>, detail: &str| {
        make_failure_with_secrets(
            ctx.provider_name,
            request,
            class,
            status,
            latency_ms,
            detail,
            &ctx.api_key,
            &ctx.header_secrets,
        )
    };

    let resolved_model = if extracted.resolved_model.trim().is_empty() {
        request.model.clone()
    } else {
        extracted.resolved_model
    };
    let has_native_tool_calls = native_tools_active && !extracted.tool_calls.is_empty();
    let visible_empty = extracted.content_text.trim().is_empty();
    let at_limit = extracted
        .stop_reason
        .as_ref()
        .is_some_and(StopReason::is_max_tokens);
    let finish_reason = extracted
        .stop_reason
        .as_ref()
        .map_or("none", StopReason::raw);
    let reasoning_tokens = extracted
        .usage
        .and_then(|usage| usage.reasoning_tokens)
        .map_or_else(|| "unknown".to_owned(), |t| t.to_string());

    if at_limit && has_native_tool_calls {
        return Err(fail(
            ProviderFailureClass::InvalidOutput,
            Some(200),
            &format!(
                "model output truncated while emitting tool calls (finish_reason={finish_reason}, reasoning_tokens={reasoning_tokens}); tool arguments are incomplete"
            ),
        ));
    }

    if let Some(call) = extracted
        .tool_calls
        .iter()
        .find(|c| !tool_call_arguments_valid(&c.fn_arguments))
    {
        return Err(fail(
            ProviderFailureClass::InvalidOutput,
            Some(200),
            &format!(
                "model emitted invalid or truncated arguments for tool '{}' (finish_reason={finish_reason}, reasoning_tokens={reasoning_tokens}); refusing to dispatch malformed payload",
                call.fn_name
            ),
        ));
    }

    if at_limit && visible_empty && !has_native_tool_calls {
        let setting = OutputLimitProfile::setting_name(request.purpose);
        let profile = ctx.profile_name.as_deref().unwrap_or(&resolved_model);
        let limit_label = effective_limit.map_or_else(
            || "provider default".to_owned(),
            |limit| format!("{limit} tokens"),
        );
        return Err(fail(
            ProviderFailureClass::InvalidOutput,
            Some(200),
            &format!(
                "reasoning used the whole output limit ({limit_label}, finish_reason={finish_reason}, reasoning_tokens={reasoning_tokens}); raise '{setting}' for model profile '{profile}'"
            ),
        ));
    }

    if visible_empty && !has_native_tool_calls {
        return Err(fail(
            ProviderFailureClass::InvalidOutput,
            Some(200),
            &format!(
                "model response missing text content and tool calls (finish_reason={finish_reason}, reasoning_tokens={reasoning_tokens})"
            ),
        ));
    }

    let mut content_text = extracted.content_text;
    if active_compat_level >= 2 || (ctx.omit_response_format && !native_tools_active) {
        content_text = strip_markdown_json_fence(&content_text);
    }

    if native_tools_active && request.purpose == monoharness_core::ModelPurpose::Reason {
        let call_inputs: Vec<NativeToolCallInput<'_>> = extracted
            .tool_calls
            .iter()
            .map(|c| NativeToolCallInput {
                name: c.fn_name.as_str(),
                arguments: Some(&c.fn_arguments),
            })
            .collect();

        match classify_act_like_content(&content_text, request) {
            ActLikeContent::Plain => {
                if has_native_tool_calls {
                    content_text = synthesize_acts_from_native_tool_calls(
                        &content_text,
                        &call_inputs,
                        &request.native_tools,
                    );
                } else if !content_text.trim().is_empty() {
                    content_text =
                        synthesize_single_speak_acts(&content_text, &request.native_tools);
                }
            }
            ActLikeContent::ActsEnvelope => {
                if has_native_tool_calls {
                    content_text = synthesize_acts_from_native_tool_calls(
                        "",
                        &call_inputs,
                        &request.native_tools,
                    );
                }
            }
            ActLikeContent::SalvagedBurst(salvaged) => {
                if has_native_tool_calls {
                    content_text = synthesize_acts_from_native_tool_calls(
                        "",
                        &call_inputs,
                        &request.native_tools,
                    );
                } else {
                    content_text = salvaged;
                }
            }
            ActLikeContent::Unparseable => {
                let mut failure = fail(
                    ProviderFailureClass::InvalidOutput,
                    Some(200),
                    "native reply text contained unparseable act-like JSON; refusing to leak it as chat text",
                );
                failure.failed_wake = Some(Box::new(crate::model::FailedWake::new(
                    "output",
                    "reply text was act-like JSON that could not be parsed as a ThoughtBatch",
                )));
                failure.raw_text = Some(content_text);
                return Err(failure);
            }
        }
    }

    decode_model_response(
        ctx.provider_name,
        request,
        resolved_model,
        content_text,
        extracted.usage,
        latency_ms,
    )
    .map_err(|mut failure| {
        failure.detail = scrub_text(&failure.detail, &ctx.api_key, &ctx.header_secrets);
        failure
    })
}

fn build_service_target(
    ctx: &ExecutionContext,
    request: &ModelRequest,
    streaming: bool,
) -> ServiceTarget {
    let adapter_kind = ctx.dialect.to_adapter_kind();
    let model = ModelIden::new(adapter_kind, request.model.clone());
    let endpoint = Endpoint::from_owned(format!("{}/", ctx.base_no_slash));

    let trimmed_key = ctx
        .api_key
        .as_ref()
        .map(|k| k.expose().trim())
        .filter(|s| !s.is_empty());

    let custom_messages_key_header = ctx.dialect == GenAiDialect::MessagesApi
        && ctx
            .key_header
            .as_deref()
            .is_some_and(|h| !h.eq_ignore_ascii_case("x-api-key"));

    let auth = match trimmed_key {
        Some(key) if !custom_messages_key_header => AuthData::from_single(key),
        maybe_key => {
            let url =
                service_override_url(ctx.dialect, &ctx.base_no_slash, &request.model, streaming);
            let mut hdrs = ctx.resolved_headers.clone();
            if ctx.dialect == GenAiDialect::MessagesApi
                && let Some(key) = maybe_key
                && let Some(kh) = ctx.key_header.as_deref()
            {
                hdrs.push((kh.to_owned(), key.to_owned()));
            }
            AuthData::RequestOverride {
                url,
                headers: Headers::from(hdrs),
            }
        }
    };

    ServiceTarget {
        endpoint,
        auth,
        model,
    }
}

fn service_override_url(
    dialect: GenAiDialect,
    base_no_slash: &str,
    model: &str,
    streaming: bool,
) -> String {
    match dialect {
        GenAiDialect::OpenAiChat => format!("{base_no_slash}/chat/completions"),
        GenAiDialect::MessagesApi => format!("{base_no_slash}/messages"),
        GenAiDialect::GenerateContentApi => {
            let model_id = model.trim().strip_prefix("models/").unwrap_or(model.trim());
            if streaming {
                format!("{base_no_slash}/models/{model_id}:streamGenerateContent?alt=sse")
            } else {
                format!("{base_no_slash}/models/{model_id}:generateContent")
            }
        }
    }
}

/// Pi AI rule (Mechanism 2): strips provider-specific `ThoughtSignature`,
/// `ReasoningContent`, foreign `Custom` continuation blocks (such as gateway-specific
/// `reasoning_details` or signed/redacted thinking blocks from another adapter), and
/// `ToolCall.thought_signatures` when targeting another adapter/model.
pub(crate) fn isolate_chat_messages_for_target(
    messages: Vec<ChatMessage>,
    target_adapter: AdapterKind,
) -> Vec<ChatMessage> {
    let mut sanitized = Vec::with_capacity(messages.len());
    for msg in messages {
        let mut kept_parts = Vec::new();
        for part in msg.content.into_parts() {
            match part {
                ContentPart::ThoughtSignature(_) | ContentPart::ReasoningContent(_) => {}
                ContentPart::Custom(custom) => {
                    // Only keep Custom parts that explicitly belong to the same adapter AND are
                    // not reasoning/signature payloads when switching models/providers.
                    let is_same_adapter = custom
                        .model_iden
                        .as_ref()
                        .is_some_and(|id| id.adapter_kind == target_adapter);
                    let is_reasoning_or_thinking = custom.typ().is_some_and(|t| {
                        t.starts_with("reasoning.") || t == "thinking" || t == "redacted_thinking"
                    });
                    if is_same_adapter && !is_reasoning_or_thinking {
                        kept_parts.push(ContentPart::Custom(custom));
                    }
                }
                ContentPart::ToolCall(mut tc) => {
                    tc.thought_signatures = None;
                    kept_parts.push(ContentPart::ToolCall(tc));
                }
                other @ (ContentPart::Text(_)
                | ContentPart::Binary(_)
                | ContentPart::ToolResponse(_)) => kept_parts.push(other),
            }
        }
        if !kept_parts.is_empty() {
            sanitized.push(ChatMessage::new(msg.role, kept_parts));
        }
    }
    sanitized
}

fn build_genai_chat_request(
    request: &ModelRequest,
    target_adapter: AdapterKind,
    native_tools_active: bool,
    inject_prompt_schema: bool,
) -> ChatRequest {
    let mut system_parts: Vec<String> = Vec::new();
    let mut messages: Vec<ChatMessage> = Vec::new();

    for msg in &request.messages {
        match msg.role {
            MessageRole::System | MessageRole::Developer => {
                for part in &msg.parts {
                    if let MessagePart::Text(t) = part
                        && !t.trim().is_empty()
                    {
                        system_parts.push(t.clone());
                    }
                }
            }
            MessageRole::User | MessageRole::Assistant => {
                let role = if msg.role == MessageRole::Assistant {
                    ChatRole::Assistant
                } else {
                    ChatRole::User
                };
                let mut parts: Vec<ContentPart> = Vec::new();
                for part in &msg.parts {
                    match part {
                        MessagePart::Text(t) => parts.push(ContentPart::from_text(t.clone())),
                        MessagePart::Attachment(att) => {
                            parts.push(ContentPart::from_binary_base64(
                                att.mime_type().to_owned(),
                                att.encode_base64(),
                                Some(att.handle_id().to_owned()),
                            ));
                        }
                    }
                }
                if !parts.is_empty() {
                    messages.push(ChatMessage::new(role, parts));
                }
            }
        }
    }

    if inject_prompt_schema
        && let Some(hint) = prompt_schema_hint(request.response_schema, request.purpose)
    {
        let already = system_parts.iter().any(|s| s.contains("[OUTPUT_SCHEMA]"));
        if !already {
            system_parts.push(hint.trim_start().to_owned());
        }
    }

    let isolated = isolate_chat_messages_for_target(messages, target_adapter);
    let mut chat_req = ChatRequest::from_messages(isolated);
    if !system_parts.is_empty() {
        chat_req = chat_req.with_system(system_parts.join("\n\n"));
    }

    if native_tools_active && !request.native_tools.is_empty() {
        let tools: Vec<Tool> = request
            .native_tools
            .iter()
            .map(|def| {
                Tool::new(def.name.clone())
                    .with_description(def.description.clone())
                    .with_schema(def.parameters.clone())
            })
            .collect();
        chat_req = chat_req.with_tools(tools);
    }

    chat_req
}

#[allow(clippy::too_many_arguments)]
fn build_genai_chat_options(
    ctx: &ExecutionContext,
    request: &ModelRequest,
    native_tools_active: bool,
    compat_level: u8,
    remaining: Duration,
    streaming: bool,
    limit_omitted: bool,
    output_limit: u32,
    activity_tx: Option<std::sync::Arc<std::sync::Mutex<std::sync::mpsc::Sender<StreamBridgeMsg>>>>,
) -> ChatOptions {
    let mut opts = ChatOptions::default()
        .with_capture_usage(true)
        .with_capture_content(true)
        .with_capture_tool_calls(true)
        .with_capture_reasoning_content(true);

    if streaming {
        let remaining_ms = remaining.as_millis().clamp(1, u128::from(u64::MAX)) as u64;
        // Reasoning calls can think for a long time between visible chunks; give them
        // the full model timeout as the per-chunk read budget instead of 45s.
        let idle_budget_ms = if reasoning_active_for_request(ctx, request) {
            ctx.default_timeout_ms.max(120_000)
        } else {
            ctx.stream_idle_timeout_ms
        };
        let read_ms = idle_budget_ms.min(remaining_ms).max(1);
        opts = opts
            .with_stream_header_timeout(remaining)
            .with_stream_read_timeout(Duration::from_millis(read_ms));
        if let Some(tx) = activity_tx {
            // Every wire frame (including SSE keep-alive comments) resets the
            // gateway idle deadline.
            opts = opts.with_raw_frame_fn(move |_ctx, _frame| {
                if let Ok(tx) = tx.lock() {
                    let _ = tx.send(StreamBridgeMsg::Activity);
                }
            });
        }
    }

    if !ctx.resolved_headers.is_empty() {
        opts = opts.with_extra_headers(Headers::from(ctx.resolved_headers.clone()));
    }

    if native_tools_active && !request.native_tools.is_empty() {
        opts = opts.with_tool_choice(ToolChoice::Auto);
    } else if compat_level < 3 && !ctx.omit_response_format {
        match request.response_schema {
            ResponseSchemaMode::None => {}
            ResponseSchemaMode::ThoughtBatchStrict => {
                if compat_level == 2 && ctx.dialect == GenAiDialect::OpenAiChat {
                    opts = opts.with_response_format(ChatResponseFormat::JsonMode);
                } else {
                    let schema = if ctx.dialect == GenAiDialect::GenerateContentApi {
                        anyof_response_schema(strict_thought_batch_schema())
                    } else {
                        strict_thought_batch_schema()
                    };
                    opts = opts
                        .with_response_format(JsonSpec::new("monoharness_thought_batch", schema));
                }
            }
            ResponseSchemaMode::ClassificationVerdictStrict => {
                if compat_level == 2 && ctx.dialect == GenAiDialect::OpenAiChat {
                    opts = opts.with_response_format(ChatResponseFormat::JsonMode);
                } else {
                    let schema = if ctx.dialect == GenAiDialect::GenerateContentApi {
                        anyof_response_schema(strict_classification_verdict_schema())
                    } else {
                        strict_classification_verdict_schema()
                    };
                    opts = opts.with_response_format(JsonSpec::new(
                        "monoharness_classification_verdict",
                        schema,
                    ));
                }
            }
        }
    }

    let custom_openai_limit_param = ctx.dialect == GenAiDialect::OpenAiChat
        && compat_level == 0
        && !ctx.output_limit_param.trim().is_empty();

    if compat_level < 3 {
        if !limit_omitted && !custom_openai_limit_param {
            opts = opts.with_max_tokens(output_limit);
        }

        if let Some(temp) = request.temperature {
            opts = opts.with_temperature(f64::from(temp));
        }
    }

    let effort = request.reasoning_effort.or(ctx.config_reasoning_effort);
    let send_nested_reasoning =
        ctx.dialect == GenAiDialect::OpenAiChat && compat_level == 0 && ctx.send_reasoning_body;
    // Pick one reasoning-effort wire shape: nested `reasoning.effort` for gateways that
    // advertise it, flat `reasoning_effort` otherwise. Sending both is redundant and
    // can conflict when a gateway validates them together.
    if compat_level == 0
        && !send_nested_reasoning
        && let Some(eff) = effort
    {
        opts = opts.with_reasoning_effort(map_reasoning_effort(eff));
    }

    if ctx.dialect == GenAiDialect::OpenAiChat && compat_level == 0 {
        let mut extra = serde_json::Map::new();
        extra.insert("store".to_owned(), json!(false));
        if custom_openai_limit_param && !limit_omitted {
            extra.insert(
                ctx.output_limit_param.trim().to_owned(),
                json!(output_limit),
            );
        }
        if let Some(eff) = effort
            && ctx.send_reasoning_body
        {
            extra.insert("reasoning".to_owned(), json!({ "effort": eff.wire_str() }));
        }
        if !extra.is_empty() {
            opts = opts.with_extra_body(Value::Object(extra));
        }
    }

    opts
}

const fn map_reasoning_effort(effort: ReasoningEffort) -> GenAiReasoningEffort {
    match effort {
        ReasoningEffort::Off => GenAiReasoningEffort::Zero,
        ReasoningEffort::Minimal => GenAiReasoningEffort::Minimal,
        ReasoningEffort::Low => GenAiReasoningEffort::Low,
        ReasoningEffort::Medium => GenAiReasoningEffort::Medium,
        ReasoningEffort::High => GenAiReasoningEffort::High,
        ReasoningEffort::XHigh => GenAiReasoningEffort::XHigh,
        ReasoningEffort::Max => GenAiReasoningEffort::Max,
    }
}

fn map_genai_usage(usage: &Usage) -> Option<TokenUsage> {
    if usage.prompt_tokens.is_none()
        && usage.completion_tokens.is_none()
        && usage.total_tokens.is_none()
    {
        return None;
    }
    let input_tokens = usage
        .prompt_tokens
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or(0);
    let output_tokens = usage
        .completion_tokens
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or(0);
    let cached_tokens = usage
        .prompt_tokens_details
        .as_ref()
        .and_then(|d| d.cached_tokens)
        .and_then(|v| u64::try_from(v).ok());
    let reasoning_tokens = usage
        .completion_tokens_details
        .as_ref()
        .and_then(|d| d.reasoning_tokens)
        .and_then(|v| u64::try_from(v).ok());
    let total_tokens = usage
        .total_tokens
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or_else(|| input_tokens.saturating_add(output_tokens));
    Some(TokenUsage {
        input_tokens,
        output_tokens,
        cached_tokens,
        reasoning_tokens,
        total_tokens,
    })
}

struct NormalizedError {
    class: ProviderFailureClass,
    status_code: Option<u16>,
    retryable: bool,
    retry_after_ms: Option<u64>,
    detail: String,
}

fn extract_status_and_headers(
    err: &GenaiError,
) -> (Option<u16>, Option<&reqwest::header::HeaderMap>) {
    if let Some(status) = err.status() {
        return (Some(status.as_u16()), err.headers());
    }
    if let GenaiError::WebStream { error, .. } = err {
        if let Some(inner) = error.downcast_ref::<GenaiError>() {
            match inner {
                GenaiError::StreamResponseNotSse { status, .. } => {
                    return (Some(status.as_u16()), None);
                }
                _ => return extract_status_and_headers(inner),
            }
        }
        if let Some(webc) = error.downcast_ref::<WebcError>() {
            return (webc.status().map(|s| s.as_u16()), webc.headers());
        }
        if let Some(req) = error.downcast_ref::<reqwest::Error>() {
            return (req.status().map(|s| s.as_u16()), None);
        }
    }
    (None, None)
}

/// Explicit `X-Should-Retry` verdict from the provider (`false` means never retry:
/// the interrupted request may already have been billed).
fn extract_should_retry(headers: Option<&reqwest::header::HeaderMap>) -> Option<bool> {
    let raw = headers?.get("x-should-retry")?.to_str().ok()?.trim();
    if raw.eq_ignore_ascii_case("true") {
        Some(true)
    } else if raw.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

fn extract_retry_after_ms(headers: Option<&reqwest::header::HeaderMap>) -> Option<u64> {
    let headers = headers?;
    if let Some(ms) = headers
        .get("retry-after-ms")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
    {
        return Some(ms);
    }
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| parse_retry_after_ms(s, SystemTime::now()))
}

fn is_plain_json_non_sse_error(err: &GenaiError) -> bool {
    let GenaiError::WebStream { error, .. } = err else {
        return false;
    };
    let Some(GenaiError::StreamResponseNotSse {
        status,
        content_type,
        ..
    }) = error.downcast_ref::<GenaiError>()
    else {
        return false;
    };
    status.is_success() && content_type.to_ascii_lowercase().contains("json")
}

fn is_stream_timeout_error(err: &GenaiError) -> bool {
    let GenaiError::WebStream { error, .. } = err else {
        return false;
    };
    if error.downcast_ref::<StreamTimeout>().is_some() {
        return true;
    }
    if let Some(req) = error.downcast_ref::<reqwest::Error>() {
        return req.is_timeout();
    }
    if let Some(WebcError::Reqwest(req)) = error.downcast_ref::<WebcError>() {
        return req.is_timeout();
    }
    false
}

fn is_stream_connect_or_transport_error(err: &GenaiError) -> bool {
    let GenaiError::WebStream { error, .. } = err else {
        return false;
    };
    if let Some(req) = error.downcast_ref::<reqwest::Error>() {
        return reqwest_error_is_transient(req);
    }
    if let Some(WebcError::Reqwest(req)) = error.downcast_ref::<WebcError>() {
        return reqwest_error_is_transient(req);
    }
    is_transient_stream_message(&error.to_string())
}

/// Transport-level failures (including mid-stream body/decode resets) worth retrying.
fn reqwest_error_is_transient(req: &reqwest::Error) -> bool {
    req.is_timeout()
        || req.is_connect()
        || req.is_request()
        || req.is_body()
        || req.is_decode()
        || is_transient_stream_message(&req.to_string())
}

/// Message-level fallback for boxed stream errors (SSE transport wrappers) that hide the
/// concrete `reqwest::Error`: connection resets, truncated bodies, upstream 5xx/overloaded
/// notices surfaced mid-stream.
fn is_transient_stream_message(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    [
        "connection reset",
        "connection closed",
        "broken pipe",
        "unexpected eof",
        "unexpected end of file",
        "incomplete message",
        "error decoding response body",
        "error reading a body",
        "overloaded",
        "server_error",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn normalize_genai_error(err: &GenaiError) -> NormalizedError {
    let (status_code, headers) = extract_status_and_headers(err);
    let retry_after_ms = extract_retry_after_ms(headers);

    if let Some(code) = status_code {
        return NormalizedError {
            class: classify_http_status(code),
            status_code: Some(code),
            retryable: is_retryable_http_status(code)
                && extract_should_retry(headers) != Some(false),
            retry_after_ms,
            detail: err.to_string(),
        };
    }

    match err {
        GenaiError::RequiresApiKey { .. }
        | GenaiError::NoAuthResolver { .. }
        | GenaiError::NoAuthData { .. }
        | GenaiError::Resolver { .. } => NormalizedError {
            class: ProviderFailureClass::Authentication,
            status_code: None,
            retryable: false,
            retry_after_ms: None,
            detail: err.to_string(),
        },
        GenaiError::WebModelCall { webc_error, .. }
        | GenaiError::WebAdapterCall { webc_error, .. } => match webc_error {
            WebcError::Reqwest(req_err) => {
                let is_to = req_err.is_timeout();
                let retryable = is_to || req_err.is_connect() || req_err.is_request();
                NormalizedError {
                    class: if is_to {
                        ProviderFailureClass::Timeout
                    } else {
                        ProviderFailureClass::Server
                    },
                    status_code: None,
                    retryable,
                    retry_after_ms: None,
                    detail: err.to_string(),
                }
            }
            WebcError::ResponseFailedNotJson { .. }
            | WebcError::ResponseFailedInvalidJson { .. }
            | WebcError::JsonValueExt(_) => NormalizedError {
                class: ProviderFailureClass::InvalidOutput,
                status_code: None,
                retryable: false,
                retry_after_ms: None,
                detail: err.to_string(),
            },
            WebcError::ResponseFailedStatus { status, .. } => {
                let code = status.as_u16();
                NormalizedError {
                    class: classify_http_status(code),
                    status_code: Some(code),
                    retryable: is_retryable_http_status(code)
                        && extract_should_retry(headers) != Some(false),
                    retry_after_ms,
                    detail: err.to_string(),
                }
            }
        },
        GenaiError::WebStream { .. } => {
            if is_stream_timeout_error(err) {
                NormalizedError {
                    class: ProviderFailureClass::Timeout,
                    status_code: None,
                    retryable: true,
                    retry_after_ms: None,
                    detail: err.to_string(),
                }
            } else {
                let retryable = is_stream_connect_or_transport_error(err);
                NormalizedError {
                    class: ProviderFailureClass::Server,
                    status_code: None,
                    retryable,
                    retry_after_ms: None,
                    detail: err.to_string(),
                }
            }
        }
        GenaiError::ChatResponse { body, .. } => {
            let body_str = body.to_string().to_ascii_lowercase();
            let (class, retryable) = if body_str.contains("rate_limit")
                || body_str.contains("429")
                || body_str.contains("resource_exhausted")
            {
                (ProviderFailureClass::RateLimit, true)
            } else if body_str.contains("authentication")
                || body_str.contains("unauthorized")
                || body_str.contains("invalid_api_key")
            {
                (ProviderFailureClass::Authentication, false)
            } else if body_str.contains("overloaded") || body_str.contains("server_error") {
                (ProviderFailureClass::Server, true)
            } else {
                (ProviderFailureClass::Server, false)
            };
            NormalizedError {
                class,
                status_code: None,
                retryable,
                retry_after_ms: None,
                detail: err.to_string(),
            }
        }
        GenaiError::StreamParse { .. }
        | GenaiError::ChatResponseGeneration { .. }
        | GenaiError::NoChatResponse { .. }
        | GenaiError::InvalidJsonResponseElement { .. }
        | GenaiError::SerdeJson(_)
        | GenaiError::JsonValueExt(_) => NormalizedError {
            class: ProviderFailureClass::InvalidOutput,
            status_code: None,
            retryable: false,
            retry_after_ms: None,
            detail: err.to_string(),
        },
        _ => NormalizedError {
            class: ProviderFailureClass::Server,
            status_code: None,
            retryable: false,
            retry_after_ms: None,
            detail: err.to_string(),
        },
    }
}

fn normalize_base_url(dialect: GenAiDialect, raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    let stripped = match dialect {
        GenAiDialect::OpenAiChat => trimmed.strip_suffix("/chat/completions").unwrap_or(trimmed),
        GenAiDialect::MessagesApi => trimmed.strip_suffix("/messages").unwrap_or(trimmed),
        GenAiDialect::GenerateContentApi => trimmed.strip_suffix("/models").unwrap_or(trimmed),
    };
    stripped.trim_end_matches('/').to_owned()
}

fn validate_http_header_value(name: &str, value: &str) -> Result<(), String> {
    reqwest::header::HeaderValue::from_str(value)
        .map(|_| ())
        .map_err(|e| format!("invalid extra header value for '{name}': {e}"))
}

fn scrub_text(
    text: &str,
    api_key: &Option<SecretString>,
    header_secrets: &[SecretString],
) -> String {
    let mut secrets: Vec<&SecretString> = Vec::new();
    if let Some(key) = api_key {
        secrets.push(key);
    }
    for s in header_secrets {
        secrets.push(s);
    }
    redact_secrets(text, &secrets)
}

#[allow(clippy::too_many_arguments)]
fn make_failure_with_secrets(
    provider_name: &str,
    request: &ModelRequest,
    class: ProviderFailureClass,
    status_code: Option<u16>,
    latency_ms: u64,
    raw_detail: &str,
    api_key: &Option<SecretString>,
    header_secrets: &[SecretString],
) -> ModelCallFailure {
    ModelCallFailure {
        class,
        record: Box::new(ModelCallRecord {
            request_id: request.request_id,
            purpose: request.purpose,
            provider: provider_name.to_owned(),
            model: request.model.clone(),
            usage: None,
            latency_ms,
            outcome: CallOutcome::Failed(class),
            strict_schema: request.response_schema != ResponseSchemaMode::None,
        }),
        status_code,
        failed_wake: None,
        detail: scrub_text(raw_detail, api_key, header_secrets),
        raw_text: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mid_stream_connection_reset_is_retryable_but_unknown_is_not() {
        let model = ModelIden::new(AdapterKind::OpenAI, "m");
        let mk = |msg: &str| GenaiError::WebStream {
            model_iden: model.clone(),
            cause: msg.to_owned(),
            error: msg.to_owned().into(),
        };
        for msg in [
            "connection reset by peer",
            "error decoding response body",
            "unexpected EOF during chunk",
            "upstream overloaded",
        ] {
            let norm = normalize_genai_error(&mk(msg));
            assert!(norm.retryable, "{msg} must be retryable");
            assert_eq!(norm.class, ProviderFailureClass::Server);
        }
        assert!(!normalize_genai_error(&mk("invalid api key format")).retryable);
    }

    #[test]
    fn genai_cross_provider_reasoning_signature_isolation() {
        let messages_adapter = GenAiDialect::MessagesApi.to_adapter_kind();
        let gc_adapter = GenAiDialect::GenerateContentApi.to_adapter_kind();
        assert_ne!(messages_adapter, AdapterKind::OpenAI);
        assert_ne!(gc_adapter, AdapterKind::OpenAI);
        assert_ne!(messages_adapter, gc_adapter);

        let foreign_signed_assistant = ChatMessage::assistant(vec![
            ContentPart::ThoughtSignature("encrypted-sig-blob".to_owned()),
            ContentPart::ReasoningContent("private chain of thought".to_owned()),
            ContentPart::from_custom(
                json!({"type": "reasoning.encrypted", "data": "opaque"}),
                Some(ModelIden::new(gc_adapter, "m-1")),
            ),
            ContentPart::from_custom(
                json!({"type": "redacted_thinking", "data": "opaque-2"}),
                Some(ModelIden::new(messages_adapter, "m-2")),
            ),
            ContentPart::ToolCall(ToolCall {
                call_id: "call_1".to_owned(),
                fn_name: "workspace_run".to_owned(),
                fn_arguments: json!({"command": "ls"}),
                thought_signatures: Some(vec!["sig-1".to_owned()]),
            }),
            ContentPart::from_text("Visible reply."),
        ]);
        let isolated = isolate_chat_messages_for_target(
            vec![ChatMessage::user("hi"), foreign_signed_assistant],
            messages_adapter,
        );
        assert_eq!(isolated.len(), 2);
        let assistant_parts = isolated[1].content.parts();
        assert!(!assistant_parts.iter().any(|p| p.is_thought_signature()));
        assert!(!assistant_parts.iter().any(|p| p.is_reasoning_content()));
        assert!(!assistant_parts.iter().any(|p| p.is_custom()));
        let tc = assistant_parts
            .iter()
            .find_map(|p| p.as_tool_call())
            .expect("tool call kept");
        assert!(
            tc.thought_signatures.is_none(),
            "foreign thought_signatures must be stripped on target switch"
        );
        assert_eq!(isolated[1].content.first_text(), Some("Visible reply."));
    }
}
