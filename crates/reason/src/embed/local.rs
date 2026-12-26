//! `EmbeddingGemma 2` in this process: the text model on the CPU, through ONNX Runtime.
//!
//! Its files are not part of the program. Until they are there, [`LocalGemma`] gives no vectors,
//! and search goes by words alone.

use core::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use monoharness_protocol::{EmbeddingTag, TaggedEmbedding};
use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;
use tokenizers::Tokenizer;

use crate::embed::{
    EMBEDDING_GEMMA_2_CTX_TOKENS, EMBEDDING_GEMMA_2_DIM, EMBEDDING_GEMMA_2_VER, EmbedContent,
    EmbedError, EmbedInput, EmbedModality, Embedder, TaskPrefix, l2_normalize,
};

/// Its [`Embedder::backend_name`].
pub const LOCAL_GEMMA: &str = "embeddinggemma2";
pub const GEMMA_TOKENIZER: &str = "tokenizer.json";
pub const GEMMA_MODEL: &str = "model_q4.onnx";
pub const GEMMA_WEIGHTS: &str = "model_q4.onnx_data";
/// The library of ONNX Runtime, by the name it has on this system.
pub const ONNX_LIBRARY: &str = if cfg!(windows) {
    "onnxruntime.dll"
} else if cfg!(target_os = "macos") {
    "libonnxruntime.dylib"
} else {
    "libonnxruntime.so"
};
/// A long text is known by its beginning; more only costs time.
const MOST_TOKENS: usize = 512;
/// Its features for pictures and sound, which a text does not have.
const EMPTY_FEATURES: [&str; 3] = ["image_features", "video_features", "audio_features"];
const FEATURE_WIDTH: usize = 512;

struct Engine {
    tokenizer: Tokenizer,
    session: Mutex<Session>,
}

/// `EmbeddingGemma 2` from the files in one folder.
pub struct LocalGemma {
    folder: PathBuf,
    engine: OnceLock<Engine>,
}

impl fmt::Debug for LocalGemma {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalGemma")
            .field("folder", &self.folder)
            .field("is_ready", &self.is_ready())
            .finish()
    }
}

fn broken(what: &str, e: impl fmt::Display) -> EmbedError {
    EmbedError::Sidecar {
        detail: format!("{what}: {e}"),
    }
}

/// ONNX Runtime lives once in a process.
fn onnx_runtime(library: &Path) -> Result<&'static Environment, EmbedError> {
    static RUNTIME: OnceLock<Result<Environment, String>> = OnceLock::new();
    let start = || {
        let builder = ort::init_from(library).map_err(|e| e.to_string())?;
        let builder = builder.with_telemetry(false);
        builder.build().map_err(|e| e.to_string())
    };
    (RUNTIME.get_or_init(start).as_ref()).map_err(|e| broken("ONNX Runtime", e))
}

impl LocalGemma {
    #[must_use]
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            engine: OnceLock::new(),
        }
    }

    #[must_use]
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.engine.get().is_some()
    }

    /// Loads the model from its folder; from then on there are vectors.
    pub fn load(&self) -> Result<(), EmbedError> {
        if self.is_ready() {
            return Ok(());
        }
        let runtime = onnx_runtime(&self.folder.join(ONNX_LIBRARY))?;
        let tokenizer = Tokenizer::from_file(self.folder.join(GEMMA_TOKENIZER))
            .map_err(|e| broken("tokenizer", e))?;
        let threads =
            std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2).min(4));
        let session = Session::builder(runtime)
            .map_err(|e| broken("session", e))?
            .with_intra_threads(threads)
            .map_err(|e| broken("threads", e))?
            // Without it the threads keep a core busy between two texts.
            .with_config_entry("session.intra_op.allow_spinning", "0")
            .map_err(|e| broken("threads", e))?
            .commit_from_file(self.folder.join(GEMMA_MODEL))
            .map_err(|e| broken("model", e))?;
        let engine = Engine {
            tokenizer,
            session: Mutex::new(session),
        };
        let _ = self.engine.set(engine);
        Ok(())
    }

    /// The vector of `text` as it is, without the words that name a task.
    pub fn vector(&self, text: &str) -> Result<Vec<f32>, EmbedError> {
        (self
            .engine
            .get()
            .ok_or_else(|| broken("model", "it is not loaded")))?
        .vector(text)
    }
}

impl Engine {
    fn vector(&self, text: &str) -> Result<Vec<f32>, EmbedError> {
        let encoded =
            (self.tokenizer.encode_fast(text, true)).map_err(|e| broken("tokenizer", e))?;
        let mut ids: Vec<i64> = encoded.get_ids().iter().map(|id| i64::from(*id)).collect();
        if ids.len() > MOST_TOKENS {
            // The last one ends the text.
            let end = ids.pop();
            ids.truncate(MOST_TOKENS - 1);
            ids.extend(end);
        }
        let length = ids.len();
        let whole = Tensor::from_array(([1, length], vec![1_i64; length]));
        let mut inputs = ort::inputs![
            "input_ids" => Tensor::from_array(([1, length], ids)).map_err(|e| broken("input", e))?,
            "attention_mask" => whole.map_err(|e| broken("input", e))?,
        ];
        for name in EMPTY_FEATURES {
            let nothing = Tensor::from_array(([0, FEATURE_WIDTH], Vec::<f32>::new()));
            inputs.push((name.into(), nothing.map_err(|e| broken("input", e))?.into()));
        }
        let mut session = self.session.lock().unwrap_or_else(PoisonError::into_inner);
        let outputs = session.run(inputs).map_err(|e| broken("model", e))?;
        let (_, values) = outputs["sentence_embedding"]
            .try_extract_tensor::<f32>()
            .map_err(|e| broken("output", e))?;
        let width = EMBEDDING_GEMMA_2_DIM as usize;
        let mut vector = (values.get(..width))
            .ok_or(EmbedError::DimensionMismatch {
                expected: EMBEDDING_GEMMA_2_DIM,
                actual: values.len(),
            })?
            .to_vec();
        l2_normalize(&mut vector)?;
        Ok(vector)
    }
}

impl Embedder for LocalGemma {
    fn backend_name(&self) -> &str {
        LOCAL_GEMMA
    }

    fn model_ver(&self) -> Option<&str> {
        self.is_ready().then_some(EMBEDDING_GEMMA_2_VER)
    }

    fn dim_d(&self) -> Option<u32> {
        self.is_ready().then_some(EMBEDDING_GEMMA_2_DIM)
    }

    fn max_context_tokens(&self) -> Option<usize> {
        Some(EMBEDDING_GEMMA_2_CTX_TOKENS)
    }

    fn supported_modalities(&self) -> &'static [EmbedModality] {
        &[EmbedModality::Text]
    }

    fn tag_for(&self, task: TaskPrefix) -> Option<EmbeddingTag> {
        self.is_ready().then(|| EmbeddingTag {
            embed_model_ver: EMBEDDING_GEMMA_2_VER.to_owned(),
            dim_d: EMBEDDING_GEMMA_2_DIM,
            prompt_regime_id: task.regime_id().to_owned(),
        })
    }

    fn embed(&self, input: &EmbedInput<'_>) -> Result<Option<TaggedEmbedding>, EmbedError> {
        let (Some(engine), Some(tag)) = (self.engine.get(), self.tag_for(input.task)) else {
            return Ok(None);
        };
        let EmbedContent::Text(text) = input.content else {
            // Pictures and sound are found by the words next to them.
            return Ok(None);
        };
        let values = engine.vector(&input.task.format_text(text))?;
        Ok(Some(TaggedEmbedding { tag, values }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_its_files_there_are_no_vectors_and_no_error() {
        let gemma = LocalGemma::new(PathBuf::from("/nowhere"));
        let vector = gemma.embed(&EmbedInput::query("when is the meeting"));
        assert_eq!(vector, Ok(None));
        assert_eq!(gemma.tag_for(TaskPrefix::Query), None);
    }

    /// Needs the files: `MONOHARNESS_GEMMA_DIR=<folder> cargo test -p monoharness-reason gemma`.
    #[test]
    fn gemma_knows_a_question_from_what_it_is_not_about() {
        let Some(folder) = std::env::var_os("MONOHARNESS_GEMMA_DIR") else {
            return;
        };
        let gemma = LocalGemma::new(folder.into());
        gemma.load().expect("the model loads");
        let vector = |input: &EmbedInput<'_>| {
            let started = std::time::Instant::now();
            let vector = gemma.embed(input).expect("embeds").expect("is ready");
            eprintln!("{:?}", started.elapsed());
            vector.values
        };
        let known = vector(&EmbedInput::document(
            "Iuran anggota Rp20.000 per bulan, disetor ke Mas Fajar",
        ));
        let near = |text: &str| -> f32 {
            let asked = vector(&EmbedInput::query(text));
            known.iter().zip(&asked).map(|(a, b)| a * b).sum()
        };
        let (asked, chat) = (near("bayar uang bulanan ke siapa?"), near("wkwkwk"));
        eprintln!("{asked} {chat}");
        assert!(asked > chat + 0.03, "{asked} {chat}");
        let long = vector(&EmbedInput::document(&"rapat pengurus ".repeat(5_000)));
        assert_eq!(long.len(), 256);
    }
}
