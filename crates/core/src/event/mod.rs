//! Canonical `EventRecord` types and versioned `MGEV` binary framing (`R-40`, `R-45`).

mod codec_governance;
mod codec_percept;
mod codec_turn;
mod types;

pub use types::*;

pub(crate) use codec_governance::{decode_core_config, encode_core_config};
pub(crate) use codec_percept::{
    decode_taint, decode_tagged_embeddings_bin, encode_taint, encode_tagged_embeddings_bin,
};
pub(crate) use codec_turn::{
    decode_expect_kind, decode_opt_promise_meta, decode_opt_recurrence_spec,
    decode_opt_sensed_effect, decode_term_reason, encode_expect_kind,
    encode_opt_promise_meta, encode_opt_recurrence_spec, encode_opt_sensed_effect,
    encode_term_reason,
};


use monoharness_protocol::{
    ActorId, AttachmentHandle, Audience, EmbeddingTag, EventId, OpaquePayload, OriginActor,
    PlaceId, TaggedEmbedding, Taint, Time,
};

use crate::gate::DecisionTrace;
use codec_governance::{decode_detail_governance, encode_detail_governance};
use codec_percept::{
    decode_detail_percept, decode_modality, decode_numeric_features, encode_detail_percept,
    encode_modality, encode_numeric_features, skip_numeric_features,
};
use codec_turn::{decode_detail_turn, encode_detail_turn};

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

    /// Recomputes a `Decision` outcome strictly from the numbers stored inside this event record.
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

    /// Extracts `(EventId, Vec<TaggedEmbedding>)` from raw encoded `EventRecord` bytes
    /// without heap-allocating intermediate fields when no embeddings are present.
    pub fn extract_attached_embeddings_from_raw(
        bytes: &[u8],
    ) -> Result<Option<(EventId, Vec<TaggedEmbedding>)>, EventFormatError> {
        let mut r = BinReader::new(bytes);
        let magic = r.fixed::<4>()?;
        if &magic != MAGIC {
            return Err(EventFormatError::MalformedRecord(
                "invalid event record magic header".to_owned(),
            ));
        }
        let kind_code = r.u16()?;
        let Some(kind) = EventKind::from_code(kind_code) else {
            return Err(EventFormatError::MalformedRecord(format!(
                "unknown event kind code {kind_code}"
            )));
        };
        let version = r.u16()?;
        let supported = kind.current_version();
        let min_supported = kind.min_supported_version();
        if version < min_supported {
            return Err(EventFormatError::UnsupportedLegacyVersion {
                format: EventFormat::new(kind, version),
                min_supported,
            });
        }
        if version > supported {
            return Err(EventFormatError::UnsupportedFutureVersion {
                format: EventFormat::new(kind, version),
                supported_version: supported,
            });
        }
        if version == 1 || kind != EventKind::Percept {
            return Ok(None);
        }

        let id = EventId::new(r.u64()?);
        r.skip(16)?; // seq (u64) + timestamp_ms (u64)
        r.skip_bytes()?; // actor
        r.skip_bytes()?; // place
        let aud_len = r.u32()? as usize;
        for _ in 0..aud_len {
            r.skip_bytes()?;
        }
        r.skip_bytes()?; // origin_actor
        r.skip(1)?; // taint
        let cause_len = r.u32()? as usize;
        r.skip(cause_len.saturating_mul(8))?;
        skip_numeric_features(&mut r)?;
        r.skip_bytes()?; // payload
        let att_len = r.u32()? as usize;
        for _ in 0..att_len {
            r.skip_bytes()?; // handle_id
            r.skip(1 + 8 + 8)?; // modality_slot + byte_len + expires_at_ms
            r.skip_bytes()?; // embed_model_ver
        }
        let detail_tag = r.u8()?;
        if !matches!(detail_tag, 12 | 13 | 42) {
            return Ok(None);
        }
        let addr_len = r.u32()? as usize;
        for _ in 0..addr_len {
            r.skip_bytes()?;
        }
        let named_len = r.u32()? as usize;
        for _ in 0..named_len {
            r.skip_bytes()?;
        }
        r.skip_opt(8)?; // reply_to
        r.skip_opt_bytes()?; // correlation_id
        let emb_len = r.u32()? as usize;
        if emb_len == 0 {
            return Ok(None);
        }
        let mut embeddings = Vec::with_capacity(emb_len.min(64));
        for _ in 0..emb_len {
            let embed_model_ver = r.string()?;
            let dim_d = r.u32()?;
            let prompt_regime_id = r.string()?;
            let val_len = r.u32()? as usize;
            let mut values = Vec::with_capacity(val_len.min(4096));
            for _ in 0..val_len {
                values.push(r.f32()?);
            }
            embeddings.push(TaggedEmbedding {
                tag: EmbeddingTag {
                    embed_model_ver,
                    dim_d,
                    prompt_regime_id,
                },
                values,
            });
        }
        Ok(Some((id, embeddings)))
    }

    /// Validates `format_version` and upcasts an older supported [`EventRecordV1`] in memory.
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

    /// Validates this record's format version and upcasts it in memory if older than current.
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

    /// Encodes this record in the current (`v2`) binary format.
    #[must_use]
    pub fn encode_bytes(&self) -> Vec<u8> {
        let mut w = BinWriter::new();
        w.raw(MAGIC);
        w.u16(self.kind.code());
        w.u16(self.kind.current_version());

        w.u64(self.id.as_u64());
        w.u64(self.seq.as_u64());
        w.u64(self.timestamp_ms.as_millis());
        w.str(self.actor.as_str());
        w.str(self.place.as_str());
        w.u32(self.audience.members.len() as u32);
        for member in &self.audience.members {
            w.str(member.as_str());
        }
        w.str(self.origin_actor.actor_id().as_str());
        w.u8(encode_taint(self.taint));
        w.u32(self.caused_by.len() as u32);
        for cause in &self.caused_by {
            w.u64(cause.as_u64());
        }
        encode_numeric_features(&mut w, &self.numeric_features);
        w.bytes(self.payload.as_bytes());
        w.u32(self.attachments.len() as u32);
        for att in &self.attachments {
            w.str(&att.handle_id);
            w.u8(encode_modality(att.modality_slot));
            w.u64(att.byte_len);
            w.u64(att.expires_at_ms.as_millis());
            w.str(&att.embed_model_ver);
        }
        encode_opt_detail(&mut w, self.detail.as_ref());
        w.finish()
    }

    /// Encodes a legacy `v1` record into binary bytes (for backward-compatibility tests).
    #[must_use]
    pub fn encode_v1_bytes(v1: &EventRecordV1) -> Vec<u8> {
        let mut w = BinWriter::new();
        w.raw(MAGIC);
        w.u16(v1.kind.code());
        w.u16(1);
        w.u64(v1.id.as_u64());
        w.u64(v1.timestamp_ms.as_millis());
        w.str(v1.actor.as_str());
        w.str(v1.place.as_str());
        w.u32(v1.audience.members.len() as u32);
        for member in &v1.audience.members {
            w.str(member.as_str());
        }
        w.str(v1.origin_actor.actor_id().as_str());
        w.u8(encode_taint(v1.taint));
        match v1.caused_by {
            Some(c) => {
                w.u8(1);
                w.u64(c.as_u64());
            }
            None => w.u8(0),
        }
        w.bytes(v1.payload.as_bytes());
        w.finish()
    }

    /// Encodes an arbitrary format header version (for future-version failure tests).
    #[must_use]
    pub fn encode_with_version_for_test(kind: EventKind, version: u16, id: EventId) -> Vec<u8> {
        let mut w = BinWriter::new();
        w.raw(MAGIC);
        w.u16(kind.code());
        w.u16(version);
        w.u64(id.as_u64());
        w.finish()
    }

    /// Decodes raw stored bytes, rejecting unsupported newer versions and upcasting older ones in memory.
    pub fn decode_and_upcast(bytes: &[u8]) -> Result<Self, EventFormatError> {
        let mut r = BinReader::new(bytes);
        let magic = r.fixed::<4>()?;
        if &magic != MAGIC {
            return Err(EventFormatError::MalformedRecord(
                "invalid event record magic header".to_owned(),
            ));
        }
        let kind_code = r.u16()?;
        let kind = EventKind::from_code(kind_code).ok_or_else(|| {
            EventFormatError::MalformedRecord(format!("unknown event kind code {kind_code}"))
        })?;
        let version = r.u16()?;
        let format = EventFormat::new(kind, version);
        let supported = kind.current_version();
        let min_supported = kind.min_supported_version();

        if version < min_supported {
            return Err(EventFormatError::UnsupportedLegacyVersion {
                format,
                min_supported,
            });
        }
        if version > supported {
            return Err(EventFormatError::UnsupportedFutureVersion {
                format,
                supported_version: supported,
            });
        }

        if version == 1 {
            let id = EventId::new(r.u64()?);
            let timestamp_ms = Time::from_millis(r.u64()?);
            let actor = ActorId::new(r.string()?);
            let place = PlaceId::new(r.string()?);
            let aud_len = r.u32()? as usize;
            let mut members = Vec::with_capacity(aud_len.min(1024));
            for _ in 0..aud_len {
                members.push(ActorId::new(r.string()?));
            }
            let audience = Audience::new(members);
            let origin_actor = OriginActor::new(ActorId::new(r.string()?));
            let taint = decode_taint(r.u8()?)?;
            let caused_by = match r.u8()? {
                0 => None,
                1 => Some(EventId::new(r.u64()?)),
                tag => {
                    return Err(EventFormatError::MalformedRecord(format!(
                        "invalid v1 caused_by tag {tag}"
                    )));
                }
            };
            let payload = OpaquePayload::from_bytes(r.bytes()?);
            return Ok(Self::from_v1(EventRecordV1 {
                id,
                kind,
                format_version: 1,
                timestamp_ms,
                actor,
                place,
                audience,
                origin_actor,
                taint,
                caused_by,
                payload,
            }));
        }

        // Version 2
        let id = EventId::new(r.u64()?);
        let seq = LogSeq::new(r.u64()?);
        let timestamp_ms = Time::from_millis(r.u64()?);
        let actor = ActorId::new(r.string()?);
        let place = PlaceId::new(r.string()?);
        let aud_len = r.u32()? as usize;
        let mut members = Vec::with_capacity(aud_len.min(1024));
        for _ in 0..aud_len {
            members.push(ActorId::new(r.string()?));
        }
        let audience = Audience::new(members);
        let origin_actor = OriginActor::new(ActorId::new(r.string()?));
        let taint = decode_taint(r.u8()?)?;
        let cause_len = r.u32()? as usize;
        let mut caused_by = Vec::with_capacity(cause_len.min(1024));
        for _ in 0..cause_len {
            caused_by.push(EventId::new(r.u64()?));
        }
        let numeric_features = decode_numeric_features(&mut r)?;
        let payload = OpaquePayload::from_bytes(r.bytes()?);
        let att_len = r.u32()? as usize;
        let mut attachments = Vec::with_capacity(att_len.min(256));
        for _ in 0..att_len {
            let handle_id = r.string()?;
            let modality_slot = decode_modality(r.u8()?)?;
            let byte_len = r.u64()?;
            let expires_at_ms = Time::from_millis(r.u64()?);
            let embed_model_ver = r.string()?;
            attachments.push(AttachmentHandle {
                handle_id,
                modality_slot,
                byte_len,
                expires_at_ms,
                embed_model_ver,
            });
        }
        let detail = decode_opt_detail(&mut r)?;

        Ok(Self {
            id,
            seq,
            kind,
            format_version: supported,
            timestamp_ms,
            actor,
            place,
            audience,
            origin_actor,
            taint,
            caused_by,
            numeric_features,
            payload,
            attachments,
            detail,
        })
    }
}

const MAGIC: &[u8; 4] = b"MGEV";


fn encode_opt_detail(w: &mut BinWriter, detail: Option<&EventDetail>) {
    let Some(detail) = detail else {
        w.u8(0);
        return;
    };
    if encode_detail_percept(w, detail)
        || encode_detail_turn(w, detail)
        || encode_detail_governance(w, detail)
    {
        return;
    }
    unreachable!("all EventDetail variants are handled by domain codecs");
}

fn decode_opt_detail(r: &mut BinReader<'_>) -> Result<Option<EventDetail>, EventFormatError> {
    let tag = r.u8()?;
    if tag == 0 {
        return Ok(None);
    }
    if let Some(d) = decode_detail_percept(tag, r)? {
        return Ok(Some(d));
    }
    if let Some(d) = decode_detail_turn(tag, r)? {
        return Ok(Some(d));
    }
    if let Some(d) = decode_detail_governance(tag, r)? {
        return Ok(Some(d));
    }
    Err(EventFormatError::MalformedRecord(format!(
        "unknown EventDetail tag {tag}"
    )))
}

pub(crate) struct BinWriter {
    buf: Vec<u8>,
}

impl BinWriter {
    pub(crate) fn new() -> Self {
        Self {
            buf: Vec::with_capacity(128),
        }
    }

    pub(crate) fn raw(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    pub(crate) fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub(crate) fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub(crate) fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub(crate) fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub(crate) fn i64(&mut self, v: i64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub(crate) fn f32(&mut self, v: f32) {
        self.buf.extend_from_slice(&v.to_bits().to_le_bytes());
    }

    pub(crate) fn f64(&mut self, v: f64) {
        self.buf.extend_from_slice(&v.to_bits().to_le_bytes());
    }

    pub(crate) fn bytes(&mut self, b: &[u8]) {
        self.u32(u32::try_from(b.len()).unwrap_or(u32::MAX));
        self.buf.extend_from_slice(b);
    }

    pub(crate) fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }

    pub(crate) fn opt_str(&mut self, s: Option<&str>) {
        match s {
            Some(val) => {
                self.u8(1);
                self.str(val);
            }
            None => self.u8(0),
        }
    }

    pub(crate) fn opt_u64(&mut self, v: Option<u64>) {
        match v {
            Some(val) => {
                self.u8(1);
                self.u64(val);
            }
            None => self.u8(0),
        }
    }

    pub(crate) fn opt_f32(&mut self, v: Option<f32>) {
        match v {
            Some(val) => {
                self.u8(1);
                self.f32(val);
            }
            None => self.u8(0),
        }
    }

    pub(crate) fn opt_f64(&mut self, v: Option<f64>) {
        match v {
            Some(val) => {
                self.u8(1);
                self.f64(val);
            }
            None => self.u8(0),
        }
    }

    pub(crate) fn opt_bool(&mut self, v: Option<bool>) {
        match v {
            Some(true) => self.u8(2),
            Some(false) => self.u8(1),
            None => self.u8(0),
        }
    }

    pub(crate) fn finish(self) -> Vec<u8> {
        self.buf
    }
}

pub(crate) struct BinReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub(crate) const fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    pub(crate) fn skip(&mut self, n: usize) -> Result<(), EventFormatError> {
        let Some(end) = self.pos.checked_add(n) else {
            return Err(EventFormatError::MalformedRecord("length overflow".to_owned()));
        };
        if end > self.buf.len() {
            return Err(EventFormatError::MalformedRecord("unexpected EOF".to_owned()));
        }
        self.pos = end;
        Ok(())
    }

    pub(crate) fn skip_bytes(&mut self) -> Result<(), EventFormatError> {
        let len = self.u32()? as usize;
        self.skip(len)
    }

    pub(crate) fn skip_opt(&mut self, n: usize) -> Result<(), EventFormatError> {
        match self.u8()? {
            0 => Ok(()),
            1 => self.skip(n),
            tag => Err(EventFormatError::MalformedRecord(format!(
                "invalid opt tag {tag}"
            ))),
        }
    }

    pub(crate) fn skip_opt_bytes(&mut self) -> Result<(), EventFormatError> {
        match self.u8()? {
            0 => Ok(()),
            1 => self.skip_bytes(),
            tag => Err(EventFormatError::MalformedRecord(format!(
                "invalid opt bytes tag {tag}"
            ))),
        }
    }

    pub(crate) fn fixed<const N: usize>(&mut self) -> Result<[u8; N], EventFormatError> {
        if self.pos + N > self.buf.len() {
            return Err(EventFormatError::MalformedRecord(
                "unexpected EOF".to_owned(),
            ));
        }
        let mut out = [0u8; N];
        out.copy_from_slice(&self.buf[self.pos..self.pos + N]);
        self.pos += N;
        Ok(out)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, EventFormatError> {
        Ok(self.fixed::<1>()?[0])
    }

    pub(crate) fn u16(&mut self) -> Result<u16, EventFormatError> {
        Ok(u16::from_le_bytes(self.fixed::<2>()?))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, EventFormatError> {
        Ok(u32::from_le_bytes(self.fixed::<4>()?))
    }

    pub(crate) fn u64(&mut self) -> Result<u64, EventFormatError> {
        Ok(u64::from_le_bytes(self.fixed::<8>()?))
    }

    pub(crate) fn i64(&mut self) -> Result<i64, EventFormatError> {
        Ok(i64::from_le_bytes(self.fixed::<8>()?))
    }

    pub(crate) fn f32(&mut self) -> Result<f32, EventFormatError> {
        Ok(f32::from_bits(self.u32()?))
    }

    pub(crate) fn f64(&mut self) -> Result<f64, EventFormatError> {
        Ok(f64::from_bits(self.u64()?))
    }

    pub(crate) fn bytes(&mut self) -> Result<Vec<u8>, EventFormatError> {
        let len = self.u32()? as usize;
        if self.pos + len > self.buf.len() {
            return Err(EventFormatError::MalformedRecord(
                "length exceeds buffer".to_owned(),
            ));
        }
        let slice = self.buf[self.pos..self.pos + len].to_vec();
        self.pos += len;
        Ok(slice)
    }

    pub(crate) fn string(&mut self) -> Result<String, EventFormatError> {
        let raw = self.bytes()?;
        String::from_utf8(raw)
            .map_err(|e| EventFormatError::MalformedRecord(format!("invalid UTF-8: {e}")))
    }

    pub(crate) fn opt_string(&mut self) -> Result<Option<String>, EventFormatError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.string()?)),
            tag => Err(EventFormatError::MalformedRecord(format!(
                "invalid opt string tag {tag}"
            ))),
        }
    }

    pub(crate) fn opt_u64(&mut self) -> Result<Option<u64>, EventFormatError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.u64()?)),
            tag => Err(EventFormatError::MalformedRecord(format!(
                "invalid opt u64 tag {tag}"
            ))),
        }
    }

    pub(crate) fn opt_f32(&mut self) -> Result<Option<f32>, EventFormatError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.f32()?)),
            tag => Err(EventFormatError::MalformedRecord(format!(
                "invalid opt f32 tag {tag}"
            ))),
        }
    }

    pub(crate) fn opt_f64(&mut self) -> Result<Option<f64>, EventFormatError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.f64()?)),
            tag => Err(EventFormatError::MalformedRecord(format!(
                "invalid opt f64 tag {tag}"
            ))),
        }
    }

    pub(crate) fn opt_bool(&mut self) -> Result<Option<bool>, EventFormatError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(false)),
            2 => Ok(Some(true)),
            tag => Err(EventFormatError::MalformedRecord(format!(
                "invalid opt bool tag {tag}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DecisionOutcome, EventDetail, EventFormatError, EventKind, EventRecord, EventRecordV1,
        ExpectationLifecycleState, LogSeq, NumericFeatures,
    };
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
                }],
                None,
            );
            rec.id = EventId::new(i as u64 + 1);
            rec.seq = LogSeq::new(i as u64 + 1);
            let bytes = rec.encode_bytes();
            let decoded = EventRecord::decode_and_upcast(&bytes).expect("decode v2");
            assert_eq!(decoded, rec);
        }
    }

    #[test]
    fn v1_upcasts_in_memory_and_future_version_names_format_and_versions() {
        let v1 = EventRecordV1 {
            id: EventId::new(7),
            kind: EventKind::Percept,
            format_version: 1,
            timestamp_ms: Time::from_millis(42_000),
            actor: ActorId::new("per_bob"),
            place: PlaceId::new("cli:0"),
            audience: Audience::new([ActorId::new("per_bob")]),
            origin_actor: OriginActor::new(ActorId::new("per_bob")),
            taint: Taint::Provisional,
            caused_by: Some(EventId::new(3)),
            payload: OpaquePayload::from_bytes(b"legacy".as_slice()),
        };
        let raw_v1 = EventRecord::encode_v1_bytes(&v1);
        let raw_v1_copy = raw_v1.clone();
        let upcasted = EventRecord::decode_and_upcast(&raw_v1).expect("upcast v1");
        assert_eq!(raw_v1, raw_v1_copy);
        assert_eq!(
            upcasted.format_version,
            EventKind::Percept.current_version()
        );
        assert_eq!(upcasted.caused_by, vec![EventId::new(3)]);
        assert_eq!(upcasted.origin_actor, v1.origin_actor);

        let future =
            EventRecord::encode_with_version_for_test(EventKind::Receipt, 99, EventId::new(8));
        let err = EventRecord::decode_and_upcast(&future).expect_err("must reject future version");
        assert!(matches!(
            err,
            EventFormatError::UnsupportedFutureVersion { .. }
        ));
        let msg = err.to_string();
        assert!(msg.contains("receipt"), "missing format name: {msg}");
        assert!(msg.contains("99"), "missing stored version: {msg}");
        assert!(
            msg.contains(&EventKind::Receipt.current_version().to_string()),
            "missing supported version: {msg}"
        );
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
            Some(Taint::Provisional),
            NumericFeatures::default(),
            OpaquePayload::default(),
            Vec::new(),
            None,
        );
        thought.id = EventId::new(2);
        assert_eq!(thought.origin_actor, root.origin_actor);
        assert_eq!(thought.taint, Taint::Provisional);
        assert_eq!(thought.caused_by, vec![EventId::new(1)]);

        // Attempting to pass Trusted extra_taint cannot raise Provisional back to Trusted.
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
        assert_eq!(action.taint, Taint::Provisional);
        assert_eq!(action.caused_by, vec![EventId::new(2), EventId::new(1)]);

        // Check special event details round-trip cleanly.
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
                config: Box::new(crate::config::CoreConfig {
                    seed: 42,
                    self_guide_enabled: true,
                    ..crate::config::CoreConfig::default()
                }),
                config_blake3: [0xAB; 32],
            },
            EventDetail::AdaptFeedbackApplied {
                place: PlaceId::new("chat:1"),
                arm: crate::neural::GateArm::Go,
                reward: -0.5,
                is_delayed_one_sided: true,
                context_hint: [0.8, -0.25],
                source_taint: Taint::Trusted,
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
    fn config_loaded_v1_upcasts_and_rejects_future_version() {
        let v1 = EventRecordV1 {
            id: EventId::new(9),
            kind: EventKind::ConfigLoaded,
            format_version: 1,
            timestamp_ms: Time::from_millis(1_000),
            actor: ActorId::new("core"),
            place: PlaceId::new("core:config"),
            audience: Audience::new([ActorId::new("core")]),
            origin_actor: OriginActor::new(ActorId::new("core")),
            taint: Taint::Trusted,
            caused_by: None,
            payload: OpaquePayload::default(),
        };
        let raw_v1 = EventRecord::encode_v1_bytes(&v1);
        let upcasted = EventRecord::decode_and_upcast(&raw_v1).expect("upcast config_loaded v1");
        assert_eq!(upcasted.kind, EventKind::ConfigLoaded);
        assert_eq!(
            upcasted.format_version,
            EventKind::ConfigLoaded.current_version()
        );

        let future =
            EventRecord::encode_with_version_for_test(EventKind::ConfigLoaded, 99, EventId::new(10));
        let err = EventRecord::decode_and_upcast(&future)
            .expect_err("must reject future config_loaded version");
        assert!(matches!(
            err,
            EventFormatError::UnsupportedFutureVersion { .. }
        ));
        let msg = err.to_string();
        assert!(msg.contains("config_loaded"), "msg={msg}");
        assert!(msg.contains("99"), "msg={msg}");
    }
}
