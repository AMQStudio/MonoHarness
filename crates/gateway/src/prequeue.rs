//! Pre-queue `EmbeddingGemma 2` (`256d` MRL, `8K` ctx) enrichment and hybrid
//! BM25 + `256d` `Tool RAG` (`R-38`) capability indexing (`4.5`).

use crate::sync_util::{UnpoisonedMutexExt, UnpoisonedRwLockExt};
use core::fmt;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use monoharness_core::CapabilityCatalogEntry;
use monoharness_protocol::{
    Audience, BodyId, CapabilityDescriptor, CapabilityId, CapabilitySchemaHash, EmbeddingTag,
    ModalitySlot, Percept, TaggedEmbedding, Time,
};
use monoharness_reason::{
    EMBEDDING_GEMMA_2_CTX_TOKENS, EMBEDDING_GEMMA_2_VER, EmbedError, EmbedInput, Embedder,
    EmbeddingGemma2Backend, EmbeddingGemma2Config, EmbeddingGemma2Embedder, HashEmbedder,
    LOCAL_GEMMA, LocalGemma, OpenAiEmbedConfig, OpenAiEmbedder, ProviderSecrets, TaskPrefix,
    default_mime_for_modality,
};

use crate::attachments::AttachmentStore;
use crate::clock::{Clock, run_with_clock_timeout};
use crate::config::{EmbedBackendKind, EmbedConfig};
use crate::logging::{DiagnosticSink, LogLevel};

/// Errors constructing a pre-queue [`Embedder`] from Gateway configuration and secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbedInitError {
    pub detail: String,
}

impl fmt::Display for EmbedInitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "embedder initialization failed: {}", self.detail)
    }
}

impl std::error::Error for EmbedInitError {}

impl From<EmbedError> for EmbedInitError {
    fn from(err: EmbedError) -> Self {
        Self {
            detail: err.to_string(),
        }
    }
}

/// Guard ensuring any underlying blocking HTTP client inside an [`Embedder`] is never
/// dropped directly on a Tokio async worker thread.
struct EmbedderSlot(Option<Arc<dyn Embedder>>);

impl Drop for EmbedderSlot {
    fn drop(&mut self) {
        if let Some(emb) = self.0.take()
            && tokio::runtime::Handle::try_current().is_ok()
        {
            std::thread::spawn(move || drop(emb));
        }
    }
}

fn effective_gemma2_model_ver(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "hash-blake3-v1" {
        EMBEDDING_GEMMA_2_VER.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// The model in this process. It gives vectors once its files are loaded.
#[must_use]
pub(crate) fn local_gemma(e: &EmbedConfig) -> Arc<LocalGemma> {
    let folder = (e.model_path.clone()).unwrap_or_else(crate::gemma_files::default_gemma_dir);
    Arc::new(LocalGemma::new(folder))
}

/// Builds the configured pre-queue [`Embedder`] from `[embed]` and [`ProviderSecrets`].
pub fn build_embedder_from_config(
    e: &EmbedConfig,
    secrets: &ProviderSecrets,
) -> Result<Arc<dyn Embedder>, EmbedInitError> {
    match e.backend {
        EmbedBackendKind::EmbeddingGemma2 => Ok(local_gemma(e)),
        EmbedBackendKind::Hash => Ok(Arc::new(HashEmbedder::with_model_ver(
            &e.model_ver,
            e.dim_d,
        ))),
        EmbedBackendKind::EmbeddingGemma2Http => {
            let endpoint = e
                .endpoint_url
                .clone()
                .or_else(|| secrets.embed_endpoint.clone())
                .ok_or_else(|| EmbedInitError {
                    detail: "embeddinggemma2_http requires embed.endpoint_url or MONOHARNESS_EMBED_ENDPOINT"
                        .to_owned(),
                })?;
            let cfg = EmbeddingGemma2Config {
                embed_model_ver: effective_gemma2_model_ver(&e.model_ver),
                dim_d: e.dim_d,
                max_context_tokens: EMBEDDING_GEMMA_2_CTX_TOKENS,
                backend: EmbeddingGemma2Backend::SidecarHttp {
                    endpoint_url: endpoint,
                    model_path: e.model_path.clone(),
                    timeout_ms: e.timeout_ms.max(1),
                },
            };
            Ok(Arc::new(EmbeddingGemma2Embedder::new(cfg)?))
        }
        EmbedBackendKind::EmbeddingGemma2Stdio => {
            let program = e.program.clone().ok_or_else(|| EmbedInitError {
                detail: "embeddinggemma2_stdio requires embed.program".to_owned(),
            })?;
            let cfg = EmbeddingGemma2Config {
                embed_model_ver: effective_gemma2_model_ver(&e.model_ver),
                dim_d: e.dim_d,
                max_context_tokens: EMBEDDING_GEMMA_2_CTX_TOKENS,
                backend: EmbeddingGemma2Backend::SidecarStdio {
                    program,
                    args: e.args.clone(),
                    model_path: e.model_path.clone(),
                    timeout_ms: e.timeout_ms.max(1),
                },
            };
            Ok(Arc::new(EmbeddingGemma2Embedder::new(cfg)?))
        }
        EmbedBackendKind::EmbeddingGemma2Remote => {
            let endpoint = e
                .endpoint_url
                .clone()
                .or_else(|| secrets.embed_endpoint.clone())
                .ok_or_else(|| EmbedInitError {
                    detail: "embeddinggemma2_remote requires embed.endpoint_url or secrets embed_endpoint"
                        .to_owned(),
                })?;
            let remote_model = e
                .remote_model
                .clone()
                .unwrap_or_else(|| e.model_ver.clone());
            let cfg = EmbeddingGemma2Config {
                embed_model_ver: effective_gemma2_model_ver(&e.model_ver),
                dim_d: e.dim_d,
                max_context_tokens: EMBEDDING_GEMMA_2_CTX_TOKENS,
                backend: EmbeddingGemma2Backend::RemoteOpenAi {
                    endpoint_url: endpoint,
                    model: remote_model,
                    api_key: secrets.embed_api_key.clone(),
                    timeout_ms: e.timeout_ms.max(1),
                },
            };
            Ok(Arc::new(EmbeddingGemma2Embedder::new(cfg)?))
        }
        EmbedBackendKind::OpenAiCompatible => {
            let endpoint = e
                .endpoint_url
                .clone()
                .or_else(|| secrets.embed_endpoint.clone())
                .ok_or_else(|| EmbedInitError {
                    detail: "openai_compatible embedder requires embed_endpoint".to_owned(),
                })?;
            let remote_model = e
                .remote_model
                .clone()
                .unwrap_or_else(|| e.model_ver.clone());
            let mut cfg = OpenAiEmbedConfig::new(
                endpoint,
                remote_model,
                e.dim_d,
                secrets.embed_api_key.clone(),
            );
            cfg.embed_model_ver = e.model_ver.clone();
            cfg.timeout_ms = e.timeout_ms.max(1);
            Ok(Arc::new(OpenAiEmbedder::new(cfg)?))
        }
    }
}

/// Async-safe wrapper running `reqwest::blocking::Client` construction on `spawn_blocking`.
pub async fn build_embedder_from_config_async(
    embed: &EmbedConfig,
    secrets: &ProviderSecrets,
) -> Result<Arc<dyn Embedder>, EmbedInitError> {
    if matches!(embed.backend, EmbedBackendKind::Hash) {
        return build_embedder_from_config(embed, secrets);
    }
    let cfg = embed.clone();
    let sec = secrets.clone();
    tokio::task::spawn_blocking(move || build_embedder_from_config(&cfg, &sec))
        .await
        .map_err(|e| EmbedInitError {
            detail: format!("embedder builder task panicked: {e}"),
        })?
}

/// Single capability match returned by [`ToolRagIndex::query`].
#[derive(Debug, Clone, PartialEq)]
pub struct ToolRagHit {
    pub body_id: BodyId,
    pub descriptor: CapabilityDescriptor,
    pub bm25_score: f64,
    pub vector_score: Option<f64>,
    pub hybrid_score: f64,
}

/// Result of querying [`ToolRagIndex`] (`R-38`), including BM25 fallback metadata and latency.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolRagQueryResult {
    pub hits: Vec<ToolRagHit>,
    pub used_vectors: bool,
    pub fallback_reason: Option<String>,
    pub catalog_size: usize,
    pub query_latency_us: u64,
}

#[derive(Debug, Clone)]
struct IndexedCapEntry {
    body_id: BodyId,
    descriptor: CapabilityDescriptor,
    doc_len: usize,
    embedding: Option<TaggedEmbedding>,
}

/// Hybrid BM25 + partitioned `256d` vector index over registered [`CapabilityDescriptor`]s
/// stamped with `capability_schema_hash` (`R-38`, `4.5`).
///
/// Scales cleanly across `50–200+` tools via an inverted BM25 term index and degrades
/// deterministically to pure lexical BM25 when embeddings are unavailable.
pub struct ToolRagIndex {
    embedder: Arc<EmbedderSlot>,
    diagnostics: DiagnosticSink,
    clock: Arc<dyn Clock>,
    entries: Vec<IndexedCapEntry>,
    /// Inverted index: lowercase token -> Vec<(entry_idx, term_freq)>.
    inverted: HashMap<String, Vec<(usize, u32)>>,
    avg_doc_len: f64,
    /// Cache keyed by `(CapabilityId, description, capability_schema_hash, embed_model_ver, dim_d)`
    /// so repeated `body/discover` syncs don't re-embed unchanged descriptors.
    embed_cache:
        HashMap<(CapabilityId, String, CapabilitySchemaHash, String, u32), TaggedEmbedding>,
    /// Vectors come after the fact, see [`PreQueueService::fill_vectors`].
    is_filled_later: bool,
}

impl fmt::Debug for ToolRagIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolRagIndex")
            .field("catalog_size", &self.entries.len())
            .field("vocab_size", &self.inverted.len())
            .finish()
    }
}

impl ToolRagIndex {
    /// Creates a new [`ToolRagIndex`] backed by `embedder`.
    #[must_use]
    pub fn new(
        embedder: Arc<dyn Embedder>,
        diagnostics: DiagnosticSink,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self::from_slot(Arc::new(EmbedderSlot(Some(embedder))), diagnostics, clock)
    }

    fn from_slot(
        embedder: Arc<EmbedderSlot>,
        diagnostics: DiagnosticSink,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            embedder,
            diagnostics,
            clock,
            entries: Vec::new(),
            inverted: HashMap::new(),
            avg_doc_len: 1.0,
            embed_cache: HashMap::new(),
            is_filled_later: false,
        }
    }

    /// Number of currently indexed capabilities across all connected bodies.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no capabilities are indexed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Indexes or replaces all capabilities owned by `body_id`, computing `t_d` embeddings
    /// when available and falling back cleanly to BM25-only indexing on embedder outage.
    pub fn index_capabilities(&mut self, body_id: &BodyId, capabilities: &[CapabilityDescriptor]) {
        self.entries.retain(|e| &e.body_id != body_id);

        let emb_ref = self.embedder.0.as_ref().expect("embedder present");
        let model_ver = emb_ref.model_ver().map(str::to_owned);
        let dim_d = emb_ref.dim_d();
        let mut outage_logged = false;

        for raw_desc in capabilities {
            let mut desc = raw_desc.clone();
            desc.places.sort();
            desc.places.dedup();

            let doc_text = capability_doc_text(&desc);
            let embedding = match (&model_ver, dim_d) {
                (Some(mv), Some(dim)) => {
                    let cache_key = (
                        desc.id.clone(),
                        doc_text.clone(),
                        desc.capability_schema_hash.clone(),
                        mv.clone(),
                        dim,
                    );
                    if let Some(cached) = self.embed_cache.get(&cache_key) {
                        Some(cached.clone())
                    } else if outage_logged || self.is_filled_later {
                        None
                    } else {
                        match emb_ref.embed(&EmbedInput::document(&doc_text)) {
                            Ok(Some(te)) => {
                                self.embed_cache.insert(cache_key, te.clone());
                                Some(te)
                            }
                            Ok(None) => None,
                            Err(err) => {
                                outage_logged = true;
                                self.diagnostics.log(
                                    self.clock.now(),
                                    LogLevel::Warn,
                                    "gateway.tool_rag",
                                    &format!(
                                        "capability '{}' embedding failed (falling back to BM25): {err}",
                                        desc.id
                                    ),
                                );
                                None
                            }
                        }
                    }
                }
                _ => None,
            };

            self.entries.push(IndexedCapEntry {
                body_id: body_id.clone(),
                descriptor: desc,
                doc_len: 0,
                embedding,
            });
        }

        self.rebuild_inverted_index();
    }

    /// Removes all capabilities belonging to `body_id`.
    pub fn remove_body_capabilities(&mut self, body_id: &BodyId) {
        let before = self.entries.len();
        self.entries.retain(|e| &e.body_id != body_id);
        if self.entries.len() != before {
            self.rebuild_inverted_index();
        }
    }

    fn rebuild_inverted_index(&mut self) {
        self.entries.sort_by(|a, b| {
            a.descriptor
                .id
                .cmp(&b.descriptor.id)
                .then_with(|| {
                    a.descriptor
                        .capability_schema_hash
                        .cmp(&b.descriptor.capability_schema_hash)
                })
                .then_with(|| a.body_id.cmp(&b.body_id))
        });

        self.inverted.clear();
        let mut total_len = 0usize;

        for (idx, entry) in self.entries.iter_mut().enumerate() {
            let doc_text = capability_doc_text(&entry.descriptor);
            let mut tf_map: BTreeMap<String, u32> = BTreeMap::new();
            let mut doc_len = 0usize;
            for tok in tokenize(&doc_text) {
                *tf_map.entry(tok).or_insert(0) += 1;
                doc_len += 1;
            }
            entry.doc_len = doc_len;
            total_len += doc_len;

            for (tok, tf) in tf_map {
                self.inverted.entry(tok).or_default().push((idx, tf));
            }
        }

        self.avg_doc_len = if self.entries.is_empty() {
            1.0
        } else {
            (total_len as f64 / self.entries.len() as f64).max(1.0)
        };
    }

    /// Queries the capability index using hybrid BM25 + partitioned `t_q -> t_d` cosine
    /// similarity, degrading deterministically to pure lexical BM25 on embedder outage.
    pub fn query(&self, query_text: &str, top_k: usize) -> ToolRagQueryResult {
        let started = Instant::now();
        let n_docs = self.entries.len();
        if n_docs == 0 || top_k == 0 {
            return ToolRagQueryResult {
                hits: Vec::new(),
                used_vectors: false,
                fallback_reason: None,
                catalog_size: n_docs,
                query_latency_us: started.elapsed().as_micros() as u64,
            };
        }

        // 1. Inverted-index BM25 scoring.
        let mut bm25_raw = vec![0.0_f64; n_docs];
        let query_tokens = unique_tokens(query_text);
        let k1 = 1.2_f64;
        let b = 0.75_f64;
        let n_f = n_docs as f64;

        for tok in &query_tokens {
            if let Some(postings) = self.inverted.get(tok) {
                let df = postings.len() as f64;
                let idf = ((n_f - df + 0.5) / (df + 0.5) + 1.0).ln().max(0.0);
                for &(idx, tf) in postings {
                    let dl = self.entries[idx].doc_len as f64;
                    let tf_f = f64::from(tf);
                    let denom = tf_f + k1 * (1.0 - b + b * (dl / self.avg_doc_len));
                    if denom > 0.0 {
                        bm25_raw[idx] += idf * (tf_f * (k1 + 1.0)) / denom;
                    }
                }
            }
        }

        // 2. Query embedding (`t_q`) with clean BM25 fallback on None or error.
        let emb_ref = self.embedder.0.as_ref().expect("embedder present");
        let (query_emb, fallback_reason) = match emb_ref.embed(&EmbedInput::query(query_text)) {
            Ok(Some(te)) => (Some(te), None),
            Ok(None) => (None, Some("none embedder active; using BM25".to_owned())),
            Err(err) => {
                let msg = format!("query embedding failed (falling back to BM25): {err}");
                self.diagnostics
                    .log(self.clock.now(), LogLevel::Warn, "gateway.tool_rag", &msg);
                (None, Some(msg))
            }
        };

        let mut any_vector_matched = false;
        let mut scored: Vec<(usize, f64, Option<f64>, f64)> = Vec::with_capacity(n_docs);

        for (idx, entry) in self.entries.iter().enumerate() {
            let bm25_s = bm25_raw[idx];
            let bm25_norm = if bm25_s > 0.0 {
                bm25_s / (bm25_s + 1.0)
            } else {
                0.0
            };

            let vec_s = match (&query_emb, &entry.embedding) {
                (Some(q), Some(d)) => asymmetric_q_to_d_cosine(q, d).map(f64::from),
                _ => None,
            };

            let hybrid = if let Some(vs) = vec_s {
                any_vector_matched = true;
                0.5 * bm25_norm + 0.5 * vs.max(0.0)
            } else {
                bm25_norm
            };
            scored.push((idx, bm25_s, vec_s, hybrid));
        }

        scored.sort_by(|a, b| {
            b.3.total_cmp(&a.3)
                .then_with(|| b.1.total_cmp(&a.1))
                .then_with(|| {
                    self.entries[a.0]
                        .descriptor
                        .id
                        .cmp(&self.entries[b.0].descriptor.id)
                })
                .then_with(|| {
                    self.entries[a.0]
                        .descriptor
                        .capability_schema_hash
                        .cmp(&self.entries[b.0].descriptor.capability_schema_hash)
                })
        });

        let hits = scored
            .into_iter()
            .take(top_k)
            .map(|(idx, bm25_score, vector_score, hybrid_score)| {
                let entry = &self.entries[idx];
                ToolRagHit {
                    body_id: entry.body_id.clone(),
                    descriptor: entry.descriptor.clone(),
                    bm25_score,
                    vector_score,
                    hybrid_score,
                }
            })
            .collect();

        ToolRagQueryResult {
            hits,
            used_vectors: any_vector_matched,
            fallback_reason: if any_vector_matched {
                None
            } else {
                fallback_reason.or_else(|| {
                    Some("no matching capability embedding partition; using BM25".to_owned())
                })
            },
            catalog_size: n_docs,
            query_latency_us: started.elapsed().as_micros() as u64,
        }
    }

    /// Exports indexed entries as [`CapabilityCatalogEntry`] items for Core's `Tool RAG`
    /// (`Core::register_capability_item`), stamped with `capability_schema_hash` and `t_d` vectors.
    ///
    /// Multiple bodies declaring the same capability ID (e.g. `chat.speak` across `body-tui` and
    /// `body-whatsapp`) are merged with unioned `places`. Gateway-internal capabilities
    /// (`flags.gateway_internal`) are excluded from LLM tool disclosure, and capabilities with
    /// `flags.pin_static_core` are pinned as signed static core so they are never crowded out of
    /// top-K dynamic disclosure.
    #[must_use]
    pub fn to_core_catalog(&self) -> Vec<CapabilityCatalogEntry> {
        let mut by_id: BTreeMap<CapabilityId, CapabilityCatalogEntry> = BTreeMap::new();
        for e in &self.entries {
            if e.descriptor.flags.gateway_internal
                || e.descriptor.id.as_str() == crate::waist2::CAPABILITY_APPROVAL_PROMPT
            {
                continue;
            }
            let pin_static = e.descriptor.flags.pin_static_core;
            match by_id.get_mut(&e.descriptor.id) {
                Some(existing) => {
                    existing
                        .descriptor
                        .places
                        .extend(e.descriptor.places.iter().cloned());
                    existing.descriptor.places.sort();
                    existing.descriptor.places.dedup();
                    existing.descriptor.flags =
                        existing.descriptor.flags.combined_with(e.descriptor.flags);
                    if existing.descriptor.description.trim().is_empty()
                        && !e.descriptor.description.trim().is_empty()
                    {
                        existing.descriptor.description = e.descriptor.description.clone();
                    }
                    if existing.embedding.is_none() && e.embedding.is_some() {
                        existing.embedding = e.embedding.clone();
                    }
                    existing.is_static_core |= pin_static;
                    existing.owner_signed |= pin_static;
                }
                None => {
                    by_id.insert(
                        e.descriptor.id.clone(),
                        CapabilityCatalogEntry {
                            descriptor: e.descriptor.clone(),
                            is_static_core: pin_static,
                            owner_signed: pin_static,
                            active: true,
                            audience: Audience::default(),
                            embedding: e.embedding.clone(),
                        },
                    );
                }
            }
        }
        by_id.into_values().collect()
    }
}

/// Outcome of enriching a single ingress [`Percept`] before enqueueing.
#[derive(Debug, Clone, PartialEq)]
pub struct PreQueueEnrichReport {
    pub embedded_tag: Option<EmbeddingTag>,
    pub dialogue_act_gap: Option<f32>,
    pub degraded_reason: Option<String>,
}

/// Pre-queue `EmbeddingGemma 2` + hybrid `Tool RAG` service (`4.5`).
///
/// Holds the `Embedder` outside the `ToolRagIndex` lock so concurrent percept enrichment
/// never contends with capability discovery, and enforces `timeout_ms` via `spawn_blocking`
/// + `Clock` without retry storms.
#[derive(Clone)]
pub struct PreQueueService {
    embedder: Arc<EmbedderSlot>,
    tool_rag: Arc<RwLock<ToolRagIndex>>,
    attachments: Option<Arc<Mutex<AttachmentStore>>>,
    diagnostics: DiagnosticSink,
    clock: Arc<dyn Clock>,
    timeout_ms: u64,
    local: Option<Arc<LocalGemma>>,
}

impl fmt::Debug for PreQueueService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreQueueService")
            .field("timeout_ms", &self.timeout_ms)
            .field("has_attachments", &self.attachments.is_some())
            .finish()
    }
}

impl PreQueueService {
    /// Creates a new [`PreQueueService`] wrapping `embedder` and bounded `timeout_ms`.
    #[must_use]
    pub fn new(
        embedder: Arc<dyn Embedder>,
        attachments: Option<Arc<Mutex<AttachmentStore>>>,
        diagnostics: DiagnosticSink,
        clock: Arc<dyn Clock>,
        timeout_ms: u64,
    ) -> Self {
        // It takes a moment for each text, and a plugin with many tools must not wait for that.
        let is_filled_later = embedder.backend_name() == LOCAL_GEMMA;
        let slot = Arc::new(EmbedderSlot(Some(embedder)));
        let mut tool_rag =
            ToolRagIndex::from_slot(Arc::clone(&slot), diagnostics.clone(), Arc::clone(&clock));
        tool_rag.is_filled_later = is_filled_later;
        Self {
            embedder: slot,
            tool_rag: Arc::new(RwLock::new(tool_rag)),
            attachments,
            diagnostics,
            clock,
            timeout_ms: timeout_ms.max(1),
            local: None,
        }
    }

    /// `local` is the embedder of this service when it is the model in this process.
    #[must_use]
    pub(crate) fn with_local(mut self, local: Option<Arc<LocalGemma>>) -> Self {
        self.local = local;
        self
    }

    /// The model that has to be fetched and loaded before there are vectors.
    pub(crate) fn local(&self) -> Option<&Arc<LocalGemma>> {
        self.local.as_ref()
    }

    /// The embedder itself, for whoever compares texts.
    #[must_use]
    pub fn embedder(&self) -> Arc<dyn Embedder> {
        Arc::clone(self.embedder.0.as_ref().expect("embedder present"))
    }

    /// Exports Core-compatible [`CapabilityCatalogEntry`] records stamped with
    /// `capability_schema_hash` and `t_d` embeddings.
    #[must_use]
    pub fn core_capability_catalog(&self) -> Vec<CapabilityCatalogEntry> {
        self.tool_rag
            .read_unpoisoned("tool_rag lock")
            .to_core_catalog()
    }

    /// Indexes capabilities for `body_id` in the `Tool RAG` index.
    pub fn index_capabilities(&self, body_id: &BodyId, capabilities: &[CapabilityDescriptor]) {
        self.tool_rag
            .write_unpoisoned("tool_rag lock")
            .index_capabilities(body_id, capabilities);
        self.fill_vectors();
    }

    /// Gives the indexed tools that have none yet their vectors, aside from everything else.
    pub(crate) fn fill_vectors(&self) {
        let (index, embedder) = (Arc::clone(&self.tool_rag), self.embedder());
        let is_filled_later = index.read_unpoisoned("tool_rag lock").is_filled_later;
        if !is_filled_later || embedder.model_ver().is_none() {
            return;
        }
        std::thread::spawn(move || {
            let missing: Vec<CapabilityDescriptor> =
                (index.read_unpoisoned("tool_rag lock").entries.iter())
                    .filter(|entry| entry.embedding.is_none())
                    .map(|entry| entry.descriptor.clone())
                    .collect();
            for tool in missing {
                let text = capability_doc_text(&tool);
                let Ok(Some(vector)) = embedder.embed(&EmbedInput::document(&text)) else {
                    return;
                };
                let key = (
                    tool.id.clone(),
                    text,
                    tool.capability_schema_hash.clone(),
                    vector.tag.embed_model_ver.clone(),
                    vector.tag.dim_d,
                );
                let mut index = index.write_unpoisoned("tool_rag lock");
                for entry in &mut index.entries {
                    if entry.descriptor.id == tool.id
                        && entry.descriptor.capability_schema_hash == tool.capability_schema_hash
                    {
                        entry.embedding = Some(vector.clone());
                    }
                }
                index.embed_cache.insert(key, vector);
            }
        });
    }

    /// Removes capabilities owned by `body_id` from the `Tool RAG` index.
    pub fn remove_body_capabilities(&self, body_id: &BodyId) {
        self.tool_rag
            .write_unpoisoned("tool_rag lock")
            .remove_body_capabilities(body_id);
    }

    /// Asynchronously enriches `percept` on `spawn_blocking` bounded strictly by `timeout_ms`
    /// (`run_with_clock_timeout`), never stalling ingress and never retrying on outage.
    pub async fn enrich_percept_async(&self, percept: &mut Percept) -> PreQueueEnrichReport {
        let emb_slot = Arc::clone(&self.embedder);
        let attachments = self.attachments.clone();
        let diagnostics = self.diagnostics.clone();
        let now = self.clock.now();
        let timeout_ms = self.timeout_ms;
        let mut work_percept = percept.clone();

        let join = tokio::task::spawn_blocking(move || {
            let emb_ref = emb_slot.0.as_ref().expect("embedder present");
            let report = enrich_percept_with_embedder(
                emb_ref.as_ref(),
                attachments.as_ref(),
                &diagnostics,
                now,
                &mut work_percept,
            );
            (work_percept, report)
        });

        match run_with_clock_timeout(self.clock.as_ref(), timeout_ms, join).await {
            Ok(Ok((enriched, report))) => {
                *percept = enriched;
                report
            }
            Ok(Err(join_err)) => {
                let reason = format!("pre-queue embedder worker panicked: {join_err}");
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Error,
                    "gateway.embedder",
                    &reason,
                );
                PreQueueEnrichReport {
                    embedded_tag: None,
                    dialogue_act_gap: percept.dialogue_act_gap,
                    degraded_reason: Some(reason),
                }
            }
            Err(_timed_out) => {
                let reason = format!(
                    "pre-queue embedder timed out after {timeout_ms}ms (continuing vector-less)"
                );
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.embedder",
                    &reason,
                );
                PreQueueEnrichReport {
                    embedded_tag: None,
                    dialogue_act_gap: percept.dialogue_act_gap,
                    degraded_reason: Some(reason),
                }
            }
        }
    }
}

fn enrich_percept_with_embedder(
    embedder: &dyn Embedder,
    attachments: Option<&Arc<Mutex<AttachmentStore>>>,
    diagnostics: &DiagnosticSink,
    now: Time,
    percept: &mut Percept,
) -> PreQueueEnrichReport {
    let mut degraded_reason: Option<String> = None;
    let mut embedded_tag: Option<EmbeddingTag> = None;

    // 1. Primary document (`t_d`) embedding from clean text payload (unwrapping generic chat
    //    JSON envelopes so wrapper keys never pollute semantic vectors) or attached media handle.
    let text_opt = if !percept.payload.is_empty() {
        std::str::from_utf8(percept.payload.as_bytes())
            .ok()
            .map(|_| monoharness_store::text::extract_indexable_text(percept.payload.as_bytes()))
    } else {
        None
    };

    if let Some(ref text) = text_opt {
        if !text.trim().is_empty() {
            match embedder.embed(&EmbedInput::document(text.as_str())) {
                Ok(Some(te)) => {
                    embedded_tag = Some(te.tag.clone());
                    push_unique_tagged_embedding(&mut percept.embeddings, te);
                }
                Ok(None) => {}
                Err(err) => {
                    let msg = format!("text embedding failed (vector-less fallback): {err}");
                    diagnostics.log(now, LogLevel::Warn, "gateway.embedder", &msg);
                    degraded_reason = Some(msg);
                }
            }
        }
    } else if !percept.attachments.is_empty()
        && let Some(att_store) = attachments
    {
        let scope_id = percept.actor.as_str();
        for handle in &percept.attachments {
            let fetched = {
                let guard = att_store.lock_unpoisoned("attachment store lock");
                guard.fetch_scoped_bytes_uncached(scope_id, &handle.handle_id, now)
            };
            let bytes = match fetched {
                Ok(b) => b,
                Err(err) => {
                    let msg = format!(
                        "failed reading attachment '{}' for embedding: {err}",
                        handle.handle_id
                    );
                    diagnostics.log(now, LogLevel::Warn, "gateway.embedder", &msg);
                    degraded_reason = Some(msg);
                    continue;
                }
            };
            let mime = default_mime_for_modality(handle.modality_slot);
            let embed_res = match handle.modality_slot {
                ModalitySlot::Image => {
                    embedder.embed(&EmbedInput::image(TaskPrefix::Document, &bytes, mime, None))
                }
                ModalitySlot::AudioVoice => embedder.embed(&EmbedInput::audio_voice(
                    TaskPrefix::Document,
                    &bytes,
                    mime,
                    None,
                )),
                ModalitySlot::Video | ModalitySlot::SensorBlob => continue,
            };
            match embed_res {
                Ok(Some(te)) => {
                    embedded_tag = Some(te.tag.clone());
                    push_unique_tagged_embedding(&mut percept.embeddings, te);
                    break;
                }
                Ok(None) => {}
                Err(err) => {
                    let msg = format!("multimodal embedding failed (vector-less fallback): {err}");
                    diagnostics.log(now, LogLevel::Warn, "gateway.embedder", &msg);
                    degraded_reason = Some(msg);
                }
            }
        }
    }

    PreQueueEnrichReport {
        embedded_tag,
        dialogue_act_gap: percept.dialogue_act_gap,
        degraded_reason,
    }
}

fn push_unique_tagged_embedding(dest: &mut Vec<TaggedEmbedding>, item: TaggedEmbedding) {
    if let Some(existing) = dest.iter_mut().find(|e| e.tag == item.tag) {
        *existing = item;
    } else {
        dest.push(item);
    }
}

fn capability_doc_text(desc: &CapabilityDescriptor) -> String {
    if desc.places.is_empty() {
        format!("{} {}", desc.id, desc.description)
    } else {
        let places: Vec<&str> = desc.places.iter().map(|p| p.as_str()).collect();
        format!("{} {} {}", desc.id, desc.description, places.join(" "))
    }
}

fn tokenize(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .map(|tok| tok.to_ascii_lowercase())
        .collect()
}

fn unique_tokens(text: &str) -> Vec<String> {
    let mut seen = BTreeMap::<String, ()>::new();
    for tok in tokenize(text) {
        seen.insert(tok, ());
    }
    seen.into_keys().collect()
}

/// Computes cosine similarity strictly for asymmetric `t_q` query against `t_d` document
/// sharing identical `(embed_model_ver, dim_d)`.
fn asymmetric_q_to_d_cosine(query: &TaggedEmbedding, doc: &TaggedEmbedding) -> Option<f32> {
    if query.tag.embed_model_ver != doc.tag.embed_model_ver
        || query.tag.dim_d != doc.tag.dim_d
        || query.tag.prompt_regime_id != TaskPrefix::Query.regime_id()
        || doc.tag.prompt_regime_id != TaskPrefix::Document.regime_id()
        || query.values.len() != doc.values.len()
        || query.values.len() != query.tag.dim_d as usize
    {
        return None;
    }

    let mut dot = 0.0_f64;
    let mut na = 0.0_f64;
    let mut nb = 0.0_f64;
    for (&x, &y) in query.values.iter().zip(doc.values.iter()) {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let xf = f64::from(x);
        let yf = f64::from(y);
        dot += xf * yf;
        na += xf * xf;
        nb += yf * yf;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom <= 0.0 || !denom.is_finite() {
        return None;
    }
    Some((dot / denom).clamp(-1.0, 1.0) as f32)
}

#[cfg(test)]
mod envelope_embed_tests {
    use super::*;
    use monoharness_protocol::{ActorId, Audience, OpaquePayload, PlaceId};
    use monoharness_reason::{EmbedError, EmbedInput, Embedder};

    struct CapturingEmbedder {
        seen: Arc<Mutex<Vec<String>>>,
    }

    impl Embedder for CapturingEmbedder {
        fn backend_name(&self) -> &str {
            "capturing-test"
        }

        fn model_ver(&self) -> Option<&str> {
            Some("test-embed")
        }

        fn dim_d(&self) -> Option<u32> {
            Some(4)
        }

        fn max_context_tokens(&self) -> Option<usize> {
            Some(512)
        }

        fn supported_modalities(&self) -> &'static [monoharness_reason::EmbedModality] {
            &[monoharness_reason::EmbedModality::Text]
        }

        fn tag_for(&self, _task: TaskPrefix) -> Option<EmbeddingTag> {
            None
        }

        fn embed(&self, input: &EmbedInput<'_>) -> Result<Option<TaggedEmbedding>, EmbedError> {
            if let monoharness_reason::EmbedContent::Text(s) = input.content {
                self.seen.lock_unpoisoned("seen").push(s.to_owned());
            }
            Ok(None)
        }
    }

    #[test]
    fn prequeue_embedder_receives_unwrapped_chat_text_without_json_keys() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let emb = CapturingEmbedder {
            seen: Arc::clone(&seen),
        };
        let secrets = monoharness_reason::ProviderSecrets::default();
        let diag = DiagnosticSink::new(&secrets);
        let mut percept = Percept::minimal(
            ActorId::new("per_owner"),
            PlaceId::new("wa:dm:1"),
            Audience::new([ActorId::new("per_owner"), ActorId::new("soul")]),
            Time::from_millis(1000),
            OpaquePayload::from_bytes(
                br#"{"type":"text","message_id":"M1","text":"kopi tubruk Bandung"}"#,
            ),
        );
        let _ =
            enrich_percept_with_embedder(&emb, None, &diag, Time::from_millis(1000), &mut percept);
        assert_eq!(
            seen.lock_unpoisoned("seen").as_slice(),
            ["kopi tubruk Bandung"]
        );
    }
}
