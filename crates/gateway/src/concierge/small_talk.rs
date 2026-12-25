//! How likely a message of a group is something for the assistant, found without a model call:
//! near to what its instructions are about, and rather asking than chatting.
use monoharness_reason::{EMBEDDING_GEMMA_2_VER, EmbedInput, Embedder};

/// Below this it is small talk. Measured with 144 messages of six Indonesian groups: none of the
/// 72 questions was below it, and a fifth of the small talk was.
const SMALL_TALK: f32 = 0.65;
/// From here on it is likely a question for the assistant (71 of the 72; 39 of 72 others are below).
const QUESTION: f32 = 0.70;

const ASKING: [&str; 6] = [
    "Seseorang bertanya kapan, di mana, berapa, atau bagaimana caranya",
    "Seseorang meminta sesuatu kepada pengurus atau penjual",
    "kapan ya?",
    "berapa harganya?",
    "boleh tidak?",
    "bagaimana caranya?",
];
const CHATTING: [&str; 6] = [
    "Seseorang bercanda atau tertawa",
    "Seseorang mengucapkan terima kasih atau setuju",
    "Seseorang memberi kabar tentang dirinya",
    "Seseorang bicara kepada temannya tentang urusan pribadi",
    "ucapan selamat atau belasungkawa",
    "siap, oke",
];
const MOST_PIECES: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Need {
    SmallTalk,
    Unclear,
    Question,
}

/// What an assistant is there for, as vectors.
pub(super) struct Subject {
    pieces: Vec<Vec<f32>>,
    asking: Vec<Vec<f32>>,
    chatting: Vec<Vec<f32>>,
}

fn vector(embedder: &dyn Embedder, input: &EmbedInput<'_>) -> Option<Vec<f32>> {
    Some(embedder.embed(input).ok()??.values)
}

fn nearest(known: &[Vec<f32>], to: &[f32]) -> f32 {
    let near = |one: &Vec<f32>| one.iter().zip(to).map(|(a, b)| a * b).sum::<f32>();
    known.iter().map(near).fold(-1.0, f32::max)
}

impl Subject {
    /// `None` without the model that the bounds were measured with.
    pub(super) fn of(embedder: &dyn Embedder, instructions: &str) -> Option<Self> {
        if embedder.model_ver() != Some(EMBEDDING_GEMMA_2_VER) {
            return None;
        }
        let examples = |texts: &[&str]| -> Option<Vec<Vec<f32>>> {
            (texts.iter())
                .map(|text| vector(embedder, &EmbedInput::classify(text)))
                .collect()
        };
        let pieces = (instructions.split(['\n', ';']))
            .flat_map(|line| line.split(". "))
            .map(|piece| piece.trim_matches(|c: char| !c.is_alphanumeric()))
            .filter(|piece| piece.chars().count() > 7)
            .take(MOST_PIECES)
            .map(|piece| vector(embedder, &EmbedInput::document(piece)))
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            pieces,
            asking: examples(&ASKING)?,
            chatting: examples(&CHATTING)?,
        })
    }

    pub(super) fn need(&self, embedder: &dyn Embedder, text: &str) -> Need {
        if !text.chars().any(char::is_alphanumeric) {
            return Need::SmallTalk;
        }
        let vectors = vector(embedder, &EmbedInput::query(text))
            .zip(vector(embedder, &EmbedInput::classify(text)));
        let Some((about, tone)) = vectors else {
            return Need::Question;
        };
        let likely = nearest(&self.pieces, &about) + nearest(&self.asking, &tone)
            - nearest(&self.chatting, &tone);
        if likely < SMALL_TALK {
            Need::SmallTalk
        } else if likely < QUESTION {
            Need::Unclear
        } else {
            Need::Question
        }
    }
}
