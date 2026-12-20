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

const ALL_LEVELS: [ReasoningEffort; 7] = [
    ReasoningEffort::Off,
    ReasoningEffort::Minimal,
    ReasoningEffort::Low,
    ReasoningEffort::Medium,
    ReasoningEffort::High,
    ReasoningEffort::XHigh,
    ReasoningEffort::Max,
];

fn canonical_effort_label(wire: &str) -> String {
    match wire.parse::<ReasoningEffort>() {
        Ok(e) => e.as_str().to_owned(),
        Err(_) => wire.trim().to_ascii_lowercase(),
    }
}

/// Normalizes discovered or configured effort levels for `upstream_model` through
/// `reasoning_families.json` so each family exposes only the distinct levels it accepts.
///
/// - When `raw_efforts` is `Some`, each level is mapped through the matching family's
///   `levels` table (or canonicalized directly when no family matches) and deduplicated.
/// - When `raw_efforts` is `None`, returns the matching family's distinct levels if
///   `upstream_model` matches an entry in `reasoning_families.json`, or `None` otherwise.
#[must_use]
pub fn normalize_efforts(
    upstream_model: &str,
    raw_efforts: Option<&[String]>,
) -> Option<Vec<String>> {
    let lower = upstream_model.to_ascii_lowercase();
    let family = families()
        .iter()
        .find(|f| lower.contains(&f.model_contains));

    let mut out = Vec::new();
    let mut push_unique = |label: String| {
        if !label.is_empty() && !out.contains(&label) {
            out.push(label);
        }
    };

    match raw_efforts {
        Some(raw) => {
            for entry in raw {
                let normalized = entry.trim().to_ascii_lowercase().replace([' ', '-'], "_");
                let parsed = match normalized.as_str() {
                    "disabled" | "no" => Ok(ReasoningEffort::Off),
                    "extrahigh" | "extra_high" | "x_high" => Ok(ReasoningEffort::XHigh),
                    _ => entry.parse::<ReasoningEffort>(),
                };
                match (parsed, family) {
                    (Ok(eff), Some(f)) => {
                        push_unique(canonical_effort_label(&f.levels[level_index(eff)]));
                    }
                    (Ok(eff), None) => {
                        push_unique(eff.as_str().to_owned());
                    }
                    (Err(_), Some(f)) => {
                        let candidate = canonical_effort_label(entry);
                        if f.levels
                            .iter()
                            .any(|lvl| canonical_effort_label(lvl) == candidate)
                        {
                            push_unique(candidate);
                        }
                    }
                    (Err(_), None) => {
                        push_unique(canonical_effort_label(entry));
                    }
                }
            }
            (!out.is_empty()).then_some(out)
        }
        None => {
            let f = family?;
            for eff in ALL_LEVELS {
                push_unique(canonical_effort_label(&f.levels[level_index(eff)]));
            }
            (!out.is_empty()).then_some(out)
        }
    }
}
