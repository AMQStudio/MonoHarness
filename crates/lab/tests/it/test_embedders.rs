//! Local test-only embedder stubs for `monoharness-lab` integration tests.

use std::collections::BTreeMap;

use monoharness_protocol::{EmbeddingTag, TaggedEmbedding};
use monoharness_reason::embed::{
    EmbedContent, EmbedError, EmbedInput, EmbedModality, Embedder, HashEmbedder, TaskPrefix,
};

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
///
/// Metadata (version, dimension, tags) comes from a [`HashEmbedder`] with the same
/// version and dimension; only the vectors are scripted.
#[derive(Debug, Clone)]
pub struct ScriptedEmbedder {
    meta: HashEmbedder,
    by_text: BTreeMap<(TaskPrefix, String), Result<Vec<f32>, EmbedError>>,
    fallback: Result<Vec<f32>, EmbedError>,
}

impl ScriptedEmbedder {
    pub fn new(model_ver: impl Into<String>, dim_d: u32) -> Self {
        let dim = dim_d.max(1);
        let mut fallback = vec![0.0_f32; dim as usize];
        fallback[0] = 1.0;
        Self {
            meta: HashEmbedder::with_model_ver(model_ver, dim),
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
        self.meta.model_ver()
    }
    fn dim_d(&self) -> Option<u32> {
        self.meta.dim_d()
    }
    fn max_context_tokens(&self) -> Option<usize> {
        self.meta.max_context_tokens()
    }
    fn supported_modalities(&self) -> &'static [EmbedModality] {
        self.meta.supported_modalities()
    }
    fn tag_for(&self, task: TaskPrefix) -> Option<EmbeddingTag> {
        self.meta.tag_for(task)
    }

    fn embed(&self, input: &EmbedInput<'_>) -> Result<Option<TaggedEmbedding>, EmbedError> {
        let Some(tag) = self.meta.tag_for(input.task) else {
            return Ok(None);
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
