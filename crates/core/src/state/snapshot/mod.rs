//! Deterministic binary snapshot serialization for [`CoreState`] using `MGSN`
//! framing (`[magic: 4][version: u16 LE][blake3: 32][rmp_serde(CoreState)]`).

use monoharness_protocol::{ActorFacts, BodyStatus, OpaquePayload, OwnerSigned};

use crate::blake3;
use crate::event::{EventFormatError, decode_msgpack_value, encode_msgpack_value};
use crate::state::{ActorFactsEntry, CoreState};

const SNAPSHOT_MAGIC: &[u8; 4] = b"MGSN";
/// Current `MGSN` snapshot wire format version (MessagePack body; no legacy compat).
pub const SNAPSHOT_VERSION: u16 = 19;
const SNAPSHOT_HEADER_LEN: usize = 4 + 2 + 32;

/// Encodes `state` as `[4-byte magic b"MGSN"][u16 LE version][32-byte blake3][rmp_serde(CoreState)]`.
#[must_use]
pub fn encode_snapshot(state: &CoreState) -> Vec<u8> {
    let body = encode_msgpack_value(state, "CoreState");
    let checksum = blake3::hash(&body);
    let mut out = Vec::with_capacity(SNAPSHOT_HEADER_LEN + body.len());
    out.extend_from_slice(SNAPSHOT_MAGIC);
    out.extend_from_slice(&SNAPSHOT_VERSION.to_le_bytes());
    out.extend_from_slice(&checksum);
    out.extend_from_slice(&body);
    out
}

/// Decodes a snapshot frame produced by [`encode_snapshot`], rejecting bad magic,
/// unsupported versions, checksum mismatches, corrupt bodies, and trailing bytes fail-closed.
pub fn decode_snapshot(bytes: &[u8]) -> Result<CoreState, EventFormatError> {
    if bytes.len() < SNAPSHOT_HEADER_LEN {
        return Err(EventFormatError::MalformedRecord(
            "truncated snapshot header".to_owned(),
        ));
    }
    if &bytes[..4] != SNAPSHOT_MAGIC {
        return Err(EventFormatError::MalformedRecord(
            "invalid snapshot magic header".to_owned(),
        ));
    }
    let version = u16::from_le_bytes([bytes[4], bytes[5]]);
    if version != SNAPSHOT_VERSION {
        return Err(EventFormatError::MalformedRecord(format!(
            "unsupported snapshot version {version} (supported {SNAPSHOT_VERSION})"
        )));
    }
    let body = &bytes[SNAPSHOT_HEADER_LEN..];
    let expected = &bytes[6..SNAPSHOT_HEADER_LEN];
    let actual = blake3::hash(body);
    if actual.as_slice() != expected {
        return Err(EventFormatError::MalformedRecord(format!(
            "snapshot checksum mismatch: expected {}, got {}",
            blake3::to_hex(
                expected
                    .try_into()
                    .expect("slice length matches SNAPSHOT_HEADER_LEN - 6")
            ),
            blake3::to_hex(&actual)
        )));
    }
    decode_msgpack_value(body, "snapshot")
}

pub(crate) fn encode_body_status(status: BodyStatus) -> u8 {
    match status {
        BodyStatus::Ready => 1,
        BodyStatus::Busy => 2,
        BodyStatus::Degraded => 3,
        BodyStatus::Stopped => 4,
    }
}

pub(crate) fn decode_body_status(code: u8) -> Result<BodyStatus, EventFormatError> {
    match code {
        1 => Ok(BodyStatus::Ready),
        2 => Ok(BodyStatus::Busy),
        3 => Ok(BodyStatus::Degraded),
        4 => Ok(BodyStatus::Stopped),
        other => Err(EventFormatError::MalformedRecord(format!(
            "invalid body status code {other}"
        ))),
    }
}

pub(crate) fn parse_body_status(bytes: &[u8]) -> Result<BodyStatus, EventFormatError> {
    if bytes.is_empty() {
        return Err(EventFormatError::MalformedRecord(
            "empty body status payload".to_owned(),
        ));
    }
    decode_body_status(bytes[0])
}

pub(crate) fn encode_actor_facts_from_msg(facts: &ActorFacts) -> Vec<u8> {
    let entry = ActorFactsEntry {
        alpha_0: facts.alpha_0,
        beta_0: facts.beta_0,
        teacher_weight: facts.teacher_weight,
        trusted_origin: facts.trusted_origin,
        automated_peer: facts.automated_peer,
    };
    encode_msgpack_value(&entry, "ActorFactsEntry")
}

pub(crate) fn decode_actor_facts(bytes: &[u8]) -> Result<ActorFactsEntry, EventFormatError> {
    decode_msgpack_value(bytes, "actor_facts")
}

pub(crate) fn encode_identity_payload(signed: &OwnerSigned<OpaquePayload>) -> Vec<u8> {
    encode_msgpack_value(signed, "identity payload")
}

pub(crate) fn decode_identity_payload(
    bytes: &[u8],
) -> Result<OwnerSigned<OpaquePayload>, EventFormatError> {
    decode_msgpack_value(bytes, "identity payload")
}

#[cfg(test)]
mod tests {
    use monoharness_protocol::{
        ActionId, ActorId, Audience, CapabilityId, EventId, PlaceId, Taint, Time,
    };

    use super::*;
    use crate::consolidation::{RecordSimAttemptParams, SimAttemptOutcome, SimModelCondition};
    use crate::event::LogSeq;
    use crate::state::{ReceiptArtifact, ToolCallFingerprint};
    use crate::working_memory::{PlanStep, PlanStepStatus};

    fn sample_state() -> CoreState {
        let mut state = CoreState::new();
        state.last_seq = LogSeq::new(42);
        state.epoch = 3;
        state.next_action_seq = 9;
        state.last_timestamp_ms = Some(Time::from_millis(123_456));
        let wm = crate::working_memory::WorkingMemoryState {
            active_goal: Some("Ship postcard codecs".to_owned()),
            plan_steps: vec![PlanStep {
                step: "Verify roundtrip".to_owned(),
                status: PlanStepStatus::InProgress,
            }],
            ..Default::default()
        };
        state
            .working_memory
            .insert(PlaceId::new("cli:terminal"), wm);

        let aud = Audience::new([ActorId::new("owner"), ActorId::new("soul")]);
        state.skill_book.record_sim_attempt(RecordSimAttemptParams {
            problem_id: Some(EventId::new(77)),
            root_cause: "cargo: test failure".to_owned(),
            domain: None,
            capability_id: Some(CapabilityId::new("shell.exec")),
            audience: aud.clone(),
            taint: Taint::Trusted,
            what: "Ran cargo test with --all-targets".to_owned(),
            predicted: Some("all tests green".to_owned()),
            outcome: SimAttemptOutcome::Succeeded,
            accepted: true,
            model_condition: SimModelCondition::Universal,
            embedding: None,
            source_event_id: Some(EventId::new(77)),
            timestamp_ms: Time::from_millis(120_000),
        });
        state.store_receipt_artifact(ReceiptArtifact {
            hash_hex: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
            capability_id: CapabilityId::new("shell.exec"),
            action_id: ActionId::new("act-5"),
            audience: aud,
            taint: Taint::Trusted,
            total_bytes: 5_000,
            total_lines: 100,
            content: "line1\nline2\n".to_owned(),
            created_at_ms: Time::from_millis(121_000),
            source_event_ids: vec![EventId::new(77)],
        });
        state.record_tool_fingerprint(
            &PlaceId::new("cli:terminal"),
            ToolCallFingerprint {
                capability_id: CapabilityId::new("shell.exec"),
                args_hash: [0xAB; 32],
            },
        );
        state
    }

    #[test]
    fn snapshot_roundtrip_and_byte_stability() {
        let state = sample_state();
        let bytes_a = encode_snapshot(&state);
        let bytes_b = encode_snapshot(&state);
        assert_eq!(bytes_a, bytes_b, "encode must be byte-deterministic");
        assert_eq!(blake3::hash(&bytes_a), blake3::hash(&bytes_b));

        let decoded = decode_snapshot(&bytes_a).expect("decode snapshot");
        assert_eq!(decoded, state);
        assert_eq!(encode_snapshot(&decoded), bytes_a);
    }

    #[test]
    fn snapshot_rejects_bad_magic_version_checksum_and_trailing_bytes() {
        let valid = encode_snapshot(&sample_state());

        // Truncated header.
        assert!(matches!(
            decode_snapshot(&valid[..SNAPSHOT_HEADER_LEN - 1]),
            Err(EventFormatError::MalformedRecord(_))
        ));

        // Bad magic.
        let mut bad_magic = valid.clone();
        bad_magic[0] ^= 0xFF;
        assert!(matches!(
            decode_snapshot(&bad_magic),
            Err(EventFormatError::MalformedRecord(msg)) if msg.contains("magic")
        ));

        // Unsupported legacy version (e.g. v17).
        let mut legacy = valid.clone();
        legacy[4..6].copy_from_slice(&17u16.to_le_bytes());
        assert!(matches!(
            decode_snapshot(&legacy),
            Err(EventFormatError::MalformedRecord(msg)) if msg.contains("version")
        ));

        // Unsupported future version.
        let mut future = valid.clone();
        future[4..6].copy_from_slice(&(SNAPSHOT_VERSION + 1).to_le_bytes());
        assert!(matches!(
            decode_snapshot(&future),
            Err(EventFormatError::MalformedRecord(msg)) if msg.contains("version")
        ));

        // Corrupt checksum byte.
        let mut bad_sum = valid.clone();
        bad_sum[6] ^= 0x01;
        assert!(matches!(
            decode_snapshot(&bad_sum),
            Err(EventFormatError::MalformedRecord(msg)) if msg.contains("checksum")
        ));

        // Corrupt payload byte (checksum no longer matches).
        let mut bad_body = valid.clone();
        let last = bad_body.len() - 1;
        bad_body[last] ^= 0x01;
        assert!(matches!(
            decode_snapshot(&bad_body),
            Err(EventFormatError::MalformedRecord(msg)) if msg.contains("checksum")
        ));

        // Trailing bytes with recomputed checksum -> postcard trailing-bytes rejection.
        let mut trailing_body = valid[SNAPSHOT_HEADER_LEN..].to_vec();
        trailing_body.push(0x00);
        let trailing_sum = blake3::hash(&trailing_body);
        let mut trailing = Vec::with_capacity(SNAPSHOT_HEADER_LEN + trailing_body.len());
        trailing.extend_from_slice(SNAPSHOT_MAGIC);
        trailing.extend_from_slice(&SNAPSHOT_VERSION.to_le_bytes());
        trailing.extend_from_slice(&trailing_sum);
        trailing.extend_from_slice(&trailing_body);
        assert!(matches!(
            decode_snapshot(&trailing),
            Err(EventFormatError::MalformedRecord(msg)) if msg.contains("trailing")
        ));
    }
}
