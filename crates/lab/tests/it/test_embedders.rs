//! Local test-only embedder stubs for `monoharness-lab` integration tests.

use std::collections::BTreeMap;

use monoharness_protocol::{EmbeddingTag, TaggedEmbedding};
use monoharness_reason::embed::{
    EmbedContent, EmbedError, EmbedInput, EmbedModality, Embedder, TaskPrefix,
};

const ALL_MODALITIES: [EmbedModality; 3] = [
    EmbedModality::Text,
    EmbedModality::Image,
    EmbedModality::AudioVoice,
];

/// Disabled embedder returning `Ok(None)` for every input.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoneEmbedder;

impl Embedder for NoneEmbedder {
    fn backend_name(&self) -> &str {
        "none"
    }

    fn model_ver(&self) -> Option<&str> {
        None
    }

    fn dim_d(&self) -> Option<u32> {
        None
    }

    fn max_context_tokens(&self) -> Option<usize> {
        None
    }

    fn supported_modalities(&self) -> &'static [EmbedModality] {
        &[]
    }

    fn tag_for(&self, _task: TaskPrefix) -> Option<EmbeddingTag> {
        None
    }

    fn embed(&self, _input: &EmbedInput<'_>) -> Result<Option<TaggedEmbedding>, EmbedError> {
        Ok(None)
    }
}

/// Deterministic lookup embedder for `monoharness-lab` fixture tests.
#[derive(Debug, Clone)]
pub struct ScriptedEmbedder {
    model_ver: String,
    dim_d: u32,
    by_text: BTreeMap<(TaskPrefix, String), Result<Vec<f32>, EmbedError>>,
    fallback: Result<Vec<f32>, EmbedError>,
}

impl ScriptedEmbedder {
    pub fn new(model_ver: impl Into<String>, dim_d: u32) -> Self {
        let dim = dim_d.max(1);
        let mut fallback = vec![0.0_f32; dim as usize];
        fallback[0] = 1.0;
        Self {
            model_ver: model_ver.into(),
            dim_d: dim,
            by_text: BTreeMap::new(),
            fallback: Ok(fallback),
        }
    }

    pub fn insert_text(&mut self, task: TaskPrefix, text: impl Into<String>, vector: Vec<f32>) {
        self.by_text.insert((task, text.into()), Ok(vector));
    }

    pub fn set_fallback(&mut self, fallback: Result<Vec<f32>, EmbedError>) {
        self.fallback = fallback;
    }
}

impl Embedder for ScriptedEmbedder {
    fn backend_name(&self) -> &str {
        "scripted"
    }

    fn model_ver(&self) -> Option<&str> {
        Some(&self.model_ver)
    }

    fn dim_d(&self) -> Option<u32> {
        Some(self.dim_d)
    }

    fn max_context_tokens(&self) -> Option<usize> {
        None
    }

    fn supported_modalities(&self) -> &'static [EmbedModality] {
        &ALL_MODALITIES
    }

    fn tag_for(&self, task: TaskPrefix) -> Option<EmbeddingTag> {
        Some(EmbeddingTag {
            embed_model_ver: self.model_ver.clone(),
            dim_d: self.dim_d,
            prompt_regime_id: task.regime_id().to_owned(),
        })
    }

    fn embed(&self, input: &EmbedInput<'_>) -> Result<Option<TaggedEmbedding>, EmbedError> {
        let tag = EmbeddingTag {
            embed_model_ver: self.model_ver.clone(),
            dim_d: self.dim_d,
            prompt_regime_id: input.task.regime_id().to_owned(),
        };
        let key = match input.content {
            EmbedContent::Text(t) => Some((input.task, t.to_owned())),
            EmbedContent::Image { caption, .. } => caption.map(|t| (input.task, t.to_owned())),
            EmbedContent::AudioVoice { transcript, .. } => {
                transcript.map(|t| (input.task, t.to_owned()))
            }
        };
        let res = key
            .and_then(|k| self.by_text.get(&k))
            .unwrap_or(&self.fallback);
        match res {
            Ok(values) => Ok(Some(TaggedEmbedding {
                tag,
                values: values.clone(),
            })),
            Err(err) => Err(err.clone()),
        }
    }
}
