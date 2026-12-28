//! Unified `rust-genai` (`genai 0.7`) provider adapter with Pi AI cross-provider
//! interoperability rules behind MonoHarness's [`ModelProvider`] trait.
//!
//! Zero `genai::*` types appear in any public signature of this module or crate.

use core::fmt;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use futures_util::StreamExt;
use genai::adapter::AdapterKind;
use genai::chat::{
    ChatMessage, ChatOptions, ChatRequest, ChatResponse, ChatRole, ChatStreamEvent, ContentPart,
    JsonSpec, ReasoningEffort as GenAiReasoningEffort, StopReason, Tool, ToolCall, ToolChoice,
    ToolResponse, Usage,
};
use genai::resolver::{AuthData, Endpoint, ServiceTargetResolver};
use genai::webc::{Error as WebcError, StreamTimeout};
use genai::{Client, Error as GenaiError, Headers, ModelIden, ModelSpec, ServiceTarget, WebConfig};
use serde_json::{Value, json};

use crate::disclosure::TOOL_CALL;
use crate::model::common::{
    DEFAULT_OUTPUT_LIMIT_PARAM, DEFAULT_SILENCE_TIMEOUT_MS, DEFAULT_STREAM_IDLE_TIMEOUT_MS,
    MAX_STREAM_TOTAL_CAP_MS, NO_TIME_LIMIT_MS,
};
use crate::model::reasoning_params::shape_reasoning;
use crate::model::registry::{
    Dialect, RegistryError, RegistryHandle, ResolvedRoute, parse_route_model_name,
};
use crate::model::written_calls::{Words, take_calls};
use crate::model::{
    ActLikeContent, CallOutcome, ExtraHeaderValue, MessagePart, MessageRole, ModelCallFailure,
    ModelCallRecord, ModelCallSuccess, ModelMessage, ModelProvider, ModelRequest,
    NativeToolCallInput, OutputLimitProfile, ProviderFailureClass, ReasoningEffort,
    ResponseSchemaMode, RetryBudget, TokenUsage, classify_act_like_content, classify_http_status,
    decode_model_response, http_status_in, is_retryable_http_status, parse_retry_after_ms,
    prompt_schema_hint, strip_markdown_json_fence, synthesize_acts_from_native_tool_calls,
    synthesize_single_speak_acts, tool_call_arguments_valid, validate_extra_header_name,
};
use crate::parse::{
    anyof_response_schema, strict_classification_verdict_schema, strict_thought_batch_schema,
};
use crate::secrets::{SecretString, redact_secrets};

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

    const fn from_catalog(dialect: Dialect) -> Self {
        match dialect {
            Dialect::OpenAiChat => Self::OpenAiChat,
            Dialect::MessagesApi => Self::MessagesApi,
            Dialect::GenerateContentApi => Self::GenerateContentApi,
        }
    }

    const fn to_adapter_kind(self) -> AdapterKind {
        match self {
            Self::OpenAiChat => AdapterKind::OpenAI,
            Self::MessagesApi => AdapterKind::Anthropic,
            Self::GenerateContentApi => AdapterKind::Gemini,
        }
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
    /// How long a stream may send nothing but signs of life in the middle of an answer. Before the
    /// first part of an answer it may take four times as long, unless this provider is known to
    /// send its thoughts.
    pub silent_stream_ms: u64,
    pub reasoning_effort: Option<ReasoningEffort>,
    pub extra_headers: Vec<(String, ExtraHeaderValue)>,
    pub output_limit_param: String,
    pub output_limits: OutputLimitProfile,
    pub profile_name: Option<String>,
    pub user_agent: Option<String>,
    pub max_retries: u32,
    /// When `true`, `X-Should-Retry: false` stops retries on the same route and
    /// `X-Should-Retry: true` forces a retry within the budget.
    pub honor_x_should_retry: bool,
    /// When `true`, `Retry-After` / `retry-after-ms` set the retry delay.
    pub honor_retry_after: bool,
    /// When `true`, sends nested `{"reasoning": {"effort": ...}}` in `extra_body`
    /// instead of the flat `reasoning_effort` field (some gateways accept the unified
    /// nested form; sending both is redundant and can conflict).
    pub send_reasoning_body: bool,
    /// When `true`, `response_format` is never sent (schema is injected into the prompt).
    pub omit_response_format: bool,
    /// When `true`, reasoning-active requests omit the output-token limit so the
    /// provider's default output budget applies instead of a small fixed cap.
    pub omit_output_limit_for_reasoning: bool,
    /// When `true`, native tool requests carry `parallel_tool_calls: true`.
    pub parallel_tool_calls: bool,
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
            .field("honor_x_should_retry", &self.honor_x_should_retry)
            .field("honor_retry_after", &self.honor_retry_after)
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
            silent_stream_ms: DEFAULT_SILENCE_TIMEOUT_MS,
            reasoning_effort: None,
            extra_headers: Vec::new(),
            output_limit_param: DEFAULT_OUTPUT_LIMIT_PARAM.to_owned(),
            output_limits: OutputLimitProfile::default(),
            profile_name: None,
            user_agent: None,
            max_retries: 0,
            honor_x_should_retry: true,
            honor_retry_after: true,
            send_reasoning_body: false,
            omit_response_format: false,
            omit_output_limit_for_reasoning: false,
            parallel_tool_calls: false,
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

/// Source of provider keys for registry routes: `(provider_id, env_name) -> key`.
pub type KeyLookup = std::sync::Arc<dyn Fn(&str, &str) -> Option<SecretString> + Send + Sync>;

/// Live registry plus key source of a registry-driven provider.
#[derive(Clone)]
struct RegistryBinding {
    handle: std::sync::Arc<RegistryHandle>,
    keys: KeyLookup,
}

#[derive(Clone)]
struct ResolvedStaticHeader {
    name: String,
    value: SecretString,
}

/// Serializable retry / rate-limit counters of one [`GenAiModelProvider`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct GenAiTelemetrySnapshot {
    pub retries_total: u64,
    pub rate_limit_hits: u64,
}

/// Unified [`ModelProvider`] backed by `rust-genai` (`genai 0.7`) with Pi AI
/// cross-provider interoperability guarantees.
pub struct GenAiModelProvider {
    registry: Option<RegistryBinding>,
    config: GenAiModelConfig,
    base_no_slash: String,
    client: Client,
    static_headers: Vec<ResolvedStaticHeader>,
    conversation_headers: Vec<String>,
    header_secrets: Vec<SecretString>,
    retries_total: AtomicU64,
    rate_limit_hits: AtomicU64,
    /// Endpoints that answered a streaming request with one ordinary JSON body.
    not_streaming: Arc<Mutex<BTreeSet<String>>>,
    /// Set once the provider has sent thoughts: it is then never silent for long.
    sends_thoughts: Arc<AtomicBool>,
}

impl fmt::Debug for GenAiModelProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GenAiModelProvider")
            .field("config", &self.config)
            .field("base_no_slash", &self.base_no_slash)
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
        Self::build(config, None)
    }

    /// Registry-driven provider: `request.model` carries a route name (`alias` or
    /// `alias#N`, see [`crate::model::registry::route_model_name`]) and endpoint, key, upstream
    /// model and wire flags are resolved from the live registry on every call. Settings that
    /// are not registry-owned (timeouts, output limits, headers) come from `config`;
    /// its `dialect`, `base_url` and `api_key` are ignored.
    pub fn with_registry(
        mut config: GenAiModelConfig,
        handle: std::sync::Arc<RegistryHandle>,
        keys: KeyLookup,
    ) -> Result<Self, String> {
        if config.base_url.trim().is_empty() {
            "registry://routes".clone_into(&mut config.base_url);
        }
        Self::build(config, Some(RegistryBinding { handle, keys }))
    }

    fn build(config: GenAiModelConfig, registry: Option<RegistryBinding>) -> Result<Self, String> {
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

        let mut builder = Client::builder().with_web_config(web_config);
        if let Some(binding) = registry.clone() {
            builder = builder.with_service_target_resolver(registry_target_resolver(binding));
        }
        let client = builder
            .build()
            .map_err(|err| format!("failed to build genai client: {err}"))?;

        Ok(Self {
            registry,
            config,
            base_no_slash,
            client,
            static_headers,
            conversation_headers,
            header_secrets,
            retries_total: AtomicU64::new(0),
            rate_limit_hits: AtomicU64::new(0),
            not_streaming: Arc::default(),
            sends_thoughts: Arc::default(),
        })
    }

    /// Total retries performed across calls on this provider instance.
    #[must_use]
    pub fn retries_total(&self) -> u64 {
        self.retries_total.load(Ordering::Relaxed)
    }

    /// Retry and rate-limit counters for run telemetry.
    #[must_use]
    pub fn telemetry_snapshot(&self) -> GenAiTelemetrySnapshot {
        GenAiTelemetrySnapshot {
            retries_total: self.retries_total(),
            rate_limit_hits: self.rate_limit_hits(),
        }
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
        on_activity: &mut dyn FnMut(Option<&str>),
    ) -> Result<ModelCallSuccess, ModelCallFailure> {
        self.invoke_inner(
            request,
            Some(on_text),
            Some(on_reasoning),
            Some(on_activity),
        )
    }
}

type ActivitySink<'b> = dyn FnMut(Option<&str>) + 'b;

enum StreamBridgeMsg {
    Text(String),
    Reasoning(String),
    /// Any wire frame arrived (including SSE keep-alive comment frames),
    /// proving the upstream call is still alive. Names the tool when a call to it begins.
    Activity(Option<String>),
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
    silent_stream_ms: u64,
    sends_thoughts: Arc<AtomicBool>,
    max_retries: u32,
    honor_x_should_retry: bool,
    honor_retry_after: bool,
    parallel_tool_calls: bool,
    backoff_base_ms: Option<u64>,
    not_streaming: Arc<Mutex<BTreeSet<String>>>,
    /// Set when the request model is a registry route name resolved by the client's resolver.
    registry_route: Option<ResolvedRoute>,
}

impl ExecutionContext {
    /// Applies a registry route: endpoint, key and every declared wire flag come from it.
    fn apply_route(&mut self, route: ResolvedRoute, keys: &KeyLookup) {
        self.dialect = GenAiDialect::from_catalog(route.dialect);
        self.provider_name = self.dialect.provider_name();
        self.base_no_slash = normalize_base_url(self.dialect, &route.base_url);
        self.api_key = route
            .api_key_env
            .as_deref()
            .and_then(|env| keys(&route.provider, env));
        self.key_header = None;
        self.send_reasoning_body = route.flags.nested_reasoning;
        self.omit_response_format = !route.flags.response_format;
        self.parallel_tool_calls = route.flags.parallel_tool_calls;
        self.omit_output_limit_for_reasoning = route.omit_output_limit_for_reasoning;
        self.output_limit_param = route
            .output_limit_param
            .clone()
            .unwrap_or_else(|| DEFAULT_OUTPUT_LIMIT_PARAM.to_owned());
        self.max_retries = route.retry.max_retries;
        self.backoff_base_ms = Some(route.retry.backoff_base_ms);
        self.honor_x_should_retry = route.retry.honor_x_should_retry;
        self.honor_retry_after = route.retry.honor_retry_after;
        if let Some(cap) = route.max_output {
            let limits = &mut self.output_limits;
            limits.reason = limits.reason.min(cap);
            limits.classify = limits.classify.min(cap);
            limits.consolidate = limits.consolidate.min(cap);
        }
        self.registry_route = Some(route);
    }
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
    StreamAborted {
        emitted_text: bool,
        detail: String,
    },
    /// The server ignored `stream: true`; the answer, when all of it could be read.
    PlainJson(Option<ExtractedCompletion>),
    Error {
        emitted_text: bool,
        err: GenaiError,
    },
    TimedOut {
        emitted_text: bool,
        detail: String,
    },
    /// The connection lives, but no part of the answer came for a long time.
    Silent {
        emitted_text: bool,
        minutes: u64,
    },
}

impl GenAiModelProvider {
    fn invoke_inner<'a, 'b>(
        &self,
        request: &ModelRequest,
        mut on_text: Option<&'a mut (dyn FnMut(&str) + 'b)>,
        mut on_reasoning: Option<&'a mut (dyn FnMut(&str) + 'b)>,
        mut on_activity: Option<&'a mut ActivitySink<'b>>,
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
        let mut ctx = ExecutionContext {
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
            silent_stream_ms: self.config.silent_stream_ms,
            sends_thoughts: Arc::clone(&self.sends_thoughts),
            max_retries: self.config.max_retries,
            honor_x_should_retry: self.config.honor_x_should_retry,
            honor_retry_after: self.config.honor_retry_after,
            parallel_tool_calls: self.config.parallel_tool_calls,
            backoff_base_ms: None,
            not_streaming: Arc::clone(&self.not_streaming),
            registry_route: None,
        };
        if let Some(binding) = &self.registry {
            let (alias, idx) = parse_route_model_name(&request.model);
            match binding.handle.snapshot().resolve_route(alias, idx) {
                Ok(route) => ctx.apply_route(route, &binding.keys),
                Err(err) => return Err(self.registry_failure(request, &err)),
            }
        }

        let request_owned = request.clone();
        let wants_streaming = on_text.is_some();
        let wants_activity = on_activity.is_some();
        let (tx, rx) = std::sync::mpsc::channel::<StreamBridgeMsg>();

        // Clone atomic counters via Arc? No, we return the delta counts or update after completion.
        // Using a lightweight shared struct or updating via return is unnecessary if we pass
        // a tiny counter pair or return them. Wait: let's update provider counters cleanly!
        let retries_delta = std::sync::Arc::new(AtomicU64::new(0));
        let rate_limits_delta = std::sync::Arc::new(AtomicU64::new(0));
        let retries_ref = std::sync::Arc::clone(&retries_delta);
        let rate_limits_ref = std::sync::Arc::clone(&rate_limits_delta);

        let task_headers = ctx.resolved_headers.clone();
        rt.handle().spawn(async move {
            let result = REQUEST_HEADERS
                .scope(
                    task_headers,
                    execute_request_async(
                        ctx,
                        request_owned,
                        timeout_ms,
                        wants_streaming,
                        wants_activity,
                        &tx,
                        &retries_ref,
                        &rate_limits_ref,
                    ),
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
                StreamBridgeMsg::Activity(tool) => {
                    if let Some(cb) = on_activity.as_deref_mut() {
                        cb(tool.as_deref());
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

    fn registry_failure(&self, request: &ModelRequest, err: &RegistryError) -> ModelCallFailure {
        self.make_failure(
            request,
            ProviderFailureClass::InvalidRequest,
            None,
            0,
            &err.to_string(),
        )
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

/// Total time for a streamed answer: three times the call's limit, at most
/// [`MAX_STREAM_TOTAL_CAP_MS`], and never less than the limit itself.
fn stream_total_budget_ms(timeout_ms: u64) -> u64 {
    timeout_ms
        .saturating_mul(3)
        .min(MAX_STREAM_TOTAL_CAP_MS)
        .max(timeout_ms)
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
) -> Result<ModelCallSuccess, ModelCallFailure> {
    let start = Instant::now();
    let use_idle_stream_budget =
        wants_streaming && (timeout_ms >= 5_000 || ctx.stream_idle_timeout_ms < 5_000);
    let budget_ms = if use_idle_stream_budget {
        stream_total_budget_ms(timeout_ms)
    } else {
        timeout_ms
    };
    let mut retry = RetryBudget::new(start, budget_ms, ctx.max_retries);
    if let Some(base) = ctx.backoff_base_ms {
        retry = retry.with_backoff_base_ms(base);
    }

    let use_native_tools = !request.native_tools.is_empty()
        && request.response_schema == ResponseSchemaMode::ThoughtBatchStrict;
    let native_tools_active = use_native_tools;
    let inject_prompt_schema = ctx.omit_response_format && !native_tools_active;
    let mut streaming = wants_streaming
        && !ctx
            .not_streaming
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&ctx.base_no_slash);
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

        let (spec, model_label) = call_spec(&ctx, &request, streaming);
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
            remaining,
            streaming,
            limit_omitted,
            output_limit,
            if streaming { activity_tx.clone() } else { None },
        );

        let attempt_start = Instant::now();
        let silence_cap = Duration::from_millis(silence_cap_ms(&ctx));
        let attempt = if streaming {
            run_streaming_attempt(&ctx, spec, model_label, chat_req, chat_opts, remaining, tx).await
        } else {
            run_blocking_attempt(
                &ctx.client,
                spec,
                chat_req,
                chat_opts,
                remaining,
                silence_cap,
            )
            .await
        };

        let attempt = match attempt {
            AttemptResult::PlainJson(answer) => {
                // Later calls ask this server for the ordinary answer it sends anyway.
                ctx.not_streaming
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(ctx.base_no_slash.clone());
                streaming = false;
                match answer {
                    Some(done) => AttemptResult::Success(done),
                    None => continue,
                }
            }
            other => other,
        };

        match attempt {
            AttemptResult::PlainJson(_) => unreachable!("read above"),
            AttemptResult::Success(done) => {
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
                // Nothing said and nothing to run is a slip that the next call seldom repeats.
                if !at_limit
                    && visible_empty
                    && (invalid_tool_call || !has_tool_calls)
                    && let Some(delay) = retry.plan_retry_delay(None)
                {
                    tokio::time::sleep(delay).await;
                    if retry.commit_retry() {
                        retries_delta.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                }
                break done;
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
                // Broken off in the middle, the server is there and is worth another call.
                let status = emitted_text.then_some(502);
                return Err(fail(ProviderFailureClass::Server, status, &detail));
            }
            AttemptResult::Silent {
                emitted_text,
                minutes,
            } => {
                if !emitted_text && let Some(delay) = retry.plan_retry_delay(None) {
                    tokio::time::sleep(delay).await;
                    if retry.commit_retry() {
                        retries_delta.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                }
                let detail = format!("the provider sent no part of the answer for {minutes} min");
                return Err(fail(ProviderFailureClass::Server, Some(504), &detail));
            }
            AttemptResult::TimedOut {
                emitted_text,
                detail,
            } => {
                // After waiting a full silence cap with zero response, fail over immediately
                // instead of multiplying the wait on the same silent endpoint.
                let exhausted_silence = attempt_start.elapsed() >= silence_cap;
                if !emitted_text
                    && !exhausted_silence
                    && let Some(delay) = retry.plan_retry_delay(None)
                {
                    tokio::time::sleep(delay).await;
                    if retry.commit_retry() {
                        retries_delta.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                }
                return Err(fail(ProviderFailureClass::Timeout, None, &detail));
            }
            AttemptResult::Error { emitted_text, err } => {
                let norm = normalize_genai_error(&err, ctx.honor_x_should_retry);
                if norm.status_code == Some(429) {
                    rate_limits_delta.fetch_add(1, Ordering::Relaxed);
                }

                // A 400/422 is never answered by rewriting the payload: the failure names the
                // provider, the rejected field and the registry flag to set.
                if matches!(norm.status_code, Some(400 | 422)) {
                    return Err(fail(
                        ProviderFailureClass::InvalidRequest,
                        norm.status_code,
                        &actionable_rejection_detail(&ctx, &norm.detail),
                    ));
                }

                // Transient error retry with full-jitter backoff + Retry-After honoring.
                if !emitted_text
                    && norm.retryable
                    && let Some(delay) = retry
                        .plan_retry_delay(norm.retry_after_ms.filter(|_| ctx.honor_retry_after))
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

/// Silence cap (zero bytes received) that stays active even when `default_timeout_ms` is
/// [`NO_TIME_LIMIT_MS`]. Finite explicit timeouts larger than `silent_stream_ms` are respected.
fn silence_cap_ms(ctx: &ExecutionContext) -> u64 {
    if ctx.default_timeout_ms >= NO_TIME_LIMIT_MS {
        ctx.silent_stream_ms.max(1)
    } else {
        ctx.default_timeout_ms.max(ctx.silent_stream_ms).max(1)
    }
}

async fn run_blocking_attempt(
    client: &Client,
    spec: ModelSpec,
    chat_req: ChatRequest,
    chat_opts: ChatOptions,
    remaining: Duration,
    silence_cap: Duration,
) -> AttemptResult {
    let wait = remaining.min(silence_cap);
    let fut = client.exec_chat(spec, chat_req, Some(&chat_opts));
    match tokio::time::timeout(wait, fut).await {
        Ok(Ok(resp)) => AttemptResult::Success(extract_from_chat_response(resp)),
        Ok(Err(err)) => AttemptResult::Error {
            emitted_text: false,
            err,
        },
        Err(_) => AttemptResult::TimedOut {
            emitted_text: false,
            detail: format!(
                "provider sent no response for {}ms (idle timeout)",
                wait.as_millis()
            ),
        },
    }
}

async fn run_streaming_attempt(
    ctx: &ExecutionContext,
    spec: ModelSpec,
    default_model: String,
    chat_req: ChatRequest,
    chat_opts: ChatOptions,
    remaining: Duration,
    tx: &std::sync::mpsc::Sender<StreamBridgeMsg>,
) -> AttemptResult {
    let stream_fut = async move {
        let cap_ms = ctx.silent_stream_ms.max(1);
        let silent = |answer_began: bool| {
            let known = answer_began || ctx.sends_thoughts.load(Ordering::Relaxed);
            Duration::from_millis(cap_ms * if known { 1 } else { 2 })
        };
        let no_answer = |emitted_text: bool, limit: Duration| {
            Ok(AttemptResult::Silent {
                emitted_text,
                minutes: limit.as_secs() / 60,
            })
        };
        // Zero bytes (not even HTTP headers) are bounded strictly by `silence_cap_ms`.
        let first = Duration::from_millis(silence_cap_ms(ctx));
        let opened = ctx
            .client
            .exec_chat_stream(spec, chat_req, Some(&chat_opts));
        let Ok(opened) = tokio::time::timeout(first, opened).await else {
            return Ok(AttemptResult::TimedOut {
                emitted_text: false,
                detail: format!(
                    "provider sent no response for {}ms (idle timeout)",
                    first.as_millis()
                ),
            });
        };
        let mut chat_stream_res = match opened {
            Ok(res) => res,
            Err(err) if is_stream_timeout_error(&err) => {
                return Ok(AttemptResult::TimedOut {
                    emitted_text: false,
                    detail: format!(
                        "provider sent no response for {}ms (idle timeout)",
                        first.as_millis()
                    ),
                });
            }
            Err(err) => return Err(err),
        };
        let mut draft_text = String::new();
        let mut words = Words::default();
        let mut draft_reasoning = String::new();
        let mut writing = String::new();
        let mut emitted_text = false;
        let mut terminal_end = None;

        let mut answer_began = false;
        let mut last_part = tokio::time::Instant::now();
        loop {
            let limit = silent(answer_began);
            let next = chat_stream_res.stream.next();
            let item = match tokio::time::timeout_at(last_part + limit, next).await {
                Ok(Some(item)) => item,
                Ok(None) => break,
                Err(_) => return no_answer(emitted_text, limit),
            };
            if !matches!(
                item,
                Ok(ChatStreamEvent::Start | ChatStreamEvent::Heartbeat)
            ) {
                answer_began = true;
                last_part = tokio::time::Instant::now();
            }
            match item {
                Ok(ChatStreamEvent::Start) => {}
                Ok(ChatStreamEvent::Heartbeat) => {
                    let _ = tx.send(StreamBridgeMsg::Activity(None));
                }
                Ok(ChatStreamEvent::Chunk(chunk)) => {
                    draft_text.push_str(&chunk.content);
                    let shown = words.show(&chunk.content);
                    if !shown.is_empty() {
                        emitted_text = true;
                        if tx.send(StreamBridgeMsg::Text(shown)).is_err() {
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
                        ctx.sends_thoughts.store(true, Ordering::Relaxed);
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
                Ok(ChatStreamEvent::ToolCallChunk(chunk)) => {
                    // The call itself is read whole from `StreamEnd::captured_into_tool_calls()`.
                    let name = chunk.tool_call.fn_name;
                    if !name.is_empty() && name != writing {
                        writing.clone_from(&name);
                        let _ = tx.send(StreamBridgeMsg::Activity(Some(name)));
                    }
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
                    if let Some(body) = plain_json_body(&err) {
                        return Ok(AttemptResult::PlainJson(read_chat_completion(
                            body,
                            &default_model,
                        )));
                    }
                    if !emitted_text && is_stream_timeout_error(&err) {
                        return Ok(AttemptResult::TimedOut {
                            emitted_text,
                            detail: format!(
                                "provider sent no response for {}ms (idle timeout)",
                                first.as_millis()
                            ),
                        });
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
        Ok(Err(err)) => AttemptResult::Error {
            emitted_text: false,
            err,
        },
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
    mut extracted: ExtractedCompletion,
    native_tools_active: bool,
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
    if native_tools_active && extracted.tool_calls.is_empty() {
        let tools = (request.native_tools.iter()).chain(&request.on_demand_tools);
        let offered = |name: &str| {
            tools
                .clone()
                .any(|t| t.name == name || t.capability_id == name)
        };
        if let Some((words, calls)) = take_calls(&extracted.content_text, offered) {
            extracted.content_text = words;
            extracted.tool_calls = calls;
        }
    }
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
    if ctx.omit_response_format && !native_tools_active {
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
                        &request.on_demand_tools,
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
                        &request.on_demand_tools,
                    );
                }
            }
            ActLikeContent::SalvagedBurst(salvaged) => {
                if has_native_tool_calls {
                    content_text = synthesize_acts_from_native_tool_calls(
                        "",
                        &call_inputs,
                        &request.native_tools,
                        &request.on_demand_tools,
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

/// Model spec and upstream model label of one attempt. Registry routes go through the
/// client's resolver by route name; everything else is an explicit, fully built target.
fn call_spec(
    ctx: &ExecutionContext,
    request: &ModelRequest,
    streaming: bool,
) -> (ModelSpec, String) {
    if let Some(route) = &ctx.registry_route {
        let name = crate::model::registry::route_model_name(&route.alias, route.route_index);
        let iden = ModelIden::new(AdapterKind::OpenAI, name);
        return (ModelSpec::Iden(iden), route.upstream_model.clone());
    }
    let target = service_target(&TargetSpec::from_ctx(ctx), &request.model, streaming);
    (ModelSpec::Target(target), request.model.clone())
}

tokio::task_local! {
    /// Resolved extra and conversation headers of the request being executed. genai applies a
    /// client-wide resolver to every target and an `AuthData::RequestOverride` replaces all
    /// other headers, so the resolver reads them from the executing task instead.
    static REQUEST_HEADERS: Vec<(String, String)>;
}

/// Everything needed to address one endpoint, independent of where it was configured.
struct TargetSpec<'a> {
    dialect: GenAiDialect,
    base_no_slash: &'a str,
    api_key: Option<&'a SecretString>,
    key_header: Option<&'a str>,
    headers: &'a [(String, String)],
}

impl<'a> TargetSpec<'a> {
    fn from_ctx(ctx: &'a ExecutionContext) -> Self {
        Self {
            dialect: ctx.dialect,
            base_no_slash: &ctx.base_no_slash,
            api_key: ctx.api_key.as_ref(),
            key_header: ctx.key_header.as_deref(),
            headers: &ctx.resolved_headers,
        }
    }
}

fn service_target(spec: &TargetSpec<'_>, model: &str, streaming: bool) -> ServiceTarget {
    let adapter_kind = spec.dialect.to_adapter_kind();
    let model_iden = ModelIden::new(adapter_kind, model.to_owned());
    let endpoint = Endpoint::from_owned(format!("{}/", spec.base_no_slash));

    let trimmed_key = spec
        .api_key
        .map(|k| k.expose().trim())
        .filter(|s| !s.is_empty());

    let custom_messages_key_header = spec.dialect == GenAiDialect::MessagesApi
        && spec
            .key_header
            .is_some_and(|h| !h.eq_ignore_ascii_case("x-api-key"));

    let auth = match trimmed_key {
        Some(key) if !custom_messages_key_header => AuthData::from_single(key),
        maybe_key => {
            let url = service_override_url(spec.dialect, spec.base_no_slash, model, streaming);
            let mut hdrs = spec.headers.to_vec();
            if spec.dialect == GenAiDialect::MessagesApi
                && let Some(key) = maybe_key
                && let Some(kh) = spec.key_header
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
        model: model_iden,
    }
}

/// Resolver that maps a route name (`alias` / `alias#N`) to its endpoint, auth and upstream
/// model using the live registry (genai runs it last, after the model mapper).
fn registry_target_resolver(binding: RegistryBinding) -> ServiceTargetResolver {
    ServiceTargetResolver::from_resolver_fn(
        move |target: ServiceTarget| -> genai::resolver::Result<ServiceTarget> {
            let (alias, idx) = parse_route_model_name(&target.model.model_name);
            let route = binding
                .handle
                .snapshot()
                .resolve_route(alias, idx)
                .map_err(|e| genai::resolver::Error::Custom(e.to_string()))?;
            let dialect = GenAiDialect::from_catalog(route.dialect);
            let key = route
                .api_key_env
                .as_deref()
                .and_then(|env| (binding.keys)(&route.provider, env));
            let base = normalize_base_url(dialect, &route.base_url);
            let headers = REQUEST_HEADERS.try_with(Clone::clone).unwrap_or_default();
            Ok(service_target(
                &TargetSpec {
                    dialect,
                    base_no_slash: &base,
                    api_key: key.as_ref(),
                    key_header: None,
                    headers: &headers,
                },
                &route.upstream_model,
                false,
            ))
        },
    )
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

/// A record of the transcript, `[KIND ref=… capability=…]`, taken apart: reference, capability,
/// the rest of the head, and the body.
fn transcript_record<'a>(
    text: &'a str,
    kind: &str,
) -> Option<(&'a str, &'a str, &'a str, &'a str)> {
    let (head, rest) = text
        .strip_prefix('[')?
        .strip_prefix(kind)?
        .split_once("]\n")?;
    let body = rest.strip_suffix(&format!("\n[/{kind}]"))?;
    let (reference, head) = head.strip_prefix(" ref=")?.split_once(' ')?;
    let head = head.strip_prefix("capability=")?;
    let (capability, more) = head.split_once(' ').unwrap_or((head, ""));
    Some((reference, capability, more, body))
}

/// Some providers take only nine letters and digits.
fn call_id(reference: &str) -> String {
    let plain: String = reference
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    format!("{:0>9}", &plain[plain.len().saturating_sub(9)..])
}

/// Earlier calls with their results, as calls and results. Shown as text from the person, they
/// teach a model that saying what it will do is all it does, and that the call comes from others.
fn past_calls(request: &ModelRequest) -> Vec<Option<(ToolCall, ToolResponse)>> {
    let messages = &request.messages;
    let offered = |name: &str| request.native_tools.iter().any(|tool| tool.name == name);
    let text = |msg: &ModelMessage| match msg.parts.as_slice() {
        [MessagePart::Text(text)] => Some(text.clone()),
        _ => None,
    };
    let mut out: Vec<Option<(ToolCall, ToolResponse)>> = messages.iter().map(|_| None).collect();
    let mut results = std::collections::HashMap::new();
    for msg in messages {
        if msg.meta.as_ref().is_some_and(|meta| meta.is_tool_result)
            && let Some(text) = text(msg)
            && let Some((reference, _, state, body)) = transcript_record(&text, "TOOL_RESULT")
        {
            // What is held first and done later has two results; the last one counts.
            results.insert(reference.to_owned(), format!("{state}\n{body}"));
        }
    }
    for (slot, msg) in out.iter_mut().zip(messages) {
        if msg.meta.as_ref().is_some_and(|meta| meta.is_tool_call)
            && let Some(text) = text(msg)
            && let Some((reference, capability, _, body)) = transcript_record(&text, "TOOL_CALL")
            && let Some(result) = results.remove(reference)
        {
            let mut arguments: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(body).unwrap_or_default();
            // Only tools of this request are named. The others were called by their id, as they
            // would be now; without that tool the call stays text.
            let mut fn_name = crate::model::native_tool_name(capability);
            if !offered(&fn_name) {
                fn_name = crate::model::native_tool_name(TOOL_CALL);
                if !offered(&fn_name) {
                    continue;
                }
                arguments.insert("id".to_owned(), json!(capability));
            }
            let call = ToolCall {
                call_id: call_id(reference),
                fn_name,
                fn_arguments: arguments.into(),
                thought_signatures: None,
            };
            let response = ToolResponse::from_tool_call(&call, result);
            *slot = Some((call, response));
        }
    }
    // Some providers refuse a message from the person right after a result, so calls that the
    // assistant has said nothing about yet stay text.
    let told = call_refs(messages, &out);
    let mut answered = false;
    for (slot, msg) in out.iter_mut().zip(messages).rev() {
        let meta = msg.meta.as_ref();
        if slot.is_some() {
            if !answered {
                *slot = None;
            }
        } else if !meta.is_some_and(|meta| {
            meta.is_tool_result && meta.call_ref.as_deref().is_some_and(|id| told.contains(id))
        }) {
            answered = msg.role == MessageRole::Assistant;
        }
    }
    out
}

/// References of the calls that go out as calls.
fn call_refs<'a>(
    messages: &'a [ModelMessage],
    past: &[Option<(ToolCall, ToolResponse)>],
) -> BTreeSet<&'a str> {
    messages
        .iter()
        .zip(past)
        .filter(|(_, pair)| pair.is_some())
        .filter_map(|(msg, _)| msg.meta.as_ref()?.call_ref.as_deref())
        .collect()
}

fn build_genai_chat_request(
    request: &ModelRequest,
    target_adapter: AdapterKind,
    native_tools_active: bool,
    inject_prompt_schema: bool,
) -> ChatRequest {
    let mut system_parts: Vec<String> = Vec::new();
    let mut messages: Vec<ChatMessage> = Vec::new();

    // Other adapters put calls and results into their requests in ways of their own.
    let past = if native_tools_active && target_adapter == AdapterKind::OpenAI {
        past_calls(request)
    } else {
        request.messages.iter().map(|_| None).collect()
    };
    let told = call_refs(&request.messages, &past);
    for (msg, pair) in request.messages.iter().zip(past) {
        if let Some((call, response)) = pair {
            // What the assistant said right before a call is part of the same message.
            match messages.last_mut() {
                Some(said)
                    if said.role == ChatRole::Assistant && !said.content.contains_tool_call() =>
                {
                    said.content.push(ContentPart::ToolCall(call));
                }
                _ => messages.push(ChatMessage::from(vec![call])),
            }
            messages.push(ChatMessage::from(response));
            continue;
        }
        if msg.meta.as_ref().is_some_and(|meta| {
            meta.is_tool_result && meta.call_ref.as_deref().is_some_and(|id| told.contains(id))
        }) {
            continue;
        }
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
        // Reasoning calls can think for a long time between visible chunks; keep a silence
        // cap (zero bytes received) even when `default_timeout_ms` is unlimited so a hung
        // provider never keeps a chat waiting forever.
        let cap_ms = silence_cap_ms(ctx);
        let idle_budget_ms = if ctx.default_timeout_ms >= NO_TIME_LIMIT_MS {
            cap_ms
        } else if reasoning_active_for_request(ctx, request) {
            ctx.default_timeout_ms.max(120_000)
        } else {
            ctx.stream_idle_timeout_ms
        };
        let header_ms = if ctx.default_timeout_ms >= NO_TIME_LIMIT_MS {
            cap_ms.min(remaining_ms).max(1)
        } else {
            remaining_ms
        };
        let read_ms = idle_budget_ms.min(remaining_ms).max(1);
        opts = opts
            .with_stream_header_timeout(Duration::from_millis(header_ms))
            .with_stream_read_timeout(Duration::from_millis(read_ms));
        if let Some(tx) = activity_tx {
            // Every wire frame (including SSE keep-alive comments) resets the
            // gateway idle deadline.
            opts = opts.with_raw_frame_fn(move |_ctx, _frame| {
                if let Ok(tx) = tx.lock() {
                    let _ = tx.send(StreamBridgeMsg::Activity(None));
                }
            });
        }
    }

    if !ctx.resolved_headers.is_empty() {
        opts = opts.with_extra_headers(Headers::from(ctx.resolved_headers.clone()));
    }

    if native_tools_active && !request.native_tools.is_empty() {
        opts = opts.with_tool_choice(ToolChoice::Auto);
    } else if !ctx.omit_response_format {
        match request.response_schema {
            ResponseSchemaMode::None => {}
            ResponseSchemaMode::ThoughtBatchStrict => {
                let schema = if ctx.dialect == GenAiDialect::GenerateContentApi {
                    anyof_response_schema(strict_thought_batch_schema())
                } else {
                    strict_thought_batch_schema()
                };
                opts =
                    opts.with_response_format(JsonSpec::new("monoharness_thought_batch", schema));
            }
            ResponseSchemaMode::ClassificationVerdictStrict => {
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

    let custom_openai_limit_param =
        ctx.dialect == GenAiDialect::OpenAiChat && !ctx.output_limit_param.trim().is_empty();

    if !limit_omitted && !custom_openai_limit_param {
        opts = opts.with_max_tokens(output_limit);
    }
    if let Some(temp) = request.temperature {
        opts = opts.with_temperature(f64::from(temp));
    }

    let effort = request.reasoning_effort.or(ctx.config_reasoning_effort);
    let send_nested_reasoning = ctx.dialect == GenAiDialect::OpenAiChat && ctx.send_reasoning_body;
    let upstream_model = ctx
        .registry_route
        .as_ref()
        .map_or(request.model.as_str(), |r| r.upstream_model.as_str());
    let shaped = effort.map(|eff| shape_reasoning(upstream_model, eff));
    let family_flat = ctx.dialect == GenAiDialect::OpenAiChat
        && !send_nested_reasoning
        && shaped.as_ref().is_some_and(|s| s.family_shaped);
    // Pick one reasoning-effort wire shape: nested `reasoning.effort` for gateways that
    // advertise it, flat `reasoning_effort` otherwise. Sending both is redundant and
    // can conflict when a gateway validates them together. Family-shaped values are
    // written into the body below instead of through the generic option.
    if !send_nested_reasoning
        && !family_flat
        && let Some(eff) = effort
    {
        opts = opts.with_reasoning_effort(map_reasoning_effort(eff));
    }

    if ctx.dialect == GenAiDialect::OpenAiChat {
        let mut extra = serde_json::Map::new();
        extra.insert("store".to_owned(), json!(false));
        if custom_openai_limit_param && !limit_omitted {
            extra.insert(
                ctx.output_limit_param.trim().to_owned(),
                json!(output_limit),
            );
        }
        if let Some(shaped) = &shaped {
            if ctx.send_reasoning_body {
                extra.insert("reasoning".to_owned(), json!({ "effort": shaped.effort }));
            } else if family_flat {
                extra.insert("reasoning_effort".to_owned(), json!(shaped.effort));
            }
            if let Some(enabled) = shaped.thinking_enabled {
                let kind = if enabled { "enabled" } else { "disabled" };
                extra.insert("thinking".to_owned(), json!({ "type": kind }));
            }
        }
        if ctx.parallel_tool_calls && native_tools_active {
            extra.insert("parallel_tool_calls".to_owned(), json!(true));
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
/// Whether HTTP `code` may be retried on the same route. With `honor_should_retry`,
/// `X-Should-Retry: false` vetoes a transient status and `true` makes a non-client-error
/// status retryable; client errors (400/401/403/404/422) always fail closed.
fn status_retryable(
    code: u16,
    headers: Option<&reqwest::header::HeaderMap>,
    honor_should_retry: bool,
) -> bool {
    let hint = if honor_should_retry {
        extract_should_retry(headers)
    } else {
        None
    };
    match hint {
        Some(false) => false,
        Some(true) => !matches!(code, 400 | 401 | 403 | 404 | 422),
        None => is_retryable_http_status(code),
    }
}

/// Builds the actionable message for an HTTP 400/422 rejection: provider, rejected field
/// (when the provider names one) and the registry flag that controls it.
fn actionable_rejection_detail(ctx: &ExecutionContext, raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let (field, flag) = [
        ("response_format", "response_format = false"),
        (
            "reasoning",
            "nested_reasoning (toggle) or send_reasoning_body",
        ),
        ("tool_choice", "named_tool_choice = false"),
        ("parallel_tool_calls", "parallel_tool_calls = false"),
        ("tools", "the model's tool capability"),
        (
            "max_completion_tokens",
            "output_limit_param = \"max_tokens\"",
        ),
        ("max_tokens", "output_limit_param"),
        ("store", "provider flags"),
    ]
    .into_iter()
    .find(|(f, _)| lower.contains(f))
    .map_or(("unknown", "the provider flags"), |(f, g)| (f, g));
    format!(
        "provider '{}' rejected the request (HTTP 400/422) on field '{field}'; the payload is never \
         rewritten automatically. Adjust {flag} in the provider registry. Upstream detail: {raw}",
        ctx.provider_name
    )
}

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

/// The wait that an error names in its words, such as "Try again in 10s".
fn asked_wait_ms(text: &str) -> Option<u64> {
    let (_, rest) = text.split_once("try again in ")?;
    let digits = rest.find(|c: char| !c.is_ascii_digit() && c != '.')?;
    let (number, unit) = rest.split_at(digits);
    let ms = if unit.starts_with("ms") {
        1.0
    } else if unit.trim_start().starts_with('s') {
        1_000.0
    } else {
        return None;
    };
    Some((number.parse::<f64>().ok()? * ms) as u64)
}

/// The JSON body of a successful answer to a streaming request that was no event stream.
fn plain_json_body(err: &GenaiError) -> Option<&str> {
    let GenaiError::WebStream { error, .. } = err else {
        return None;
    };
    match error.downcast_ref::<GenaiError>() {
        Some(GenaiError::StreamResponseNotSse {
            status,
            content_type,
            body,
        }) if status.is_success() && content_type.to_ascii_lowercase().contains("json") => {
            Some(body)
        }
        _ => None,
    }
}

/// Reads a complete chat-completions answer. `None` when `body` was cut off (`genai` keeps only
/// its first 4 KiB) or has another shape.
fn read_chat_completion(body: &str, model: &str) -> Option<ExtractedCompletion> {
    let mut body: Value = serde_json::from_str(body).ok()?;
    let mut choice = body.pointer_mut("/choices/0")?.take();
    let message = choice.get_mut("message")?;
    let content_text = message["content"].as_str().unwrap_or_default().to_owned();
    let tool_calls = message["tool_calls"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|call| {
            let function = &call["function"];
            let raw = function["arguments"].as_str().unwrap_or_default();
            Some(ToolCall {
                call_id: call["id"].as_str().unwrap_or_default().to_owned(),
                fn_name: function["name"].as_str()?.to_owned(),
                fn_arguments: serde_json::from_str(raw)
                    .unwrap_or_else(|_| Value::String(raw.to_owned())),
                thought_signatures: None,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(ExtractedCompletion {
        resolved_model: body["model"].as_str().unwrap_or(model).to_owned(),
        content_text,
        tool_calls,
        usage: serde_json::from_value::<Usage>(body["usage"].take())
            .ok()
            .as_ref()
            .and_then(map_genai_usage),
        stop_reason: choice["finish_reason"]
            .as_str()
            .map(|reason| StopReason::from(reason.to_owned())),
    })
}

fn is_stream_timeout_error(err: &GenaiError) -> bool {
    let GenaiError::WebStream { cause, error, .. } = err else {
        return false;
    };
    if error.downcast_ref::<StreamTimeout>().is_some()
        || cause.to_ascii_lowercase().contains("timed out")
    {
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

fn normalize_genai_error(err: &GenaiError, honor_should_retry: bool) -> NormalizedError {
    let (status_code, headers) = extract_status_and_headers(err);
    let retry_after_ms = extract_retry_after_ms(headers);

    if let Some(code) = status_code {
        return NormalizedError {
            class: classify_http_status(code),
            status_code: Some(code),
            retryable: status_retryable(code, headers, honor_should_retry),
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
                    retryable: status_retryable(code, headers, honor_should_retry),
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
            let (class, status_code, retryable) = if body_str.contains("rate_limit")
                || http_status_in(&body_str) == Some(429)
                || body_str.contains("resource_exhausted")
            {
                (ProviderFailureClass::RateLimit, None, true)
            } else if body_str.contains("authentication")
                || body_str.contains("unauthorized")
                || body_str.contains("invalid_api_key")
            {
                (ProviderFailureClass::Authentication, None, false)
            } else if ["overloaded", "server_error", "unavailable"]
                .iter()
                .any(|word| body_str.contains(word))
            {
                (ProviderFailureClass::Server, Some(503), true)
            } else {
                (ProviderFailureClass::Server, None, false)
            };
            NormalizedError {
                class,
                status_code,
                retryable,
                retry_after_ms: asked_wait_ms(&body_str),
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
    fn stream_budget_accepts_a_limit_above_the_cap() {
        assert_eq!(super::stream_total_budget_ms(10_000), 30_000);
        assert_eq!(
            super::stream_total_budget_ms(400_000),
            MAX_STREAM_TOTAL_CAP_MS
        );
        // What is left of "no time limit" on a retry.
        let left = NO_TIME_LIMIT_MS - 1;
        assert_eq!(super::stream_total_budget_ms(left), left);
    }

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
            let norm = normalize_genai_error(&mk(msg), true);
            assert!(norm.retryable, "{msg} must be retryable");
            assert_eq!(norm.class, ProviderFailureClass::Server);
        }
        assert!(!normalize_genai_error(&mk("invalid api key format"), true).retryable);
    }

    #[test]
    fn an_error_in_the_stream_that_asks_for_a_wait_is_tried_again_after_it() {
        let said = |message: &str| {
            let err = GenaiError::ChatResponse {
                model_iden: ModelIden::new(AdapterKind::OpenAI, "m"),
                body: json!({"code": "unavailable", "message": message, "retry": false}),
            };
            let norm = normalize_genai_error(&err, true);
            assert!(norm.retryable, "{message}");
            assert_eq!(norm.status_code, Some(503), "a server in trouble");
            norm.retry_after_ms
        };
        let wait = said("This model is temporarily unavailable. Try again in 10s.");
        assert_eq!(wait, Some(10_000));
        assert_eq!(said("Please try again in 1.5s"), Some(1_500));
        assert_eq!(said("Please try again in 200ms"), Some(200));
        assert_eq!(said("Try again in 3 seconds"), Some(3_000));
        for no_wait in [
            "Try again in a while",
            "Try again in 5 minutes",
            "try again in 7",
        ] {
            assert_eq!(said(no_wait), None, "{no_wait}");
        }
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

    #[test]
    fn dialect_openai_chat_preserves_transcript_roles_and_now_last() {
        let mut req = ModelRequest::text(
            monoharness_protocol::EventId::new(10),
            monoharness_core::ModelPurpose::Reason,
            "m",
            "stable system",
            "now trigger",
        );
        req.messages = vec![
            crate::model::ModelMessage::text(MessageRole::System, "stable system"),
            crate::model::ModelMessage::text(MessageRole::User, "earlier user"),
            crate::model::ModelMessage::text(MessageRole::Assistant, "earlier reply"),
            crate::model::ModelMessage::text(MessageRole::User, "now trigger"),
        ];
        let chat = build_genai_chat_request(&req, AdapterKind::OpenAI, false, false);
        assert_eq!(chat.system.as_deref(), Some("stable system"));
        let roles: Vec<&ChatRole> = chat.messages.iter().map(|m| &m.role).collect();
        assert_eq!(
            roles,
            vec![&ChatRole::User, &ChatRole::Assistant, &ChatRole::User]
        );
        assert_eq!(chat.messages[0].content.first_text(), Some("earlier user"));
        assert_eq!(chat.messages[1].content.first_text(), Some("earlier reply"));
        assert_eq!(chat.messages[2].content.first_text(), Some("now trigger"));
    }

    fn call(id: &str, capability: &str, body: &str) -> ModelMessage {
        record(
            id,
            false,
            format!("[TOOL_CALL ref={id} capability={capability}]\n{body}\n[/TOOL_CALL]"),
        )
    }

    fn result(id: &str, capability: &str, state: &str, body: &str) -> ModelMessage {
        record(
            id,
            true,
            format!(
                "[TOOL_RESULT ref={id} capability={capability} {state}]\n> {body}\n[/TOOL_RESULT]"
            ),
        )
    }

    fn record(id: &str, is_tool_result: bool, text: String) -> ModelMessage {
        ModelMessage::with_meta(
            MessageRole::User,
            text,
            crate::model::TranscriptMessageMeta {
                is_tool_call: !is_tool_result,
                is_tool_result,
                call_ref: Some(id.to_owned()),
                ..Default::default()
            },
        )
    }

    fn said(text: &str) -> ModelMessage {
        ModelMessage::text(MessageRole::Assistant, text)
    }

    /// The messages of a request with `history`, when `tools` are offered to `adapter`.
    fn sent(history: Vec<ModelMessage>, tools: &[&str], adapter: AdapterKind) -> Vec<ChatMessage> {
        let mut req = ModelRequest::text(
            monoharness_protocol::EventId::new(10),
            monoharness_core::ModelPurpose::Reason,
            "m",
            "stable system",
            "now trigger",
        );
        req.messages = history;
        req.native_tools = tools
            .iter()
            .map(|id| crate::model::NativeToolDef {
                capability_id: (*id).to_owned(),
                name: crate::model::native_tool_name(id),
                description: String::new(),
                parameters: json!({"type": "object"}),
                places: Vec::new(),
                default_place: None,
            })
            .collect();
        build_genai_chat_request(&req, adapter, !tools.is_empty(), false).messages
    }

    fn roles(messages: &[ChatMessage]) -> String {
        messages
            .iter()
            .map(|m| match m.role {
                ChatRole::Assistant => 'a',
                ChatRole::Tool => 't',
                _ => 'u',
            })
            .collect()
    }

    #[test]
    fn earlier_calls_go_out_as_calls_with_their_results() {
        let history = vec![
            // Its call is not in the history anymore.
            result("act-1", "workspace.read", "outcome=done", "alone"),
            ModelMessage::text(MessageRole::User, "write it down"),
            call("act-2", "workspace.write", r#"{"path":"a"}"#),
            result("act-2", "workspace.write", "outcome=held", "wait"),
            result("act-2", "workspace.write", "outcome=done", "written"),
            said("Written."),
            // Not answered yet: a call of this step, its result, and the notes.
            call("act-3", "workspace.read", r#"{"path":"a"}"#),
            result("act-3", "workspace.read", "outcome=done", "just now"),
            ModelMessage::text(MessageRole::User, "notes of this step"),
        ];
        let tools = ["workspace.read", "workspace.write"];

        let chat = sent(history.clone(), &tools, AdapterKind::OpenAI);
        assert_eq!(roles(&chat), "uuatauuu");
        let made = chat[2].content.tool_calls()[0];
        assert_eq!(made.fn_name, "workspace_write");
        assert_eq!(made.fn_arguments, json!({"path": "a"}));
        assert_eq!(made.call_id, "00000act2");
        let answer = chat[3].content.tool_responses()[0];
        assert_eq!(answer.call_id, made.call_id);
        assert_eq!(answer.content, "outcome=done\n> written");

        // Without native tools the model writes its calls as text, and reads them so.
        let written = sent(history.clone(), &[], AdapterKind::OpenAI);
        assert!(!roles(&written).contains('t'));
        for other in [AdapterKind::Anthropic, AdapterKind::Gemini] {
            assert_eq!(
                format!("{:?}", sent(history.clone(), &tools, other)),
                format!("{written:?}"),
                "{other:?}"
            );
        }
    }

    #[test]
    fn earlier_calls_name_only_tools_of_the_request() {
        let history = vec![
            call("act-1", "mail.send", r#"{"to":"a"}"#),
            result("act-1", "mail.send", "outcome=done", "sent"),
            said("Sent."),
        ];
        let through = sent(history.clone(), &["tool.call"], AdapterKind::OpenAI);
        assert_eq!(roles(&through), "ata");
        let made = through[0].content.tool_calls()[0];
        assert_eq!(made.fn_name, "tool_call");
        assert_eq!(made.fn_arguments, json!({"id": "mail.send", "to": "a"}));
        assert_eq!(through[1].content.tool_responses()[0].call_id, made.call_id);

        let text = sent(history, &["workspace.read"], AdapterKind::OpenAI);
        assert_eq!(roles(&text), "uua");
    }

    #[test]
    fn arguments_of_earlier_calls_are_always_an_object() {
        for body in [r#""a""#, "7", "[1]", "null", "{broken", ""] {
            let chat = sent(
                vec![
                    call("act-1", "workspace.read", body),
                    result("act-1", "workspace.read", "outcome=error", "no"),
                    said("No."),
                ],
                &["workspace.read"],
                AdapterKind::OpenAI,
            );
            assert_eq!(
                chat[0].content.tool_calls()[0].fn_arguments,
                json!({}),
                "{body}"
            );
        }
    }

    #[test]
    fn words_before_an_earlier_call_are_in_the_message_of_the_call() {
        let chat = sent(
            vec![
                ModelMessage::text(MessageRole::User, "look"),
                said("One moment."),
                call("act-1", "workspace.read", "{}"),
                result("act-1", "workspace.read", "outcome=done", "one"),
                call("act-2", "workspace.read", "{}"),
                result("act-2", "workspace.read", "outcome=done", "two"),
                said("And the last."),
                call("act-3", "workspace.read", "{}"),
                result("act-3", "workspace.read", "outcome=done", "three"),
                said("Done."),
            ],
            &["workspace.read"],
            AdapterKind::OpenAI,
        );
        assert_eq!(roles(&chat), "uatatata");
        for (at, words) in [
            (1, Some("One moment.")),
            (3, None),
            (5, Some("And the last.")),
        ] {
            assert_eq!(chat[at].content.first_text(), words);
            assert_eq!(chat[at].content.tool_calls().len(), 1);
        }
    }
}
