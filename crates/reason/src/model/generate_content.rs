//! `generate_content_api` dialect: stateless HTTP provider for the native `generateContent` REST API.
//!
//! Sends `POST {base}/models/{model}:generateContent` (and
//! `:streamGenerateContent?alt=sse` when streaming) with `x-goog-api-key` auth,
//! `system_instruction`, `contents`, and `generationConfig` (`responseJsonSchema` with `anyOf`).
//! Replies are decoded through the shared [`decode_model_response`].

use std::time::{Duration, Instant, SystemTime};

use monoharness_protocol::ModalitySlot;
use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::model::{
    CallOutcome, MessagePart, MessageRole, ModelCallFailure, ModelCallRecord, ModelCallSuccess,
    ModelProvider, ModelRequest, OutputLimitProfile, ProviderFailureClass, ResponseSchemaMode,
    RetryBudget, TokenUsage, classify_http_status, decode_model_response, is_retryable_http_status,
    is_retryable_transport_error, parse_retry_after_ms, validate_extra_header_name,
};
use crate::parse::{
    anyof_response_schema, strict_classification_verdict_schema, strict_thought_batch_schema,
};
use crate::secrets::{SecretString, redact_secrets};

/// Configuration for [`GenerateContentModelProvider`].
#[derive(Clone)]
pub struct GenerateContentModelConfig {
    /// Base URL without `/models` suffix, e.g. `https://generativelanguage.googleapis.com/v1beta`.
    pub base_url: String,
    pub api_key: Option<SecretString>,
    /// Extra fixed headers sent on every call.
    pub extra_headers: Vec<(String, String)>,
    pub default_timeout_ms: u64,
    pub output_limits: OutputLimitProfile,
    pub profile_name: Option<String>,
    pub max_retries: u32,
}

impl core::fmt::Debug for GenerateContentModelConfig {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("GenerateContentModelConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("default_timeout_ms", &self.default_timeout_ms)
            .field("output_limits", &self.output_limits)
            .field("profile_name", &self.profile_name)
            .field("max_retries", &self.max_retries)
            .finish()
    }
}

impl GenerateContentModelConfig {
    /// Creates a config targeting `base_url` (normalizing any trailing `/` or `/models` suffix).
    #[must_use]
    pub fn new(base_url: impl Into<String>, api_key: Option<SecretString>) -> Self {
        Self {
            base_url: normalize_base_url(&base_url.into()),
            api_key,
            extra_headers: Vec::new(),
            default_timeout_ms: 30_000,
            output_limits: OutputLimitProfile::default(),
            profile_name: None,
            max_retries: 0,
        }
    }
}

fn normalize_base_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    trimmed
        .strip_suffix("/models")
        .unwrap_or(trimmed)
        .trim_end_matches('/')
        .to_owned()
}

fn normalize_model_id(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed.strip_prefix("models/").unwrap_or(trimmed)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GenerateContentResponse {
    #[serde(default)]
    candidates: Vec<ResponseCandidate>,
    usage_metadata: Option<UsageMetadata>,
    model_version: Option<String>,
    prompt_feedback: Option<PromptFeedback>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResponseCandidate {
    content: Option<ResponseContent>,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct ResponseContent {
    #[serde(default)]
    parts: Vec<ResponsePart>,
}

#[derive(Deserialize)]
struct ResponsePart {
    text: Option<String>,
    thought: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromptFeedback {
    block_reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageMetadata {
    #[serde(default)]
    prompt_token_count: u64,
    #[serde(default)]
    candidates_token_count: u64,
    thoughts_token_count: Option<u64>,
    cached_content_token_count: Option<u64>,
    total_token_count: Option<u64>,
}

/// Stateless native `generateContent` REST [`ModelProvider`].
#[derive(Debug)]
pub struct GenerateContentModelProvider {
    config: GenerateContentModelConfig,
    base_url: String,
    client: Client,
}

impl GenerateContentModelProvider {
    /// Builds a blocking HTTP provider for the native `generateContent` REST API.
    pub fn new(config: GenerateContentModelConfig) -> Result<Self, String> {
        let base_url = normalize_base_url(&config.base_url);
        if base_url.is_empty() {
            return Err("generate_content_api base_url must not be empty".to_owned());
        }
        let client = Client::builder()
            .timeout(Duration::from_millis(config.default_timeout_ms.max(1)))
            .build()
            .map_err(|err| format!("failed to build HTTP client: {err}"))?;
        Ok(Self {
            config,
            base_url,
            client,
        })
    }

    fn endpoint_for(&self, model: &str, streaming: bool) -> String {
        let model = normalize_model_id(model);
        if streaming {
            format!(
                "{}/models/{model}:streamGenerateContent?alt=sse",
                self.base_url
            )
        } else {
            format!("{}/models/{model}:generateContent", self.base_url)
        }
    }

    fn failure(
        &self,
        request: &ModelRequest,
        class: ProviderFailureClass,
        status_code: Option<u16>,
        latency_ms: u64,
        raw_detail: &str,
    ) -> ModelCallFailure {
        let secrets: Vec<&SecretString> = self.config.api_key.iter().collect();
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
                strict_schema: request.response_schema != ResponseSchemaMode::None,
            }),
            status_code,
            failed_wake: None,
            detail: redact_secrets(raw_detail, &secrets),
            raw_text: None,
        }
    }

    /// Builds the native `generateContent` JSON request body.
    pub(crate) fn build_payload(&self, request: &ModelRequest) -> Value {
        let mut system_parts: Vec<String> = Vec::new();
        let mut contents: Vec<Value> = Vec::new();
        for msg in &request.messages {
            if matches!(msg.role, MessageRole::System | MessageRole::Developer) {
                for part in &msg.parts {
                    if let MessagePart::Text(t) = part {
                        system_parts.push(t.clone());
                    }
                }
                continue;
            }
            let parts: Vec<Value> = msg
                .parts
                .iter()
                .map(|part| match part {
                    MessagePart::Text(t) => json!({ "text": t }),
                    MessagePart::Attachment(att) => match att.modality_slot() {
                        ModalitySlot::Image | ModalitySlot::AudioVoice => json!({
                            "inline_data": {
                                "mime_type": att.mime_type(),
                                "data": att.encode_base64(),
                            }
                        }),
                        ModalitySlot::Video | ModalitySlot::SensorBlob => json!({
                            "text": format!(
                                "[attachment:{} slot={:?} bytes={}]",
                                att.handle_id(),
                                att.modality_slot(),
                                att.byte_len()
                            )
                        }),
                    },
                })
                .collect();
            let role = if msg.role == MessageRole::Assistant {
                "model"
            } else {
                "user"
            };
            contents.push(json!({ "role": role, "parts": parts }));
        }

        let max_output_tokens = request
            .max_output_tokens
            .unwrap_or_else(|| self.config.output_limits.for_purpose(request.purpose));
        let mut generation_config = json!({
            "maxOutputTokens": max_output_tokens,
        });
        if let Some(gc) = generation_config.as_object_mut() {
            if let Some(temp) = request.temperature {
                gc.insert("temperature".to_owned(), json!(temp));
            }
            match request.response_schema {
                ResponseSchemaMode::None => {}
                ResponseSchemaMode::ThoughtBatchStrict => {
                    gc.insert("responseMimeType".to_owned(), json!("application/json"));
                    gc.insert(
                        "responseJsonSchema".to_owned(),
                        anyof_response_schema(strict_thought_batch_schema()),
                    );
                }
                ResponseSchemaMode::ClassificationVerdictStrict => {
                    gc.insert("responseMimeType".to_owned(), json!("application/json"));
                    gc.insert(
                        "responseJsonSchema".to_owned(),
                        anyof_response_schema(strict_classification_verdict_schema()),
                    );
                }
            }
        }

        let mut payload = json!({
            "contents": contents,
            "generationConfig": generation_config,
        });
        if !system_parts.is_empty()
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert(
                "system_instruction".to_owned(),
                json!({
                    "parts": [{ "text": system_parts.join("\n\n") }]
                }),
            );
        }
        payload
    }
}

impl ModelProvider for GenerateContentModelProvider {
    fn provider_name(&self) -> &str {
        "generate_content_api"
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

impl GenerateContentModelProvider {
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
            return Err(self.failure(
                request,
                ProviderFailureClass::Timeout,
                None,
                0,
                "request timeout_ms must be > 0",
            ));
        }

        let payload = self.build_payload(request);
        let url = self.endpoint_for(&request.model, stream.is_some());

        let mut headers = HeaderMap::new();
        for (k, v) in &self.config.extra_headers {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                headers.insert(name, val);
            }
        }
        for (name, value) in &request.extra_headers {
            let Ok(trimmed) = validate_extra_header_name(name) else {
                continue;
            };
            if let (Ok(h_name), Ok(h_val)) = (
                HeaderName::from_bytes(trimmed.as_bytes()),
                HeaderValue::from_str(value),
            ) {
                headers.insert(h_name, h_val);
            }
        }

        let mut retry = RetryBudget::new(start, timeout_ms, self.config.max_retries);
        let (status, body) = loop {
            let remaining = retry.remaining();
            if remaining.is_zero() {
                return Err(self.failure(
                    request,
                    ProviderFailureClass::Timeout,
                    None,
                    start.elapsed().as_millis() as u64,
                    "model request timeout budget exhausted",
                ));
            }

            let mut req = self
                .client
                .post(&url)
                .timeout(remaining)
                .headers(headers.clone())
                .json(&payload);
            if let Some(key) = &self.config.api_key {
                let clean = key.expose().trim();
                if !clean.is_empty() {
                    req = req.header("x-goog-api-key", clean);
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
                    let is_event_stream = resp
                        .headers()
                        .get(reqwest::header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|v| v.to_ascii_lowercase().contains("text/event-stream"));
                    let mut emitted_text = false;
                    let body_result: Result<String, (bool, String)> = match stream.as_deref_mut() {
                        Some(sink) if status.is_success() && is_event_stream => {
                            let mut folder = match reasoning.as_deref_mut() {
                                Some(rsink) => {
                                    crate::model::sse::GenerateContentStreamFolder::with_reasoning(
                                        sink,
                                        Some(rsink),
                                    )
                                }
                                None => {
                                    crate::model::sse::GenerateContentStreamFolder::new(sink)
                                }
                            };
                            let read = crate::model::sse::read_sse(resp, |d| folder.feed(d));
                            let folded = folder.finish();
                            emitted_text = folded.emitted_text;
                            match read {
                                Ok(()) => Ok(folded.envelope.to_string()),
                                Err(err) => Err((
                                    err.kind() == std::io::ErrorKind::TimedOut,
                                    err.to_string(),
                                )),
                            }
                        }
                        _ => resp
                            .text()
                            .map_err(|err| (err.is_timeout(), err.to_string())),
                    };
                    match body_result {
                        Ok(body) => {
                            let code = status.as_u16();
                            if !status.is_success()
                                && is_retryable_http_status(code)
                                && retry.wait_for_retry(retry_after_ms)
                            {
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
                                continue;
                            }
                            let class = if timed_out {
                                ProviderFailureClass::Timeout
                            } else {
                                ProviderFailureClass::Server
                            };
                            return Err(self.failure(
                                request,
                                class,
                                Some(status.as_u16()),
                                start.elapsed().as_millis() as u64,
                                &detail,
                            ));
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
                    return Err(self.failure(
                        request,
                        class,
                        err.status().map(|s| s.as_u16()),
                        start.elapsed().as_millis() as u64,
                        &err.to_string(),
                    ));
                }
            }
        };

        let latency_ms = start.elapsed().as_millis() as u64;
        if !status.is_success() {
            let code = status.as_u16();
            return Err(self.failure(
                request,
                classify_http_status(code),
                Some(code),
                latency_ms,
                &format!("HTTP {code}: {body}"),
            ));
        }

        let parsed: GenerateContentResponse = serde_json::from_str(&body).map_err(|err| {
            self.failure(
                request,
                ProviderFailureClass::InvalidOutput,
                Some(status.as_u16()),
                latency_ms,
                &format!("malformed generateContent JSON envelope: {err}"),
            )
        })?;

        let usage = parsed.usage_metadata.map(|u| {
            let output_tokens = u
                .candidates_token_count
                .saturating_add(u.thoughts_token_count.unwrap_or(0));
            let total_tokens = u
                .total_token_count
                .unwrap_or_else(|| u.prompt_token_count.saturating_add(output_tokens));
            TokenUsage {
                input_tokens: u.prompt_token_count,
                output_tokens,
                cached_tokens: u.cached_content_token_count,
                reasoning_tokens: u.thoughts_token_count,
                total_tokens,
            }
        });

        let candidate = parsed.candidates.into_iter().next().ok_or_else(|| {
            let detail = match parsed
                .prompt_feedback
                .and_then(|f| f.block_reason)
                .filter(|r| !r.is_empty())
            {
                Some(reason) => {
                    format!("generateContent response blocked ({reason}) with zero candidates")
                }
                None => "generateContent response contained zero candidates".to_owned(),
            };
            self.failure(
                request,
                ProviderFailureClass::InvalidOutput,
                Some(status.as_u16()),
                latency_ms,
                &detail,
            )
        })?;

        let text: String = candidate
            .content
            .map(|c| {
                c.parts
                    .into_iter()
                    .filter(|p| p.thought != Some(true))
                    .filter_map(|p| p.text)
                    .collect()
            })
            .unwrap_or_default();

        if text.trim().is_empty() {
            let detail = match candidate.finish_reason.as_deref() {
                Some("MAX_TOKENS") => {
                    let setting = OutputLimitProfile::setting_name(request.purpose);
                    let profile = self
                        .config
                        .profile_name
                        .as_deref()
                        .unwrap_or(&request.model);
                    format!(
                        "response hit MAX_TOKENS with no text; raise '{setting}' for model profile '{profile}'"
                    )
                }
                Some(reason) if !reason.is_empty() => {
                    format!(
                        "generateContent response contained no text content (finishReason: {reason})"
                    )
                }
                _ => "generateContent response contained no text content".to_owned(),
            };
            return Err(self.failure(
                request,
                ProviderFailureClass::InvalidOutput,
                Some(status.as_u16()),
                latency_ms,
                &detail,
            ));
        }

        let resolved_model = parsed
            .model_version
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| normalize_model_id(&request.model).to_owned());

        decode_model_response(
            self.provider_name(),
            request,
            resolved_model,
            text,
            usage,
            latency_ms,
        )
        .map_err(|mut failure| {
            let secrets: Vec<&SecretString> = self.config.api_key.iter().collect();
            failure.detail = redact_secrets(&failure.detail, &secrets);
            failure
        })
    }
}
