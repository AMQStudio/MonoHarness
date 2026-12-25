//! Hybrid memory recall (`vector top-40 ∪ text top-20 ∪ bounded SR map`),
//! pre-Step-5 `VisibleScope` projection (`R-33`), `w_B = 0` neutral ranking (`A-01`),
//! and query partitioning by `(embed_model_ver, dim_d, prompt_regime_id)`.

use std::collections::{BTreeMap, BTreeSet};

use monoharness_protocol::{
    ActorId, AttachmentHandle, Audience, EmbeddingTag, EventId, OriginActor, PlaceId,
    TaggedEmbedding, Taint, Time, VisibleScope,
};
use serde::{Deserialize, Serialize};

use crate::CoreError;
use crate::activation::{ActivationTrace, DEFAULT_PETROV_D, sigmoid};
use crate::config::CoreConfig;
use crate::event::{EventDetail, EventKind, EventRecord};
use crate::gate::cosine_similarity;
use crate::ports::Store;
use crate::recall::importance::ImportanceInputs;
use crate::recall::recollection::{
    ContextMatchTag, MemoryBasis, MemoryEntry, RecollectionConstraint, SourceEventFact,
    classify_context_match, evaluate_familiarity, verify_recollection,
};
use crate::state::CoreState;

const RECALL_WEIGHT_RECENCY: f64 = 0.08;
const RECALL_WEIGHT_CONTEXT: f64 = 0.50;
const RECALL_WEIGHT_RRF: f64 = 0.35;
const RECALL_WEIGHT_IMPORTANCE: f64 = 0.12;
const RRF_K: f64 = 60.0;
const RANK_TIE_EPS: f64 = 1e-12;

/// Wake-context ranking bonuses (`long-running-recall-context-ranking`): bounded so context
/// breaks near-ties among visible items but never overrides strong cosine evidence (weight 0.50).
/// Applied only when `RecallQuery.wake_place` is present; otherwise `total_score` is baseline.
const WAKE_CONTEXT_EXACT_BONUS: f64 = 0.15;
const WAKE_CONTEXT_PARTIAL_PLACE_BONUS: f64 = 0.06;
const WAKE_CONTEXT_PARTIAL_PEOPLE_BONUS: f64 = 0.04;
const WAKE_CONTEXT_PARTIAL_TIME_BONUS: f64 = 0.02;

/// Default vector candidate retrieval limit (`design.md` §7).
pub const DEFAULT_VECTOR_TOP_K: usize = 40;

/// Default text candidate retrieval limit (`design.md` §7).
pub const DEFAULT_TEXT_TOP_K: usize = 20;

/// Temporal visibility mode for [`run_recall`] (`RD-Forget`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecallTimeMode {
    #[default]
    CurrentOnly,
    IncludeSuperseded,
}

/// The talk at hand, and with a private one all private talks: whoever tells the assistant a name
/// in one app expects it to be known in the next. Every group is a talk of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerbatimFrom {
    place: PlaceId,
    private: bool,
    /// How the names of places begin that are groups also when only one person is in them.
    group_prefixes: Vec<String>,
}

impl VerbatimFrom {
    #[must_use]
    pub fn talk_at(place: PlaceId, audience: &Audience, group_prefixes: &[String]) -> Self {
        let mut from = Self {
            place,
            private: false,
            group_prefixes: group_prefixes.to_vec(),
        };
        from.private = from.is_private(&from.place, audience);
        from
    }

    fn is_private(&self, place: &PlaceId, audience: &Audience) -> bool {
        let place = place.as_str();
        audience.members.len() <= 2 && !self.group_prefixes.iter().any(|p| place.starts_with(p))
    }

    fn has(&self, place: &PlaceId, audience: &Audience) -> bool {
        place == &self.place || (self.private && self.is_private(place, audience))
    }
}

/// Query specification for [`run_recall`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecallQuery {
    pub query_event_id: Option<EventId>,
    pub query_embeddings: Vec<TaggedEmbedding>,
    /// Optional partition key `(embed_model_ver, dim_d, prompt_regime_id)` enforced across
    /// both vector and store-reported text candidate sets (`5.4`).
    pub partition_tag: Option<EmbeddingTag>,
    pub visible_scope: VisibleScope,
    pub wake_place: Option<PlaceId>,
    pub wake_people: Vec<ActorId>,
    pub seed_concepts: Vec<String>,
    pub recollection_constraint: Option<RecollectionConstraint>,
    pub limit: usize,
    pub record_uses: bool,
    pub hop_budget_override: Option<usize>,
    /// Temporal visibility mode controlling whether superseded memories are returned (`RD-Forget`).
    #[serde(default)]
    pub time_mode: RecallTimeMode,
    /// Optional explicit text query (e.g. from incoming message or task brief + title).
    #[serde(default)]
    pub query_text: Option<String>,
    /// Optional post-`VisibleScope` origin place filter.
    #[serde(default)]
    pub place_filter: Option<PlaceId>,
    /// Optional post-`VisibleScope` inclusive timestamp window `(after_ms, before_ms)`.
    #[serde(default)]
    pub time_range_filter: Option<(Time, Time)>,
    /// When set, only these talks give their messages word for word; the others give their
    /// summaries. A message of another group reads like a part of the talk at hand.
    #[serde(default)]
    pub verbatim: Option<VerbatimFrom>,
}

impl RecallQuery {
    /// Creates a minimal [`RecallQuery`] scoped to `visible_scope`.
    ///
    /// Defaults to [`RecallTimeMode::IncludeSuperseded`] for backward compatibility with existing
    /// history-inspecting callers; live chat wakes use [`Self::current_only`] (`RD-Forget`).
    #[must_use]
    pub fn new(visible_scope: VisibleScope) -> Self {
        Self {
            query_event_id: None,
            query_embeddings: Vec::new(),
            partition_tag: None,
            visible_scope,
            wake_place: None,
            wake_people: Vec::new(),
            seed_concepts: Vec::new(),
            recollection_constraint: None,
            limit: 10,
            record_uses: false,
            hop_budget_override: None,
            time_mode: RecallTimeMode::IncludeSuperseded,
            query_text: None,
            place_filter: None,
            time_range_filter: None,
            verbatim: None,
        }
    }

    /// Whether this query may show `entry` at all.
    fn may_show(&self, entry: &MemoryEntry, now_ms: Time) -> bool {
        !entry.erased
            && (entry.is_gist
                || self
                    .verbatim
                    .as_ref()
                    .is_none_or(|from| from.has(&entry.place, &entry.audience)))
            && self.visible_scope.allows_in(
                Some(&entry.place),
                &entry.audience,
                Some(entry.event_id),
                now_ms,
            )
    }
}

/// One visible recalled item carrying full provenance, dual-process `F`/`R`, and blind handles (`R-37`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecalledItem {
    pub event_id: EventId,
    pub source_ids: Vec<EventId>,
    pub timestamp_ms: Time,
    pub place: PlaceId,
    pub actor: ActorId,
    pub origin_actor: OriginActor,
    pub basis: MemoryBasis,
    pub taint: Taint,
    pub audience: Audience,
    pub attachments: Vec<AttachmentHandle>,
    pub base_level_b: f64,
    pub cosine: f64,
    pub importance: f64,
    pub map_score: f64,
    pub total_score: f64,
    pub familiarity: f64,
    pub recollected: bool,
    pub context_match: ContextMatchTag,
    pub superseded_by: Option<EventId>,
    pub is_current: bool,
}

/// Result of [`run_recall`]; contains strictly post-`VisibleScope` visible items (`Δ_NI = 0`)
/// and separates surfaced `recalled_event_ids` from downstream `cited_event_ids`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RecallResult {
    pub items: Vec<RecalledItem>,
    pub used_event_ids: Vec<EventId>,
    /// All visible event IDs surfaced by this recall pass.
    #[serde(default)]
    pub recalled_event_ids: Vec<EventId>,
    /// Subset of `recalled_event_ids` explicitly cited in reasoning/acts.
    #[serde(default)]
    pub cited_event_ids: Vec<EventId>,
}

/// Separates surfaced `recalled_ids` into `(recalled_only, cited_from_recalled)` preserving order.
#[must_use]
pub fn partition_recalled_and_cited(
    recalled_ids: &[EventId],
    cited_ids: &[EventId],
) -> (Vec<EventId>, Vec<EventId>) {
    let cited_set: BTreeSet<EventId> = cited_ids.iter().copied().collect();
    let mut recalled_only = Vec::new();
    let mut cited_from_recalled = Vec::new();
    for &id in recalled_ids {
        if cited_set.contains(&id) {
            if !cited_from_recalled.contains(&id) {
                cited_from_recalled.push(id);
            }
        } else if !recalled_only.contains(&id) {
            recalled_only.push(id);
        }
    }
    (recalled_only, cited_from_recalled)
}

/// The widest text fetch is this many times the limit. Widening stops there even when fewer than
/// `limit` visible hits were found, so a query whose matches are mostly hidden cannot make one
/// recall scan the whole text index.
const MAX_TEXT_FETCH_FACTOR: usize = 16;

/// The best `limit` BM25 text candidates the query's scope may see. `fetch(n)` returns the
/// store's best `n` matches; hidden matches never use up the limit, so the result does not depend
/// on items the asker may not see. The fetch widens (x4) until `limit` visible hits are found, the
/// store has no more matches, or the fetch reaches `MAX_TEXT_FETCH_FACTOR` times the limit; then
/// it returns the visible hits found so far.
fn visible_text_hits<S: Store>(
    store: &S,
    state: &CoreState,
    query: &RecallQuery,
    now_ms: Time,
    limit: usize,
    fetch: impl Fn(usize) -> Result<Vec<(EventId, f64)>, crate::StoreError>,
) -> Result<Vec<(EventId, f64)>, CoreError> {
    let max_want = limit.saturating_mul(MAX_TEXT_FETCH_FACTOR);
    let mut want = limit;
    loop {
        let hits = fetch(want)?;
        let exhausted = hits.len() < want;
        let mut visible = Vec::with_capacity(limit);
        for (eid, score) in hits {
            let seen = resolve_memory_entry(store, state, eid)?
                .is_some_and(|entry| query.may_show(&entry, now_ms));
            if seen {
                visible.push((eid, score));
                if visible.len() == limit {
                    return Ok(visible);
                }
            }
        }
        if exhausted || want >= max_want {
            return Ok(visible);
        }
        want = want.saturating_mul(4).min(max_want);
    }
}

/// Executes hybrid memory recall strictly through the [`Store`] port and `CoreState` projections,
/// enforcing pre-Step-5 `VisibleScope` projection BEFORE FOK, ranking, top-k, or use recording.
pub fn run_recall<S: Store>(
    store: &S,
    state: &CoreState,
    query: &RecallQuery,
    now_ms: Time,
    config: &CoreConfig,
) -> Result<RecallResult, CoreError> {
    let active_tag = query
        .partition_tag
        .as_ref()
        .or_else(|| query.query_embeddings.first().map(|e| &e.tag));

    let vec_limit = config.recall_vector_top_k.max(1);
    let text_limit = config.recall_text_top_k.max(1);

    let visible_ids: Option<Vec<EventId>> = if state.memory_entries.is_empty() {
        None
    } else {
        let mut ids = Vec::new();
        for (&eid, entry) in &state.memory_entries {
            if Some(eid) == query.query_event_id {
                continue;
            }
            if query.time_mode == RecallTimeMode::CurrentOnly && entry.superseded_by.is_some() {
                continue;
            }
            if query.may_show(entry, now_ms) {
                ids.push(eid);
            }
        }
        Some(ids)
    };

    let mut candidate_ids: BTreeSet<EventId> = BTreeSet::new();
    let mut store_cosines: BTreeMap<EventId, f64> = BTreeMap::new();
    let mut store_vec_hit_count = 0usize;

    // 1. Vector candidates (top-40 per partitioned tag, traversal-filtered by `live ∩ visible`).
    for q_emb in &query.query_embeddings {
        if let Some(req_tag) = active_tag
            && &q_emb.tag != req_tag
        {
            continue;
        }
        let vec_hits = store.candidates_by_vector_visible(
            &q_emb.tag,
            &q_emb.values,
            vec_limit,
            visible_ids.as_deref(),
        )?;
        store_vec_hit_count += vec_hits.len();
        for (eid, score) in vec_hits {
            if Some(eid) == query.query_event_id {
                continue;
            }
            candidate_ids.insert(eid);
            let sf = f64::from(score);
            if sf.is_finite() {
                store_cosines
                    .entry(eid)
                    .and_modify(|prev| *prev = prev.max(sf))
                    .or_insert(sf);
            }
        }
    }

    // 2. Text candidates (top-20 BM25-ranked, partitioned by active_tag where the store reports it,
    //    plus explicit model-authored text queries when provided).
    let mut store_bm25_scores: BTreeMap<EventId, f64> = BTreeMap::new();
    let explicit_query_str = query
        .query_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            if query.seed_concepts.is_empty() {
                None
            } else {
                Some(query.seed_concepts.join(" "))
            }
        });
    if let Some(ref q_text) = explicit_query_str {
        let text_hits = visible_text_hits(store, state, query, now_ms, text_limit, |want| {
            store.candidates_by_query_text(q_text, query.query_event_id, want)
        })?;
        for (eid, bm25_score) in text_hits {
            if Some(eid) == query.query_event_id {
                continue;
            }
            candidate_ids.insert(eid);
            if bm25_score.is_finite() {
                store_bm25_scores
                    .entry(eid)
                    .and_modify(|prev| *prev = prev.min(bm25_score))
                    .or_insert(bm25_score);
            }
        }
    } else if let Some(q_id) = query.query_event_id {
        let text_hits = visible_text_hits(store, state, query, now_ms, text_limit, |want| {
            store.candidates_by_text_partitioned_scored(q_id, active_tag, want)
        })?;
        for (eid, bm25_score) in text_hits {
            if eid != q_id {
                candidate_ids.insert(eid);
                if bm25_score.is_finite() {
                    store_bm25_scores
                        .entry(eid)
                        .and_modify(|prev| *prev = prev.min(bm25_score))
                        .or_insert(bm25_score);
                }
            }
        }
    }

    // Bounded in-memory fallback ONLY when the store returned zero vector candidates
    // (e.g. a mock Store without a vector index or in-memory test fixtures), never
    // bypassing `recall_vector_top_k` when store vectors are populated.
    if let Some(vis) = visible_ids.as_deref()
        && !vis.is_empty()
    {
        if !query.query_embeddings.is_empty() && store_vec_hit_count == 0 {
            let mut scored_fallback: Vec<(EventId, f64)> = Vec::new();
            for &eid in vis {
                let Some(entry) = state.memory_entries.get(&eid) else {
                    continue;
                };
                let mut best: Option<f64> = None;
                for q_emb in &query.query_embeddings {
                    if let Some(req_tag) = active_tag
                        && &q_emb.tag != req_tag
                    {
                        continue;
                    }
                    for c_emb in &entry.embeddings {
                        if c_emb.tag == q_emb.tag
                            && let Some(sim) = cosine_similarity(&q_emb.values, &c_emb.values)
                        {
                            best = Some(best.map_or(sim, |prev| prev.max(sim)));
                        }
                    }
                }
                if let Some(sim) = best {
                    scored_fallback.push((eid, sim));
                }
            }
            let cmp_fb = |a: &(EventId, f64), b: &(EventId, f64)| {
                b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0))
            };
            if scored_fallback.len() > vec_limit {
                scored_fallback.select_nth_unstable_by(vec_limit - 1, cmp_fb);
                scored_fallback.truncate(vec_limit);
            }
            for (eid, _) in scored_fallback {
                candidate_ids.insert(eid);
            }
        }
        if candidate_ids.is_empty() && query.query_embeddings.is_empty() {
            let mut q_tokens: BTreeSet<String> = explicit_query_str
                .as_deref()
                .map(|s| {
                    s.split(|c: char| !c.is_alphanumeric())
                        .filter(|t| t.len() >= 2)
                        .map(str::to_lowercase)
                        .collect()
                })
                .unwrap_or_default();
            if q_tokens.is_empty()
                && let Some(qid) = query.query_event_id
                && let Some(qe) = state.memory_entries.get(&qid)
            {
                for c in &qe.concepts {
                    let lc = c.to_lowercase();
                    if lc.len() >= 2 {
                        q_tokens.insert(lc);
                    }
                }
            }
            let cap = vec_limit.max(query.limit.max(1));
            let mut scored_fallback: Vec<(EventId, f64)> = vis
                .iter()
                .filter_map(|eid| {
                    if Some(*eid) == query.query_event_id {
                        return None;
                    }
                    let e = state.memory_entries.get(eid)?;
                    if e.erased
                        || (query.time_mode == RecallTimeMode::CurrentOnly
                            && e.superseded_by.is_some())
                    {
                        return None;
                    }
                    if let Some(ref pf) = query.place_filter
                        && &e.place != pf
                    {
                        return None;
                    }
                    if let Some((after, before)) = query.time_range_filter
                        && (e.timestamp_ms < after || e.timestamp_ms > before)
                    {
                        return None;
                    }
                    let lex_hits = if q_tokens.is_empty() {
                        0usize
                    } else {
                        e.concepts
                            .iter()
                            .filter(|c| q_tokens.contains(&c.to_lowercase()))
                            .count()
                    };
                    let score =
                        (lex_hits as f64) * 2.0 + e.activation.base_level(now_ms, DEFAULT_PETROV_D);
                    Some((*eid, score))
                })
                .collect();
            let cmp_fb = |a: &(EventId, f64), b: &(EventId, f64)| {
                b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0))
            };
            if scored_fallback.len() > cap {
                scored_fallback.select_nth_unstable_by(cap - 1, cmp_fb);
                scored_fallback.truncate(cap);
            }
            for (eid, _) in scored_fallback {
                candidate_ids.insert(eid);
            }
        }
    }

    // 4. PRE-STEP-5 VisibleScope projection BEFORE any FOK, activation, ranking, or use-count update.
    let mut visible_entries: Vec<MemoryEntry> = Vec::new();
    for eid in candidate_ids {
        let Some(entry) = resolve_memory_entry(store, state, eid)? else {
            continue;
        };
        if !query.may_show(&entry, now_ms) {
            continue;
        }
        // RD-Forget temporal visibility filter runs strictly AFTER VisibleScope projection.
        if query.time_mode == RecallTimeMode::CurrentOnly && entry.superseded_by.is_some() {
            continue;
        }
        if let Some(ref pf) = query.place_filter
            && &entry.place != pf
        {
            continue;
        }
        if let Some((after, before)) = query.time_range_filter
            && (entry.timestamp_ms < after || entry.timestamp_ms > before)
        {
            continue;
        }
        visible_entries.push(entry);
    }

    // 5. Rank strictly visible candidates using bounded Petrov recency + cosine + RRF(vec, BM25)
    //    + importance + wake-context bonus. Ranks are computed strictly over visible entries (Δ_NI = 0)
    //    using tie-preserving competition ranking.
    let d = DEFAULT_PETROV_D;

    let mut visible_cosines: Vec<Option<f64>> = Vec::with_capacity(visible_entries.len());
    let mut vec_rank_inputs: Vec<(EventId, f64)> = Vec::new();
    let mut bm25_rank_inputs: Vec<(EventId, f64)> = Vec::new();
    for entry in &visible_entries {
        // Partition-isolated cosine computation: never mix vectors across incompatible tags.
        let mut best_cos: Option<f64> = store_cosines.get(&entry.event_id).copied();
        for q_emb in &query.query_embeddings {
            if let Some(req_tag) = active_tag
                && &q_emb.tag != req_tag
            {
                continue;
            }
            for c_emb in &entry.embeddings {
                if c_emb.tag == q_emb.tag
                    && let Some(sim) = cosine_similarity(&q_emb.values, &c_emb.values)
                {
                    best_cos = Some(best_cos.map_or(sim, |prev| prev.max(sim)));
                }
            }
        }
        visible_cosines.push(best_cos);
        if let Some(c) = best_cos {
            vec_rank_inputs.push((entry.event_id, c));
        }
        if let Some(&bm25) = store_bm25_scores.get(&entry.event_id) {
            bm25_rank_inputs.push((entry.event_id, bm25));
        }
    }

    vec_rank_inputs.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let vec_ranks = competition_ranks(&vec_rank_inputs);

    bm25_rank_inputs.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let bm25_ranks = competition_ranks(&bm25_rank_inputs);

    let max_rrf = 2.0 / (RRF_K + 1.0);
    let mut ranked: Vec<RecalledItem> = Vec::with_capacity(visible_entries.len());
    for (entry, best_cos) in visible_entries.iter().zip(visible_cosines) {
        let cos_val = best_cos.unwrap_or(0.0);

        let b_val = entry.activation.base_level(now_ms, d);
        let bounded_recency = sigmoid(b_val);
        let imp_val = entry.importance_score();
        let r_map = 0.0_f64;

        let rrf_vec = vec_ranks
            .get(&entry.event_id)
            .map_or(0.0, |&r| 1.0 / (RRF_K + r as f64));
        let rrf_bm25 = bm25_ranks
            .get(&entry.event_id)
            .map_or(0.0, |&r| 1.0 / (RRF_K + r as f64));
        let rrf_norm = (rrf_vec + rrf_bm25) / max_rrf;

        let recollected =
            verify_recollection(entry, query.recollection_constraint.as_ref(), |src_id| {
                resolve_source_fact(store, state, src_id)
            });
        let context_match = classify_context_match(
            entry,
            recollected,
            query.wake_place.as_ref(),
            &query.wake_people,
            now_ms,
            24.0,
        );
        let wake_term = wake_context_term(query, context_match);
        let total_score = RECALL_WEIGHT_RECENCY * bounded_recency
            + RECALL_WEIGHT_CONTEXT * cos_val
            + RECALL_WEIGHT_RRF * rrf_norm
            + RECALL_WEIGHT_IMPORTANCE * imp_val
            + wake_term;

        let familiarity = evaluate_familiarity(total_score, best_cos);

        let is_current = entry.superseded_by.is_none();

        ranked.push(RecalledItem {
            event_id: entry.event_id,
            source_ids: if entry.source_ids.is_empty() {
                vec![entry.event_id]
            } else {
                entry.source_ids.clone()
            },
            timestamp_ms: entry.timestamp_ms,
            place: entry.place.clone(),
            actor: entry.actor.clone(),
            origin_actor: entry.origin_actor.clone(),
            basis: entry.basis,
            taint: entry.taint,
            audience: entry.audience.clone(),
            attachments: entry.attachments.clone(),
            base_level_b: b_val,
            cosine: cos_val,
            importance: imp_val,
            map_score: r_map,
            total_score,
            familiarity,
            recollected,
            context_match,
            superseded_by: entry.superseded_by,
            is_current,
        });
    }

    let cmp_ranked = |a: &RecalledItem, b: &RecalledItem| {
        b.is_current
            .cmp(&a.is_current)
            .then_with(|| b.total_score.total_cmp(&a.total_score))
            .then_with(|| a.event_id.cmp(&b.event_id))
    };
    if query.limit == 0 {
        ranked.clear();
    } else {
        if ranked.len() > query.limit {
            ranked.select_nth_unstable_by(query.limit - 1, cmp_ranked);
            ranked.truncate(query.limit);
        }
        ranked.sort_by(cmp_ranked);
    }

    let used_event_ids: Vec<EventId> = ranked.iter().map(|item| item.event_id).collect();
    let recalled_event_ids = used_event_ids.clone();
    Ok(RecallResult {
        items: ranked,
        used_event_ids,
        recalled_event_ids,
        cited_event_ids: Vec::new(),
    })
}

/// Assigns 1-based tie-preserving competition ranks from pre-sorted `(EventId, score)` pairs.
fn competition_ranks(sorted: &[(EventId, f64)]) -> BTreeMap<EventId, usize> {
    let mut ranks = BTreeMap::new();
    let mut current_rank = 1_usize;
    let mut prev_score: Option<f64> = None;
    for (idx, &(eid, score)) in sorted.iter().enumerate() {
        if let Some(prev) = prev_score
            && (score - prev).abs() > RANK_TIE_EPS
        {
            current_rank = idx + 1;
        }
        ranks.insert(eid, current_rank);
        prev_score = Some(score);
    }
    ranks
}

/// Bounded wake-context term for `total_score`, computed only from the already-visible
/// entry's [`ContextMatchTag`] against the wake signals. Zero when no wake place is set
/// (explicit-recall baseline) and for `Remote`/`FamiliarOnly` (unrecollected) items.
fn wake_context_term(query: &RecallQuery, tag: ContextMatchTag) -> f64 {
    if query.wake_place.is_none() {
        return 0.0;
    }
    match tag {
        ContextMatchTag::Exact => WAKE_CONTEXT_EXACT_BONUS,
        ContextMatchTag::Partial {
            matched_place,
            matched_people,
            matched_time,
        } => {
            let mut term = 0.0;
            if matched_place {
                term += WAKE_CONTEXT_PARTIAL_PLACE_BONUS;
            }
            if matched_people {
                term += WAKE_CONTEXT_PARTIAL_PEOPLE_BONUS;
            }
            if matched_time {
                term += WAKE_CONTEXT_PARTIAL_TIME_BONUS;
            }
            term
        }
        ContextMatchTag::Remote | ContextMatchTag::FamiliarOnly => 0.0,
    }
}

fn resolve_memory_entry<S: Store>(
    store: &S,
    state: &CoreState,
    event_id: EventId,
) -> Result<Option<MemoryEntry>, CoreError> {
    if let Some(entry) = state.memory_entries.get(&event_id) {
        return Ok(Some(entry.clone()));
    }
    let Some(rec) = store.get(event_id)? else {
        return Ok(None);
    };
    Ok(memory_entry_from_record(&rec, state))
}

fn resolve_source_fact<S: Store>(
    store: &S,
    state: &CoreState,
    event_id: EventId,
) -> Option<SourceEventFact> {
    if let Some(entry) = state.memory_entries.get(&event_id) {
        return Some(SourceEventFact {
            event_id: entry.event_id,
            actor: entry.actor.clone(),
            audience: entry.audience.clone(),
            place: entry.place.clone(),
            timestamp_ms: entry.timestamp_ms,
            erased: entry.erased,
        });
    }
    let rec = store.get(event_id).ok()??;
    Some(SourceEventFact {
        event_id: rec.id,
        actor: rec.actor,
        audience: rec.audience,
        place: rec.place,
        timestamp_ms: rec.timestamp_ms,
        erased: false,
    })
}

pub(crate) fn memory_entry_from_record(
    rec: &EventRecord,
    state: &CoreState,
) -> Option<MemoryEntry> {
    if rec.kind != EventKind::Percept && rec.kind != EventKind::Thought {
        return None;
    }
    let embeddings = match &rec.detail {
        Some(EventDetail::PerceptMeta { embeddings, .. }) => embeddings.clone(),
        _ => Vec::new(),
    };
    let mut trace = ActivationTrace::default();
    trace.record(rec.timestamp_ms);
    let basis = if rec.actor == state.soul_actor_id {
        MemoryBasis::SelfCaused
    } else if rec.taint == Taint::Trusted {
        MemoryBasis::Observed
    } else {
        MemoryBasis::Told
    };
    Some(MemoryEntry {
        event_id: rec.id,
        source_ids: vec![rec.id],
        is_gist: false,
        timestamp_ms: rec.timestamp_ms,
        place: rec.place.clone(),
        actor: rec.actor.clone(),
        origin_actor: rec.origin_actor.clone(),
        basis,
        taint: rec.taint,
        audience: rec.audience.clone(),
        attachments: rec.attachments.clone(),
        activation: trace,
        importance: ImportanceInputs::default(),
        embeddings,
        concepts: Vec::new(),
        superseded_by: None,
        erased: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemStore;
    use monoharness_protocol::EmbeddingTag;

    fn make_entry(id: u64, aud: &[&str], emb_val: f32) -> MemoryEntry {
        let mut trace = ActivationTrace::default();
        trace.record(Time::from_millis(1_000));
        MemoryEntry {
            event_id: EventId::new(id),
            source_ids: vec![EventId::new(id)],
            is_gist: false,
            timestamp_ms: Time::from_millis(1_000),
            place: PlaceId::new("room:main"),
            actor: ActorId::new(aud[0]),
            origin_actor: OriginActor::new(ActorId::new(aud[0])),
            basis: MemoryBasis::Observed,
            taint: Taint::Trusted,
            audience: Audience::new(aud.iter().map(|s| ActorId::new(*s))),
            attachments: Vec::new(),
            activation: trace,
            importance: ImportanceInputs::default(),
            embeddings: vec![TaggedEmbedding {
                tag: EmbeddingTag {
                    embed_model_ver: "gemma2".to_owned(),
                    dim_d: 256,
                    prompt_regime_id: "default".to_owned(),
                },
                values: vec![emb_val; 256],
            }],
            concepts: Vec::new(),
            superseded_by: None,
            erased: false,
        }
    }

    #[test]
    fn recall_time_mode_controls_superseded_visibility_and_separates_recalled_vs_cited() {
        let store = MemStore::new();
        let mut state = CoreState::new();
        let mut old_entry = make_entry(10, &["alice", "soul"], 0.8);
        old_entry.superseded_by = Some(EventId::new(11));
        state.upsert_memory_entry(old_entry);
        state.upsert_memory_entry(make_entry(11, &["alice", "soul"], 0.8));
        // Private superseded entry outside alice's scope must never interfere.
        let mut priv_entry = make_entry(99, &["bob_private", "soul"], 0.8);
        priv_entry.superseded_by = Some(EventId::new(100));
        state.upsert_memory_entry(priv_entry);

        let scope = VisibleScope::new(
            Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
            Some(PlaceId::new("room:main")),
        );
        let emb = vec![TaggedEmbedding {
            tag: EmbeddingTag {
                embed_model_ver: "gemma2".to_owned(),
                dim_d: 256,
                prompt_regime_id: "default".to_owned(),
            },
            values: vec![0.8; 256],
        }];
        let now = Time::from_millis(5_000);
        let cfg = CoreConfig::default();

        // CurrentOnly excludes superseded entry 10.
        let mut q_curr = RecallQuery::new(scope.clone());
        q_curr.time_mode = RecallTimeMode::CurrentOnly;
        assert_eq!(q_curr.time_mode, RecallTimeMode::CurrentOnly);
        assert_eq!(RecallTimeMode::default(), RecallTimeMode::CurrentOnly);
        q_curr.query_embeddings = emb.clone();
        let res_curr = run_recall(&store, &state, &q_curr, now, &cfg).unwrap();
        assert_eq!(res_curr.recalled_event_ids, vec![EventId::new(11)]);
        assert!(res_curr.cited_event_ids.is_empty());
        assert_eq!(res_curr.items.len(), 1);
        assert!(res_curr.items[0].is_current);

        // IncludeSuperseded returns both 11 (current) and 10 (is_current = false), strictly post-VisibleScope.
        let mut q_all = RecallQuery::new(scope);
        q_all.time_mode = RecallTimeMode::IncludeSuperseded;
        q_all.query_embeddings = emb;
        let res_all = run_recall(&store, &state, &q_all, now, &cfg).unwrap();
        assert_eq!(
            res_all.recalled_event_ids,
            vec![EventId::new(11), EventId::new(10)]
        );
        assert!(res_all.items[0].is_current);
        assert!(!res_all.items[1].is_current);
        assert_eq!(res_all.items[1].superseded_by, Some(EventId::new(11)));
        assert!(res_all.items.iter().all(|i| i.event_id != EventId::new(99)));

        // Recalled vs cited tracking filters strictly to recalled_event_ids.
        let (recalled_only, cited_from_recalled) = partition_recalled_and_cited(
            &res_all.recalled_event_ids,
            &[EventId::new(11), EventId::new(999)],
        );
        assert_eq!(cited_from_recalled, vec![EventId::new(11)]);
        assert_eq!(recalled_only, vec![EventId::new(10)]);
        let (_, cited_curr) =
            partition_recalled_and_cited(&res_curr.recalled_event_ids, &[EventId::new(10)]);
        assert!(cited_curr.is_empty());
    }

    #[test]
    fn bounded_topk_selection_matches_full_sort_parity_including_ties() {
        let store = MemStore::new();
        let mut state = CoreState::new();
        let tag = EmbeddingTag {
            embed_model_ver: "gemma2".to_owned(),
            dim_d: 256,
            prompt_regime_id: "default".to_owned(),
        };
        let scope = VisibleScope::new(
            Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
            Some(PlaceId::new("room:main")),
        );

        // Create 200 visible entries with deliberate ties in cosine/base_level and mixed is_current.
        for idx in 1..=200_u64 {
            // Group into buckets of 5 so ties in total_score occur frequently.
            let bucket = (idx - 1) / 5;
            let emb_val = 0.1 + (bucket as f32) * 0.02;
            let mut entry = make_entry(idx, &["alice", "soul"], emb_val);
            let mut tr = ActivationTrace::default();
            tr.record(Time::from_millis(1_000 + bucket * 100));
            entry.activation = tr;
            if idx % 4 == 0 {
                entry.superseded_by = Some(EventId::new(idx + 1_000));
            }
            state.upsert_memory_entry(entry);
        }

        let mut base_query = RecallQuery::new(scope);
        base_query.time_mode = RecallTimeMode::IncludeSuperseded;
        base_query.query_embeddings = vec![TaggedEmbedding {
            tag,
            values: vec![0.5; 256],
        }];
        let now = Time::from_millis(50_000);
        let cfg = CoreConfig {
            recall_vector_top_k: 250,
            ..CoreConfig::default()
        };

        // Full reference ordering across all 200 items.
        let mut full_q = base_query.clone();
        full_q.limit = 250;
        let full_res = run_recall(&store, &state, &full_q, now, &cfg).unwrap();
        assert_eq!(full_res.items.len(), 200);

        let mut reference = full_res.items.clone();
        reference.sort_by(|a, b| {
            b.is_current
                .cmp(&a.is_current)
                .then_with(|| b.total_score.total_cmp(&a.total_score))
                .then_with(|| a.event_id.cmp(&b.event_id))
        });
        assert_eq!(full_res.items, reference);

        for limit in [0_usize, 1, 7, 40, 200, 250] {
            let mut q = base_query.clone();
            q.limit = limit;
            let got = run_recall(&store, &state, &q, now, &cfg).unwrap();
            let expected: Vec<RecalledItem> = reference.iter().take(limit).cloned().collect();
            assert_eq!(
                got.items, expected,
                "bounded top-k mismatch at limit={limit}"
            );
        }
    }

    #[test]
    fn store_backed_recall_respects_vector_top_k_without_scanning_all_memory_entries() {
        use crate::ports::SnapshotCheckpoint;
        use std::cell::Cell;

        struct CountingStore {
            inner: MemStore,
            visible_vec_calls: Cell<usize>,
            last_vec_limit: Cell<usize>,
        }
        impl Store for CountingStore {
            fn append(&mut self, record: EventRecord) -> Result<EventId, crate::StoreError> {
                self.inner.append(record)
            }
            fn read_in_order(
                &self,
                after: Option<EventId>,
                limit: usize,
            ) -> Result<Vec<EventRecord>, crate::StoreError> {
                self.inner.read_in_order(after, limit)
            }
            fn read_after_seq(
                &self,
                after: Option<crate::LogSeq>,
                limit: usize,
            ) -> Result<Vec<EventRecord>, crate::StoreError> {
                self.inner.read_after_seq(after, limit)
            }
            fn get(&self, id: EventId) -> Result<Option<EventRecord>, crate::StoreError> {
                self.inner.get(id)
            }
            fn snapshot(
                &mut self,
                checkpoint: SnapshotCheckpoint,
            ) -> Result<(), crate::StoreError> {
                self.inner.snapshot(checkpoint)
            }
            fn latest_checkpoint(&self) -> Result<Option<SnapshotCheckpoint>, crate::StoreError> {
                self.inner.latest_checkpoint()
            }
            fn candidates_by_vector(
                &self,
                tag: &EmbeddingTag,
                query_vector: &[f32],
                limit: usize,
            ) -> Result<Vec<(EventId, f32)>, crate::StoreError> {
                self.inner.candidates_by_vector(tag, query_vector, limit)
            }
            fn candidates_by_vector_visible(
                &self,
                tag: &EmbeddingTag,
                query_vector: &[f32],
                limit: usize,
                allowed_ids: Option<&[EventId]>,
            ) -> Result<Vec<(EventId, f32)>, crate::StoreError> {
                self.visible_vec_calls.set(self.visible_vec_calls.get() + 1);
                self.last_vec_limit.set(limit);
                self.inner
                    .candidates_by_vector_visible(tag, query_vector, limit, allowed_ids)
            }
            fn candidates_by_text(
                &self,
                query_event_id: EventId,
                limit: usize,
            ) -> Result<Vec<EventId>, crate::StoreError> {
                self.inner.candidates_by_text(query_event_id, limit)
            }
            fn release_vector(&mut self, event_id: EventId) -> Result<(), crate::StoreError> {
                self.inner.release_vector(event_id)
            }
        }

        let mut store = CountingStore {
            inner: MemStore::new(),
            visible_vec_calls: Cell::new(0),
            last_vec_limit: Cell::new(0),
        };
        let mut state = CoreState::new();
        let tag = EmbeddingTag {
            embed_model_ver: "gemma2".to_owned(),
            dim_d: 256,
            prompt_regime_id: "default".to_owned(),
        };
        let aud = Audience::new([ActorId::new("alice"), ActorId::new("soul")]);

        for idx in 1..=1_000_u64 {
            let mut vals = vec![0.0_f32; 256];
            vals[0] = 0.5 + (idx as f32) * 0.0001;
            vals[1] = 0.5;
            let emb = TaggedEmbedding {
                tag: tag.clone(),
                values: vals,
            };
            let rec = EventRecord::new_root(
                EventKind::Percept,
                Time::from_millis(1_000 + idx),
                ActorId::new("alice"),
                PlaceId::new("room:main"),
                aud.clone(),
                OriginActor::new(ActorId::new("alice")),
                Taint::Trusted,
                Default::default(),
                monoharness_protocol::OpaquePayload::from_bytes(
                    format!("memory-{idx}").into_bytes(),
                ),
                Vec::new(),
                Some(EventDetail::PerceptMeta {
                    addressees: Vec::new(),
                    named: Vec::new(),
                    reply_to: None,
                    correlation_id: None,
                    embeddings: vec![emb.clone()],
                    is_dyadic_chat: true,
                    answered: 0.0,
                    channel: None,
                    peer_expertise_margin: None,
                    history_start: None,
                }),
            );
            let eid = store.append(rec).unwrap();
            let mut tr = ActivationTrace::default();
            tr.record(Time::from_millis(1_000 + idx));
            state.upsert_memory_entry(MemoryEntry {
                event_id: eid,
                source_ids: vec![eid],
                is_gist: false,
                timestamp_ms: Time::from_millis(1_000 + idx),
                place: PlaceId::new("room:main"),
                actor: ActorId::new("alice"),
                origin_actor: OriginActor::new(ActorId::new("alice")),
                basis: MemoryBasis::Observed,
                taint: Taint::Trusted,
                audience: aud.clone(),
                attachments: Vec::new(),
                activation: tr,
                importance: ImportanceInputs::default(),
                embeddings: vec![emb],
                concepts: Vec::new(),
                superseded_by: None,
                erased: false,
            });
        }

        let scope = VisibleScope::new(aud, Some(PlaceId::new("room:main")));
        let mut query = RecallQuery::new(scope);
        let mut q_vals = vec![0.0_f32; 256];
        q_vals[0] = 1.0;
        query.query_embeddings = vec![TaggedEmbedding {
            tag,
            values: q_vals,
        }];
        query.limit = 100;

        let cfg = CoreConfig {
            recall_vector_top_k: 40,
            ..CoreConfig::default()
        };
        let res = run_recall(&store, &state, &query, Time::from_millis(5_000), &cfg).unwrap();
        assert_eq!(store.visible_vec_calls.get(), 1);
        assert_eq!(store.last_vec_limit.get(), 40);
        assert_eq!(
            res.items.len(),
            40,
            "recall must respect recall_vector_top_k=40 instead of returning all 100"
        );
    }

    fn wake_entry_at(id: u64, place: &str) -> MemoryEntry {
        let mut entry = make_entry(id, &["alice", "soul"], 0.8);
        entry.place = PlaceId::new(place);
        entry
    }

    fn wake_context_query() -> RecallQuery {
        let scope = VisibleScope::new(
            Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
            Some(PlaceId::new("room:main")),
        );
        let mut query = RecallQuery::new(scope);
        query.query_embeddings = vec![TaggedEmbedding {
            tag: EmbeddingTag {
                embed_model_ver: "gemma2".to_owned(),
                dim_d: 256,
                prompt_regime_id: "default".to_owned(),
            },
            values: vec![0.8; 256],
        }];
        query.wake_place = Some(PlaceId::new("room:main"));
        query.wake_people = vec![ActorId::new("alice")];
        query.limit = 10;
        query
    }

    #[test]
    fn a_group_gives_its_summaries_and_not_its_messages_to_other_talks() {
        let store = MemStore::new();
        let mut state = CoreState::new();
        for (id, place) in [
            (20, "app:one"),
            (21, "app:two"),
            (22, "group:a"),
            (23, "group:b"),
        ] {
            state.upsert_memory_entry(wake_entry_at(id, place));
        }
        let mut summary = wake_entry_at(24, "group:b");
        summary.is_gist = true;
        state.upsert_memory_entry(summary);
        let shown = |from: Option<&str>| {
            let mut query = wake_context_query();
            let audience = Audience::new([ActorId::new("alice"), ActorId::new("soul")]);
            let groups = ["group:".to_owned()];
            query.verbatim =
                from.map(|at| VerbatimFrom::talk_at(PlaceId::new(at), &audience, &groups));
            let now = Time::from_millis(5_000);
            let res = run_recall(&store, &state, &query, now, &CoreConfig::default()).unwrap();
            let mut ids: Vec<u64> = res.items.iter().map(|i| i.event_id.as_u64()).collect();
            ids.sort_unstable();
            ids
        };
        assert_eq!(shown(None), [20, 21, 22, 23, 24]);
        assert_eq!(shown(Some("app:one")), [20, 21, 24]);
        assert_eq!(shown(Some("group:a")), [22, 24]);
    }

    #[test]
    fn wake_context_bonus_lifts_same_place_on_equal_scores() {
        let store = MemStore::new();
        let mut state = CoreState::new();
        state.upsert_memory_entry(wake_entry_at(20, "room:other"));
        state.upsert_memory_entry(wake_entry_at(21, "room:main"));
        let res = run_recall(
            &store,
            &state,
            &wake_context_query(),
            Time::from_millis(5_000),
            &CoreConfig::default(),
        )
        .unwrap();
        assert_eq!(
            res.recalled_event_ids,
            vec![EventId::new(21), EventId::new(20)]
        );
        assert_eq!(res.items[0].context_match, ContextMatchTag::Exact);
        assert_eq!(
            res.items[1].context_match,
            ContextMatchTag::Partial {
                matched_place: false,
                matched_people: true,
                matched_time: true,
            }
        );
        assert!(res.items[0].total_score > res.items[1].total_score);
        assert_eq!(res.items[0].source_ids, vec![EventId::new(21)]);
    }

    #[test]
    fn no_wake_place_preserves_baseline_ordering() {
        let store = MemStore::new();
        let mut state = CoreState::new();
        state.upsert_memory_entry(wake_entry_at(20, "room:other"));
        state.upsert_memory_entry(wake_entry_at(21, "room:main"));
        let mut query = wake_context_query();
        query.wake_place = None;
        query.wake_people = Vec::new();
        let res = run_recall(
            &store,
            &state,
            &query,
            Time::from_millis(5_000),
            &CoreConfig::default(),
        )
        .unwrap();
        assert_eq!(
            res.recalled_event_ids,
            vec![EventId::new(20), EventId::new(21)]
        );
        assert_eq!(res.items[0].total_score, res.items[1].total_score);
    }

    #[test]
    fn context_bonus_never_admits_invisible_audience() {
        let store = MemStore::new();
        let mut with_private = CoreState::new();
        with_private.upsert_memory_entry(wake_entry_at(20, "room:other"));
        with_private.upsert_memory_entry(wake_entry_at(21, "room:main"));
        let mut private = make_entry(99, &["bob_private", "soul"], 0.8);
        private.place = PlaceId::new("room:main");
        with_private.upsert_memory_entry(private);
        let mut without_private = CoreState::new();
        without_private.upsert_memory_entry(wake_entry_at(20, "room:other"));
        without_private.upsert_memory_entry(wake_entry_at(21, "room:main"));
        let query = wake_context_query();
        let cfg = CoreConfig::default();
        let now = Time::from_millis(5_000);
        let res_with = run_recall(&store, &with_private, &query, now, &cfg).unwrap();
        let res_without = run_recall(&store, &without_private, &query, now, &cfg).unwrap();
        assert!(
            res_with
                .items
                .iter()
                .all(|i| i.event_id != EventId::new(99))
        );
        assert_eq!(res_with.recalled_event_ids, res_without.recalled_event_ids);
        assert_eq!(
            res_with.recalled_event_ids,
            vec![EventId::new(21), EventId::new(20)]
        );
    }

    #[test]
    fn equal_totals_keep_event_id_tiebreak() {
        let store = MemStore::new();
        let mut state = CoreState::new();
        state.upsert_memory_entry(wake_entry_at(30, "room:main"));
        state.upsert_memory_entry(wake_entry_at(31, "room:main"));
        let res = run_recall(
            &store,
            &state,
            &wake_context_query(),
            Time::from_millis(5_000),
            &CoreConfig::default(),
        )
        .unwrap();
        assert_eq!(
            res.recalled_event_ids,
            vec![EventId::new(30), EventId::new(31)]
        );
        assert_eq!(res.items[0].total_score, res.items[1].total_score);
        assert_eq!(res.items[0].context_match, ContextMatchTag::Exact);
        assert_eq!(res.items[1].context_match, ContextMatchTag::Exact);
    }

    #[test]
    fn old_high_cosine_memory_outranks_recent_low_cosine_greeting() {
        let store = MemStore::new();
        let mut state = CoreState::new();
        let tag = EmbeddingTag {
            embed_model_ver: "gemma2".to_owned(),
            dim_d: 256,
            prompt_regime_id: "default".to_owned(),
        };

        // 5-month-old May match (cos = 1.0) vs 1-minute-old October greeting (cos = 0.15)
        // in the exact wake place/people.
        let now_oct = Time::from_millis(150 * 86_400_000);
        let may_ts = Time::from_millis(1_000);
        let greeting_ts = Time::from_millis(now_oct.as_millis() - 60_000);

        let mut may_trace = ActivationTrace::default();
        may_trace.record(may_ts);
        let mut may_vec = vec![0.0_f32; 256];
        may_vec[0] = 1.0;

        let mut greet_trace = ActivationTrace::default();
        greet_trace.record(greeting_ts);
        let mut greet_vec = vec![0.0_f32; 256];
        greet_vec[0] = 0.15;
        greet_vec[1] = (1.0_f32 - 0.15_f32 * 0.15_f32).sqrt();

        let aud = Audience::new([ActorId::new("alice"), ActorId::new("soul")]);
        state.upsert_memory_entry(MemoryEntry {
            event_id: EventId::new(10),
            source_ids: vec![EventId::new(10)],
            is_gist: false,
            timestamp_ms: may_ts,
            place: PlaceId::new("room:main"),
            actor: ActorId::new("alice"),
            origin_actor: OriginActor::new(ActorId::new("alice")),
            basis: MemoryBasis::Observed,
            taint: Taint::Trusted,
            audience: aud.clone(),
            attachments: Vec::new(),
            activation: may_trace,
            importance: ImportanceInputs::default(),
            embeddings: vec![TaggedEmbedding {
                tag: tag.clone(),
                values: may_vec,
            }],
            concepts: Vec::new(),
            superseded_by: None,
            erased: false,
        });
        state.upsert_memory_entry(MemoryEntry {
            event_id: EventId::new(900),
            source_ids: vec![EventId::new(900)],
            is_gist: false,
            timestamp_ms: greeting_ts,
            place: PlaceId::new("room:main"),
            actor: ActorId::new("alice"),
            origin_actor: OriginActor::new(ActorId::new("alice")),
            basis: MemoryBasis::Observed,
            taint: Taint::Trusted,
            audience: aud.clone(),
            attachments: Vec::new(),
            activation: greet_trace,
            importance: ImportanceInputs::default(),
            embeddings: vec![TaggedEmbedding {
                tag: tag.clone(),
                values: greet_vec,
            }],
            concepts: Vec::new(),
            superseded_by: None,
            erased: false,
        });

        let mut q_vec = vec![0.0_f32; 256];
        q_vec[0] = 1.0;
        let mut query = RecallQuery::new(VisibleScope::new(aud, Some(PlaceId::new("room:main"))));
        query.query_embeddings = vec![TaggedEmbedding { tag, values: q_vec }];
        query.wake_place = Some(PlaceId::new("room:main"));
        query.wake_people = vec![ActorId::new("alice")];

        let res = run_recall(&store, &state, &query, now_oct, &CoreConfig::default()).unwrap();
        assert_eq!(
            res.recalled_event_ids,
            vec![EventId::new(10), EventId::new(900)],
            "5-month-old perfect cosine match must outrank 1-minute-old low-cosine greeting"
        );
        assert!(res.items[0].total_score > res.items[1].total_score);
    }

    #[test]
    fn rrf_combines_bm25_and_vector_ranks_with_strict_non_interference() {
        let mut store = MemStore::new();
        let mut state = CoreState::new();
        let tag = EmbeddingTag {
            embed_model_ver: "gemma2".to_owned(),
            dim_d: 4,
            prompt_regime_id: "default".to_owned(),
        };
        let aud = Audience::new([ActorId::new("alice"), ActorId::new("soul")]);
        let priv_aud = Audience::new([ActorId::new("bob_private"), ActorId::new("soul")]);

        // id_vec_only: slightly higher vector cosine (0.82), no lexical match.
        // id_hybrid: good vector cosine (0.78) AND strong BM25 match ("ceramic pottery kiln").
        let cases = [
            (
                1_u64,
                "talking about weather and coffee",
                [0.82, 0.57, 0.0, 0.0],
                &aud,
            ),
            (
                2_u64,
                "ceramic pottery kiln glaze workshop",
                [0.78, 0.625, 0.0, 0.0],
                &aud,
            ),
            (
                3_u64,
                "ceramic pottery kiln private secret",
                [0.99, 0.14, 0.0, 0.0],
                &priv_aud,
            ),
        ];

        for (id_num, text, vec, item_aud) in cases {
            let emb = TaggedEmbedding {
                tag: tag.clone(),
                values: vec.to_vec(),
            };
            let rec = EventRecord::new_root(
                EventKind::Percept,
                Time::from_millis(1_000 + id_num),
                ActorId::new("alice"),
                PlaceId::new("room:main"),
                (*item_aud).clone(),
                OriginActor::new(ActorId::new("alice")),
                Taint::Trusted,
                Default::default(),
                monoharness_protocol::OpaquePayload::from_bytes(text.as_bytes()),
                Vec::new(),
                Some(EventDetail::PerceptMeta {
                    addressees: Vec::new(),
                    named: Vec::new(),
                    reply_to: None,
                    correlation_id: None,
                    embeddings: vec![emb.clone()],
                    is_dyadic_chat: true,
                    answered: 0.0,
                    channel: None,
                    peer_expertise_margin: None,
                    history_start: None,
                }),
            );
            let eid = store.append(rec).unwrap();
            store.insert_vector(eid, emb.clone());
            let mut tr = ActivationTrace::default();
            tr.record(Time::from_millis(1_000));
            state.upsert_memory_entry(MemoryEntry {
                event_id: eid,
                source_ids: vec![eid],
                is_gist: false,
                timestamp_ms: Time::from_millis(1_000),
                place: PlaceId::new("room:main"),
                actor: ActorId::new("alice"),
                origin_actor: OriginActor::new(ActorId::new("alice")),
                basis: MemoryBasis::Observed,
                taint: Taint::Trusted,
                audience: (*item_aud).clone(),
                attachments: Vec::new(),
                activation: tr,
                importance: ImportanceInputs::default(),
                embeddings: vec![emb],
                concepts: Vec::new(),
                superseded_by: None,
                erased: false,
            });
        }

        let mut q = RecallQuery::new(VisibleScope::new(aud, Some(PlaceId::new("room:main"))));
        q.query_embeddings = vec![TaggedEmbedding {
            tag,
            values: vec![1.0, 0.0, 0.0, 0.0],
        }];
        q.query_text = Some("ceramic pottery kiln".to_owned());

        let res = run_recall(
            &store,
            &state,
            &q,
            Time::from_millis(5_000),
            &CoreConfig::default(),
        )
        .unwrap();
        assert_eq!(
            res.recalled_event_ids,
            vec![EventId::new(2), EventId::new(1)],
            "BM25+vector dual-match must outrank slightly higher vector-only match, and private #3 must be excluded"
        );
    }

    /// Text candidates are filtered by visibility before the top-k cut: items another audience
    /// owns must not fill the BM25 slots and push a visible match out (recall results must not
    /// depend on data the asker may not see).
    #[test]
    fn hidden_text_matches_do_not_crowd_out_a_visible_match() {
        let mut store = MemStore::new();
        let mut state = CoreState::new();
        let aud = Audience::new([ActorId::new("alice"), ActorId::new("soul")]);
        let priv_aud = Audience::new([ActorId::new("bob_private"), ActorId::new("soul")]);
        let mut items: Vec<(&str, &Audience)> =
            vec![("ceramic pottery kiln glaze private note", &priv_aud); 6];
        items.push(("ceramic class on tuesday", &aud));

        let mut visible_id = None;
        for (idx, (text, item_aud)) in items.into_iter().enumerate() {
            let ts = Time::from_millis(1_000 + idx as u64);
            let rec = EventRecord::new_root(
                EventKind::Percept,
                ts,
                ActorId::new("alice"),
                PlaceId::new("room:main"),
                item_aud.clone(),
                OriginActor::new(ActorId::new("alice")),
                Taint::Trusted,
                Default::default(),
                monoharness_protocol::OpaquePayload::from_bytes(text.as_bytes()),
                Vec::new(),
                None,
            );
            let eid = store.append(rec).unwrap();
            if item_aud == &aud {
                visible_id = Some(eid);
            }
            let mut entry = make_entry(eid.as_u64(), &["alice", "soul"], 0.0);
            entry.audience = item_aud.clone();
            entry.embeddings = Vec::new();
            state.upsert_memory_entry(entry);
        }

        let mut q = RecallQuery::new(VisibleScope::new(aud, Some(PlaceId::new("room:main"))));
        q.query_text = Some("ceramic pottery kiln".to_owned());
        let cfg = CoreConfig {
            recall_text_top_k: 3,
            ..CoreConfig::default()
        };
        let res = run_recall(&store, &state, &q, Time::from_millis(5_000), &cfg).unwrap();
        assert_eq!(
            res.recalled_event_ids,
            vec![visible_id.expect("visible item")],
            "the visible match must be recalled even when hidden items match better"
        );
    }

    /// The widening text fetch stops at `MAX_TEXT_FETCH_FACTOR` times the limit: when every match
    /// is hidden, recall returns what it found instead of scanning the whole index.
    #[test]
    fn text_fetch_widening_stops_at_the_cap() {
        let store = MemStore::new();
        let state = CoreState::new();
        let aud = Audience::new([ActorId::new("alice"), ActorId::new("soul")]);
        let q = RecallQuery::new(VisibleScope::new(aud, Some(PlaceId::new("room:main"))));
        let asked = std::cell::RefCell::new(Vec::new());
        let hits = visible_text_hits(&store, &state, &q, Time::from_millis(5_000), 3, |want| {
            asked.borrow_mut().push(want);
            // An index that always has more matches, none of them visible to the asker.
            Ok((0..want)
                .map(|i| (EventId::new(10_000 + i as u64), 1.0))
                .collect())
        })
        .unwrap();
        assert!(hits.is_empty());
        let asked = asked.into_inner();
        assert_eq!(
            asked,
            vec![3, 12, 48],
            "fetch widens x4 and stops at 16x the limit"
        );
    }
}
