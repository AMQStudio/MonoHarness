//! Chat places (titled conversations per assistant), chat history and chat turn submission.
use super::*;

impl GatewayOwner {
    fn chat_places_path(&self) -> PathBuf {
        self.data_dir.join("chat_places.json")
    }

    fn load_chat_places(&self) -> ChatPlacesFile {
        match std::fs::read_to_string(self.chat_places_path()) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => ChatPlacesFile::default(),
        }
    }

    fn save_chat_places(&self, file: &ChatPlacesFile) -> Result<(), AdminError> {
        use std::io::Write as _;
        let path = self.chat_places_path();
        let tmp = path.with_extension("json.tmp");
        let fail = |what: &'static str| {
            move |e: std::io::Error| AdminError::server(format!("chat places {what} failed: {e}"))
        };
        let text = serde_json::to_string_pretty(file)
            .map_err(|e| AdminError::server(format!("chat places serialize failed: {e}")))?;
        {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&tmp)
                .map_err(fail("open"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
            }
            writeln!(f, "{text}").map_err(fail("write"))?;
            f.flush().map_err(fail("flush"))?;
        }
        std::fs::rename(&tmp, &path).map_err(fail("rename"))?;
        Ok(())
    }

    pub(super) async fn soul_events(&self, soul_id: &str) -> Result<Vec<EventRecord>, AdminError> {
        let events = if soul_id == crate::souls::DEFAULT_SOUL_ID {
            self.handle.read_events().await
        } else {
            self.handle.read_events_for_soul(Some(soul_id)).await
        };
        events.map_err(|e| AdminError::server(e.to_string()))
    }

    /// Checks that the assistant exists and `place_id` is a valid chat place id.
    fn require_chat_place(&self, soul_id: &str, place_id: &str) -> Result<(), AdminError> {
        self.require_soul_known(Some(soul_id))?;
        if !valid_chat_place_id(place_id) {
            return Err(AdminError::invalid_params(format!(
                "invalid place_id '{place_id}'"
            )));
        }
        Ok(())
    }

    /// Lists chat places (sessions) for a soul, merging event-derived activity
    /// with place metadata; tombstoned places are excluded.
    pub async fn chat_places_list(&self, soul_id: &str) -> Result<Value, AdminError> {
        self.require_soul_known(Some(soul_id))?;
        let events = self.soul_events(soul_id).await?;
        let mut activity: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();
        for ev in &events {
            let place = ev.place.as_str().to_owned();
            let entry = activity.entry(place).or_default();
            if entry.1 == 0 {
                entry.1 = ev.timestamp_ms.as_millis();
            }
            entry.2 = entry.2.max(ev.timestamp_ms.as_millis());
            let is_message = ev.kind == EventKind::Percept
                || matches!(&ev.detail, Some(EventDetail::Action { capability_id, .. }) if capability_id.as_str() == "chat.speak");
            if is_message {
                entry.0 += 1;
            }
        }
        let file = self.load_chat_places();
        let mut place_ids: BTreeSet<String> = activity.keys().cloned().collect();
        for meta in file.places.values() {
            if meta.soul_id == soul_id && !meta.deleted {
                place_ids.insert(meta.place_id.clone());
            }
        }
        let mut places: Vec<Value> = Vec::new();
        for place_id in place_ids {
            let meta = file.places.get(&chat_place_key(soul_id, &place_id));
            if meta.is_some_and(|m| m.deleted) {
                continue;
            }
            let (count, first_ms, last_ms) = activity.get(&place_id).copied().unwrap_or_default();
            places.push(json!({
                "place_id": place_id,
                "title": meta.map_or_else(|| place_id.clone(), |m| m.title.clone()),
                "created_at_ms": meta.map_or(first_ms, |m| m.created_at_ms),
                "updated_at_ms": meta.map_or(last_ms, |m| m.updated_at_ms),
                "last_activity_ms": last_ms,
                "message_count": count,
                "explicit": meta.is_some(),
            }));
        }
        Ok(json!({ "soul_id": soul_id, "places": places }))
    }

    /// Creates (idempotently) a chat place for a soul. The place becomes
    /// explicit in listings even before its first message.
    pub fn chat_places_create(
        &self,
        soul_id: &str,
        place_id: &str,
        title: Option<&str>,
    ) -> Result<Value, AdminError> {
        self.require_chat_place(soul_id, place_id)?;
        let title = title.unwrap_or(place_id);
        if !valid_chat_title(title) {
            return Err(AdminError::invalid_params("invalid place title"));
        }
        let now_ms = self.handle.clock().now().as_millis();
        let mut file = self.load_chat_places();
        let key = chat_place_key(soul_id, place_id);
        if let Some(existing) = file.places.get_mut(&key) {
            if !existing.deleted {
                return Ok(chat_place_view(existing));
            }
            existing.deleted = false;
            existing.title = title.to_owned();
            existing.updated_at_ms = now_ms;
            let view = chat_place_view(existing);
            self.save_chat_places(&file)?;
            return Ok(view);
        }
        let meta = ChatPlaceMeta::new(soul_id, place_id, title, now_ms);
        let view = chat_place_view(&meta);
        file.places.insert(key, meta);
        self.save_chat_places(&file)?;
        Ok(view)
    }

    /// Renames a chat place (creating its metadata entry if event-derived only).
    pub fn chat_places_rename(
        &self,
        soul_id: &str,
        place_id: &str,
        title: &str,
    ) -> Result<Value, AdminError> {
        self.require_chat_place(soul_id, place_id)?;
        if !valid_chat_title(title) {
            return Err(AdminError::invalid_params("invalid place title"));
        }
        let now_ms = self.handle.clock().now().as_millis();
        let mut file = self.load_chat_places();
        let key = chat_place_key(soul_id, place_id);
        let meta = file
            .places
            .entry(key)
            .or_insert_with(|| ChatPlaceMeta::new(soul_id, place_id, title, now_ms));
        meta.title = title.to_owned();
        meta.deleted = false;
        meta.updated_at_ms = now_ms;
        let view = chat_place_view(meta);
        self.save_chat_places(&file)?;
        Ok(view)
    }

    /// Tombstones a chat place: it leaves listings, but events remain auditable
    /// and `chat_history` stays readable.
    pub fn chat_places_delete(&self, soul_id: &str, place_id: &str) -> Result<Value, AdminError> {
        self.require_chat_place(soul_id, place_id)?;
        let now_ms = self.handle.clock().now().as_millis();
        let mut file = self.load_chat_places();
        let key = chat_place_key(soul_id, place_id);
        let meta = file
            .places
            .entry(key)
            .or_insert_with(|| ChatPlaceMeta::new(soul_id, place_id, place_id, now_ms));
        meta.deleted = true;
        meta.updated_at_ms = now_ms;
        self.save_chat_places(&file)?;
        Ok(json!({ "soul_id": soul_id, "place_id": place_id, "deleted": true }))
    }

    /// Ordered chat history for one `(soul_id, place)`: percepts as `user`,
    /// `chat.speak` actions as `assistant`, everything else as `event`.
    pub async fn chat_history(
        &self,
        soul_id: &str,
        place: &str,
        from: usize,
        limit: usize,
    ) -> Result<Value, AdminError> {
        self.require_soul_known(Some(soul_id))?;
        if !valid_chat_place_id(place) {
            return Err(AdminError::invalid_params(format!(
                "invalid place '{place}'"
            )));
        }
        let events = self.soul_events(soul_id).await?;
        let filtered: Vec<&EventRecord> = events
            .iter()
            .filter(|ev| ev.place.as_str() == place)
            .collect();
        let total = filtered.len();
        let limit = if limit == 0 { 200 } else { limit.min(1000) };
        let messages: Vec<Value> = filtered
            .iter()
            .skip(from)
            .take(limit)
            .map(|ev| project_chat_event(ev))
            .collect();
        Ok(json!({
            "soul_id": soul_id,
            "place": place,
            "total": total,
            "from": from,
            "messages": messages,
        }))
    }

    /// Stages an uploaded attachment blob into custody under scope `soul_id`
    /// and returns its handle metadata. MIME is validated against the
    /// pass-through allowlist; the returned `mime_type` is sniffed from bytes
    /// when recognizable.
    pub fn chat_attachment_stage(
        &self,
        soul_id: &str,
        bytes: &[u8],
        mime_type: &str,
    ) -> Result<Value, AdminError> {
        self.require_soul_known(Some(soul_id))?;
        let Some(slot) = crate::attachments::upload_modality_slot_for_mime(mime_type) else {
            return Err(AdminError::invalid_params(format!(
                "unsupported attachment mime_type '{mime_type}'"
            )));
        };
        if bytes.is_empty() || bytes.len() > crate::attachments::MAX_UPLOAD_ATTACHMENT_BYTES {
            return Err(AdminError::invalid_params(format!(
                "attachment size {} out of bounds (max {})",
                bytes.len(),
                crate::attachments::MAX_UPLOAD_ATTACHMENT_BYTES
            )));
        }
        let store = self
            .handle
            .attachment_store_for_root(&self.data_dir)
            .ok_or_else(|| {
                AdminError::server("attachment custody store unavailable for this data dir")
            })?;
        let now = self.handle.clock().now();
        let mut guard = store.lock_unpoisoned("attachment store lock");
        let handle = if bytes.len() <= monoharness_protocol::MAX_INLINE_ATTACHMENT_BYTES {
            guard.ingest_inline_bytes(soul_id, &self.owner_actor, None, slot, bytes, now)
        } else {
            let params = monoharness_protocol::BlobPutParams {
                headers: monoharness_protocol::Waist2Headers::new(format!("chat-upload-{soul_id}")),
                sha256: crate::attachments::sha256_hex(bytes),
                byte_len: bytes.len() as u64,
                inline_bytes: Some(OpaquePayload::from_bytes(bytes.to_vec())),
            };
            let staged = guard
                .put_staged_blob(Some(soul_id), params, now)
                .map_err(|e| AdminError::server(e.to_string()))?;
            guard.promote_staged_blob(
                &staged.blob_ref,
                soul_id,
                &self.owner_actor,
                None,
                slot,
                now,
            )
        }
        .map_err(|e| AdminError::server(e.to_string()))?;
        let slot_name = match handle.modality_slot {
            monoharness_protocol::ModalitySlot::Image => "image",
            monoharness_protocol::ModalitySlot::AudioVoice => "audio_voice",
            monoharness_protocol::ModalitySlot::Video => "video",
            monoharness_protocol::ModalitySlot::SensorBlob => "sensor_blob",
        };
        Ok(json!({
            "handle_id": handle.handle_id,
            "modality_slot": slot_name,
            "mime_type": crate::attachments::sniff_attachment_mime(bytes).unwrap_or(mime_type),
            "byte_len": handle.byte_len,
            "expires_at_ms": handle.expires_at_ms.as_millis(),
        }))
    }

    /// Submits one chat turn carrying custody attachment handles (resolved in
    /// `soul_id` scope, owner scope as fallback). Unknown handles refuse.
    pub async fn chat_turn_submit(
        &self,
        soul_id: &str,
        place: &str,
        text: &str,
        attachment_handle_ids: &[String],
    ) -> Result<Value, AdminError> {
        self.chat_turn_submit_inner(soul_id, place, text, attachment_handle_ids, None)
            .await
    }

    /// Submits or resumes a client-correlated conversation turn.
    pub async fn chat_turn_submit_with_id(
        &self,
        soul_id: &str,
        place: &str,
        text: &str,
        attachment_handle_ids: &[String],
        turn_id: &str,
    ) -> Result<Value, AdminError> {
        if !turn_id.starts_with("turn-")
            || turn_id.len() > 128
            || !turn_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(AdminError::invalid_params("invalid turn identifier"));
        }
        self.chat_turn_submit_inner(soul_id, place, text, attachment_handle_ids, Some(turn_id))
            .await
    }

    async fn chat_turn_submit_inner(
        &self,
        soul_id: &str,
        place: &str,
        text: &str,
        attachment_handle_ids: &[String],
        turn_id: Option<&str>,
    ) -> Result<Value, AdminError> {
        self.require_soul_known(Some(soul_id))?;
        if !valid_chat_place_id(place) {
            return Err(AdminError::invalid_params(format!(
                "invalid place '{place}'"
            )));
        }
        let mut handles = Vec::new();
        if !attachment_handle_ids.is_empty() {
            let store = self
                .handle
                .attachment_store_for_root(&self.data_dir)
                .ok_or_else(|| {
                    AdminError::server("attachment custody store unavailable for this data dir")
                })?;
            let guard = store.lock_unpoisoned("attachment store lock");
            for id in attachment_handle_ids {
                // Deterministic carry-over: web uploads live in the
                // `web` custody scope and every permanent handle embeds its
                // scope (`att:<scope>:<hex>`), so try soul, owner, `web`, and
                // the embedded scope regardless of marker-scope resolution.
                let mut scopes: Vec<String> = vec![
                    soul_id.to_owned(),
                    self.owner_actor.as_str().to_owned(),
                    "web".to_owned(),
                ];
                if let Some(embedded) = id
                    .strip_prefix("att:")
                    .and_then(|rest| rest.split_once(':'))
                    .map(|(scope, _)| scope.to_owned())
                    && !scopes.iter().any(|sc| sc == &embedded)
                {
                    scopes.push(embedded);
                }
                let mut found = None;
                for scope in &scopes {
                    if let Ok(h) = guard.handle_for_scope_id(scope, id) {
                        found = Some(h);
                        break;
                    }
                }
                match found {
                    Some(h) => handles.push(h),
                    None => {
                        self.runlog.warn(
                            "attachments",
                            &format!(
                                "chat_turn_submit unknown attachment handle '{id}' soul='{soul_id}' tried scopes={scopes:?}"
                            ),
                        );
                        return Err(AdminError::invalid_params(format!(
                            "unknown attachment handle '{id}' for soul '{soul_id}'"
                        )));
                    }
                }
            }
        }
        let actor = self.owner_actor.clone();
        let target = ActorId::new(soul_id);
        let now = self.handle.clock().now();
        let mut percept = Percept::minimal(
            actor.clone(),
            PlaceId::new(place),
            Audience::new([actor.clone(), target.clone()]),
            now,
            OpaquePayload::from_bytes(text.as_bytes()),
        );
        percept.taint = Taint::Trusted;
        percept.addressees = vec![target];
        percept.length = Some(text.len() as u64);
        percept.attachments = handles;
        percept.correlation_id = turn_id.map(monoharness_protocol::CorrelationId::new);
        self.turn_submit_percept_to_soul(percept, soul_id).await
    }
}

/// Chat place metadata sidecar (`chat_places.json`): titles/tombstones only;
/// events stay the immutable audit log.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct ChatPlaceMeta {
    soul_id: String,
    place_id: String,
    title: String,
    created_at_ms: u64,
    updated_at_ms: u64,
    deleted: bool,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct ChatPlacesFile {
    #[serde(default)]
    places: BTreeMap<String, ChatPlaceMeta>,
}

impl ChatPlaceMeta {
    fn new(soul_id: &str, place_id: &str, title: &str, now_ms: u64) -> Self {
        Self {
            soul_id: soul_id.to_owned(),
            place_id: place_id.to_owned(),
            title: title.to_owned(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            deleted: false,
        }
    }
}

fn chat_place_key(soul_id: &str, place_id: &str) -> String {
    format!("{soul_id}\u{1f}{place_id}")
}

fn valid_chat_place_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.contains("..")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || ":_-./".contains(c))
}

fn valid_chat_title(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && !s.chars().any(|c| c.is_control())
}

fn chat_place_view(meta: &ChatPlaceMeta) -> Value {
    json!({
        "soul_id": meta.soul_id,
        "place_id": meta.place_id,
        "title": meta.title,
        "created_at_ms": meta.created_at_ms,
        "updated_at_ms": meta.updated_at_ms,
    })
}

fn project_chat_event(ev: &EventRecord) -> Value {
    let (role, text) = match &ev.detail {
        Some(EventDetail::Action { capability_id, .. })
            if capability_id.as_str() == "chat.speak" =>
        {
            ("assistant", chat_text_of_event(ev).unwrap_or_default())
        }
        Some(EventDetail::Failure {
            component, detail, ..
        }) => ("event", format!("{component}: {detail}")),
        _ if ev.kind == EventKind::Percept => ("user", chat_text_of_event(ev).unwrap_or_default()),
        _ => ("event", String::new()),
    };
    json!({
        "event_id": ev.id.as_u64(),
        "kind": ev.kind.as_str(),
        "actor_id": ev.actor.as_str(),
        "place": ev.place.as_str(),
        "timestamp_ms": ev.timestamp_ms.as_millis(),
        "role": role,
        "text": crate::souls::bounded_result_summary(&text),
        "attachment_handle_ids": ev.attachments.iter().map(|h| h.handle_id.clone()).collect::<Vec<_>>(),
    })
}
