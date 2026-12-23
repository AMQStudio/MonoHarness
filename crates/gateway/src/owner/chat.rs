//! Chat turn submission.
use super::*;

impl GatewayOwner {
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
        self.chat_turn_submit_with_addressing(
            soul_id,
            place,
            text,
            attachment_handle_ids,
            turn_id,
            true,
            None,
        )
        .await
    }

    /// Records a person message into `soul_id`'s log at `place`. When `addressed` is false
    /// (uncalled channel member), `percept.addressees` is empty so the member only reads it.
    #[allow(clippy::too_many_arguments)]
    pub async fn chat_turn_submit_with_addressing(
        &self,
        soul_id: &str,
        place: &str,
        text: &str,
        attachment_handle_ids: &[String],
        turn_id: Option<&str>,
        addressed: bool,
        custom_timestamp_ms: Option<u64>,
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
        let now = custom_timestamp_ms
            .map(monoharness_protocol::Time::from_millis)
            .unwrap_or_else(|| self.handle.clock().now());
        let mut aud = vec![actor.clone(), target.clone()];
        if let Some(ch) = self.channel_by_place(place) {
            for m in ch.members {
                let ma = ActorId::new(m);
                if !aud.contains(&ma) {
                    aud.push(ma);
                }
            }
        }
        let mut percept = Percept::minimal(
            actor.clone(),
            PlaceId::new(place),
            Audience::new(aud),
            now,
            OpaquePayload::from_bytes(text.as_bytes()),
        );
        percept.taint = Taint::Trusted;
        percept.addressees = if addressed { vec![target] } else { Vec::new() };
        percept.length = Some(text.len() as u64);
        percept.attachments = handles;
        percept.correlation_id = turn_id.map(monoharness_protocol::CorrelationId::new);
        self.turn_submit_percept_to_soul(percept, soul_id).await
    }

    /// Fans out a person message once to every member of a channel. Only members in
    /// `addressed_members` receive `addressees` and start a turn.
    pub async fn channel_submit_message(
        &self,
        place: &str,
        text: &str,
        attachment_handle_ids: &[String],
        addressed_members: &[String],
    ) -> Result<Vec<(String, Value)>, AdminError> {
        let ch = self
            .channel_by_place(place)
            .ok_or_else(|| AdminError::invalid_params("channel_not_found"))?;
        if ch.pair {
            return Err(AdminError::invalid_params("read_only"));
        }
        let shared_ts = self.handle.clock().now().as_millis();
        let mut results = Vec::new();
        for member in &ch.members {
            let addressed = addressed_members.iter().any(|m| m == member);
            let res = self
                .chat_turn_submit_with_addressing(
                    member,
                    place,
                    text,
                    attachment_handle_ids,
                    None,
                    addressed,
                    Some(shared_ts),
                )
                .await?;
            if addressed {
                results.push((member.clone(), res));
            }
        }
        Ok(results)
    }
}

fn valid_chat_place_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.contains("..")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || ":_-./".contains(c))
}
