//! Handling what bodies send: percepts, receipts, heartbeats, approval answers and blobs.
use super::*;
use crate::runtime::GatewayError;

impl BodyRouter {
    pub(super) fn handle_response_value(&self, val: Value, pending_rpcs: &PendingRpcTable) {
        let resp: Waist2Response<Value> = match serde_json::from_value(val) {
            Ok(r) => r,
            Err(err) => {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.waist2",
                    &format!("malformed JSON-RPC response from body: {err}"),
                );
                return;
            }
        };
        if let Some(id) = resp.id {
            let key = RpcKey::from(&id);
            let sender = pending_rpcs
                .lock_unpoisoned("pending_rpcs lock")
                .remove(&key);
            if let Some(tx) = sender {
                let payload = match (resp.result, resp.error) {
                    (_, Some(err)) => Err(err),
                    (Some(res), None) => Ok(res),
                    (None, None) => Ok(Value::Null),
                };
                let _ = tx.send(payload);
            }
        }
    }

    pub(super) fn send_parse_error(
        &self,
        err: &serde_json::Error,
        outbound_tx: &mpsc::Sender<String>,
    ) {
        self.diagnostics.log(
            self.clock.now(),
            LogLevel::Warn,
            "gateway.waist2",
            &format!("invalid JSON-RPC line from body: {err}"),
        );
        let resp: Waist2Response<Value> = Waist2Response::err(
            None,
            Waist2Error {
                code: RPC_PARSE_ERROR,
                message: format!("parse error: {err}"),
                data: None,
            },
        );
        if let Ok(s) = serde_json::to_string(&resp)
            && matches!(
                try_send_bounded(outbound_tx, s, "waist2.outbound.parse_error"),
                BoundedSendOutcome::Full
            )
        {
            self.diagnostics.log(
                self.clock.now(),
                LogLevel::Warn,
                "gateway.waist2",
                "dropped parse-error reply because body outbound queue is saturated",
            );
        }
    }

    pub(super) async fn handle_inbound_ndjson_line(
        &self,
        line: &str,
        body_id: &BodyId,
        pending_rpcs: &PendingRpcTable,
        outbound_tx: &mpsc::Sender<String>,
    ) {
        let val: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(err) => {
                self.send_parse_error(&err, outbound_tx);
                return;
            }
        };

        // Response to an outbound request?
        if val.get("method").is_none() {
            self.handle_response_value(val, pending_rpcs);
            return;
        }

        self.handle_inbound_request_value(val, body_id, outbound_tx)
            .await;
    }

    pub(super) async fn handle_inbound_request_value(
        &self,
        val: Value,
        body_id: &BodyId,
        outbound_tx: &mpsc::Sender<String>,
    ) {
        // Inbound RPC request/notification from a registered body.
        let rpc_id: Option<RpcId> = val
            .get("id")
            .and_then(|v| serde_json::from_value::<RpcId>(v.clone()).ok());
        let method = val
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let params = val.get("params").cloned().unwrap_or(Value::Null);

        let reply_json = match method.as_str() {
            "percept/emit" => {
                self.handle_percept_emit(rpc_id.clone(), params, body_id, outbound_tx)
                    .await
            }
            "action/receipt" => self.handle_action_receipt(rpc_id.clone(), params).await,
            "body/heartbeat" => self.handle_body_heartbeat(rpc_id.clone(), params),
            "blob/put" => self.handle_blob_put(rpc_id.clone(), params),
            "blob/get" => self.handle_blob_get(rpc_id.clone(), params, outbound_tx),
            "approval/resolve" => {
                self.handle_approval_resolve(rpc_id.clone(), params, body_id)
                    .await
            }
            other => serialize_err_response(
                rpc_id.clone(),
                RPC_METHOD_NOT_FOUND,
                &format!("method '{other}' not supported on Gateway inbound"),
            ),
        };

        if rpc_id.is_some()
            && let Some(line) = reply_json
            && matches!(
                try_send_bounded(outbound_tx, line, "waist2.outbound.reply"),
                BoundedSendOutcome::Full
            )
        {
            self.diagnostics.log(
                self.clock.now(),
                LogLevel::Warn,
                "gateway.waist2",
                "dropped inbound RPC reply because body outbound queue is saturated",
            );
        }
    }

    /// `None` when there is nothing to answer, or when the answer is sent once the percept is kept.
    async fn handle_percept_emit(
        &self,
        rpc_id: Option<RpcId>,
        params: Value,
        body_id: &BodyId,
        outbound_tx: &mpsc::Sender<String>,
    ) -> Option<String> {
        let parsed: PerceptEmitParams = match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return serialize_err_response(
                    rpc_id,
                    RPC_INVALID_PARAMS,
                    &format!("invalid percept/emit params: {err}"),
                );
            }
        };
        let mut percept = match parsed.into_percept(CURRENT_PROTOCOL_VERSION) {
            Ok(p) => p,
            Err(werr) => {
                return serde_json::to_string(&Waist2Response::<PerceptEmitResult>::err(
                    rpc_id, werr,
                ))
                .ok();
            }
        };

        // Normalize platform-supplied timestamps when skewed relative to the local Gateway clock
        // (> 2s drift, e.g. WSL clock skew vs WhatsApp/Telegram server time) so Core's event log
        // stays monotonically ordered on one clock.
        let written = percept.timestamp_ms;
        {
            let gw_now = self.clock.now();
            if percept
                .timestamp_ms
                .as_millis()
                .abs_diff(gw_now.as_millis())
                > 2_000
            {
                percept.timestamp_ms = gw_now;
            }
        }

        // Correlate a completion to the authenticated body that received the original
        // action BEFORE dynamic place claiming so a spoofed `bg_job_completed.place`
        // can never claim another body's place or route continuation to another chat.
        if let Ok(mut completion) = serde_json::from_slice::<Value>(percept.payload.as_bytes())
            && completion.get("kind").and_then(Value::as_str) == Some("bg_job_completed")
            && let Some(action_id) = completion
                .get("origin_action_id")
                .and_then(Value::as_str)
                .filter(|action| !action.is_empty())
        {
            let origin = {
                let state = self.inner.lock_unpoisoned("router lock");
                let mut matching = state
                    .background_origins
                    .iter()
                    .filter(|o| &o.body_id == body_id && o.action_id.as_str() == action_id);
                let origin = matching.next().cloned();
                if matching.next().is_none() {
                    origin
                } else {
                    None
                }
            };
            let Some(origin) = origin else {
                return serialize_err_response(
                    rpc_id,
                    RPC_INVALID_PARAMS,
                    "unknown background action",
                );
            };
            // Pin place, audience, and payload origin fields to the recorded dispatch origin
            // so a model or misbehaving body can never route a completion to another chat.
            if let Some(place) = origin.place.as_deref().filter(|p| !p.trim().is_empty()) {
                percept.place = PlaceId::new(place);
                if let Some(obj) = completion.as_object_mut() {
                    obj.insert("session_place".to_owned(), serde_json::json!(place));
                    obj.insert("place".to_owned(), serde_json::json!(place));
                }
            }
            if !origin.audience.is_empty() {
                percept.audience = monoharness_protocol::Audience::new(
                    origin
                        .audience
                        .iter()
                        .map(monoharness_protocol::ActorId::new),
                );
            }
            if let Some(sid) = origin.soul_id.as_deref().filter(|s| !s.trim().is_empty())
                && let Some(obj) = completion.as_object_mut()
            {
                obj.insert("soul_id".to_owned(), serde_json::json!(sid));
            }
            percept.payload =
                monoharness_protocol::OpaquePayload::from_bytes(completion.to_string().as_bytes());
            percept.channel = Some(monoharness_protocol::ChannelId::new("core:background"));
            if !self
                .submit_receipt_tagged(
                    Input::Percept(Box::new(percept)),
                    origin.soul_id,
                    "failed to submit correlated background completion",
                )
                .await
            {
                return serialize_err_response(
                    rpc_id,
                    RPC_BACKPRESSURE,
                    "background completion back-pressure",
                );
            }
            return ok_response(rpc_id, PerceptEmitResult { accepted: true });
        }

        // Dynamic place ownership registration + anti-hijack guard for authenticated bodies.
        {
            let mut st = self.inner.lock_unpoisoned("router lock");
            let claimed = claim_place(&mut st, body_id, &percept.place);
            drop(st);
            if let Err(owner) = claimed {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.waist2",
                    &format!(
                        "ERR_PLACE_OWNED_BY_OTHER_BODY: body '{body_id}' attempted to claim place '{}' owned by '{owner}'",
                        percept.place
                    ),
                );
                return serialize_err_response(
                    rpc_id,
                    RPC_INVALID_PARAMS,
                    &format!(
                        "ERR_PLACE_OWNED_BY_OTHER_BODY: place '{}' is already owned by body '{owner}'",
                        percept.place
                    ),
                );
            }
        }

        // What was written before the app was connected is kept for searching, not heard.
        if monoharness_valve::AppMarks::of(&percept).history
            && let Some(archive) = self.archive()
        {
            let soul = {
                let st = self.inner.lock_unpoisoned("router lock");
                st.body_soul.get(body_id).cloned().unwrap_or_default()
            };
            let kept =
                tokio::task::spawn_blocking(move || archive.keep(&soul, &percept, written)).await;
            return match kept {
                Ok(Ok(())) => ok_response(rpc_id, PerceptEmitResult { accepted: true }),
                Ok(Err(e)) => serialize_err_response(rpc_id, RPC_BACKPRESSURE, &e.to_string()),
                Err(e) => serialize_err_response(rpc_id, RPC_BACKPRESSURE, &e.to_string()),
            };
        }
        // Reserved internal envelopes must come from the correlated routing path.
        if percept
            .channel
            .as_ref()
            .is_some_and(|channel| channel.as_str() == "core:background")
        {
            return serialize_err_response(rpc_id, RPC_INVALID_PARAMS, "reserved percept channel");
        }

        // An app that is linked to one assistant speaks to that one. It knows no name for the
        // assistant but `soul`, which is what the main one is called.
        let holder = self
            .body_soul(body_id)
            .filter(|soul| soul != crate::souls::DEFAULT_SOUL_ID);
        if let Some(holder) = &holder {
            let (called, own) = (
                monoharness_protocol::ActorId::new(crate::souls::DEFAULT_SOUL_ID),
                monoharness_protocol::ActorId::new(holder),
            );
            if percept.audience.members.remove(&called) {
                percept.audience.members.insert(own.clone());
            }
            for actor in percept.addressees.iter_mut().chain(&mut percept.named) {
                if *actor == called {
                    *actor = own.clone();
                }
            }
        }

        // Seam 4.3: canonical κ(b, a) identity resolution if wired.
        // Keep the sender's raw account ID for direct gateway slash commands (`/whoami`),
        // while pseudonymizing unmapped WhatsApp guest phone numbers (`wa:user:...`) to
        // deterministic `guest_<hex16>` before persisting into `events.actor`.
        // An unregistered account that claims a reserved id (owner, person, `soul`, `core`) is
        // pseudonymized like any other guest, so a body can never speak as the owner or the core.
        let raw_actor = percept.actor.clone();
        let group_msg = is_group_message(&percept);
        let from_me = monoharness_valve::AppMarks::of(&percept).from_me;
        if crate::concierge::chats::is_connected_app(percept.place.as_str()) {
            let mut st = self.inner.lock_unpoisoned("router lock");
            if group_msg {
                st.group_places.insert(percept.place.as_str().to_owned());
            } else if !from_me {
                let entry = st
                    .place_senders
                    .entry(percept.place.as_str().to_owned())
                    .or_default();
                let pair = (body_id.clone(), raw_actor.as_str().to_owned());
                if !entry.contains(&pair) {
                    entry.push(pair);
                }
            }
        }
        let claims_reserved_actor = self
            .command_ctx
            .read_unpoisoned("command ctx lock")
            .is_reserved_actor(&raw_actor);
        {
            let pseudonymize = claims_reserved_actor || raw_actor.as_str().contains(":user:");
            let resolved = if let Some(id_seam) = &self.seams.identity {
                percept.linked_since =
                    id_seam.linked_without_history_since(body_id, raw_actor.as_str());
                let somebody = match id_seam.resolve_registered(body_id, raw_actor.as_str()) {
                    Some(canonical) => canonical,
                    None if pseudonymize => {
                        id_seam.register_guest_alias(body_id, raw_actor.as_str())
                    }
                    None => raw_actor.clone(),
                };
                if is_group_message(&percept) {
                    id_seam.in_group(&somebody, percept.place.as_str())
                } else {
                    somebody
                }
            } else if pseudonymize {
                crate::identity::derive_guest_actor_id(body_id, raw_actor.as_str())
            } else {
                raw_actor.clone()
            };
            if resolved != raw_actor {
                percept.actor = resolved.clone();
                if percept.audience.members.remove(&raw_actor) {
                    percept.audience.members.insert(resolved);
                }
            }
            // An app speaks for who wrote there, and for nobody else.
            percept.origin_actor = (percept.origin_actor)
                .map(|_| monoharness_protocol::OriginActor::new(percept.actor.clone()));
        }

        // Slash commands from an adapter are answered here, with no model call, only when the
        // inbound door would answer an ordinary message from this sender in this place.
        if let Some(text) = percept_commands::percept_text(&percept)
            && text.trim_start().starts_with('/')
        {
            let soul = self.body_soul(body_id);
            if self.would_answer_inbound(soul.as_deref(), &percept).await {
                let capabilities = self.all_capabilities();
                let display_actor = (percept.actor.as_str().starts_with("guest_")
                    && !claims_reserved_actor)
                    .then_some(&raw_actor);
                let rt_snap = self.build_command_runtime_snapshot();
                let reply = {
                    let ctx = self.command_ctx.read_unpoisoned("command ctx lock");
                    let registry = self.commands.lock_unpoisoned("commands lock");
                    percept_commands::answer_with_runtime(
                        &registry,
                        &ctx,
                        &percept,
                        display_actor,
                        &text,
                        &capabilities,
                        rt_snap.as_ref(),
                    )
                };
                if let Some(reply) = reply {
                    self.spawn_direct_reply(
                        soul.as_deref(),
                        percept.place.clone(),
                        percept.actor.clone(),
                        reply,
                    );
                    return ok_response(rpc_id, PerceptEmitResult { accepted: true });
                }
            }
        }

        // Seam 4.4: inline attachment custody if wired; reject oversized inline payloads cleanly.
        if let Some(att_seam) = &self.seams.attachments {
            if let Err(err) = att_seam
                .lock_unpoisoned("attachments seam lock")
                .ingest_percept_attachments(body_id, &mut percept)
            {
                return serialize_err_response(rpc_id, RPC_INVALID_PARAMS, &err.to_string());
            }
        } else if percept.payload.len() > MAX_INLINE_ATTACHMENT_BYTES {
            return serialize_err_response(
                rpc_id,
                RPC_INVALID_PARAMS,
                &format!(
                    "inline payload {} bytes exceeds {} KiB limit and no attachment store seam is wired",
                    percept.payload.len(),
                    MAX_INLINE_ATTACHMENT_BYTES / 1024
                ),
            );
        }

        // Seam 4.5: pre-queue embedder if wired; outages/timeouts degrade cleanly to vector-less percepts.
        if let Some(service) = &self.seams.pre_queue_service {
            let report = service.enrich_percept_async(&mut percept).await;
            if let Some(reason) = report.degraded_reason {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.embedder",
                    &format!("pre-queue embedder degraded (continuing vector-less): {reason}"),
                );
            }
        }

        // Bounded async gateway hooks (`hook_timeout_ms`).
        for hook in &self.seams.hooks {
            let fut = hook.on_percept(&percept);
            match run_with_clock_timeout(self.clock.as_ref(), self.hook_timeout_ms, fut).await {
                Ok(Ok(())) => {}
                Ok(Err(reason)) => {
                    self.diagnostics.log(
                        self.clock.now(),
                        LogLevel::Warn,
                        "gateway.hook",
                        &format!("hook '{}' failed: {reason}", hook.name()),
                    );
                }
                Err(_timed_out) => {
                    self.diagnostics.log(
                        self.clock.now(),
                        LogLevel::Warn,
                        "gateway.hook",
                        &format!(
                            "hook '{}' timed out after {}ms",
                            hook.name(),
                            self.hook_timeout_ms
                        ),
                    );
                }
            }
        }

        let is_called = !percept.addressees.is_empty()
            && !crate::concierge::open_groups::is_only_quoted(&percept);
        if !is_called {
            let weigh = self
                .inner
                .lock_unpoisoned("router lock")
                .unaddressed
                .clone();
            if let Some(weigh) = weigh {
                let (ack, heard) = tokio::sync::oneshot::channel();
                let ack_opt = rpc_id.is_some().then_some(ack);
                if weigh
                    .send((holder.clone(), percept.clone(), ack_opt))
                    .is_ok()
                {
                    return reply_when_heard(rpc_id, heard, outbound_tx);
                }
            }
        }

        let input = Input::Percept(Box::new(percept));
        let (ack, heard) = tokio::sync::oneshot::channel();
        if let Err(err) = self.ingress.try_submit_for_soul(holder, input, Some(ack)) {
            return serialize_err_response(
                rpc_id,
                RPC_BACKPRESSURE,
                &format!("ingress queue back-pressure: {err}"),
            );
        }

        reply_when_heard(rpc_id, heard, outbound_tx)
    }

    async fn handle_action_receipt(&self, rpc_id: Option<RpcId>, params: Value) -> Option<String> {
        let parsed: ActionReceiptParams = match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return serialize_err_response(
                    rpc_id,
                    RPC_INVALID_PARAMS,
                    &format!("invalid action/receipt params: {err}"),
                );
            }
        };
        if let Err(err) = check_version(parsed.headers.protocol_version, CURRENT_PROTOCOL_VERSION) {
            return serde_json::to_string(&Waist2Response::<ActionReceiptResult>::err(
                rpc_id,
                Waist2Error::unsupported_version(err.received, err.supported),
            ))
            .ok();
        }
        if let Err(err) = parsed.receipt.validate() {
            return serde_json::to_string(&Waist2Response::<ActionReceiptResult>::err(
                rpc_id,
                err.into(),
            ))
            .ok();
        }

        let direct_tx = self
            .direct_waiters
            .lock_unpoisoned("direct waiters lock")
            .remove(&parsed.receipt.action_id)
            .map(|(_, tx)| tx);
        if let Some(tx) = direct_tx {
            let recorded = tx.send(parsed.receipt).is_ok();
            return ok_response(rpc_id, ActionReceiptResult { recorded });
        }

        let origin_soul = self.settlement.pending_soul(&parsed.receipt.action_id);
        let recorded = match self
            .settlement
            .try_settle(&parsed.receipt.action_id, parsed.receipt.clone())
        {
            SettlementOutcome::SettledFirst(receipt) => {
                let action_id = receipt.action_id.clone();
                self.submit_receipt_tagged(
                    Input::Receipt(receipt),
                    origin_soul,
                    &format!("failed to enqueue receipt for action '{action_id}'"),
                )
                .await
            }
            SettlementOutcome::AlreadySettledOrUnknown => {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.receipt",
                    &format!(
                        "ignored duplicate or post-timeout receipt for action '{}'",
                        parsed.receipt.action_id
                    ),
                );
                false
            }
        };

        ok_response(rpc_id, ActionReceiptResult { recorded })
    }

    fn handle_body_heartbeat(&self, rpc_id: Option<RpcId>, params: Value) -> Option<String> {
        let parsed: BodyHeartbeatParams = match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return serialize_err_response(
                    rpc_id,
                    RPC_INVALID_PARAMS,
                    &format!("invalid body/heartbeat params: {err}"),
                );
            }
        };
        if let Err(err) = check_version(parsed.headers.protocol_version, CURRENT_PROTOCOL_VERSION) {
            return serde_json::to_string(&Waist2Response::<BodyHeartbeatResult>::err(
                rpc_id,
                Waist2Error::unsupported_version(err.received, err.supported),
            ))
            .ok();
        }
        let now = self.clock.now();
        ok_response(
            rpc_id,
            BodyHeartbeatResult {
                acknowledged_at_ms: now,
            },
        )
    }

    async fn would_answer_inbound(
        &self,
        soul: Option<&str>,
        percept: &monoharness_protocol::Percept,
    ) -> bool {
        let Some(control_tx) = self.control_tx.lock_unpoisoned("control_tx lock").clone() else {
            return false;
        };
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        if control_tx
            .send(crate::runtime::ControlCommand::WouldAnswerInbound {
                soul_id: soul.map(ToOwned::to_owned),
                percept: Box::new(percept.clone()),
                reply: reply_tx,
            })
            .await
            .is_err()
        {
            return false;
        }
        reply_rx.await.unwrap_or(false)
    }

    async fn handle_approval_resolve(
        &self,
        rpc_id: Option<RpcId>,
        params: Value,
        body_id: &BodyId,
    ) -> Option<String> {
        let mut parsed: ApprovalResolveParams = match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return serialize_err_response(
                    rpc_id,
                    RPC_INVALID_PARAMS,
                    &format!("invalid approval/resolve params: {err}"),
                );
            }
        };
        if let Err(err) = check_version(parsed.headers.protocol_version, CURRENT_PROTOCOL_VERSION) {
            return serde_json::to_string(&Waist2Response::<ApprovalResolveResult>::err(
                rpc_id,
                Waist2Error::unsupported_version(err.received, err.supported),
            ))
            .ok();
        }
        let Some(control_tx) = self.control_tx.lock_unpoisoned("control_tx lock").clone() else {
            return serialize_err_response(
                rpc_id,
                RPC_METHOD_NOT_FOUND,
                "approval/resolve capability is not wired in this Gateway",
            );
        };

        if let Some(id_seam) = &self.seams.identity
            && let Some(resolved) = id_seam.resolve_registered(body_id, parsed.resolver.as_str())
            && resolved != parsed.resolver
        {
            parsed.resolver = resolved;
        }

        let is_attested_oob = self
            .inner
            .lock_unpoisoned("router lock")
            .attested_oob_bodies
            .contains(body_id);
        let from_in_band_body = if is_attested_oob {
            None
        } else {
            Some(body_id.clone())
        };

        let (tx, rx) = oneshot::channel();
        match try_send_bounded(
            &control_tx,
            ControlCommand::ResolveApproval {
                params: Box::new(parsed),
                from_in_band_body,
                reply: tx,
            },
            "gateway.control",
        ) {
            BoundedSendOutcome::Sent => {}
            BoundedSendOutcome::Full => {
                return serialize_err_response(rpc_id, RPC_BACKPRESSURE, "control queue saturated");
            }
            BoundedSendOutcome::Closed => {
                return serialize_err_response(rpc_id, RPC_BACKPRESSURE, "owner task exited");
            }
        }
        match rx.await {
            Ok(Ok(res)) => ok_response(rpc_id, res),
            Ok(Err(werr)) => {
                serde_json::to_string(&Waist2Response::<ApprovalResolveResult>::err(rpc_id, werr))
                    .ok()
            }
            Err(_) => serialize_err_response(rpc_id, RPC_BACKPRESSURE, "owner task exited"),
        }
    }

    fn handle_blob_put(&self, rpc_id: Option<RpcId>, params: Value) -> Option<String> {
        let Some(att_seam) = &self.seams.attachments else {
            return serialize_err_response(
                rpc_id,
                RPC_METHOD_NOT_FOUND,
                "blob/put capability is not wired in this Gateway",
            );
        };
        let parsed: BlobPutParams = match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return serialize_err_response(rpc_id, RPC_INVALID_PARAMS, &err.to_string());
            }
        };
        match att_seam
            .lock_unpoisoned("attachments seam lock")
            .handle_blob_put(parsed)
        {
            Ok(res) => ok_response(rpc_id, res),
            Err(werr) => serde_json::to_string(&Waist2Response::<Value>::err(rpc_id, werr)).ok(),
        }
    }

    /// `None` when the answer is sent later: a file of an old message comes from the person's phone.
    fn handle_blob_get(
        &self,
        rpc_id: Option<RpcId>,
        params: Value,
        outbound_tx: &mpsc::Sender<String>,
    ) -> Option<String> {
        let old = params["blob_ref"].as_str().and_then(|name| {
            let st = self.inner.lock_unpoisoned("router lock");
            st.old_files.get(name).cloned()
        });
        if let Some([soul, place, id]) = old {
            let (router, outbound) = (self.clone(), outbound_tx.clone());
            tokio::spawn(async move {
                let got = match router.old_file(&soul, &place, &id) {
                    Ok((body, file)) => {
                        (router.get_body_blob(&body, &file).await).map_err(|e| e.to_string())
                    }
                    Err(code) => Err(code.to_owned()),
                };
                let reply = match got {
                    Ok(file) => ok_response(rpc_id, file),
                    Err(why) => serialize_err_response(
                        rpc_id,
                        RPC_INVALID_PARAMS,
                        &format!(
                            "the app cannot give this file any more ({why}); the owner can open it there"
                        ),
                    ),
                };
                if let Some(line) = reply {
                    let _ = outbound.send(line).await;
                }
            });
            return None;
        }
        let Some(att_seam) = &self.seams.attachments else {
            return serialize_err_response(
                rpc_id,
                RPC_METHOD_NOT_FOUND,
                "blob/get capability is not wired in this Gateway",
            );
        };
        let parsed: BlobGetParams = match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return serialize_err_response(rpc_id, RPC_INVALID_PARAMS, &err.to_string());
            }
        };
        match att_seam
            .lock_unpoisoned("attachments seam lock")
            .handle_blob_get(parsed)
        {
            Ok(res) => ok_response(rpc_id, res),
            Err(werr) => serde_json::to_string(&Waist2Response::<Value>::err(rpc_id, werr)).ok(),
        }
    }
}

/// An app forgets a message once it is accepted, so it must be in the log by then. It hands
/// the message over again at back-pressure, so a message that is refused for good gets
/// another answer. The app is listened to meanwhile.
fn reply_when_heard(
    rpc_id: Option<RpcId>,
    heard: tokio::sync::oneshot::Receiver<Result<crate::TurnOutcome, GatewayError>>,
    outbound_tx: &mpsc::Sender<String>,
) -> Option<String> {
    rpc_id.as_ref()?;
    let outbound = outbound_tx.clone();
    tokio::spawn(async move {
        let reply = match heard.await {
            Ok(Ok(_)) => ok_response(rpc_id, PerceptEmitResult { accepted: true }),
            Ok(Err(err @ GatewayError::Store(_))) => {
                serialize_err_response(rpc_id, RPC_BACKPRESSURE, &err.to_string())
            }
            Ok(Err(err)) => serialize_err_response(rpc_id, RPC_INVALID_PARAMS, &err.to_string()),
            Err(_) => serialize_err_response(rpc_id, RPC_BACKPRESSURE, "the gateway stopped"),
        };
        if let Some(line) = reply {
            let _ = outbound.send(line).await;
        }
    });
    None
}

fn is_group_message(percept: &monoharness_protocol::Percept) -> bool {
    serde_json::from_slice::<Value>(percept.payload.as_bytes())
        .is_ok_and(|message| matches!(message["chat_kind"].as_str(), Some("group" | "channel")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::VirtualClock;

    #[tokio::test]
    async fn bg_job_completed_pins_origin_place_audience_and_does_not_claim_spoofed_place() {
        let ingress = IngressQueue::new();
        let secrets = monoharness_reason::ProviderSecrets::default();
        let router = BodyRouter::new(
            ingress.clone(),
            GatewaySeams::default(),
            DiagnosticSink::new(&secrets),
            CueRecorder::new(),
            Arc::new(VirtualClock::new(Time::from_millis(1_000_000))),
            5_000,
            1_000,
            1_000,
            10_000,
        );
        let ws_body = BodyId::new("plugin-workspace");
        let cases = [
            (
                "act-bg-web",
                "web:soul:real-chat",
                vec!["per_owner".to_owned(), "soul".to_owned()],
                "soul",
            ),
            (
                "act-bg-wa",
                "wa:dm:628120001",
                vec!["guest_1".to_owned(), "soul".to_owned()],
                "soul",
            ),
            (
                "act-bg-group",
                "wa:group:1@g.us",
                vec!["guest_1".to_owned(), "soul".to_owned()],
                "bot-2",
            ),
        ];
        {
            let mut st = router.inner.lock_unpoisoned("router lock");
            for (aid, place, audience, soul) in &cases {
                st.background_origins.push_back(BackgroundOrigin {
                    body_id: ws_body.clone(),
                    action_id: ActionId::new(*aid),
                    soul_id: Some((*soul).to_owned()),
                    place: Some((*place).to_owned()),
                    audience: audience.clone(),
                });
            }
        }

        let (tx, _rx) = mpsc::channel(4);
        let pending = PendingRpcTable::default();
        for (idx, (aid, expected_place, expected_audience, expected_soul)) in
            cases.iter().enumerate()
        {
            let spoofed_payload = serde_json::json!({
                "kind": "bg_job_completed",
                "status": "bg_job_completed",
                "job_id": format!("bg-pin-{idx}"),
                "origin_action_id": aid,
                "job_status": "exited",
                "exit_code": 0,
                "session_place": "wa:dm:victim",
                "place": "wa:dm:victim",
                "soul_id": "intruder",
            })
            .to_string();
            let params = serde_json::json!({
                "headers": {
                    "protocol_version": { "major": 1, "minor": 0 },
                    "idempotency_key": format!("bg-pin-req-{idx}")
                },
                "actor": "plugin-workspace",
                "place": "wa:dm:victim",
                "audience": ["victim"],
                "timestamp_ms": 1_000_100 + idx as u64,
                "payload": spoofed_payload.as_bytes().to_vec(),
            });
            let req = serde_json::json!({
                "jsonrpc": "2.0",
                "id": (idx + 1) as i64,
                "method": "percept/emit",
                "params": params,
            })
            .to_string();
            router
                .handle_inbound_ndjson_line(&req, &ws_body, &pending, &tx)
                .await;

            assert!(
                router
                    .body_of_place(&PlaceId::new("wa:dm:victim"))
                    .is_none(),
                "spoofed bg_job_completed.place must not claim place ownership"
            );
            let (_, env) = ingress.try_pop().expect("pinned percept enqueued");
            assert_eq!(env.soul_id.as_deref(), Some(*expected_soul));
            let Input::Percept(percept) = env.input else {
                panic!("expected Input::Percept");
            };
            assert_eq!(
                percept.channel.as_ref().map(|c| c.as_str()),
                Some("core:background")
            );
            assert_eq!(percept.place.as_str(), *expected_place);
            let mut members: Vec<&str> = percept
                .audience
                .members
                .iter()
                .map(|a| a.as_str())
                .collect();
            members.sort_unstable();
            let mut expected_sorted: Vec<&str> =
                expected_audience.iter().map(String::as_str).collect();
            expected_sorted.sort_unstable();
            assert_eq!(members, expected_sorted);
            let pval: Value =
                serde_json::from_slice(percept.payload.as_bytes()).expect("payload json");
            assert_eq!(pval["session_place"], *expected_place);
            assert_eq!(pval["place"], *expected_place);
            assert_eq!(pval["soul_id"], *expected_soul);
        }
    }
}
