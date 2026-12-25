//! Memory activation, hybrid recall, dual-process familiarity/recollection, importance,
//! and pre-Step-5 `VisibleScope` projection.

pub mod engine;
pub mod importance;
pub mod recollection;
pub mod text_utils;

pub use crate::privacy::visible_scope;
pub use engine::{
    DEFAULT_TEXT_TOP_K, DEFAULT_VECTOR_TOP_K, RecallQuery, RecallResult, RecallTimeMode,
    RecalledItem, VerbatimFrom, partition_recalled_and_cited, run_recall,
};
pub use importance::{ImportanceInputs, compute_importance};
pub use recollection::{
    ContextMatchTag, MemoryBasis, MemoryEntry, RecollectionConstraint, SourceEventFact,
    classify_context_match, evaluate_familiarity, verify_recollection,
};
pub(crate) use recollection::{centroid_of, gist_entry};
pub use text_utils::{format_indexed_event_text, format_utc_date};
