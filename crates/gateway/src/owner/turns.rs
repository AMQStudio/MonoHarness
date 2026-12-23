//! Submitting turns and percepts to an assistant, and cancelling them.
use super::*;

impl GatewayOwner {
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
        Ok(json!({ "ok": true, "effects_spawned": outcome.effects_spawned }))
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
    ) -> Result<Value, AdminError> {
        let actor = self.owner_actor.clone();
        let target = ActorId::new(receiver_soul_id);
        let now = self.handle.clock().now();
        let mut percept = Percept::minimal(
            actor.clone(),
            PlaceId::new("cli:terminal"),
            Audience::new([actor.clone(), target.clone()]),
            now,
            OpaquePayload::from_bytes(text.as_bytes()),
        );
        percept.origin_actor = Some(OriginActor::new(ActorId::new(sender_soul_id)));
        percept.taint = Taint::Trusted;
        percept.addressees = vec![target];
        percept.length = Some(text.len() as u64);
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
        let target = ActorId::new(target_soul_id);
        let now = self.handle.clock().now();
        let mut percept = Percept::minimal(
            actor.clone(),
            PlaceId::new(place.unwrap_or("cli:terminal")),
            Audience::new([actor.clone(), target.clone()]),
            now,
            OpaquePayload::from_bytes(text.as_bytes()),
        );
        percept.taint = if actor == self.owner_actor {
            Taint::Trusted
        } else {
            Taint::Untrusted
        };
        percept.addressees = vec![target];
        percept.length = Some(text.len() as u64);
        percept.channel = channel.map(ChannelId::new);
        self.submit_turn_percept(Some(target_soul_id), percept)
            .await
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
