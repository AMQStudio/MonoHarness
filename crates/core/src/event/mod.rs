//! Canonical `EventRecord` types and versioned `MGEV` MessagePack (`rmp-serde`) binary framing (`R-40`, `R-45`).

mod types;

pub use types::*;

use monoharness_protocol::{
    ActorId, AttachmentHandle, Audience, EventId, OpaquePayload, OriginActor, PlaceId,
    TaggedEmbedding, Taint, Time,
};

use crate::gate::DecisionTrace;

const MAGIC: &[u8; 4] = b"MGEV";
const HEADER_LEN: usize = 6;
/// Current `MGEV` wire format version (`[magic: 4][version: u16 LE][rmp_serde(EventRecord)]`).
pub const EVENT_FORMAT_VERSION: u16 = 3;

fn encode_msgpack<T: serde::Serialize>(value: &T, label: &str) -> Vec<u8> {
    rmp_serde::to_vec_named(value).unwrap_or_else(|e| panic!("{label} msgpack serialization: {e}"))
}

fn decode_msgpack<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    label: &str,
) -> Result<T, EventFormatError> {
    let mut de = rmp_serde::Deserializer::new(std::io::Cursor::new(bytes));
    let val = T::deserialize(&mut de)
        .map_err(|e| EventFormatError::MalformedRecord(format!("{label} msgpack decode: {e}")))?;
    let consumed = de.position() as usize;
    if consumed != bytes.len() {
        return Err(EventFormatError::MalformedRecord(format!(
            "trailing bytes after {label} payload ({} bytes)",
            bytes.len() - consumed
        )));
    }
    Ok(val)
}

pub(crate) fn encode_msgpack_value<T: serde::Serialize>(value: &T, label: &str) -> Vec<u8> {
    encode_msgpack(value, label)
}

pub(crate) fn decode_msgpack_value<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    label: &str,
) -> Result<T, EventFormatError> {
    decode_msgpack(bytes, label)
}

impl EventRecord {
    /// Constructs a new root event at the current format version (`seq` and `id` may be `0` until `Store::append`).
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new_root(
        kind: EventKind,
        timestamp_ms: Time,
        actor: ActorId,
        place: PlaceId,
        audience: Audience,
        origin_actor: OriginActor,
        taint: Taint,
        numeric_features: NumericFeatures,
        payload: OpaquePayload,
        attachments: Vec<AttachmentHandle>,
        detail: Option<EventDetail>,
    ) -> Self {
        Self {
            id: EventId::new(0),
            seq: LogSeq::ZERO,
            kind,
            format_version: kind.current_version(),
            timestamp_ms,
            actor,
            place,
            audience,
            origin_actor,
            taint,
            caused_by: Vec::new(),
            numeric_features,
            payload,
            attachments,
            detail,
        }
    }

    /// Constructs a derived event whose `origin_actor` and minimum-trust `taint` are inherited
    /// exclusively from `causing` (never settable from model output).
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn derived_from(
        causing: &Self,
        kind: EventKind,
        timestamp_ms: Time,
        actor: ActorId,
        place: PlaceId,
        audience: Audience,
        extra_taint: Option<Taint>,
        numeric_features: NumericFeatures,
        payload: OpaquePayload,
        attachments: Vec<AttachmentHandle>,
        detail: Option<EventDetail>,
    ) -> Self {
        let mut chain = Vec::with_capacity(1 + causing.caused_by.len());
        if causing.id.as_u64() != 0 {
            chain.push(causing.id);
        }
        for &ancestor in &causing.caused_by {
            if !chain.contains(&ancestor) {
                chain.push(ancestor);
            }
        }
        let taint = match extra_taint {
            Some(extra) => causing.taint.combine(extra),
            None => causing.taint,
        };
        Self {
            id: EventId::new(0),
            seq: LogSeq::ZERO,
            kind,
            format_version: kind.current_version(),
            timestamp_ms,
            actor,
            place,
            audience,
            origin_actor: causing.origin_actor.clone(),
            taint,
            caused_by: chain,
            numeric_features,
            payload,
            attachments,
            detail,
        }
    }

    /// Constructs a derived event from multiple causing events, preserving the primary cause's
    /// `origin_actor` and taking `min(taint)` across all causes.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn derived_from_chain(
        causes: &[&Self],
        fallback_origin: OriginActor,
        kind: EventKind,
        timestamp_ms: Time,
        actor: ActorId,
        place: PlaceId,
        audience: Audience,
        extra_taint: Option<Taint>,
        numeric_features: NumericFeatures,
        payload: OpaquePayload,
        attachments: Vec<AttachmentHandle>,
        detail: Option<EventDetail>,
    ) -> Self {
        let origin_actor = causes
            .first()
            .map_or(fallback_origin, |c| c.origin_actor.clone());
        let mut taint = if causes.is_empty() {
            Taint::Untrusted
        } else {
            Taint::join_min(causes.iter().map(|c| c.taint))
        };
        if let Some(extra) = extra_taint {
            taint = taint.combine(extra);
        }
        let mut chain = Vec::new();
        for cause in causes {
            if cause.id.as_u64() != 0 && !chain.contains(&cause.id) {
                chain.push(cause.id);
            }
            for &ancestor in &cause.caused_by {
                if !chain.contains(&ancestor) {
                    chain.push(ancestor);
                }
            }
        }
        Self {
            id: EventId::new(0),
            seq: LogSeq::ZERO,
            kind,
            format_version: kind.current_version(),
            timestamp_ms,
            actor,
            place,
            audience,
            origin_actor,
            taint,
            caused_by: chain,
            numeric_features,
            payload,
            attachments,
            detail,
        }
    }

    /// Returns this event's [`EventFormat`].
    #[must_use]
    pub const fn format(&self) -> EventFormat {
        EventFormat::new(self.kind, self.format_version)
    }

    /// Returns the recorded [`DecisionTrace`] attached to this `Decision` event, if any.
    #[must_use]
    pub fn decision_trace(&self) -> Option<&DecisionTrace> {
        let Some(EventDetail::Decision {
            trace: Some(trace), ..
        }) = &self.detail
        else {
            return None;
        };
        Some(trace)
    }

    /// Returns any memory embeddings attached directly to this event record.
    #[must_use]
    pub fn attached_embeddings(&self) -> &[TaggedEmbedding] {
        match &self.detail {
            Some(EventDetail::PerceptMeta { embeddings, .. }) => embeddings.as_slice(),
            _ => &[],
        }
    }

    /// Returns event IDs whose vectors were released by a [`EventKind::VectorReleased`] record.
    #[must_use]
    pub fn vector_released_event_ids(&self) -> Vec<EventId> {
        if self.kind != EventKind::VectorReleased {
            return Vec::new();
        }
        let mut ids = self.caused_by.clone();
        match &self.detail {
            Some(EventDetail::Verdict {
                target_event_id, ..
            }) if !ids.contains(target_event_id) => ids.push(*target_event_id),
            Some(EventDetail::VectorReleased { event_id, .. }) if !ids.contains(event_id) => {
                ids.push(*event_id);
            }
            _ => {}
        }
        ids
    }

    /// Extracts `(EventId, Vec<TaggedEmbedding>)` from raw encoded `EventRecord` bytes.
    pub fn extract_attached_embeddings_from_raw(
        bytes: &[u8],
    ) -> Result<Option<(EventId, Vec<TaggedEmbedding>)>, EventFormatError> {
        let rec = Self::decode_and_upcast(bytes)?;
        if rec.kind != EventKind::Percept {
            return Ok(None);
        }
        let embeddings = rec.attached_embeddings();
        if embeddings.is_empty() {
            Ok(None)
        } else {
            Ok(Some((rec.id, embeddings.to_vec())))
        }
    }

    /// Converts an older [`EventRecordV1`] into the current in-memory representation.
    #[must_use]
    pub fn from_v1(v1: EventRecordV1) -> Self {
        Self {
            id: v1.id,
            seq: LogSeq::ZERO,
            kind: v1.kind,
            format_version: v1.kind.current_version(),
            timestamp_ms: v1.timestamp_ms,
            actor: v1.actor,
            place: v1.place,
            audience: v1.audience,
            origin_actor: v1.origin_actor,
            taint: v1.taint,
            caused_by: v1.caused_by.into_iter().collect(),
            numeric_features: NumericFeatures::default(),
            payload: v1.payload,
            attachments: Vec::new(),
            detail: None,
        }
    }

    /// Validates this record's format version against [`EVENT_FORMAT_VERSION`].
    pub fn upcast(mut self) -> Result<Self, EventFormatError> {
        let supported = self.kind.current_version();
        let min_supported = self.kind.min_supported_version();
        if self.format_version < min_supported {
            return Err(EventFormatError::UnsupportedLegacyVersion {
                format: self.format(),
                min_supported,
            });
        }
        if self.format_version > supported {
            return Err(EventFormatError::UnsupportedFutureVersion {
                format: self.format(),
                supported_version: supported,
            });
        }
        self.format_version = supported;
        Ok(self)
    }

    /// Encodes this record as `[4-byte magic b"MGEV"][u16 LE version][rmp_serde(EventRecord)]`.
    #[must_use]
    pub fn encode_bytes(&self) -> Vec<u8> {
        let mut normalized;
        let rec = if self.format_version == EVENT_FORMAT_VERSION {
            self
        } else {
            normalized = self.clone();
            normalized.format_version = EVENT_FORMAT_VERSION;
            &normalized
        };
        let body = encode_msgpack(rec, "EventRecord");
        let mut out = Vec::with_capacity(HEADER_LEN + body.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&EVENT_FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// Encodes an arbitrary format header version (for version-mismatch failure tests).
    #[must_use]
    pub fn encode_with_version_for_test(kind: EventKind, version: u16, id: EventId) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_LEN + 10);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&version.to_le_bytes());
        out.extend_from_slice(&kind.code().to_le_bytes());
        out.extend_from_slice(&id.as_u64().to_le_bytes());
        out
    }

    /// Decodes raw stored bytes using the `MGEV` MessagePack frame, rejecting bad magic,
    /// unsupported format versions, and corrupt or trailing payloads fail-closed.
    pub fn decode_and_upcast(bytes: &[u8]) -> Result<Self, EventFormatError> {
        if bytes.len() < HEADER_LEN {
            return Err(EventFormatError::MalformedRecord(
                "truncated event record header".to_owned(),
            ));
        }
        if &bytes[..4] != MAGIC {
            return Err(EventFormatError::MalformedRecord(
                "invalid event record magic header".to_owned(),
            ));
        }
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        if version < EVENT_FORMAT_VERSION {
            return Err(EventFormatError::UnsupportedLegacyVersion {
                format: EventFormat::new(EventKind::Percept, version),
                min_supported: EVENT_FORMAT_VERSION,
            });
        }
        if version > EVENT_FORMAT_VERSION {
            return Err(EventFormatError::UnsupportedFutureVersion {
                format: EventFormat::new(EventKind::Percept, version),
                supported_version: EVENT_FORMAT_VERSION,
            });
        }
        let rec: Self = decode_msgpack(&bytes[HEADER_LEN..], "event record")?;
        rec.upcast()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DecisionOutcome, EVENT_FORMAT_VERSION, EventDetail, EventFormatError, EventKind,
        EventRecord, ExpectationLifecycleState, LogSeq, NumericFeatures, decode_msgpack,
        encode_msgpack,
    };
    use crate::config::CoreConfig;
    use monoharness_protocol::{
        ActionId, ActorId, AttachmentHandle, Audience, CapabilityId, EmbeddingTag, EventId, FModal,
        HAct, ModalitySlot, OpaquePayload, OrientScore, OriginActor, PlaceId, TaggedEmbedding,
        Taint, Time,
    };

    /// Exhaustive match over all 30 canonical event kinds (fails compilation if any variant is unhandled).
    fn kind_index(kind: EventKind) -> usize {
        match kind {
            EventKind::Percept => 0,
            EventKind::Decision => 1,
            EventKind::WakeStarted => 2,
            EventKind::ModelCall => 3,
            EventKind::Thought => 4,
            EventKind::Withheld => 5,
            EventKind::Action => 6,
            EventKind::ActionFeedback => 7,
            EventKind::Receipt => 8,
            EventKind::ExpectationOpened => 9,
            EventKind::ExpectationChanged => 10,
            EventKind::Verdict => 11,
            EventKind::MemoryUsed => 12,
            EventKind::BeliefChanged => 13,
            EventKind::Evidence => 14,
            EventKind::EpisodeClosed => 15,
            EventKind::SleepRun => 16,
            EventKind::DomainsUpdated => 17,
            EventKind::VectorReleased => 18,
            EventKind::TimingUpdated => 19,
            EventKind::LearningChange => 20,
            EventKind::Rollback => 21,
            EventKind::DoorVerdict => 22,
            EventKind::IdentityChanged => 23,
            EventKind::BodyState => 24,
            EventKind::ActorFacts => 25,
            EventKind::Tick => 26,
            EventKind::Failure => 27,
            EventKind::HardForget => 28,
            EventKind::ConfigLoaded => 29,
        }
    }

    #[test]
    fn all_30_canonical_event_kinds_round_trip() {
        assert_eq!(EventKind::ALL.len(), 30);
        for (i, &kind) in EventKind::ALL.iter().enumerate() {
            assert_eq!(kind_index(kind), i);
            let mut rec = EventRecord::new_root(
                kind,
                Time::from_millis(100 + i as u64),
                ActorId::new("per_alice"),
                PlaceId::new("room:1"),
                Audience::new([ActorId::new("per_alice")]),
                OriginActor::new(ActorId::new("per_alice")),
                Taint::Trusted,
                NumericFeatures {
                    f_modal: Some(FModal([0.1; 10])),
                    orient: vec![OrientScore {
                        actor: ActorId::new("soul"),
                        score: 0.9,
                    }],
                    deg_soul: Some(0.8),
                    dialogue_act_gap: Some(0.4),
                    delta_obs: Some(0.25),
                    length: Some(5),
                    negative_flag: Some(false),
                    repair: Some(false),
                    continued_attention: Some(true),
                    slots: vec![1.0, 2.5],
                },
                OpaquePayload::from_bytes(b"opaque".as_slice()),
                vec![AttachmentHandle {
                    handle_id: "att_1".to_owned(),
                    modality_slot: ModalitySlot::Image,
                    byte_len: 128,
                    expires_at_ms: Time::from_millis(9_999),
                    embed_model_ver: "embeddinggemma-2".to_owned(),
                    filename: None,
                }],
                None,
            );
            rec.id = EventId::new(i as u64 + 1);
            rec.seq = LogSeq::new(i as u64 + 1);
            let bytes = rec.encode_bytes();
            let decoded = EventRecord::decode_and_upcast(&bytes).expect("decode current");
            assert_eq!(decoded, rec);
        }
    }

    #[test]
    fn legacy_and_future_versions_and_corrupt_frames_fail_closed() {
        let legacy =
            EventRecord::encode_with_version_for_test(EventKind::Percept, 2, EventId::new(7));
        let err = EventRecord::decode_and_upcast(&legacy).expect_err("must reject legacy version");
        assert!(matches!(
            err,
            EventFormatError::UnsupportedLegacyVersion {
                min_supported,
                ..
            } if min_supported == EVENT_FORMAT_VERSION
        ));

        let future =
            EventRecord::encode_with_version_for_test(EventKind::Receipt, 99, EventId::new(8));
        let err = EventRecord::decode_and_upcast(&future).expect_err("must reject future version");
        assert!(matches!(
            err,
            EventFormatError::UnsupportedFutureVersion {
                supported_version,
                ..
            } if supported_version == EVENT_FORMAT_VERSION
        ));
        let msg = err.to_string();
        assert!(msg.contains("99"), "missing stored version: {msg}");
        assert!(
            msg.contains(&EVENT_FORMAT_VERSION.to_string()),
            "missing supported version: {msg}"
        );

        assert!(matches!(
            EventRecord::decode_and_upcast(b"MGE"),
            Err(EventFormatError::MalformedRecord(_))
        ));
        assert!(matches!(
            EventRecord::decode_and_upcast(b"XXXX\x03\x00"),
            Err(EventFormatError::MalformedRecord(_))
        ));
        let mut valid = EventRecord::new_root(
            EventKind::Tick,
            Time::from_millis(1),
            ActorId::new("core"),
            PlaceId::new("sys"),
            Audience::new([ActorId::new("core")]),
            OriginActor::new(ActorId::new("core")),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            None,
        )
        .encode_bytes();
        valid.push(0xFF);
        assert!(matches!(
            EventRecord::decode_and_upcast(&valid),
            Err(EventFormatError::MalformedRecord(_))
        ));
    }

    #[test]
    fn origin_and_min_trust_taint_propagate_monotonically_from_causing_event() {
        let mut root = EventRecord::new_root(
            EventKind::Percept,
            Time::from_millis(10),
            ActorId::new("per_alice"),
            PlaceId::new("chat:1"),
            Audience::new([ActorId::new("per_alice")]),
            OriginActor::new(ActorId::new("per_alice")),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            None,
        );
        root.id = EventId::new(1);

        let mut thought = EventRecord::derived_from(
            &root,
            EventKind::Thought,
            Time::from_millis(20),
            ActorId::new("soul"),
            PlaceId::new("chat:1"),
            Audience::new([ActorId::new("per_alice")]),
            Some(Taint::Untrusted),
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            None,
        );
        thought.id = EventId::new(2);
        assert_eq!(thought.origin_actor, root.origin_actor);
        assert_eq!(thought.taint, Taint::Untrusted);
        assert_eq!(thought.caused_by, vec![EventId::new(1)]);

        let action = EventRecord::derived_from(
            &thought,
            EventKind::Action,
            Time::from_millis(30),
            ActorId::new("soul"),
            PlaceId::new("chat:1"),
            Audience::new([ActorId::new("per_alice")]),
            Some(Taint::Trusted),
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            Some(EventDetail::Action {
                action_id: ActionId::new("act-1"),
                capability_id: CapabilityId::new("chat.speak"),
                h_act: Some(HAct::new("blake3:aa")),
                correlation_id: None,
            }),
        );
        assert_eq!(action.origin_actor, root.origin_actor);
        assert_eq!(action.taint, Taint::Untrusted);
        assert_eq!(action.caused_by, vec![EventId::new(2), EventId::new(1)]);

        let details = [
            EventDetail::Decision {
                target_event_id: EventId::new(1),
                outcome: DecisionOutcome::Silent,
                salience: 0.2,
                threshold: 0.7,
                probability: 0.1,
                draw: 0.5,
                reason: None,
                trace: None,
            },
            EventDetail::PerceptMeta {
                addressees: vec![ActorId::new("soul")],
                named: vec![ActorId::new("soul")],
                reply_to: Some(EventId::new(1)),
                correlation_id: None,
                embeddings: vec![TaggedEmbedding {
                    tag: EmbeddingTag {
                        embed_model_ver: "gemma2-256".to_owned(),
                        dim_d: 2,
                        prompt_regime_id: "t_clf".to_owned(),
                    },
                    values: vec![0.6, 0.8],
                }],
                is_dyadic_chat: true,
                answered: 0.0,
                channel: None,
                peer_expertise_margin: Some(0.25),
                history_start: None,
            },
            EventDetail::Withheld {
                target_event_id: EventId::new(2),
                raw_confidence_0_20: 8,
                calibrated_confidence: 0.4,
                report_threshold: 0.6,
                reason: "below certainty bar".to_owned(),
            },
            EventDetail::ActionFeedback {
                action_id: ActionId::new("act-1"),
                correlation_id: None,
                progress: Some(0.5),
                delivered_units: Some(2),
                note: Some("streaming".to_owned()),
            },
            EventDetail::ExpectationTransition {
                expectation_id: EventId::new(5),
                action_id: Some(ActionId::new("act-1")),
                h_act: Some(HAct::new("blake3:aa")),
                from_state: Some(ExpectationLifecycleState::PendingApproval),
                to_state: ExpectationLifecycleState::Approved,
            },
            EventDetail::HardForget {
                target_event_ids: vec![EventId::new(1)],
                target_actor_ids: vec![ActorId::new("per_alice")],
                epoch: 1,
                reason: "erasure".to_owned(),
            },
            EventDetail::ConfigLoaded {
                config: Box::new(CoreConfig {
                    seed: 42,
                    self_guide_enabled: true,
                    ..CoreConfig::default()
                }),
                config_blake3: [0xAB; 32],
            },
        ];
        for detail in details {
            let rec = EventRecord::derived_from(
                &thought,
                EventKind::ExpectationChanged,
                Time::from_millis(40),
                ActorId::new("soul"),
                PlaceId::new("chat:1"),
                Audience::new([ActorId::new("per_alice")]),
                None,
                NumericFeatures::default(),
                OpaquePayload::default(),
                Vec::new(),
                Some(detail),
            );
            let encoded = rec.encode_bytes();
            let decoded = EventRecord::decode_and_upcast(&encoded).expect("detail round-trip");
            assert_eq!(decoded, rec);
        }
    }

    #[test]
    fn default_core_config_roundtrip_preserves_unlimited_budget() {
        let cfg = CoreConfig::default();
        let bytes = encode_msgpack(&cfg, "CoreConfig");
        let decoded: CoreConfig =
            decode_msgpack(&bytes, "CoreConfig").expect("decode default config");
        assert_eq!(decoded, cfg);
        assert_eq!(decoded.max_context_bytes, usize::MAX);
    }
}
