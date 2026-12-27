//! Submitting turns and percepts to an assistant, and cancelling them.
use super::*;

/// A turn the runtime works on that nobody shows yet: one that went on after a restart, one that
/// started while its place still showed another turn, or one that a schedule started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnseenTurn {
    pub soul_id: String,
    pub turn_id: String,
    pub place: String,
    /// The message that started the turn.
    pub prompt: String,
    pub started_at_ms: u64,
    /// Position of that message in the soul's event log.
    pub first_event: usize,
}

/// What one assistant sends another: in the name of the owner's system, with its origin kept, and
/// no more trusted than what the sender had read.
pub(super) fn delegated_percept(
    owner: ActorId,
    now: monoharness_protocol::Time,
    text: &str,
    sender_soul_id: &str,
    receiver_soul_id: &str,
    place: Option<&str>,
    taint: Taint,
) -> Percept {
    let target = ActorId::new(receiver_soul_id);
    let mut percept = Percept::minimal(
        owner.clone(),
        PlaceId::new(place.unwrap_or("cli:terminal")),
        Audience::new([owner, target.clone()]),
        now,
        OpaquePayload::from_bytes(text.as_bytes()),
    );
    percept.origin_actor = Some(OriginActor::new(ActorId::new(sender_soul_id)));
    percept.taint = taint;
    percept.addressees = vec![target];
    percept.length = Some(text.len() as u64);
    percept
}

impl GatewayOwner {
    /// Continues what the previous process left unfinished, for every soul. Call it once the
    /// plugins are started: they are asked about the actions they were running.
    pub async fn resume_turns(&self) -> Vec<UnseenTurn> {
        let mut souls = self.souls.lock_unpoisoned("souls registry lock").soul_ids();
        souls.retain(|id| id != crate::souls::DEFAULT_SOUL_ID);
        souls.insert(0, crate::souls::DEFAULT_SOUL_ID.to_owned());
        let mut restarted = Vec::new();
        for soul_id in souls {
            match self.resume_turns_of(&soul_id).await {
                Ok(turns) => restarted.extend(turns),
                Err(err) => self.runlog.warn(
                    "turn",
                    &format!("unfinished turns of '{soul_id}' were not resumed: {err}"),
                ),
            }
        }
        restarted
    }

    async fn resume_turns_of(&self, soul_id: &str) -> Result<Vec<UnseenTurn>, crate::GatewayError> {
        let unfinished = match self.handle.has_unfinished_work_live(Some(soul_id)).await? {
            Some(live) => live,
            None => {
                let before = self.handle.read_events_for_soul(Some(soul_id)).await?;
                monoharness_core::has_unfinished_work(&before)
            }
        };
        // Opening a soul starts its plugins, so one with nothing to continue stays closed.
        if !unfinished {
            return Ok(Vec::new());
        }
        let before_seq = self.handle.last_seq_for_soul(Some(soul_id)).await?;
        let input = Input::ResumeTurns {
            approved: Vec::new(),
        };
        self.handle.submit_and_wait_to_soul(soul_id, input).await?;
        let cursor = (before_seq > 0).then(|| monoharness_core::LogSeq::new(before_seq));
        let (_, mut markers) = self
            .handle
            .read_events_after_seq(Some(soul_id), cursor, usize::MAX)
            .await?;
        // A turn that only waits for an answer has nothing new, and still has to be shown.
        for started in self.handle.open_turns(soul_id, false).await? {
            markers.extend(
                self.handle
                    .get_event_for_soul(Some(soul_id), started)
                    .await?,
            );
        }
        let mut restarted: Vec<UnseenTurn> = Vec::new();
        for marker in &markers {
            // Only a client that named its turn waits to see it.
            if let Some((turn, true)) = self.turn_of_marker(soul_id, marker).await?
                && restarted.iter().all(|t| t.turn_id != turn.turn_id)
            {
                restarted.push(turn);
            }
        }
        Ok(restarted)
    }

    /// The turn that `soul_id` works on or waits with at `place`. The next message there joins it,
    /// also when nobody but the runtime started it.
    pub async fn open_turn_at(
        &self,
        soul_id: &str,
        place: &str,
    ) -> Result<Option<UnseenTurn>, crate::GatewayError> {
        let open = self.turns_open(soul_id, true).await?;
        Ok(open.into_iter().rfind(|turn| turn.place == place))
    }

    /// The turns that `soul_id` works on or waits with, in the order in which they began.
    pub(crate) async fn turns_open_of(
        &self,
        soul_id: &str,
    ) -> Result<Vec<UnseenTurn>, crate::GatewayError> {
        self.turns_open(soul_id, false).await
    }

    async fn turns_open(
        &self,
        soul_id: &str,
        opens: bool,
    ) -> Result<Vec<UnseenTurn>, crate::GatewayError> {
        let mut found = Vec::new();
        for started in self.handle.open_turns(soul_id, opens).await? {
            let marker = self
                .handle
                .get_event_for_soul(Some(soul_id), started)
                .await?;
            if let Some(marker) = marker
                && let Some((turn, _)) = self.turn_of_marker(soul_id, &marker).await?
            {
                found.push(turn);
            }
        }
        Ok(found)
    }

    /// The turn that `marker` says has started or gone on, and whether a client named it.
    async fn turn_of_marker(
        &self,
        soul_id: &str,
        marker: &monoharness_core::EventRecord,
    ) -> Result<Option<(UnseenTurn, bool)>, crate::GatewayError> {
        let Some(EventDetail::Verdict { label, .. }) = &marker.detail else {
            return Ok(None);
        };
        let Ok(data) = serde_json::from_slice::<Value>(marker.payload.as_bytes()) else {
            return Ok(None);
        };
        if !matches!(
            (label.as_str(), data["reason"].as_str()),
            ("turn.started", _)
                | ("turn.recovery", Some("restart"))
                | ("turn.failed", Some("restart_loop"))
        ) {
            return Ok(None);
        }
        let (Some(root), Some(turn_id)) =
            (data["root_event_id"].as_u64(), data["turn_id"].as_str())
        else {
            return Ok(None);
        };
        let root = monoharness_protocol::EventId::new(root);
        let Some(message) = self.handle.get_event_for_soul(Some(soul_id), root).await? else {
            return Ok(None);
        };
        let named = matches!(
            &message.detail,
            Some(EventDetail::PerceptMeta { correlation_id: Some(id), .. }) if id.as_str() == turn_id
        );
        let turn = UnseenTurn {
            soul_id: soul_id.to_owned(),
            turn_id: turn_id.to_owned(),
            place: message.place.as_str().to_owned(),
            prompt: String::from_utf8_lossy(message.payload.as_bytes()).into_owned(),
            started_at_ms: message.timestamp_ms.as_millis(),
            first_event: message.seq.as_u64().saturating_sub(1) as usize,
        };
        Ok(Some((turn, named)))
    }

    /// Runs the attachment custody seam over a locally built turn percept before
    /// submission, mirroring the Waist-2 `percept/emit` path: `[attachment:<id>]`
    /// markers in the text resolve into percept attachments (web-scope blobs are
    /// promoted into the actor scope and markers rewritten) and staged handles
    /// promote to permanent custody. Without an attachment seam store this is a no-op.
    fn ingest_turn_attachments(&self, percept: &mut Percept) -> Result<(), AdminError> {
        let Some(store) = self.handle.attachment_store_for_root(&self.data_dir) else {
            return Ok(());
        };
        let mut bridge =
            crate::attachments::GatewayAttachmentBridge::new(store, self.handle.clock().clone());
        bridge
            .ingest_percept_attachments(&BodyId::new("web:chat"), percept)
            .map_err(|e| AdminError::server(e.to_string()))
    }

    /// Runs the attachment seam and pre-queue enrichment over `percept`, then submits it to
    /// `soul_id` (or the default assistant) and waits for the turn.
    async fn submit_turn_percept(
        &self,
        soul_id: Option<&str>,
        mut percept: Percept,
    ) -> Result<Value, AdminError> {
        self.ingest_turn_attachments(&mut percept)?;
        if let Some(pq) = self.handle.pre_queue_service() {
            let _ = pq.enrich_percept_async(&mut percept).await;
        }
        let input = Input::Percept(Box::new(percept));
        let outcome = match soul_id {
            Some(sid) => self.handle.submit_and_wait_to_soul(sid, input).await,
            None => self.handle.submit_and_wait(input).await,
        }
        .map_err(|e| AdminError::server(e.to_string()))?;
        Ok(json!({
            "ok": true,
            "effects_spawned": outcome.effects_spawned,
            "turn_id": outcome.turn_id,
        }))
    }

    /// Delegation delivery: submits `text` to `receiver_soul_id` on behalf of the
    /// registry-authenticated `sender_soul_id`.
    ///
    /// The percept actor is the gateway owner (the admin-socket principal that
    /// already authorized the delegation in the soul registry), with the sender
    /// soul preserved as `origin_actor`. Submitting with the sender soul as the
    /// percept actor made every live delegation fail the inbound RBAC door
    /// (`valve.inbound.rbac: agent_not_permitted`): a soul id is not a registered
    /// person, so Valve refused it like an unregistered guest. Origin-actor
    /// provenance still lets Valve/Core attribute and narrow the turn by sender
    /// (identity-changing capabilities stay stripped for non-owner origins), and
    /// unauthorized senders never reach this path because the registry refuses
    /// spoofed/cycle/depth-exceeding submissions first.
    pub async fn turn_submit_delegated_to_soul(
        &self,
        text: &str,
        sender_soul_id: &str,
        receiver_soul_id: &str,
        place: Option<&str>,
        taint: Taint,
    ) -> Result<Value, AdminError> {
        let percept = delegated_percept(
            self.owner_actor.clone(),
            self.handle.clock().now(),
            text,
            sender_soul_id,
            receiver_soul_id,
            place,
            taint,
        );
        self.submit_turn_percept(Some(receiver_soul_id), percept)
            .await
    }

    /// `turn.submit`: sends `text` into the inbound door as a trusted percept from the owner
    /// (or `actor`) at `place` (default `cli:terminal`) and waits for the owner step.
    pub async fn turn_submit_to_soul(
        &self,
        text: &str,
        actor: Option<&str>,
        place: Option<&str>,
        channel: Option<&str>,
        target_soul_id: &str,
    ) -> Result<Value, AdminError> {
        let actor = actor.map_or_else(|| self.owner_actor.clone(), ActorId::new);
        let taint = if actor == self.owner_actor {
            Taint::Trusted
        } else {
            Taint::Untrusted
        };
        let place = place.unwrap_or("cli:terminal");
        let mut percept = self.words(text, actor, place, target_soul_id, taint);
        percept.channel = channel.map(ChannelId::new);
        self.submit_turn_percept(Some(target_soul_id), percept)
            .await
    }

    /// Sends what the owner wrote in answer to a request for approval, whose record is the event
    /// `request`. It joins the turn that waits for the answer.
    pub async fn turn_submit_answer(
        &self,
        text: &str,
        place: &str,
        soul_id: &str,
        request: u64,
    ) -> Result<Value, AdminError> {
        let owner = self.owner_actor.clone();
        let mut percept = self.words(text, owner, place, soul_id, Taint::Trusted);
        percept.reply_to = Some(monoharness_protocol::EventId::new(request));
        self.submit_turn_percept(Some(soul_id), percept).await
    }

    /// Starts the turn of a schedule, for the owner.
    pub(crate) async fn turn_submit_scheduled(
        &self,
        text: &str,
        place: &str,
        soul_id: &str,
        taint: Taint,
    ) -> Result<Value, AdminError> {
        let owner = self.owner_actor.clone();
        let percept = self.words(text, owner, place, soul_id, taint);
        self.submit_turn_percept(Some(soul_id), percept).await
    }

    fn words(
        &self,
        text: &str,
        actor: ActorId,
        place: &str,
        target_soul_id: &str,
        taint: Taint,
    ) -> Percept {
        let target = ActorId::new(target_soul_id);
        let now = self.handle.clock().now();
        let mut percept = Percept::minimal(
            actor.clone(),
            PlaceId::new(place),
            Audience::new([actor.clone(), target.clone()]),
            now,
            OpaquePayload::from_bytes(text.as_bytes()),
        );
        percept.taint = taint;
        percept.addressees = vec![target];
        percept.length = Some(text.len() as u64);
        percept
    }

    pub async fn turn_submit(
        &self,
        text: &str,
        actor: Option<&str>,
        place: Option<&str>,
        channel: Option<&str>,
    ) -> Result<Value, AdminError> {
        let actor = actor.map_or_else(|| self.owner_actor.clone(), ActorId::new);
        let now = self.handle.clock().now();
        let mut percept = Percept::minimal(
            actor.clone(),
            PlaceId::new(place.unwrap_or("cli:terminal")),
            Audience::new([actor.clone(), ActorId::new("soul")]),
            now,
            OpaquePayload::from_bytes(text.as_bytes()),
        );
        percept.taint = if actor == self.owner_actor {
            Taint::Trusted
        } else {
            Taint::Untrusted
        };
        percept.addressees = vec![ActorId::new("soul")];
        percept.length = Some(text.len() as u64);
        percept.channel = channel.map(ChannelId::new);
        self.submit_turn_percept(None, percept).await
    }

    /// `turn.submit` with a complete client-built percept (the TUI attaches files and lab
    /// actors). It still enters through the inbound door like any body's percept; the admin
    /// socket is owner-only, so the client is trusted to build it.
    pub async fn turn_submit_percept_to_soul(
        &self,
        percept: Percept,
        soul_id: &str,
    ) -> Result<Value, AdminError> {
        self.submit_turn_percept(Some(soul_id), percept).await
    }

    pub async fn turn_submit_percept(&self, percept: Percept) -> Result<Value, AdminError> {
        self.submit_turn_percept(None, percept).await
    }

    /// `turn.cancel` with additive `soul_id`: cancels only that soul's in-flight reasoning, and
    /// only in the conversation at `place` when one is given.
    pub fn turn_cancel_soul(
        &self,
        soul_id: Option<&str>,
        place: Option<&str>,
    ) -> Result<Value, AdminError> {
        self.require_soul_known(soul_id)?;
        if soul_id.is_none() {
            return Ok(self.turn_cancel());
        }
        let n = self.handle.cancel_turn_for_soul(soul_id, place);
        if n > 0 {
            self.runlog.info("turn", "turn cancelled by owner");
        }
        Ok(json!({ "cancelled": n > 0 }))
    }

    /// Marks the logical turn `turn_id` terminal in Core (user Stop / regenerate),
    /// so parked approvals/questions/background jobs cannot wake it later.
    pub async fn turn_cancel_by_id(
        &self,
        soul_id: &str,
        turn_id: &str,
    ) -> Result<Value, AdminError> {
        self.require_soul_known(Some(soul_id))?;
        if !turn_id.starts_with("turn-") {
            return Err(AdminError::invalid_params("invalid turn identifier"));
        }
        let correlation_id = monoharness_protocol::CorrelationId::new(turn_id);
        let outcome = self
            .handle
            .submit_and_wait_to_soul(soul_id, Input::CancelTurn { correlation_id })
            .await
            .map_err(|e| AdminError::server(e.to_string()))?;
        Ok(json!({ "ok": true, "effects_spawned": outcome.effects_spawned }))
    }

    /// Stores what the client was shown of the ended turn `turn_id` in the soul's event log.
    pub async fn turn_view_record(
        &self,
        soul_id: &str,
        turn_id: &str,
        view: &Value,
    ) -> Result<(), AdminError> {
        self.require_soul_known(Some(soul_id))?;
        self.handle
            .submit_and_wait_to_soul(
                soul_id,
                Input::RecordTurnView {
                    correlation_id: monoharness_protocol::CorrelationId::new(turn_id),
                    view: monoharness_protocol::OpaquePayload::from_bytes(
                        view.to_string().as_bytes(),
                    ),
                },
            )
            .await
            .map(|_| ())
            .map_err(|e| AdminError::server(e.to_string()))
    }

    /// `turn.cancel`: `{"cancelled": true|false}`.
    #[must_use]
    pub fn turn_cancel(&self) -> Value {
        let n = self.handle.cancel_turn();
        if n > 0 {
            self.runlog.info("turn", "turn cancelled by owner");
        }
        json!({ "cancelled": n > 0 })
    }
}
