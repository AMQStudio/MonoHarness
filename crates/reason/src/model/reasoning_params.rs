//! Per-family shaping of reasoning parameters, driven by `reasoning_families.json`.
//!
//! Some upstream model families accept only a subset of the effort levels and toggle
//! thinking with a separate field. The data file says, per family, which wire value each
//! [`ReasoningEffort`] becomes. Models that match no family keep the generic wire value.
//!
//! That file is the one place provider discovery can later feed per-model effort lists:
//! a discovered list would replace the matching family's `levels`.

use std::sync::OnceLock;

use super::common::ReasoningEffort;

/// How one model family accepts reasoning parameters (one entry of `reasoning_families.json`).
#[derive(Debug, serde::Deserialize)]
struct ReasoningFamily {
    /// Lowercase fragment of the upstream model id that selects this family.
    model_contains: String,
    /// Wire `reasoning_effort` per level, in the order off, minimal, low, medium, high, xhigh, max.
    levels: [String; 7],
    /// Whether thinking is switched with `thinking: {type: enabled|disabled}`.
    thinking_toggle: bool,
}

fn families() -> &'static [ReasoningFamily] {
    static FAMILIES: OnceLock<Vec<ReasoningFamily>> = OnceLock::new();
    FAMILIES.get_or_init(|| {
        serde_json::from_str(include_str!("reasoning_families.json"))
            .expect("reasoning_families.json is valid")
    })
}

/// Reasoning request parameters for one call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShapedReasoning {
    /// Value for `reasoning_effort`.
    pub effort: String,
    /// `Some(enabled)` when the family toggles thinking with a `thinking` object.
    pub thinking_enabled: Option<bool>,
    /// Whether a family entry shaped the value (false: generic wire value).
    pub family_shaped: bool,
}

const fn level_index(effort: ReasoningEffort) -> usize {
    match effort {
        ReasoningEffort::Off => 0,
        ReasoningEffort::Minimal => 1,
        ReasoningEffort::Low => 2,
        ReasoningEffort::Medium => 3,
        ReasoningEffort::High => 4,
        ReasoningEffort::XHigh => 5,
        ReasoningEffort::Max => 6,
    }
}

/// Shapes `effort` for the upstream model id `upstream_model`.
#[must_use]
pub fn shape_reasoning(upstream_model: &str, effort: ReasoningEffort) -> ShapedReasoning {
    let lower = upstream_model.to_ascii_lowercase();
    match families()
        .iter()
        .find(|f| lower.contains(&f.model_contains))
    {
        Some(family) => ShapedReasoning {
            effort: family.levels[level_index(effort)].clone(),
            thinking_enabled: family
                .thinking_toggle
                .then_some(effort != ReasoningEffort::Off),
            family_shaped: true,
        },
        None => ShapedReasoning {
            effort: effort.wire_str().to_owned(),
            thinking_enabled: None,
            family_shaped: false,
        },
    }
}
