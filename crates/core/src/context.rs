//! `ContextPlan` assembly, Slot-0 `IdentityAnchor`, Spotlighting trust boundaries,
//! 4-pillar `self_card`, progressive `Tool RAG`, report control `P_rc`, and `CoreSelfSnapshot`.
//!
//! Core stays sans-IO and content-blind for identity and percept payloads (`ARCHITECTURE.md`).
//! Prompt text rendering (`reason/src/render.rs`) is a separate crate concern consuming
//! [`ContextPlan`] and the exhaustive [`self_guide_template_table`].

use std::collections::{BTreeMap, BTreeSet};

use monoharness_protocol::{
    ActorId, AttachmentHandle, Audience, CapabilityDescriptor, CapabilityId, CapabilitySchemaHash,
    DomainId, EventId, ExpectKind, OpaquePayload, OriginActor, OwnerSigned, PlaceId,
    ProtocolVersion, TaggedEmbedding, Taint, Time, VisibleScope,
};
use serde::{Deserialize, Serialize};

use crate::blake3;
use crate::consolidation::{SimModelCondition, SimProblemEntry};
use crate::event::{EventRecord, LogSeq};
use crate::expectations::max_matching_cosine;
use crate::recall::{MemoryBasis, RecalledItem, RecollectionConstraint};
use crate::working_memory::WorkingMemoryState;

/// Opaque owner-signed identity anchor pinned in Slot 0 of [`crate::ports::ContextPlan`] (`R-48`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityAnchor {
    pub anchor_id: String,
    pub identity_blob_hash: [u8; 32],
    pub owner_sig_hash: [u8; 32],
    pub payload: OpaquePayload,
}

impl IdentityAnchor {
    /// Constructs a content-blind `IdentityAnchor` from an [`OwnerSigned<OpaquePayload>`].
    #[must_use]
    pub fn from_owner_signed(signed: &OwnerSigned<OpaquePayload>) -> OwnerSigned<Self> {
        let blob_hash = blake3::hash(signed.payload.as_bytes());
        let sig_hash = blake3::hash(signed.signature.as_bytes());
        let hex = blake3::to_hex(&blob_hash);
        OwnerSigned {
            payload: Self {
                anchor_id: format!("anchor:{}", &hex[..16]),
                identity_blob_hash: blob_hash,
                owner_sig_hash: sig_hash,
                payload: signed.payload.clone(),
            },
            signer: signed.signer.clone(),
            signed_at_ms: signed.signed_at_ms,
            signature: signed.signature.clone(),
        }
    }
}

/// Severity tier of an owner-signed [`PrincipleDescriptor`] (`R-48`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrincipleSeverity {
    HardLine,
    StrongNorm,
    Advisory,
}

/// Content-blind principle descriptor enforced by `[ANCHOR_CHECK]` and `PrincipleAudit` (`R-48`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrincipleDescriptor {
    pub id: String,
    pub severity: PrincipleSeverity,
    pub blocked_capabilities: Vec<CapabilityId>,
    pub forbid_identity_change: bool,
    pub forbid_untrusted_taint: bool,
    pub created_seq: LogSeq,
    pub owner_sig_hash: [u8; 32],
}

/// Deliberative audit verdict recorded alongside candidate actions (`R-48`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrincipleAuditVerdict {
    Aligned,
    TensionResolved,
    HardConflict,
}

/// Spotlighting trust delimiter class carried on each context segment (`R-43`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustSegmentKind {
    System,
    Anchor,
    Trusted,
    UntrustedQuoted,
}

/// Classifies a log item's Spotlighting trust segment strictly by provenance (`R-43`).
///
/// Any content originating outside the soul (`actor != soul_id` or `origin_actor != soul_id` or
/// `taint != Trusted`) is classified as [`TrustSegmentKind::UntrustedQuoted`].
#[must_use]
pub fn classify_trust_segment(
    actor: &ActorId,
    origin_actor: &OriginActor,
    soul_id: &ActorId,
    taint: Taint,
) -> TrustSegmentKind {
    if actor == soul_id && origin_actor.actor_id() == soul_id && taint == Taint::Trusted {
        TrustSegmentKind::Trusted
    } else {
        TrustSegmentKind::UntrustedQuoted
    }
}

/// Ordered slot classification within [`ContextSections`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextSlotKind {
    Slot0Anchor,
    StaticCoreCaps,
    SelfGuide,
    ValveSelfGuide,
    DynamicCaps,
    Procedures,
    SelfCard,
    SourceCards,
    Commitments,
    WorkingMemory,
    Recalled,
    Transcript,
    Task,
    Temporal,
    Trigger,
}

/// Provenance-bearing, Spotlighted segment inside a [`crate::ports::ContextPlan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextSegment {
    pub slot: ContextSlotKind,
    pub segment_kind: TrustSegmentKind,
    pub event_id: Option<EventId>,
    #[serde(default)]
    pub place: Option<PlaceId>,
    pub origin_actor: OriginActor,
    pub taint: Taint,
    pub timestamp_ms: Option<Time>,
    pub basis: Option<MemoryBasis>,
    pub recollection: Option<RecollectionConstraint>,
    pub is_gist: bool,
    pub superseded_by: Option<EventId>,
    pub attachments: Vec<AttachmentHandle>,
    pub estimated_bytes: usize,
    pub is_reference_only: bool,
    pub label: String,
}

/// A capability that failed in a turn, with the receipt that holds the last error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailingCapability {
    pub capability: CapabilityId,
    pub failures: u32,
    pub last_receipt: EventId,
}

/// What is unresolved at the moment the model wants to end its turn.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeforeEnd {
    /// Actions that failed last time, with nothing that succeeded on their target since.
    pub failed: Vec<FailingCapability>,
    pub plan_open: bool,
    /// The reply announced work, but no tool was called.
    pub announced: bool,
    pub reply_held_back: bool,
}

/// What does not go well in a turn, taken from its recorded events. The core does not read
/// content, so this names events and numbers; the renderer looks up the texts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnNote {
    /// Capabilities that keep failing.
    pub failing: Vec<FailingCapability>,
    /// Answers in a row with neither a reply nor a tool call.
    pub empty_answers: u32,
    pub before_end: Option<BeforeEnd>,
    /// This prompt is for a task that the assistant gave itself; it ends with a report.
    pub in_task: bool,
    /// The task has to report now.
    pub report_now: bool,
    /// Tasks that this conversation started and that have not reported yet.
    pub running_tasks: Vec<RunningTask>,
}

/// A task that has not reported yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningTask {
    pub title: String,
    pub activity: TaskActivity,
}

/// What a task does right now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskActivity {
    /// Other tasks run first.
    Queued,
    Thinking,
    Using(CapabilityId),
    WaitingForApproval,
}

/// Record of an item evicted from [`ContextSections`] due to byte/token budget constraints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DroppedContextItem {
    pub slot: ContextSlotKind,
    pub event_id: Option<EventId>,
    pub estimated_bytes: usize,
    pub reason: String,
}

/// Four-pillar read-only `self_card` derived strictly from audited log events (`R-35`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CoreSelfCard {
    /// Pillar 1: capability/delivery reliability Beta `(alpha_c, beta_c)`, latency, and degraded list.
    pub reliability_alpha: f64,
    pub reliability_beta: f64,
    pub mean_delivery_latency_ms: u64,
    pub degraded_capabilities: Vec<CapabilityId>,
    /// Pillar 2: `[0, 20]` confidence calibration sample count, Brier, ECE, AUROC_2, meta-d', and bias.
    pub calibration_samples: u64,
    pub calibration_brier: f64,
    pub calibration_ece: f64,
    pub calibration_auroc_2: f64,
    pub calibration_meta_d_prime: f64,
    pub calibration_bias: f64,
    /// Pillar 3: operational budget headroom `(1 - used / limit)` in `[0, 1]`, or `None` when no limit is set.
    pub budget_headroom_ratio: Option<f64>,
    /// Pillar 4: claim/principle consistency Beta and recorded contradiction flags.
    pub principle_alpha: f64,
    pub principle_beta: f64,
    pub contradiction_flags: u64,
}

/// Compact source ledger card for participants present at wake time (`R-25`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceLedgerCard {
    pub actor_id: ActorId,
    pub reliability_alpha: f64,
    pub reliability_beta: f64,
    pub closeness: f64,
    pub trusted_origin: bool,
    pub witnessed_count: usize,
    pub open_requests_count: usize,
    pub ungrounded_told_count: usize,
    pub false_belief_count: usize,
}

/// Active commitment entry shown in the commitments slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitmentSlotItem {
    pub expectation_id: EventId,
    pub kind: ExpectKind,
    pub due_ms: Time,
    pub expiry_ms: Time,
    pub places: Vec<PlaceId>,
    pub people: Vec<ActorId>,
    pub is_fired_or_overdue: bool,
    #[serde(default)]
    pub condition: String,
    pub estimated_bytes: usize,
}

/// Capability catalog item held in Core for progressive `Tool RAG` disclosure (`R-38`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapabilityCatalogEntry {
    pub descriptor: CapabilityDescriptor,
    pub is_static_core: bool,
    pub owner_signed: bool,
    pub active: bool,
    pub audience: Audience,
    pub embedding: Option<TaggedEmbedding>,
}

/// Consolidated procedure item held in Core for progressive `Tool RAG` disclosure (`R-38`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcedureEntry {
    pub procedure_id: EventId,
    pub name: String,
    pub steps: Vec<String>,
    pub required_cap_ids: Vec<CapabilityId>,
    pub capability_schema_hash: CapabilitySchemaHash,
    pub audience: Audience,
    pub domain: Option<DomainId>,
    pub active: bool,
    pub retired: bool,
    pub owner_signed: bool,
    pub embedding: Option<TaggedEmbedding>,
}

/// Retrieved SIM skill lesson injected into [`ContextSections::sim_lessons`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimLessonContextItem {
    pub problem_id: EventId,
    pub root_cause: String,
    pub domain: Option<DomainId>,
    pub capability_id: Option<CapabilityId>,
    pub model_condition: SimModelCondition,
    pub proven_fixes: Vec<String>,
    pub avoid_warnings: Vec<String>,
    pub taint: Taint,
    pub estimated_bytes: usize,
}

impl SimLessonContextItem {
    /// Projects a [`SimProblemEntry`] into a concise context item preserving both
    /// recent proven fixes and negative carry-over failure warnings.
    #[must_use]
    pub fn from_problem(entry: &SimProblemEntry) -> Self {
        let proven_fixes: Vec<String> = entry
            .attempts
            .iter()
            .rev()
            .filter(|a| a.accepted)
            .take(2)
            .map(|a| a.what.chars().take(160).collect())
            .collect();
        let avoid_warnings: Vec<String> = entry
            .attempts
            .iter()
            .rev()
            .filter(|a| !a.accepted)
            .take(2)
            .map(|a| a.what.chars().take(160).collect())
            .collect();
        let model_condition = entry
            .attempts
            .iter()
            .rev()
            .find(|a| a.accepted)
            .or_else(|| entry.attempts.last())
            .map_or(SimModelCondition::Universal, |a| a.model_condition.clone());
        let estimated_bytes = 96
            + entry.root_cause.len()
            + proven_fixes.iter().map(String::len).sum::<usize>()
            + avoid_warnings.iter().map(String::len).sum::<usize>();
        Self {
            problem_id: entry.problem_id,
            root_cause: entry.root_cause.clone(),
            domain: entry.domain.clone(),
            capability_id: entry.capability_id.clone(),
            model_condition,
            proven_fixes,
            avoid_warnings,
            taint: entry.taint,
            estimated_bytes,
        }
    }
}

/// Selection budgets for disclosure (`R-38`). Capabilities have none: every one the actor may use
/// is disclosed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSelectionBudget {
    pub max_static_core: usize,
    pub k_proc: usize,
}

impl Default for ToolSelectionBudget {
    fn default() -> Self {
        Self {
            max_static_core: 4,
            k_proc: 4,
        }
    }
}

impl ToolSelectionBudget {
    /// Exact neutral ablation budget (`k_proc = 0`).
    #[must_use]
    pub const fn neutral() -> Self {
        Self {
            max_static_core: 4,
            k_proc: 0,
        }
    }
}

/// Output of deterministic progressive `Tool RAG` selection for `ContextPlan` (`R-38`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SelectedToolSet {
    pub static_core: Vec<CapabilityDescriptor>,
    pub dynamic_caps: Vec<CapabilityDescriptor>,
    pub procedures: Vec<ProcedureEntry>,
    pub excluded_stale_procedures: usize,
    pub excluded_hidden_items: usize,
}

/// Selects up to `max_static_core` (`<= 4`) static `OwnerSigned` core tools, every other capability
/// ordered by id, and top-`k_proc` schema-valid procedures filtered strictly by
/// `VisibleScope ∩ ActiveCaps`.
#[must_use]
pub fn select_tools_for_context(
    query_terms: &[String],
    query_embeddings: &[TaggedEmbedding],
    capabilities: &[CapabilityCatalogEntry],
    procedures: &[ProcedureEntry],
    visible_scope: &VisibleScope,
    now: Time,
    budget: ToolSelectionBudget,
) -> SelectedToolSet {
    select_tools_for_context_with_ucb(
        query_terms,
        query_embeddings,
        capabilities,
        procedures,
        &BTreeMap::new(),
        visible_scope,
        now,
        budget,
    )
}

/// Variant of [`select_tools_for_context`] that incorporates deterministic Bayesian UCB reliability
/// scores (`SkillForge`) when ranking eligible procedures, breaking relevance ties in favor of
/// higher-UCB procedures (and deterministically by smallest `EventId` on exact ties).
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn select_tools_for_context_with_ucb(
    query_terms: &[String],
    query_embeddings: &[TaggedEmbedding],
    capabilities: &[CapabilityCatalogEntry],
    procedures: &[ProcedureEntry],
    procedure_ucb_scores: &BTreeMap<EventId, f64>,
    visible_scope: &VisibleScope,
    now: Time,
    budget: ToolSelectionBudget,
) -> SelectedToolSet {
    let mut active_cap_hashes: BTreeMap<&CapabilityId, &CapabilitySchemaHash> = BTreeMap::new();
    let mut static_entries: Vec<&CapabilityCatalogEntry> = Vec::new();
    let mut dynamic_candidates: Vec<&CapabilityCatalogEntry> = Vec::new();
    let mut excluded_hidden_items = 0usize;

    for cap in capabilities {
        if !cap.active {
            continue;
        }
        // Gateway-internal primitives (e.g. out-of-band approval prompts) are dispatched by Gateway
        // out-of-band and must never be disclosed to the model.
        if cap.descriptor.flags.gateway_internal {
            continue;
        }
        if !cap.audience.is_empty() && !visible_scope.allows(&cap.audience, None, now) {
            excluded_hidden_items += 1;
            continue;
        }
        active_cap_hashes.insert(&cap.descriptor.id, &cap.descriptor.capability_schema_hash);
        let is_pinned_static = cap.descriptor.flags.pin_static_core;
        if (cap.is_static_core && cap.owner_signed) || is_pinned_static {
            static_entries.push(cap);
        } else {
            dynamic_candidates.push(cap);
        }
    }

    static_entries.sort_by(|a, b| {
        b.descriptor
            .flags
            .pin_static_core
            .cmp(&a.descriptor.flags.pin_static_core)
            .then_with(|| a.descriptor.id.cmp(&b.descriptor.id))
            .then_with(|| {
                a.descriptor
                    .capability_schema_hash
                    .cmp(&b.descriptor.capability_schema_hash)
            })
    });
    let cap_limit = budget.max_static_core.min(4);
    let mut static_candidates: Vec<CapabilityDescriptor> = Vec::with_capacity(cap_limit);
    for (idx, cap) in static_entries.into_iter().enumerate() {
        if idx < cap_limit {
            let mut desc = cap.descriptor.clone();
            desc.places.sort();
            desc.places.dedup();
            static_candidates.push(desc);
        } else {
            // Preserve evicted static/pinned tools (e.g. workspace.run) in dynamic Tool RAG
            // rather than dropping them completely when >4 static tools exist.
            dynamic_candidates.push(cap);
        }
    }

    // Every other capability is disclosed, ordered by id: the text of a message decides neither
    // which tools the model sees nor where they stand.
    dynamic_candidates.sort_by(|a, b| {
        a.descriptor.id.cmp(&b.descriptor.id).then_with(|| {
            a.descriptor
                .capability_schema_hash
                .cmp(&b.descriptor.capability_schema_hash)
        })
    });
    let mut dynamic_caps: Vec<CapabilityDescriptor> = dynamic_candidates
        .into_iter()
        .map(|c| c.descriptor.clone())
        .collect();
    for d in &mut dynamic_caps {
        d.places.sort();
        d.places.dedup();
    }

    let norm_terms = normalize_tokens(query_terms);
    let mut excluded_stale_procedures = 0usize;
    let mut valid_procs: Vec<(f64, f64, &ProcedureEntry)> = Vec::new();
    for proc_item in procedures {
        if !proc_item.active || proc_item.retired {
            continue;
        }
        if !visible_scope.allows(&proc_item.audience, Some(proc_item.procedure_id), now) {
            excluded_hidden_items += 1;
            continue;
        }
        let schema_ok = procedure_schema_matches_active_caps(
            &proc_item.required_cap_ids,
            &proc_item.capability_schema_hash,
            &active_cap_hashes,
        );
        if !schema_ok {
            excluded_stale_procedures += 1;
            continue;
        }
        let step_blob = proc_item.steps.join(" ");
        let text_score = bm25_like_score(&norm_terms, &proc_item.name, &step_blob);
        let vec_score = proc_item
            .embedding
            .as_ref()
            .and_then(|emb| max_matching_cosine(query_embeddings, core::slice::from_ref(emb)))
            .map_or(0.0, |c| c.max(0.0));
        let rel_score = 0.5 * text_score + 0.5 * vec_score;
        let ucb_score = procedure_ucb_scores
            .get(&proc_item.procedure_id)
            .copied()
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
        valid_procs.push((rel_score, ucb_score, proc_item));
    }
    valid_procs.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| b.1.total_cmp(&a.1))
            .then_with(|| a.2.procedure_id.cmp(&b.2.procedure_id))
    });
    let selected_procs: Vec<ProcedureEntry> = valid_procs
        .into_iter()
        .take(budget.k_proc)
        .map(|(_, _, p)| p.clone())
        .collect();

    SelectedToolSet {
        static_core: static_candidates,
        dynamic_caps,
        procedures: selected_procs,
        excluded_stale_procedures,
        excluded_hidden_items,
    }
}

fn procedure_schema_matches_active_caps(
    required_cap_ids: &[CapabilityId],
    procedure_hash: &CapabilitySchemaHash,
    active_cap_hashes: &BTreeMap<&CapabilityId, &CapabilitySchemaHash>,
) -> bool {
    if required_cap_ids.is_empty() {
        return false;
    }
    let mut pairs: Vec<(&CapabilityId, &CapabilitySchemaHash)> =
        Vec::with_capacity(required_cap_ids.len());
    for req_id in required_cap_ids {
        let Some(&cap_hash) = active_cap_hashes.get(req_id) else {
            return false;
        };
        pairs.push((req_id, cap_hash));
    }
    crate::consolidation::compute_procedure_schema_hash(pairs) == *procedure_hash
}

pub(crate) fn normalize_tokens(terms: &[String]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for term in terms {
        for tok in term
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
        {
            out.insert(tok.to_ascii_lowercase());
        }
    }
    out
}

pub(crate) fn bm25_like_score(query_tokens: &BTreeSet<String>, id: &str, text: &str) -> f64 {
    if query_tokens.is_empty() {
        return 0.0;
    }
    let mut doc_tokens: BTreeMap<String, usize> = BTreeMap::new();
    let mut doc_len = 0usize;
    for chunk in [id, text] {
        for tok in chunk
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
        {
            *doc_tokens.entry(tok.to_ascii_lowercase()).or_insert(0) += 1;
            doc_len += 1;
        }
    }
    if doc_len == 0 {
        return 0.0;
    }
    let k1 = 1.2_f64;
    let b = 0.75_f64;
    let avgdl = 16.0_f64;
    let mut sum = 0.0_f64;
    for q in query_tokens {
        if let Some(&tf) = doc_tokens.get(q) {
            let tf_f = tf as f64;
            let norm = tf_f * (k1 + 1.0) / (tf_f + k1 * (1.0 - b + b * (doc_len as f64 / avgdl)));
            sum += norm;
        }
    }
    sum / (query_tokens.len() as f64)
}

/// Typed summary of active `VisibleScope` inside [`CoreSelfSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct VisibleScopeSummary {
    pub audience_count: usize,
    pub target_place: Option<PlaceId>,
    pub active_declass_tokens: usize,
}

/// Typed read-only snapshot emitted by Core when `config.self_guide_enabled` is `true` (`R-48`).
///
/// Contains strictly typed flags, controller status, scope summaries, trigger states, and protocol
/// version — zero prose and zero tunable formula constants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreSelfSnapshot {
    pub protocol_version: ProtocolVersion,
    pub visible_scope_summary: VisibleScopeSummary,
    pub recent_receipt_cues: Vec<String>,
}

impl CoreSelfSnapshot {
    /// Builds a content-blind [`CoreSelfSnapshot`] from runtime config and `scope`.
    #[must_use]
    pub fn build(
        protocol_version: ProtocolVersion,
        scope: &VisibleScope,
        recent_receipt_cues: Vec<String>,
    ) -> Self {
        Self {
            protocol_version,
            visible_scope_summary: VisibleScopeSummary {
                audience_count: scope.audience.len(),
                target_place: scope.target_place.clone(),
                active_declass_tokens: scope.declass_tokens.len(),
            },
            recent_receipt_cues,
        }
    }
}

/// Opaque snapshot attached by `Valve` through `Doors::context` for `[SELF_GUIDE]` rendering (`7.6`).
///
/// Core never inspects or generates this struct; it preserves it as opaque data in a reserved
/// [`crate::ports::ContextPlan`] slot.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ValveSelfSnapshot {
    pub valve_mode: String,
    pub quiet_hours_active: bool,
    pub pending_approval_count: usize,
    pub daily_cap_remaining: Option<u32>,
    pub taint_gating_active: bool,
    pub opaque_tags: Vec<String>,
}

/// Typed extension-point row for Self-Guide sections rendered by `crates/reason/src/render.rs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfGuideTemplateEntry {
    pub stable_id: &'static str,
    pub template_key: &'static str,
    pub summary_tag: &'static str,
}

/// Deterministic self-guide sections rendered without tunable constants.
#[must_use]
pub fn self_guide_template_table() -> [SelfGuideTemplateEntry; 3] {
    [
        SelfGuideTemplateEntry {
            stable_id: "visible_scope",
            template_key: "guide.v2.visible_scope",
            summary_tag: "strict_visible_scope",
        },
        SelfGuideTemplateEntry {
            stable_id: "commitment_and_recall",
            template_key: "guide.v2.commitment_and_recall",
            summary_tag: "deterministic_commitments_and_recall",
        },
        SelfGuideTemplateEntry {
            stable_id: "agency_and_grounding",
            template_key: "guide.v2.agency_and_grounding",
            summary_tag: "agency_and_expectation_grounding",
        },
    ]
}

/// The question a `classify` or `consolidate` call answers, with the material it judges.
///
/// Core carries only structured data; `reason` renders each variant from a fixed template, so the
/// wording and the accepted labels never come from Core prose.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "task", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum ModelTask {
    /// Does the trigger show that the condition (by its own wording) is now met?
    ConditionMet { condition: String },
    /// Does the trigger reach or advance the goal described by `condition`?
    GoalProgress { condition: String },
    /// Is the trigger, from the same sender, raising again the matter of `earlier`, the message
    /// the soul stayed silent on?
    SilenceReask { earlier: ContextSegment },
    /// Is the summary in the trigger faithful to `sources`?
    GistFaithful { sources: Vec<ContextSegment> },
    /// Summarize the episode `events` (in order) into one gist.
    ConsolidateEpisode { events: Vec<ContextSegment> },
}

impl ModelTask {
    /// Segments whose payloads must be resolved for rendering.
    #[must_use]
    pub fn segments(&self) -> &[ContextSegment] {
        match self {
            Self::ConditionMet { .. } | Self::GoalProgress { .. } => &[],
            Self::SilenceReask { earlier } => std::slice::from_ref(earlier),
            Self::GistFaithful { sources } => sources,
            Self::ConsolidateEpisode { events } => events,
        }
    }
}

/// Event label on `EventKind::Verdict` marking a recorded place-transcript summary.
pub const CONTEXT_COMPACTED_LABEL: &str = "context.compacted";
/// Prompt usage ratio (`80%`) above which compaction runs before the next request.
pub const COMPACTION_THRESHOLD_NUM: u64 = 4;
pub const COMPACTION_THRESHOLD_DEN: u64 = 5;
/// A longer prompt is summarised also when the model could take more.
pub const COMPACTION_MAX_PROMPT_TOKENS: u64 = 160_000;
/// The window of a model whose account does not say it.
pub const ASSUMED_CONTEXT_WINDOW: u64 = 128_000;
/// Recent user message token budget kept verbatim across compaction (matches Codex).
pub const COMPACTION_KEEP_RECENT_TOKENS: usize = 20_000;
/// Fixed transcript byte budget used when the active model's context window is unknown
/// and `CoreConfig.max_context_bytes` is unbounded (`usize::MAX`): ~128k tokens.
pub const DEFAULT_TRANSCRIPT_MAX_BYTES: usize = 512_000;
/// Runtime note added when older turns were omitted to stay inside the transcript budget.
pub const NOTE_TRANSCRIPT_TRUNCATED: &str = "transcript_truncated: older turns were omitted because the conversation exceeded the model context window.";

/// Returns the transcript byte budget for a wake given optional model `context_window`
/// (in tokens) and `config_max_bytes`.
///
/// Compaction order:
/// 1. Gateway proactive summary at 80% of `context_window` (measured on real provider
///    `prompt_tokens`) runs first.
/// 2. Gateway reactive summary on provider length rejection (`400`/`413`) runs second.
/// 3. This Core byte budget (`window * 6` bytes when `context_window` is known, safely above
///    `window * 4` even for dense code/JSON plus per-event overhead) is the last resort for a
///    prompt that cannot even be assembled or sent.
#[must_use]
pub fn transcript_budget_bytes(context_window: Option<u64>, config_max_bytes: usize) -> usize {
    let from_window = context_window.filter(|&w| w > 0).map(|w| {
        let bytes = u128::from(w) * 6;
        usize::try_from(bytes).unwrap_or(usize::MAX)
    });
    match (from_window, config_max_bytes) {
        (Some(w), usize::MAX) => w,
        (Some(w), cfg) => w.min(cfg),
        (None, usize::MAX) => DEFAULT_TRANSCRIPT_MAX_BYTES,
        (None, cfg) => cfg,
    }
}

/// Compaction metadata for one item in a chronological transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionItem {
    /// True only for the root event that started a logical turn (never for joined messages).
    pub is_turn_root: bool,
    /// True when cutting immediately before this item leaves no tool call open.
    pub safe_before: bool,
    /// True when this item is a person message belonging to the running turn (root or joined).
    pub is_turn_message: bool,
    /// Estimated token (or byte) cost of this item.
    pub cost: usize,
}

/// Index partition produced by [`split_indices_for_compaction`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionSplit {
    /// Indices to summarise or drop (everything before `recent_start` except `kept`).
    pub older: Vec<usize>,
    /// Indices kept verbatim despite lying before `recent_start` (root + joined messages).
    pub kept: Vec<usize>,
    /// First index of the verbatim recent tail (`items[recent_start..]`).
    pub recent_start: usize,
}

/// Single shared compaction rule used by both Core's last-resort cut and Gateway's summary
/// compaction: a turn starts only at its root event, and when compacting inside a running turn,
/// EVERY person message of that turn (the root and all that joined it) stays verbatim in `kept`.
#[must_use]
pub fn split_indices_for_compaction(
    items: &[CompactionItem],
    keep_recent_cost: usize,
) -> Option<CompactionSplit> {
    if items.is_empty() {
        return None;
    }
    let total_cost: usize = items.iter().map(|i| i.cost).sum();
    let turn_starts: Vec<usize> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| (item.safe_before && item.is_turn_root).then_some(i))
        .collect();
    let running = turn_starts.last().copied().or_else(|| {
        items
            .iter()
            .position(|item| item.is_turn_message && item.safe_before)
    })?;

    let split_before = || -> Option<CompactionSplit> {
        let (&last, earlier) = turn_starts.split_last()?;
        let cut = earlier
            .iter()
            .rev()
            .copied()
            .take_while(|&start| {
                items[start..].iter().map(|i| i.cost).sum::<usize>() <= keep_recent_cost
            })
            .last()
            .unwrap_or(last);
        if cut == 0 {
            return None;
        }
        let mut kept = Vec::new();
        let mut older = Vec::new();
        for (i, item) in items.iter().enumerate().take(cut) {
            if item.is_turn_message {
                kept.push(i);
            } else {
                older.push(i);
            }
        }
        (!older.is_empty()).then_some(CompactionSplit {
            older,
            kept,
            recent_start: cut,
        })
    };

    let split_inside = || -> Option<CompactionSplit> {
        if total_cost <= keep_recent_cost {
            return None;
        }
        let is_kept_before =
            |idx: usize, cut: usize| idx < cut && (idx == running || items[idx].is_turn_message);
        let fits = |cut: usize| {
            let kept_cost: usize = (0..cut)
                .filter(|&i| is_kept_before(i, cut))
                .map(|i| items[i].cost)
                .sum();
            let recent_cost: usize = items[cut..].iter().map(|i| i.cost).sum();
            kept_cost.saturating_add(recent_cost) <= keep_recent_cost
        };
        // Only split inside the running turn when at least one finished step sits between
        // `running` and `cut`; otherwise `split_before` keeps the running turn whole.
        let search_from = running.saturating_add(2).min(items.len());
        let cuts = || (search_from..items.len()).filter(|&i| items[i].safe_before);
        let cut = cuts().find(|&i| fits(i)).or_else(|| cuts().next_back())?;
        let mut kept = Vec::new();
        let mut older = Vec::new();
        for i in 0..cut {
            if is_kept_before(i, cut) {
                kept.push(i);
            } else {
                older.push(i);
            }
        }
        (!older.is_empty()).then_some(CompactionSplit {
            older,
            kept,
            recent_start: cut,
        })
    };

    let running_cost: usize = items[running..].iter().map(|i| i.cost).sum();
    if running_cost > keep_recent_cost && running_cost.saturating_mul(2) > total_cost {
        split_inside().or_else(split_before)
    } else {
        split_before().or_else(split_inside)
    }
}

/// Whether a prompt is so long that the older part of the conversation is summarised: at 80% of
/// the model's window, and at [`COMPACTION_MAX_PROMPT_TOKENS`] at the latest, because every step
/// sends the whole prompt again. A model whose window is not known counts as a common one.
#[must_use]
pub fn should_compact(prompt_tokens: usize, context_window: Option<u64>) -> bool {
    let window = context_window
        .filter(|&w| w > 0)
        .unwrap_or(ASSUMED_CONTEXT_WINDOW);
    let share = window / COMPACTION_THRESHOLD_DEN * COMPACTION_THRESHOLD_NUM;
    prompt_tokens as u64 > share.min(COMPACTION_MAX_PROMPT_TOKENS)
}

/// Returns `true` when a typed provider failure indicates the request exceeded context length.
///
/// Requires both an invalid-request classification (or HTTP `400`/`413`) and a specific
/// context-length error code/phrase so rate limits and `max_tokens` misconfigurations never match.
#[must_use]
pub fn is_context_too_long_error(
    status_code: Option<u16>,
    is_invalid_request: bool,
    reason: &str,
) -> bool {
    if !(is_invalid_request || matches!(status_code, Some(400 | 413))) {
        return false;
    }
    let lower = reason.to_ascii_lowercase();
    [
        "context_length_exceeded",
        "context length exceeded",
        "maximum context length",
        "prompt is too long",
        "prompt_too_long",
        "input is too long",
        "exceeds the context window",
        "token count exceeds",
        "request_too_large",
        "too_many_tokens",
        "string_above_max_length",
        "reduce the length of the messages",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Computes the audience allowed to read a compacted summary: the exact intersection
/// of all summarised sources' audiences (empty when any source is missing or disjoint).
#[must_use]
pub fn compaction_summary_audience<'a>(
    sources: impl IntoIterator<Item = &'a Audience>,
) -> Audience {
    let mut iter = sources.into_iter();
    let Some(first) = iter.next() else {
        return Audience::default();
    };
    let mut common: std::collections::BTreeSet<ActorId> = first.members.iter().cloned().collect();
    for aud in iter {
        common.retain(|actor| aud.contains(actor));
        if common.is_empty() {
            break;
        }
    }
    Audience::new(common)
}

/// Ordered, budgeted sections of [`crate::ports::ContextPlan`].
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ContextSections {
    // --- Stable cacheable prefix (Slot 0 .. SelfGuide) ---
    pub slot_0_anchor: Option<OwnerSigned<IdentityAnchor>>,
    pub slot_0_principles: Vec<OwnerSigned<PrincipleDescriptor>>,
    pub static_core_caps: Vec<CapabilityDescriptor>,
    pub self_guide_snapshot: Option<CoreSelfSnapshot>,

    // --- Dynamic disclosure & cards ---
    pub dynamic_caps: Vec<CapabilityDescriptor>,
    pub procedures: Vec<ProcedureEntry>,
    pub excluded_stale_procedures: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sim_lessons: Vec<SimLessonContextItem>,
    pub self_card: CoreSelfCard,
    pub source_cards: Vec<SourceLedgerCard>,

    // --- Commitments, working memory, append-only transcript, recall, temporal, trigger ---
    pub commitments: Vec<CommitmentSlotItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_memory: Option<WorkingMemoryState>,
    /// Append-only visible transcript of the active place: optional summary followed by
    /// messages, tool calls, and tool results in ascending `LogSeq` order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transcript: Vec<ContextSegment>,
    pub working_set_cues: Vec<String>,
    pub recalled: Vec<ContextSegment>,
    /// Short runtime notes placed in the "now" block (truncation notice, progress note, etc.).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Root event ids of logical turns present in `transcript` (only these start a turn).
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub turn_root_ids: std::collections::BTreeSet<EventId>,
    /// Person message event ids belonging to the running turn (root + all that joined it).
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub running_turn_message_ids: std::collections::BTreeSet<EventId>,
    pub now_ms: Time,
    pub knowledge_cutoff: Option<String>,
    pub anchor_check_due: bool,
    /// The process restarted during the turn of this wake.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub turn_restarted: bool,
    /// What does not go well in the turn of this wake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_note: Option<TurnNote>,
    pub trigger: Option<ContextSegment>,
    /// Additional coalesced trigger segments when multiple rapid messages are batched into one
    /// wake, ordered chronologically before `trigger`. Empty for single-message wakes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub coalesced_triggers: Vec<ContextSegment>,
    /// What a non-reasoning call (`classify`, `consolidate`) is asked to judge or produce, with
    /// the material it needs. `None` for ordinary reasoning wakes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<ModelTask>,

    // --- Budget accounting ---
    pub budget_bytes: usize,
    pub total_estimated_bytes: usize,
}

/// Computes `P_rc = clamp(cost / (value + cost), certainty_bar, 0.99)` with `0/0 -> certainty_bar` (`A-01`).
///
/// Returns `0.0` when `!report_control_enabled` (Brain Map Row 17 reachable neutral value).
#[must_use]
pub fn compute_report_threshold(
    value: Option<f32>,
    cost: Option<f32>,
    certainty_bar: f64,
    report_control_enabled: bool,
) -> f64 {
    if !report_control_enabled {
        return 0.0;
    }
    let bar = if certainty_bar.is_finite() {
        certainty_bar.clamp(0.0, 0.99)
    } else {
        0.5
    };
    let v = value
        .map(f64::from)
        .filter(|x| x.is_finite() && *x >= 0.0)
        .unwrap_or(0.0);
    let c = cost
        .map(f64::from)
        .filter(|x| x.is_finite() && *x >= 0.0)
        .unwrap_or(0.0);
    let denom = v + c;
    if denom <= 0.0 || !denom.is_finite() {
        bar
    } else {
        (c / denom).clamp(bar, 0.99)
    }
}

/// Maps integer `[0, 20]` confidence to `c_raw = k / 20` and applies domain calibration offset (`A-10`).
#[must_use]
pub fn calibrate_confidence_0_20(confidence_0_20: u8, domain_offset: f64) -> f64 {
    let raw = f64::from(confidence_0_20.min(20)) / 20.0;
    let offset = if domain_offset.is_finite() {
        domain_offset
    } else {
        0.0
    };
    (raw + offset).clamp(0.0, 1.0)
}

/// Computes a deterministic BLAKE3 digest over the cacheable static prefix of [`ContextSections`]
/// and optional [`ValveSelfSnapshot`].
///
/// When `config.self_guide_enabled` is `false`, `self_guide_snapshot` is `None` and writes zero
/// bytes so baseline static prefixes stay bit-identical.
#[must_use]
pub fn compute_static_prefix_digest(
    sections: &ContextSections,
    valve_snapshot: Option<&ValveSelfSnapshot>,
) -> [u8; 32] {
    let mut buf = Vec::with_capacity(512);
    buf.extend_from_slice(b"monoharness.ctx.prefix.v1");

    match &sections.slot_0_anchor {
        Some(anchor) => {
            buf.push(1);
            push_str(&mut buf, &anchor.payload.anchor_id);
            buf.extend_from_slice(&anchor.payload.identity_blob_hash);
            buf.extend_from_slice(&anchor.payload.owner_sig_hash);
            push_str(&mut buf, anchor.signer.as_str());
            buf.extend_from_slice(&anchor.signed_at_ms.as_millis().to_le_bytes());
        }
        None => buf.push(0),
    }

    buf.extend_from_slice(&(sections.slot_0_principles.len() as u32).to_le_bytes());
    for p in &sections.slot_0_principles {
        push_str(&mut buf, &p.payload.id);
        buf.push(match p.payload.severity {
            PrincipleSeverity::HardLine => 1,
            PrincipleSeverity::StrongNorm => 2,
            PrincipleSeverity::Advisory => 3,
        });
        buf.extend_from_slice(&p.payload.owner_sig_hash);
        push_str(&mut buf, p.signer.as_str());
    }

    buf.extend_from_slice(&(sections.static_core_caps.len() as u32).to_le_bytes());
    for cap in &sections.static_core_caps {
        push_str(&mut buf, cap.id.as_str());
        push_str(&mut buf, cap.capability_schema_hash.as_str());
        push_str(&mut buf, &cap.description);
    }

    if let Some(guide) = &sections.self_guide_snapshot {
        buf.push(1);
        buf.extend_from_slice(&guide.protocol_version.major.to_le_bytes());
        buf.extend_from_slice(&guide.protocol_version.minor.to_le_bytes());
        if let Some(valve) = valve_snapshot {
            let mode = valve.valve_mode.trim();
            if !mode.is_empty()
                && !mode.eq_ignore_ascii_case("off")
                && !mode.eq_ignore_ascii_case("disabled")
            {
                buf.push(1);
                push_str(&mut buf, mode);
            }
        }
    }

    blake3::hash(&buf)
}

fn push_str(buf: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    buf.extend_from_slice(bytes);
}

/// Estimates segment byte footprint from payload length and metadata.
#[must_use]
pub fn estimate_record_bytes(rec: &EventRecord) -> usize {
    128 + rec.payload.len() + rec.attachments.len() * 48
}

/// Converts a recorded event into a Spotlighted [`ContextSegment`].
#[must_use]
pub fn segment_from_event(
    slot: ContextSlotKind,
    rec: &EventRecord,
    soul_id: &ActorId,
    basis: Option<MemoryBasis>,
    is_reference_only: bool,
    label: impl Into<String>,
) -> ContextSegment {
    let seg_kind = classify_trust_segment(&rec.actor, &rec.origin_actor, soul_id, rec.taint);
    let est = if is_reference_only {
        64
    } else {
        estimate_record_bytes(rec)
    };
    ContextSegment {
        slot,
        segment_kind: seg_kind,
        event_id: Some(rec.id),
        place: Some(rec.place.clone()),
        origin_actor: rec.origin_actor.clone(),
        taint: rec.taint,
        timestamp_ms: Some(rec.timestamp_ms),
        basis,
        recollection: None,
        is_gist: false,
        superseded_by: None,
        attachments: rec.attachments.clone(),
        estimated_bytes: est,
        is_reference_only,
        label: label.into(),
    }
}

/// Converts a recalled [`RecalledItem`] into a Spotlighted [`ContextSegment`].
#[must_use]
pub fn segment_from_recalled(item: &RecalledItem, soul_id: &ActorId) -> ContextSegment {
    let seg_kind = classify_trust_segment(&item.actor, &item.origin_actor, soul_id, item.taint);
    let is_gist = item.source_ids.len() > 1 || item.source_ids.first() != Some(&item.event_id);
    ContextSegment {
        slot: ContextSlotKind::Recalled,
        segment_kind: seg_kind,
        event_id: Some(item.event_id),
        place: Some(item.place.clone()),
        origin_actor: item.origin_actor.clone(),
        taint: item.taint,
        timestamp_ms: Some(item.timestamp_ms),
        basis: Some(item.basis),
        recollection: if item.recollected {
            Some(RecollectionConstraint {
                people: vec![item.actor.clone()],
                place: Some(item.place.clone()),
                time_range: Some((item.timestamp_ms, item.timestamp_ms)),
            })
        } else {
            None
        },
        is_gist,
        superseded_by: item.superseded_by,
        attachments: item.attachments.clone(),
        estimated_bytes: 160 + item.attachments.len() * 48,
        is_reference_only: false,
        label: if is_gist {
            "recalled_gist".to_owned()
        } else {
            "recalled_event".to_owned()
        },
    }
}

/// Enforces `budget_bytes` over volatile sections of `sections`.
/// Drops lowest-ranked `recalled` items first, then oldest `transcript` items, then passive
/// `commitments`, then `sim_lessons`. Never drops Slot 0 (`IdentityAnchor`, `PrincipleDescriptor`s),
/// `trigger`, or fired/overdue `commitments`.
pub fn enforce_context_budget(sections: &mut ContextSections) -> Vec<DroppedContextItem> {
    let mut dropped = Vec::new();
    let compute_total = |s: &ContextSections| -> usize {
        let wm: usize = s
            .working_memory
            .as_ref()
            .map_or(0, WorkingMemoryState::estimated_bytes);
        let tr: usize = s.transcript.iter().map(|x| x.estimated_bytes).sum();
        let rec: usize = s.recalled.iter().map(|x| x.estimated_bytes).sum();
        let comm: usize = s.commitments.iter().map(|x| x.estimated_bytes).sum();
        let trig: usize = s.trigger.as_ref().map_or(0, |t| t.estimated_bytes)
            + s.coalesced_triggers
                .iter()
                .map(|x| x.estimated_bytes)
                .sum::<usize>();
        let cards: usize = s.source_cards.len() * 64 + 128;
        let sim: usize = s.sim_lessons.iter().map(|x| x.estimated_bytes).sum();
        wm + tr + rec + comm + trig + cards + sim
    };

    let mut total = compute_total(sections);
    // 1. Evict lowest-ranked recalled items from tail.
    while total > sections.budget_bytes && !sections.recalled.is_empty() {
        if let Some(evicted) = sections.recalled.pop() {
            total = total.saturating_sub(evicted.estimated_bytes);
            dropped.push(DroppedContextItem {
                slot: ContextSlotKind::Recalled,
                event_id: evicted.event_id,
                estimated_bytes: evicted.estimated_bytes,
                reason: "budget_exceeded".to_owned(),
            });
        }
    }

    // 2. Evict oldest non-summary transcript items when an explicit byte budget is exceeded.
    while total > sections.budget_bytes && !sections.transcript.is_empty() {
        let evict_idx = sections
            .transcript
            .iter()
            .position(|seg| seg.label != "transcript_summary")
            .unwrap_or(0);
        let evicted = sections.transcript.remove(evict_idx);
        total = total.saturating_sub(evicted.estimated_bytes);
        dropped.push(DroppedContextItem {
            slot: ContextSlotKind::Transcript,
            event_id: evicted.event_id,
            estimated_bytes: evicted.estimated_bytes,
            reason: "budget_exceeded".to_owned(),
        });
    }

    // 3. Evict only non-fired/non-overdue passive commitments if still over budget.
    while total > sections.budget_bytes {
        let idx = sections
            .commitments
            .iter()
            .position(|c| !c.is_fired_or_overdue);
        let Some(pos) = idx else {
            break;
        };
        let evicted = sections.commitments.remove(pos);
        total = total.saturating_sub(evicted.estimated_bytes);
        dropped.push(DroppedContextItem {
            slot: ContextSlotKind::Commitments,
            event_id: Some(evicted.expectation_id),
            estimated_bytes: evicted.estimated_bytes,
            reason: "budget_exceeded".to_owned(),
        });
    }

    // 4. Evict lowest-ranked SIM lessons from tail if still over budget.
    while total > sections.budget_bytes && !sections.sim_lessons.is_empty() {
        if let Some(evicted) = sections.sim_lessons.pop() {
            total = total.saturating_sub(evicted.estimated_bytes);
            dropped.push(DroppedContextItem {
                slot: ContextSlotKind::Procedures,
                event_id: Some(evicted.problem_id),
                estimated_bytes: evicted.estimated_bytes,
                reason: "budget_exceeded".to_owned(),
            });
        }
    }

    sections.total_estimated_bytes = compute_total(sections);
    dropped
}

#[cfg(test)]
mod tests {
    use monoharness_protocol::{
        CapabilityFlags, CapabilityId, CapabilitySchemaHash, Time, VisibleScope,
    };

    use super::*;
    use crate::consolidation::compute_procedure_schema_hash;

    fn make_cap_entry(id: &str, schema_hash: &str) -> CapabilityCatalogEntry {
        CapabilityCatalogEntry {
            descriptor: CapabilityDescriptor {
                id: CapabilityId::new(id),
                description: format!("cap {id}"),
                places: vec![PlaceId::new("room:1")],
                flags: CapabilityFlags {
                    communicative: true,
                    identity_changing: false,
                    irreversible: false,
                    ..CapabilityFlags::default()
                },
                typical_latency_ms: 100,
                capability_schema_hash: CapabilitySchemaHash::new(schema_hash),
                sensed_effect: None,
                parameters: None,
            },
            is_static_core: false,
            owner_signed: true,
            active: true,
            audience: Audience::default(),
            embedding: None,
        }
    }

    #[test]
    fn select_tools_validates_single_and_multi_cap_procedure_schemas() {
        let cap_a_id = CapabilityId::new("cap.alpha");
        let cap_b_id = CapabilityId::new("cap.beta");
        let hash_a = CapabilitySchemaHash::new("blake3:aaa");
        let hash_b = CapabilitySchemaHash::new("blake3:bbb");

        let single_hash = compute_procedure_schema_hash([(&cap_a_id, &hash_a)]);
        let multi_hash =
            compute_procedure_schema_hash([(&cap_a_id, &hash_a), (&cap_b_id, &hash_b)]);

        let caps = vec![
            make_cap_entry("cap.alpha", "blake3:aaa"),
            make_cap_entry("cap.beta", "blake3:bbb"),
        ];
        let procs = vec![
            ProcedureEntry {
                procedure_id: EventId::new(1),
                name: "single_proc".to_owned(),
                steps: vec!["step1".to_owned()],
                required_cap_ids: vec![cap_a_id.clone()],
                capability_schema_hash: single_hash,
                audience: Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
                domain: None,
                active: true,
                retired: false,
                owner_signed: true,
                embedding: None,
            },
            ProcedureEntry {
                procedure_id: EventId::new(2),
                name: "multi_proc".to_owned(),
                steps: vec!["step1".to_owned(), "step2".to_owned()],
                required_cap_ids: vec![cap_a_id.clone(), cap_b_id.clone()],
                capability_schema_hash: multi_hash.clone(),
                audience: Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
                domain: None,
                active: true,
                retired: false,
                owner_signed: true,
                embedding: None,
            },
        ];

        let scope = VisibleScope::new(
            Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
            Some(PlaceId::new("room:1")),
        );
        let budget = ToolSelectionBudget::default();
        let selected = select_tools_for_context(
            &["step1".to_owned()],
            &[],
            &caps,
            &procs,
            &scope,
            Time::from_millis(1_000),
            budget,
        );
        assert_eq!(selected.excluded_stale_procedures, 0);
        assert_eq!(selected.procedures.len(), 2);

        // Drift cap.beta -> multi_proc must be excluded while single_proc remains eligible.
        let drifted_caps = vec![
            make_cap_entry("cap.alpha", "blake3:aaa"),
            make_cap_entry("cap.beta", "blake3:bbb_v2"),
        ];
        let after_drift = select_tools_for_context(
            &["step1".to_owned()],
            &[],
            &drifted_caps,
            &procs,
            &scope,
            Time::from_millis(1_000),
            budget,
        );
        assert_eq!(after_drift.excluded_stale_procedures, 1);
        assert_eq!(after_drift.procedures.len(), 1);
        assert_eq!(after_drift.procedures[0].name, "single_proc");
    }

    #[test]
    fn select_tools_with_ucb_breaks_relevance_ties_by_bayesian_ucb_deterministically() {
        let cap_id = CapabilityId::new("cap.reply");
        let cap_hash = CapabilitySchemaHash::new("blake3:reply_v1");
        let schema = compute_procedure_schema_hash([(&cap_id, &cap_hash)]);
        let caps = vec![make_cap_entry("cap.reply", "blake3:reply_v1")];
        let aud = Audience::new([ActorId::new("alice"), ActorId::new("soul")]);

        let procs = vec![
            ProcedureEntry {
                procedure_id: EventId::new(10),
                name: "proc_low_ucb".to_owned(),
                steps: vec!["reply".to_owned()],
                required_cap_ids: vec![cap_id.clone()],
                capability_schema_hash: schema.clone(),
                audience: aud.clone(),
                domain: Some(DomainId::new("chat")),
                active: true,
                retired: false,
                owner_signed: false,
                embedding: None,
            },
            ProcedureEntry {
                procedure_id: EventId::new(20),
                name: "proc_high_ucb".to_owned(),
                steps: vec!["reply".to_owned()],
                required_cap_ids: vec![cap_id],
                capability_schema_hash: schema,
                audience: aud.clone(),
                domain: Some(DomainId::new("chat")),
                active: true,
                retired: false,
                owner_signed: false,
                embedding: None,
            },
        ];

        let mut ucb_scores = BTreeMap::new();
        ucb_scores.insert(EventId::new(10), 0.42);
        ucb_scores.insert(EventId::new(20), 0.91);

        let scope = VisibleScope::new(aud, Some(PlaceId::new("room:1")));
        let budget = ToolSelectionBudget {
            max_static_core: 4,
            k_proc: 2,
        };
        let selected = select_tools_for_context_with_ucb(
            &["reply".to_owned()],
            &[],
            &caps,
            &procs,
            &ucb_scores,
            &scope,
            Time::from_millis(1_000),
            budget,
        );
        assert_eq!(selected.procedures.len(), 2);
        assert_eq!(selected.procedures[0].procedure_id, EventId::new(20));
        assert_eq!(selected.procedures[1].procedure_id, EventId::new(10));
    }

    #[test]
    fn select_tools_pins_any_capability_with_pin_static_core_flag_and_hides_gateway_internal() {
        let aud = Audience::new([ActorId::new("alice"), ActorId::new("soul")]);
        let scope = VisibleScope::new(aud.clone(), Some(PlaceId::new("room:1")));

        // 4 other owner-signed static capabilities + 1 custom communicative capability with
        // `pin_static_core = true` (not literally "chat.speak") + 1 custom `gateway_internal = true`
        // capability (not literally "approval.prompt").
        let mut caps: Vec<CapabilityCatalogEntry> =
            ["a.static", "b.static", "c.static", "d.static"]
                .into_iter()
                .map(|id| {
                    let mut e = make_cap_entry(id, "h-static");
                    e.is_static_core = true;
                    e.owner_signed = true;
                    e.audience = aud.clone();
                    e
                })
                .collect();

        let mut custom_pinned = make_cap_entry("z.custom.announce", "h-announce");
        custom_pinned.descriptor.flags.pin_static_core = true;
        custom_pinned.is_static_core = false;
        custom_pinned.owner_signed = false;
        custom_pinned.audience = aud.clone();
        caps.push(custom_pinned);

        let mut custom_internal = make_cap_entry("custom.internal_op", "h-internal");
        custom_internal.descriptor.flags.gateway_internal = true;
        custom_internal.descriptor.flags.pin_static_core = true;
        custom_internal.is_static_core = true;
        custom_internal.owner_signed = true;
        custom_internal.audience = aud;
        caps.push(custom_internal);

        let budget = ToolSelectionBudget {
            max_static_core: 4,
            k_proc: 2,
        };
        let selected = select_tools_for_context(
            &["announce".to_owned(), "internal_op".to_owned()],
            &[],
            &caps,
            &[],
            &scope,
            Time::from_millis(1_000),
            budget,
        );

        assert!(
            selected
                .static_core
                .iter()
                .any(|c| c.id.as_str() == "z.custom.announce"),
            "any capability with pin_static_core=true must survive static_core truncation: {:?}",
            selected.static_core
        );
        assert!(
            !selected
                .static_core
                .iter()
                .chain(selected.dynamic_caps.iter())
                .any(|c| c.id.as_str() == "custom.internal_op"),
            "any capability with gateway_internal=true must never be disclosed to the model"
        );
    }

    #[test]
    fn core_state_body_capabilities_pins_static_core_from_flag_not_literal_id() {
        use crate::state::CoreState;
        use monoharness_protocol::{BodyId, BodyStatus};

        let mut state = CoreState::default();
        let body_state = monoharness_protocol::BodyState {
            protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
            body_id: BodyId::new("body-custom"),
            status: BodyStatus::Ready,
            capabilities: vec![
                CapabilityDescriptor {
                    id: CapabilityId::new("custom.announce"),
                    description: "Custom communicative capability".to_owned(),
                    places: vec![PlaceId::new("mx:room:1")],
                    flags: CapabilityFlags {
                        communicative: true,
                        identity_changing: false,
                        irreversible: false,
                        pin_static_core: true,
                        gateway_internal: false,
                        ..CapabilityFlags::default()
                    },
                    typical_latency_ms: 50,
                    capability_schema_hash: CapabilitySchemaHash::new("h-custom"),
                    sensed_effect: None,
                    parameters: None,
                },
                CapabilityDescriptor {
                    id: CapabilityId::new("chat.speak"),
                    description: "Unflagged literal chat.speak".to_owned(),
                    places: vec![PlaceId::new("mx:room:1")],
                    flags: CapabilityFlags {
                        communicative: true,
                        identity_changing: false,
                        irreversible: false,
                        pin_static_core: false,
                        gateway_internal: false,
                        ..CapabilityFlags::default()
                    },
                    typical_latency_ms: 50,
                    capability_schema_hash: CapabilitySchemaHash::new("h-unflagged"),
                    sensed_effect: None,
                    parameters: None,
                },
            ],
            timestamp_ms: Time::from_millis(500),
        };
        let record = crate::event::EventRecord::new_root(
            crate::event::EventKind::BodyState,
            Time::from_millis(500),
            ActorId::new("body-custom"),
            PlaceId::new("mx:room:1"),
            Audience::default(),
            monoharness_protocol::OriginActor::new(ActorId::new("body-custom")),
            monoharness_protocol::Taint::Trusted,
            crate::event::NumericFeatures::default(),
            monoharness_protocol::OpaquePayload::default(),
            Vec::new(),
            Some(crate::event::EventDetail::BodyCapabilities {
                body_id: body_state.body_id,
                status: body_state.status,
                capabilities: body_state.capabilities,
            }),
        );
        state.apply_event(&record);

        let custom_entry = state
            .capability_catalog
            .get(&CapabilityId::new("custom.announce"))
            .expect("custom.announce registered");
        assert!(custom_entry.is_static_core);
        assert!(custom_entry.owner_signed);

        let unflagged_entry = state
            .capability_catalog
            .get(&CapabilityId::new("chat.speak"))
            .expect("unflagged chat.speak registered");
        assert!(
            !unflagged_entry.is_static_core,
            "Core must not pin by literal 'chat.speak' string when pin_static_core=false"
        );
    }

    #[test]
    fn segments_from_event_and_recalled_carry_origin_place() {
        let soul = ActorId::new("soul");
        let rec = crate::event::EventRecord::new_root(
            crate::event::EventKind::Percept,
            Time::from_millis(1000),
            ActorId::new("per_owner"),
            PlaceId::new("wa:dm:123"),
            Audience::new([ActorId::new("per_owner"), soul.clone()]),
            monoharness_protocol::OriginActor::new(ActorId::new("per_owner")),
            monoharness_protocol::Taint::Trusted,
            crate::event::NumericFeatures::default(),
            monoharness_protocol::OpaquePayload::from_bytes(b"kopi tubruk"),
            Vec::new(),
            None,
        );
        let seg = segment_from_event(
            ContextSlotKind::Trigger,
            &rec,
            &soul,
            Some(MemoryBasis::Observed),
            false,
            "trigger",
        );
        assert_eq!(seg.place, Some(PlaceId::new("wa:dm:123")));

        let recalled = RecalledItem {
            event_id: EventId::new(6),
            place: PlaceId::new("cli:terminal"),
            actor: ActorId::new("per_owner"),
            origin_actor: monoharness_protocol::OriginActor::new(ActorId::new("per_owner")),
            taint: monoharness_protocol::Taint::Trusted,
            audience: Audience::new([ActorId::new("per_owner"), soul.clone()]),
            timestamp_ms: Time::from_millis(500),
            basis: MemoryBasis::Observed,
            recollected: false,
            is_current: true,
            superseded_by: None,
            source_ids: vec![EventId::new(6)],
            attachments: Vec::new(),
            base_level_b: 0.5,
            cosine: 0.9,
            importance: 0.5,
            map_score: 0.0,
            total_score: 0.7,
            familiarity: 0.6,
            context_match: crate::recall::ContextMatchTag::FamiliarOnly,
        };
        let rec_seg = segment_from_recalled(&recalled, &soul);
        assert_eq!(rec_seg.place, Some(PlaceId::new("cli:terminal")));
    }
}
