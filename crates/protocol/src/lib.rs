//! Waist 1 and Waist 2 contracts: the six domain facts (actor, place, audience, event,
//! capability, receipt), version compatibility, thought acts, JSON-RPC 2.0 envelopes and errors.
//! May call: no other workspace crate; no IO or transport.
//! Invariants: small, generic and stable; changes only additively and only by the owner. A fact
//! that does not make sense for every kind of body does not belong here.

#![forbid(unsafe_code)]

pub mod app_words;
pub mod display;
pub mod facts;
pub mod ids;
pub mod message;
pub mod redact;
#[cfg(feature = "schema")]
pub mod schema;
pub mod thought;
pub mod version;
pub mod waist2;

pub use display::{DisplayItem, FileChange, MAX_DISPLAY_ITEMS, MAX_DISPLAY_TEXT_BYTES};

/// Payload member that holds the context until the action is sent. A plugin or model cannot set it.
pub const CONTEXT_MEMBER: &str = "mono:context";

/// Member of the payload of a message in a group that called nobody: what the assistant is there,
/// `host` or `guest`. The gateway sets it where a model weighs whether the assistant answers.
pub const UNCALLED_MEMBER: &str = "uncalled";

/// Prefix on the payload of a turn started by a recurring schedule.
pub const SCHEDULED_FIRED_PREFIX: &str = "[Scheduled: ";

pub use facts::{
    ActionCanonicalInput, ActionHash, Audience, CapabilityDescriptor, CapabilityFlags,
    CapabilityKind, CatchupPolicy, DeclassToken, DomainFactKind, HAct, HistoryStart, OriginActor,
    OwnerSigned, PendingApproval, PrincipalLink, PrincipalLinkStatus, PromiseMeta, ProtocolError,
    Receipt, ReceiptOutcome, RecurrenceSchedule, RecurrenceSpec, SensedEffect, Taint,
    TerminationReason, VisibleScope, sort_capabilities,
};
pub use ids::{
    ActionId, ActorId, BodyId, CapabilityId, CapabilitySchemaHash, ChannelId, CorrelationId,
    DomainId, EventId, PlaceId, Time,
};
pub use message::{
    Action, ActorFacts, AttachmentHandle, BodyState, BodyStatus, ChannelPrediction, EmbeddingTag,
    FModal, ModalitySlot, OpaquePayload, OrientScore, Percept, TaggedEmbedding,
};
pub use thought::{
    ClassificationVerdict, ConsolidateOutput, ExpectKind, ResolveOutcome, TaskArtifact, TaskLesson,
    TaskReport, TaskReportStatus, ThoughtAct, ThoughtBatch,
};
pub use version::{CURRENT_PROTOCOL_VERSION, ProtocolVersion, VersionError, check_version};
pub use waist2::{
    ActionCancelParams, ActionCancelResult, ActionExecuteParams, ActionExecuteResult,
    ActionReceiptParams, ActionReceiptResult, ApprovalResolveParams, ApprovalResolveResult,
    BlobGetParams, BlobGetResult, BlobPutParams, BlobPutResult, BodyDiscoverParams,
    BodyDiscoverResult, BodyHeartbeatParams, BodyHeartbeatResult, BodyShutdownParams,
    BodyShutdownResult, HookDecideParams, HookDecideResult, HookDecision, HookEvent,
    JSONRPC_VERSION, MAX_FILE_BYTES, MAX_INLINE_ATTACHMENT_BYTES, MetaValue, PerceptEmitParams,
    PerceptEmitResult, QuestionAnswerParams, QuestionAnswerResult, RpcId, StateQueryParams,
    StateQueryResult, StateQueryStatus, Waist2Call, Waist2Error, Waist2ErrorCode, Waist2ErrorData,
    Waist2Headers, Waist2Method, Waist2Request, Waist2Response,
};
