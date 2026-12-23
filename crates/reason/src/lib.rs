//! Model providers, `ContextPlan` + `[SELF_GUIDE]` prompt rendering, strict output parsing,
//! embedders, secrets isolation, dialogue-act gap classification, attachments and tool selection.
//! May call `core`, `protocol`. Invariant: language is understood by the model, not by word lists.

#![forbid(unsafe_code)]

pub mod attachments;
pub mod channel_routing;
pub mod disclosure;
pub mod embed;
pub mod model;
pub mod parse;
pub mod render;
pub mod secrets;
pub mod tools;
mod turn_note;

pub use attachments::{
    AttachmentAccessContext, AttachmentBlobStore, AttachmentError, InMemoryAttachmentStore,
    ResolvedAttachment, default_mime_for_modality, resolve_authorized_attachment,
};
pub use channel_routing::{
    AboutTask, AnswerValidityMeta, ChannelExchangeState, ChannelLevel, DirectorOutput,
    EnvelopeKind, ExchangeAction, ExchangeProgressVerdict, ExplicitTo, MessageEnvelope,
    MessageMetaMap, ReplyRef, RouteInfo, RouteWhy, RoutingMember, SpeakCheckOutput, SpeakKind,
    build_director_request, build_exchange_progress_request, build_speak_check_request,
    exchange_cost_cap_usd, match_called_members, parse_answer_validity, parse_director_output,
    parse_exchange_progress, parse_message_envelope, parse_speak_check_output, route_deterministic,
    should_speak_at_level,
};
pub use disclosure::{
    MAX_DIRECT_TOOLS, SEARCHABLE_INDEX_LEN, TOOL_CALL, TOOL_DESCRIBE, ToolDisclosure,
    disclose_tools, short_description,
};
pub use embed::{
    EMBEDDING_GEMMA_2_CTX_TOKENS, EMBEDDING_GEMMA_2_DIM, EMBEDDING_GEMMA_2_VER, ENV_ADAPTER_PYTHON,
    EmbedContent, EmbedError, EmbedInput, EmbedModality, Embedder, EmbeddingGemma2Backend,
    EmbeddingGemma2Config, EmbeddingGemma2Embedder, HashEmbedder, LocalEmbedSidecar,
    OpenAiEmbedConfig, OpenAiEmbedder, PartitionedSearchResult, TaskPrefix, check_partition_match,
    is_l2_normalized, l2_normalize, partitioned_cosine, resolve_adapter_python, same_partition,
    search_asymmetric_q_to_d, search_partitioned,
};
pub use model::{
    CallOutcome, DEFAULT_DISCOVERY_TIMEOUT, DEFAULT_OUTPUT_LIMIT_PARAM, DiscoveredModel,
    DiscoveryCache, ExtraHeaderValue, GenAiDialect, GenAiModelConfig, GenAiModelProvider,
    GenAiTelemetrySnapshot, GenerateContentModelConfig, GenerateContentModelProvider, KeyLookup,
    MessagePart, MessageRole, MessagesModelConfig, MessagesModelProvider, ModelCallFailure,
    ModelCallRecord, ModelCallSuccess, ModelMessage, ModelOutput, ModelProvider, ModelRequest,
    NO_TIME_LIMIT_MS, NativeToolDef, OutputFormatFailureRecord, OutputLimitProfile,
    PRODUCT_DEFAULT_MAX_OUTPUT_TOKENS, ProviderFailureClass, ReasoningEffort, ResponseSchemaMode,
    ScriptedModelProvider, ScriptedReply, ShapedReasoning, TokenUsage, UsageFieldPaths,
    native_tool_name, native_tool_parameters, normalize_efforts, parse_models_response,
    shape_reasoning, validate_extra_header_name,
};
pub use parse::{
    DecodedRubric, FailedWake, HUMAN_PROMPT_PAYLOAD_KEY, MotivationLevel, ParseOptions,
    ParsedModelActs, anyof_response_schema, decode_rubric, parse_classification_verdict,
    parse_thought_output, parse_thought_output_with_options, strict_classification_verdict_schema,
    strict_thought_batch_schema,
};
pub use render::{
    ActorRenderMeta, EventTranscriptMeta, RenderExtras, RenderedContext, RuntimePluginStatus,
    RuntimeRenderSnapshot, SELF_GUIDE_MAX_TOKENS, apply_selected_tools,
    build_model_request_from_plan, escape_spotlight_payload, estimate_prompt_tokens,
    format_absolute_utc, format_local_datetime, infer_purpose_from_plan, render_context_plan,
    render_context_plan_for_purpose, render_context_plan_with, render_segment, render_self_guide,
    render_transcript_summary_block, self_guide_section_line, spotlight_delimiters,
};
pub use secrets::{
    ConfigSourceKind, ENV_EMBED_API_KEY, ENV_EMBED_ENDPOINT, ENV_MODEL_API_KEY, ENV_MODEL_ENDPOINT,
    ENV_OPENAI_API_KEY, ENV_OPENAI_BASE_URL, ProviderSecrets, SecretError, SecretString,
    redact_secrets, validate_no_secrets_in_json, validate_no_secrets_in_str,
};
pub use tools::{
    CapabilityCatalogItem, DEFAULT_K_CAP, DEFAULT_K_PROC, MAX_STATIC_CORE_CAPS,
    ProcedureCatalogItem, SelectedTools, ToolSelectionBudget, select_tools,
};
