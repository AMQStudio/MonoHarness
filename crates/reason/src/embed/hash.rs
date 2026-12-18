//! Deterministic offline `hash` embedder using keyed BLAKE3 projection.

use monoharness_protocol::{EmbeddingTag, TaggedEmbedding};

use crate::embed::{
    EmbedContent, EmbedError, EmbedInput, EmbedModality, Embedder, TaskPrefix, l2_normalize,
};

const ALL_MODALITIES: [EmbedModality; 3] = [
    EmbedModality::Text,
    EmbedModality::Image,
    EmbedModality::AudioVoice,
];

/// Deterministic offline embedder projecting text/media into L2-normalized `dim_d` vectors via BLAKE3.
#[derive(Debug, Clone)]
pub struct HashEmbedder {
    model_ver: String,
    dim_d: u32,
}

impl Default for HashEmbedder {
    fn default() -> Self {
        Self::new(256)
    }
}

impl HashEmbedder {
    /// Creates a deterministic `HashEmbedder` with the given output dimension (default `256`).
    #[must_use]
    pub fn new(dim_d: u32) -> Self {
        Self {
            model_ver: "hash-blake3-v1".to_owned(),
            dim_d: dim_d.max(1),
        }
    }

    /// Creates a `HashEmbedder` with an explicit `embed_model_ver` and dimension.
    #[must_use]
    pub fn with_model_ver(model_ver: impl Into<String>, dim_d: u32) -> Self {
        Self {
            model_ver: model_ver.into(),
            dim_d: dim_d.max(1),
        }
    }
}

impl Embedder for HashEmbedder {
    fn backend_name(&self) -> &str {
        "hash"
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
        let dim = self.dim_d as usize;
        let values = match input.content {
            EmbedContent::Text(text) => hash_semantic_text(text, dim)?,
            EmbedContent::Image {
                bytes,
                mime_type,
                caption,
            } => match caption.filter(|c| !c.trim().is_empty()) {
                Some(cap) => hash_semantic_text(cap, dim)?,
                None => hash_raw_fallback(
                    &self.model_ver,
                    self.dim_d,
                    input.task.regime_id(),
                    &[b"image", mime_type.as_bytes(), bytes],
                    dim,
                )?,
            },
            EmbedContent::AudioVoice {
                bytes,
                mime_type,
                transcript,
            } => match transcript.filter(|tr| !tr.trim().is_empty()) {
                Some(tr) => hash_semantic_text(tr, dim)?,
                None => hash_raw_fallback(
                    &self.model_ver,
                    self.dim_d,
                    input.task.regime_id(),
                    &[b"audio_voice", mime_type.as_bytes(), bytes],
                    dim,
                )?,
            },
        };

        Ok(Some(TaggedEmbedding {
            tag: self.tag_for(input.task).expect("tag present"),
            values,
        }))
    }
}

fn hash_semantic_text(text: &str, dim: usize) -> Result<Vec<f32>, EmbedError> {
    let mut seen_tokens = std::collections::BTreeSet::new();
    let mut seen_trigrams = std::collections::BTreeSet::new();
    for raw_tok in text.split(|c: char| !c.is_alphanumeric()) {
        if raw_tok.is_empty() {
            continue;
        }
        let lower = raw_tok.to_lowercase();
        seen_tokens.insert(lower.clone());
        let chars: Vec<char> = lower.chars().collect();
        if chars.len() >= 3 {
            for win in chars.windows(3) {
                let trigram: String = win.iter().collect();
                seen_trigrams.insert(trigram);
            }
        }
    }

    if seen_tokens.is_empty() {
        return hash_raw_fallback(
            "hash-semantic-v1",
            dim as u32,
            "fallback",
            &[text.as_bytes()],
            dim,
        );
    }

    let mut accum = vec![0.0_f64; dim];
    for tok in &seen_tokens {
        accumulate_hashed_feature(&mut accum, b"tok:", tok.as_bytes(), 1.0);
    }
    for tri in &seen_trigrams {
        accumulate_hashed_feature(&mut accum, b"tri:", tri.as_bytes(), 0.35);
    }

    let norm_sq: f64 = accum.iter().map(|v| v * v).sum();
    if norm_sq <= 0.0 || !norm_sq.is_finite() {
        return hash_raw_fallback(
            "hash-semantic-v1",
            dim as u32,
            "fallback",
            &[text.as_bytes()],
            dim,
        );
    }

    let mut values: Vec<f32> = accum.into_iter().map(|v| v as f32).collect();
    l2_normalize(&mut values)?;
    Ok(values)
}

fn accumulate_hashed_feature(accum: &mut [f64], domain: &[u8], bytes: &[u8], weight: f64) {
    let dim = accum.len().max(1);
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"monoharness.hash_feat.v1");
    hasher.update(domain);
    hasher.update(bytes);
    let mut xof = hasher.finalize_xof();
    let mut raw = [0_u8; 16];
    xof.fill(&mut raw);
    let idx1 = (u64::from_le_bytes(raw[0..8].try_into().unwrap()) as usize) % dim;
    let idx2 = (u64::from_le_bytes(raw[8..16].try_into().unwrap()) as usize) % dim;
    let sign1 = if (raw[0] & 0x80) == 0 { 1.0 } else { -1.0 };
    let sign2 = if (raw[8] & 0x80) == 0 { 1.0 } else { -1.0 };
    accum[idx1] += sign1 * weight;
    accum[idx2] += sign2 * weight;
}

fn hash_raw_fallback(
    model_ver: &str,
    dim_d: u32,
    regime_id: &str,
    chunks_in: &[&[u8]],
    dim: usize,
) -> Result<Vec<f32>, EmbedError> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"monoharness.hash_embed.v1");
    hasher.update(model_ver.as_bytes());
    hasher.update(&dim_d.to_le_bytes());
    hasher.update(regime_id.as_bytes());
    for c in chunks_in {
        hasher.update(c);
    }
    let mut xof = hasher.finalize_xof();
    let mut buf = vec![0_u8; dim * 4];
    xof.fill(&mut buf);

    let mut values = Vec::with_capacity(dim);
    let (chunks, _) = buf.as_chunks::<4>();
    for chunk in chunks {
        let raw = i32::from_le_bytes(*chunk);
        values.push((f64::from(raw) / f64::from(i32::MAX)) as f32);
    }
    l2_normalize(&mut values)?;
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dot(a: &[f32], b: &[f32]) -> f32 {
        a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
    }

    #[test]
    fn semantic_hash_embedder_ranks_shared_topic_above_unrelated() {
        let emb = HashEmbedder::new(256);
        let q = emb
            .embed(&EmbedInput::query("what is my favorite color?"))
            .unwrap()
            .unwrap();
        let d_match = emb
            .embed(&EmbedInput::document("my favorite color is cerulean blue"))
            .unwrap()
            .unwrap();
        let d_unrelated = emb
            .embed(&EmbedInput::document(
                "quantum thermodynamics orbital equation",
            ))
            .unwrap()
            .unwrap();
        let sim_match = dot(&q.values, &d_match.values);
        let sim_unrelated = dot(&q.values, &d_unrelated.values);
        assert!(
            sim_match > sim_unrelated && sim_match > 0.25,
            "expected shared topic similarity > unrelated: match={sim_match}, unrelated={sim_unrelated}"
        );
    }
}
