//! Frozen `A-14` logistic `dialogue_act_gap` head `(w_gap, b_gap)` operating at `O(d)`.
//!
//! Evaluates `sigma(w_gap . e + b_gap)` purely from numeric vectors without word lists,
//! and produces a bounded `[0.0, 1.0]` probability even when main embeddings are `none`.

use core::fmt;

use monoharness_core::{FrozenDialogueActHead, sigmoid};
use monoharness_protocol::{EmbeddingTag, TaggedEmbedding};
use serde::{Deserialize, Serialize};

use crate::embed::{EmbedInput, Embedder, check_partition_match};

/// Errors produced when constructing or strictly evaluating [`InfoGapClassifier`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InfoGapError {
    EmptyWeights,
    NonFiniteWeights,
    DimensionMismatch { expected: usize, actual: usize },
    NonFiniteFeature,
    PartitionMismatch(String),
}

impl fmt::Display for InfoGapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyWeights => f.write_str("w_gap must not be empty"),
            Self::NonFiniteWeights => f.write_str("w_gap and b_gap must be finite"),
            Self::DimensionMismatch { expected, actual } => {
                write!(
                    f,
                    "feature dimension mismatch: expected {expected}, got {actual}"
                )
            }
            Self::NonFiniteFeature => f.write_str("input feature vector contains NaN or Inf"),
            Self::PartitionMismatch(detail) => write!(f, "tag mismatch: {detail}"),
        }
    }
}

impl std::error::Error for InfoGapError {}

/// Result of scoring `dialogue_act_gap` via an [`Embedder`] with graceful `none`/error fallback.
#[derive(Debug, Clone, PartialEq)]
pub struct InfoGapEvaluation {
    pub score: f64,
    pub used_vector: bool,
    pub fallback_reason: Option<String>,
}

/// Frozen `A-14` logistic `dialogue_act_gap` scorer `(w_gap, b_gap)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InfoGapClassifier {
    w_gap: Vec<f32>,
    b_gap: f32,
    expected_tag: Option<EmbeddingTag>,
}

impl InfoGapClassifier {
    /// Constructs and validates a frozen logistic head from numeric weights `(w_gap, b_gap)`.
    pub fn from_weights(
        w_gap: Vec<f32>,
        b_gap: f32,
        expected_tag: Option<EmbeddingTag>,
    ) -> Result<Self, InfoGapError> {
        if w_gap.is_empty() {
            return Err(InfoGapError::EmptyWeights);
        }
        if !b_gap.is_finite() || w_gap.iter().any(|w| !w.is_finite()) {
            return Err(InfoGapError::NonFiniteWeights);
        }
        Ok(Self {
            w_gap,
            b_gap,
            expected_tag,
        })
    }

    /// Returns the weight vector slice.
    #[must_use]
    pub fn w_gap(&self) -> &[f32] {
        &self.w_gap
    }

    /// Returns the logistic bias term.
    #[must_use]
    pub const fn b_gap(&self) -> f32 {
        self.b_gap
    }

    /// Returns the optional expected embedding partition tag.
    #[must_use]
    pub fn expected_tag(&self) -> Option<&EmbeddingTag> {
        self.expected_tag.as_ref()
    }

    /// Converts this head into Core's [`FrozenDialogueActHead`] representation.
    #[must_use]
    pub fn to_core_head(&self) -> FrozenDialogueActHead {
        FrozenDialogueActHead {
            w_gap: self.w_gap.clone(),
            b_gap: self.b_gap,
            expected_tag: self.expected_tag.clone(),
        }
    }

    /// Baseline intercept probability `sigma(b_gap)` in `[0.0, 1.0]` used when embeddings are `none`.
    #[must_use]
    pub fn neutral_prior_score(&self) -> f64 {
        sigmoid(f64::from(self.b_gap)).clamp(0.0, 1.0)
    }

    /// Evaluates `sigma(w_gap . features + b_gap)` in `O(d)` strictly from numbers.
    pub fn score_slice(&self, features: &[f32]) -> Result<f64, InfoGapError> {
        if features.len() != self.w_gap.len() {
            return Err(InfoGapError::DimensionMismatch {
                expected: self.w_gap.len(),
                actual: features.len(),
            });
        }
        let mut dot = 0.0_f64;
        for (&w, &x) in self.w_gap.iter().zip(features.iter()) {
            if !x.is_finite() {
                return Err(InfoGapError::NonFiniteFeature);
            }
            dot += f64::from(w) * f64::from(x);
        }
        let z = dot + f64::from(self.b_gap);
        Ok(sigmoid(z).clamp(0.0, 1.0))
    }

    /// Evaluates `sigma(w_gap . emb.values + b_gap)` in `O(d)` after verifying partition compatibility.
    pub fn score_embedding(&self, emb: &TaggedEmbedding) -> Result<f64, InfoGapError> {
        if let Some(expected) = &self.expected_tag {
            check_partition_match(expected, &emb.tag)
                .map_err(|err| InfoGapError::PartitionMismatch(err.to_string()))?;
        }
        self.score_slice(&emb.values)
    }

    /// Evaluates `dialogue_act_gap` in `[0.0, 1.0]` even when `maybe_emb` is `None` (`none` embeddings).
    #[must_use]
    pub fn score_optional_embedding(&self, maybe_emb: Option<&TaggedEmbedding>) -> f64 {
        match maybe_emb {
            Some(emb) => self
                .score_embedding(emb)
                .unwrap_or_else(|_| self.neutral_prior_score()),
            None => self.neutral_prior_score(),
        }
    }

    /// Scores `text` through `embedder` under the mandatory `t_clf` prefix, returning a bounded
    /// `[0.0, 1.0]` probability even when `embedder` is `NoneEmbedder` or fails for this event.
    #[must_use]
    pub fn score_with_embedder(&self, text: &str, embedder: &dyn Embedder) -> InfoGapEvaluation {
        let input = EmbedInput::classify(text);
        match embedder.embed(&input) {
            Ok(Some(emb)) => match self.score_embedding(&emb) {
                Ok(score) => InfoGapEvaluation {
                    score,
                    used_vector: true,
                    fallback_reason: None,
                },
                Err(err) => InfoGapEvaluation {
                    score: self.neutral_prior_score(),
                    used_vector: false,
                    fallback_reason: Some(err.to_string()),
                },
            },
            Ok(None) => InfoGapEvaluation {
                score: self.neutral_prior_score(),
                used_vector: false,
                fallback_reason: Some(
                    "none embedder active; using frozen logistic prior".to_owned(),
                ),
            },
            Err(err) => InfoGapEvaluation {
                score: self.neutral_prior_score(),
                used_vector: false,
                fallback_reason: Some(format!(
                    "embedder failed ({err}); using frozen logistic prior"
                )),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::hash::HashEmbedder;
    use crate::embed::none::NoneEmbedder;
    use crate::embed::{EmbedError, EmbedModality, TaskPrefix};

    fn tag(model_ver: &str, dim_d: u32, regime: &str) -> EmbeddingTag {
        EmbeddingTag {
            embed_model_ver: model_ver.to_owned(),
            dim_d,
            prompt_regime_id: regime.to_owned(),
        }
    }

    fn emb(model_ver: &str, dim_d: u32, regime: &str, values: Vec<f32>) -> TaggedEmbedding {
        TaggedEmbedding {
            tag: tag(model_ver, dim_d, regime),
            values,
        }
    }

    fn clf() -> InfoGapClassifier {
        InfoGapClassifier::from_weights(vec![1.0, 0.0], 0.0, None).expect("valid weights")
    }

    enum StubOutcome {
        Vector(TaggedEmbedding),
        None,
        Fail(EmbedError),
    }

    struct StubEmbedder {
        outcome: StubOutcome,
    }

    impl Embedder for StubEmbedder {
        fn backend_name(&self) -> &str {
            "stub-test"
        }

        fn model_ver(&self) -> Option<&str> {
            Some("stub")
        }

        fn dim_d(&self) -> Option<u32> {
            Some(2)
        }

        fn max_context_tokens(&self) -> Option<usize> {
            Some(128)
        }

        fn supported_modalities(&self) -> &'static [EmbedModality] {
            &[EmbedModality::Text]
        }

        fn tag_for(&self, task: TaskPrefix) -> Option<EmbeddingTag> {
            Some(tag("stub", 2, task.regime_id()))
        }

        fn embed(&self, _input: &EmbedInput<'_>) -> Result<Option<TaggedEmbedding>, EmbedError> {
            match &self.outcome {
                StubOutcome::Vector(v) => Ok(Some(v.clone())),
                StubOutcome::None => Ok(None),
                StubOutcome::Fail(e) => Err(e.clone()),
            }
        }
    }

    #[test]
    fn from_weights_rejects_empty_and_non_finite() {
        assert_eq!(
            InfoGapClassifier::from_weights(Vec::new(), 0.0, None),
            Err(InfoGapError::EmptyWeights)
        );
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                InfoGapClassifier::from_weights(vec![bad], 0.0, None),
                Err(InfoGapError::NonFiniteWeights),
                "weight {bad} must reject"
            );
            assert_eq!(
                InfoGapClassifier::from_weights(vec![1.0], bad, None),
                Err(InfoGapError::NonFiniteWeights),
                "bias {bad} must reject"
            );
        }
        // Mixed finite + non-finite also rejects.
        assert_eq!(
            InfoGapClassifier::from_weights(vec![1.0, f32::NAN], 0.0, None),
            Err(InfoGapError::NonFiniteWeights)
        );
    }

    #[test]
    fn error_display_covers_every_variant() {
        let cases: Vec<(InfoGapError, &str)> = vec![
            (InfoGapError::EmptyWeights, "empty"),
            (InfoGapError::NonFiniteWeights, "finite"),
            (
                InfoGapError::DimensionMismatch {
                    expected: 3,
                    actual: 1,
                },
                "dimension mismatch",
            ),
            (InfoGapError::NonFiniteFeature, "NaN"),
            (
                InfoGapError::PartitionMismatch("wrong partition".to_owned()),
                "wrong partition",
            ),
        ];
        for (err, needle) in cases {
            let text = err.to_string();
            assert!(
                text.contains(needle),
                "display '{text}' must contain '{needle}'"
            );
            // Every variant is a proper std error.
            let boxed: Box<dyn std::error::Error> = Box::new(err);
            assert!(!format!("{boxed}").is_empty());
        }
    }

    #[test]
    fn accessors_and_core_head_roundtrip() {
        let expected = tag("egemma2-256", 2, TaskPrefix::Clf.regime_id());
        let c = InfoGapClassifier::from_weights(vec![0.5, -1.25], 0.25, Some(expected.clone()))
            .expect("valid weights");
        assert_eq!(c.w_gap(), &[0.5, -1.25]);
        assert_eq!(c.b_gap(), 0.25);
        assert_eq!(c.expected_tag(), Some(&expected));
        let head = c.to_core_head();
        assert_eq!(head.w_gap, vec![0.5, -1.25]);
        assert_eq!(head.b_gap, 0.25);
        assert_eq!(head.expected_tag, Some(expected));
        assert_eq!(clf().expected_tag(), None);
    }

    #[test]
    fn neutral_prior_is_sigmoid_of_bias_clamped() {
        let zero = InfoGapClassifier::from_weights(vec![1.0], 0.0, None).expect("valid");
        assert_eq!(zero.neutral_prior_score(), 0.5);
        let high = InfoGapClassifier::from_weights(vec![1.0], 100.0, None).expect("valid");
        assert!(high.neutral_prior_score() > 0.999999);
        assert!(high.neutral_prior_score() <= 1.0);
        let low = InfoGapClassifier::from_weights(vec![1.0], -100.0, None).expect("valid");
        assert!(low.neutral_prior_score() < 0.000001);
        assert!(low.neutral_prior_score() >= 0.0);
    }

    #[test]
    fn score_slice_is_exact_sigmoid_dot_before_bounding() {
        // sigma(0) = 0.5 regardless of the unused second feature.
        assert_eq!(clf().score_slice(&[0.0, 5.0]).expect("score"), 0.5);
        // sigma(2*1 + 0) = 0.8807970779778823
        let c = InfoGapClassifier::from_weights(vec![2.0], 0.0, None).expect("valid");
        let s = c.score_slice(&[1.0]).expect("score");
        assert!((s - 0.880_797_077_977_882_3).abs() < 1e-12, "got {s}");
        // sigma(1*1 - 1) = 0.5
        let c = InfoGapClassifier::from_weights(vec![1.0], -1.0, None).expect("valid");
        assert_eq!(c.score_slice(&[1.0]).expect("score"), 0.5);
        // Extreme logits stay bounded in [0, 1] without overflow.
        let c = InfoGapClassifier::from_weights(vec![1e30], 0.0, None).expect("valid");
        let s = c.score_slice(&[1e30]).expect("score");
        assert!((0.0..=1.0).contains(&s) && s > 0.999);
        let c = InfoGapClassifier::from_weights(vec![-1e30], 0.0, None).expect("valid");
        let s = c.score_slice(&[1e30]).expect("score");
        assert!((0.0..=1.0).contains(&s) && s < 0.001);
    }

    #[test]
    fn score_slice_rejects_dimension_mismatch_and_non_finite_features() {
        assert_eq!(
            clf().score_slice(&[1.0]),
            Err(InfoGapError::DimensionMismatch {
                expected: 2,
                actual: 1
            })
        );
        assert_eq!(
            clf().score_slice(&[1.0, 2.0, 3.0]),
            Err(InfoGapError::DimensionMismatch {
                expected: 2,
                actual: 3
            })
        );
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                clf().score_slice(&[bad, 0.0]),
                Err(InfoGapError::NonFiniteFeature),
                "feature {bad} must reject"
            );
            assert_eq!(
                clf().score_slice(&[0.0, bad]),
                Err(InfoGapError::NonFiniteFeature),
                "second feature {bad} must reject"
            );
        }
    }

    #[test]
    fn score_embedding_checks_partition_when_expected_tag_set() {
        let regime = TaskPrefix::Clf.regime_id();
        let expected = tag("egemma2-256", 2, regime);
        let c =
            InfoGapClassifier::from_weights(vec![1.0, 0.0], 0.0, Some(expected)).expect("valid");
        // Matching partition scores.
        let good = emb("egemma2-256", 2, regime, vec![2.0, 9.0]);
        let s = c.score_embedding(&good).expect("matching partition scores");
        assert!((s - 0.880_797_077_977_882_3).abs() < 1e-12, "got {s}");
        // Each tag component mismatch is a PartitionMismatch.
        for bad in [
            emb("other-model", 2, regime, vec![0.0, 0.0]),
            emb("egemma2-256", 4, regime, vec![0.0, 0.0]),
            emb("egemma2-256", 2, "t_q", vec![0.0, 0.0]),
        ] {
            match c.score_embedding(&bad) {
                Err(InfoGapError::PartitionMismatch(msg)) => {
                    assert!(msg.contains("partition"), "msg={msg}");
                }
                other => panic!("expected PartitionMismatch, got {other:?}"),
            }
        }
        // Without an expected tag any partition scores (dimension still strict).
        let any = emb("whatever", 2, "t_q", vec![0.0, 0.0]);
        assert_eq!(clf().score_embedding(&any).expect("scores"), 0.5);
        let wrong_dim = emb("whatever", 3, "t_q", vec![0.0, 0.0, 0.0]);
        assert_eq!(
            clf().score_embedding(&wrong_dim),
            Err(InfoGapError::DimensionMismatch {
                expected: 2,
                actual: 3
            })
        );
    }

    #[test]
    fn score_optional_embedding_falls_back_to_prior_without_panicking() {
        let c = InfoGapClassifier::from_weights(vec![1.0, 0.0], 0.5, None).expect("valid");
        let prior = c.neutral_prior_score();
        assert_eq!(c.score_optional_embedding(None), prior);
        let good = emb("m", 2, "t_clf", vec![0.5, 0.0]);
        // sigma(0.5 + 0.5) = sigma(1)
        let s = c.score_optional_embedding(Some(&good));
        assert!((s - 0.731_058_578_630_004_9).abs() < 1e-12, "got {s}");
        // Bad dimension silently falls back to the prior.
        let bad = emb("m", 5, "t_clf", vec![0.0; 5]);
        assert_eq!(c.score_optional_embedding(Some(&bad)), prior);
        // Non-finite feature silently falls back to the prior.
        let nan = emb("m", 2, "t_clf", vec![f32::NAN, 0.0]);
        assert_eq!(c.score_optional_embedding(Some(&nan)), prior);
    }

    #[test]
    fn score_with_embedder_success_none_and_error_paths() {
        let regime = TaskPrefix::Clf.regime_id();
        let c = clf();
        let prior = c.neutral_prior_score();

        // Success: vector used, exact score, no fallback reason.
        let stub = StubEmbedder {
            outcome: StubOutcome::Vector(emb("stub", 2, regime, vec![2.0, 0.0])),
        };
        let ev = c.score_with_embedder("anything", &stub);
        assert!(ev.used_vector);
        assert_eq!(ev.fallback_reason, None);
        assert!(
            (ev.score - 0.880_797_077_977_882_3).abs() < 1e-12,
            "got {}",
            ev.score
        );

        // NoneEmbedder: prior + explicit reason.
        let ev = c.score_with_embedder("anything", &NoneEmbedder);
        assert!(!ev.used_vector);
        assert_eq!(ev.score, prior);
        assert!(
            ev.fallback_reason
                .as_deref()
                .is_some_and(|r| r.contains("none embedder")),
            "reason={:?}",
            ev.fallback_reason
        );

        // Stub None: same graceful path.
        let stub_none = StubEmbedder {
            outcome: StubOutcome::None,
        };
        let ev = c.score_with_embedder("anything", &stub_none);
        assert!(!ev.used_vector);
        assert_eq!(ev.score, prior);

        // Embedder failure: prior + reason naming the failure.
        let stub_err = StubEmbedder {
            outcome: StubOutcome::Fail(EmbedError::ScriptedFailure {
                detail: "boom".to_owned(),
            }),
        };
        let ev = c.score_with_embedder("anything", &stub_err);
        assert!(!ev.used_vector);
        assert_eq!(ev.score, prior);
        assert!(
            ev.fallback_reason
                .as_deref()
                .is_some_and(|r| r.contains("embedder failed") && r.contains("boom")),
            "reason={:?}",
            ev.fallback_reason
        );

        // Real HashEmbedder with mismatched dimension (4 vs weights 2):
        // dimension error falls back to the prior instead of propagating.
        let hash = HashEmbedder::with_model_ver("hash-x", 4);
        let ev = c.score_with_embedder("anything", &hash);
        assert!(!ev.used_vector, "hash dim mismatch must fall back: {ev:?}");
        assert_eq!(ev.score, prior);
        assert!(ev.fallback_reason.is_some());
    }

    #[test]
    fn score_with_embedder_partition_mismatch_falls_back() {
        let regime = TaskPrefix::Clf.regime_id();
        let expected = tag("egemma2-256", 2, regime);
        let c =
            InfoGapClassifier::from_weights(vec![1.0, 0.0], 0.0, Some(expected)).expect("valid");
        let stub = StubEmbedder {
            outcome: StubOutcome::Vector(emb("other", 2, regime, vec![1.0, 0.0])),
        };
        let ev = c.score_with_embedder("anything", &stub);
        assert!(!ev.used_vector);
        assert_eq!(ev.score, 0.5);
        assert!(
            ev.fallback_reason
                .as_deref()
                .is_some_and(|r| r.contains("partition")),
            "reason={:?}",
            ev.fallback_reason
        );
    }

    #[test]
    fn serde_roundtrip_preserves_weights_bias_and_tag() {
        let expected = tag("egemma2-256", 2, TaskPrefix::Clf.regime_id());
        let c =
            InfoGapClassifier::from_weights(vec![0.25, -0.5], 0.75, Some(expected)).expect("valid");
        let json = serde_json::to_string(&c).expect("serialize");
        let back: InfoGapClassifier = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, c);
    }
}
