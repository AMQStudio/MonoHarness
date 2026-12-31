//! Assistants (souls): listing, per-assistant config, grants and lifecycle.
use super::*;
use crate::changes::{Did, Thing};

/// The names of the parts of an assistant that `params` changes: `instructions, model`.
fn parts_of(params: &Value) -> String {
    let mut parts = Vec::new();
    for (key, value) in params.as_object().into_iter().flatten() {
        match (key.as_str(), value) {
            ("soul_id" | "expected_epoch", _) => {}
            ("config_patch", Value::Object(patch)) => {
                for (key, value) in patch {
                    match value.as_object().filter(|_| key == "soul") {
                        Some(own) => parts.extend(own.keys().cloned()),
                        None => parts.push(key.clone()),
                    }
                }
            }
            _ => parts.push(key.clone()),
        }
    }
    parts.join(", ")
}

/// How long the choice of who answers may take before it is asked for a second time.
const DIRECTOR_PATIENCE: std::time::Duration = std::time::Duration::from_millis(2_500);

/// Asks once more when no answer came within `patience`, and takes whichever comes first. A short
/// question mostly waits in the queue of the provider, and the queues differ a lot.
fn first_answer<T: Send + 'static, E: Send + 'static>(
    patience: std::time::Duration,
    ask: impl Fn() -> Result<T, E> + Send + Sync + 'static,
) -> Result<T, E> {
    let ask = Arc::new(ask);
    let (tx, rx) = std::sync::mpsc::channel();
    let start = |tx: std::sync::mpsc::Sender<_>| {
        let ask = Arc::clone(&ask);
        std::thread::spawn(move || drop(tx.send(ask())));
    };
    start(tx.clone());
    let mut first = rx.recv_timeout(patience).ok();
    if first.is_none() {
        start(tx.clone());
    }
    drop(tx);
    if first.is_none() {
        first = rx.recv().ok();
    }
    match first {
        // The other one may still have an answer.
        Some(Err(failure)) => rx.recv().unwrap_or(Err(failure)),
        Some(answer) => answer,
        // Neither thread said anything, which only a panic does.
        None => ask(),
    }
}

impl GatewayOwner {
    pub fn souls_grant_list(&self) -> Result<Value, AdminError> {
        self.souls
            .lock_unpoisoned("souls registry lock")
            .grant_list_value()
    }

    pub fn souls_approval_bind(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .bind_approval(params, "owner", now_ms)
    }

    /// Display name for a soul (registry record, configured default soul name, or raw id).
    #[must_use]
    pub fn soul_display_name(&self, soul_id: &str) -> String {
        self.approval_soul_identity(soul_id).1
    }

    /// Display name for the owner account (from `persons` config when named, else `"Owner"`).
    #[must_use]
    pub fn owner_display_name(&self) -> String {
        self.config_snapshot()
            .persons
            .iter()
            .find(|p| p.actor_id == self.owner_actor)
            .and_then(|p| p.name.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Owner")
            .to_owned()
    }

    /// The assistant that `named` means: its id, or its name without regard to case.
    #[must_use]
    pub fn soul_named(&self, named: &str) -> Option<String> {
        if self.soul_routable_known(named) {
            return Some(named.to_owned());
        }
        let named = named.trim_start_matches('@').to_lowercase();
        let list = self.souls_list().ok()?;
        let ids = list["souls"].as_array()?;
        ids.iter()
            .filter_map(|s| s["soul_id"].as_str())
            .find(|id| self.soul_display_name(id).to_lowercase() == named)
            .filter(|id| self.soul_routable_known(id))
            .map(ToOwned::to_owned)
    }

    /// Returns whether `now_ms` falls inside the soul's configured local quiet-hours window.
    #[must_use]
    pub fn soul_is_quiet_hours(&self, soul_id: &str, now_ms: u64) -> bool {
        let cfg = if soul_id == crate::souls::DEFAULT_SOUL_ID {
            self.config_snapshot()
        } else {
            self.soul_effective_config(soul_id)
                .unwrap_or_else(|_| self.config_snapshot())
        };
        if !cfg.valve.quiet_hours {
            return false;
        }
        let Some(fields) = crate::runtime::jiff_cron_mapper(&cfg.soul.timezone, now_ms as i64)
        else {
            return false;
        };
        let minute = u16::try_from(fields.hour * 60 + fields.minute).unwrap_or(0);
        cfg.valve.quiet_window().contains(minute)
    }

    /// What the owner wrote as instructions for `soul_id`, or empty when unset.
    #[must_use]
    pub fn soul_instructions(&self, soul_id: &str) -> String {
        let instructions = if soul_id == crate::souls::DEFAULT_SOUL_ID {
            self.soul_settings().instructions
        } else {
            self.soul_record(soul_id)
                .and_then(|soul| soul.instructions())
        };
        instructions.unwrap_or_default()
    }

    /// Weighs unaddressed messages in an external group or internal channel with the shared
    /// group weigher. Fail-closed: returns `None` on missing route, error, timeout, or unreadable output.
    pub async fn weigh_group(
        &self,
        soul: &str,
        place: &str,
        question: &crate::channel_routing::GroupQuestion<'_>,
        last: usize,
    ) -> Option<crate::channel_routing::GroupVerdict> {
        const PATIENCE: std::time::Duration = std::time::Duration::from_secs(45);
        let (provider, model) = self.handle.metered_classify_route_for_soul(Some(soul))?;
        let mut request = crate::channel_routing::build_group_request(&model, question);
        request.reasoning_effort = self
            .handle
            .live_model()
            .lowest_side_call_effort_for_soul(soul, ModelPurpose::Classify);
        let weighing = tokio::task::spawn_blocking(move || provider.invoke(&request));
        match tokio::time::timeout(PATIENCE, weighing).await {
            Ok(Ok(Ok(success))) => {
                crate::channel_routing::parse_group_output(&success.raw_text, last)
            }
            Ok(Ok(Err(e))) => {
                self.runlog
                    .warn("groups", &format!("{place} was not weighed: {e}"));
                None
            }
            Ok(Err(_)) | Err(_) => None,
        }
    }

    #[must_use]
    pub fn soul_peers_enabled(&self, soul_id: &str) -> bool {
        let reg = self.souls.lock_unpoisoned("souls registry lock");
        reg.soul_record(soul_id).is_none_or(|r| r.peers_enabled())
    }

    pub fn soul_routable_known(&self, sid: &str) -> bool {
        if sid == crate::souls::DEFAULT_SOUL_ID {
            return true;
        }
        let reg = self.souls.lock_unpoisoned("souls registry lock");
        reg.soul_record(sid)
            .is_some_and(|r| r.state == "registered" || r.state == "active")
    }

    fn default_soul_config_merged(&self, rec_cfg: Option<&Value>) -> Value {
        let (soul, model) = (self.soul_settings(), self.model_settings());
        let mut out = serde_json::Map::new();
        let mut soul_map = serde_json::Map::new();
        if !soul.timezone.trim().is_empty() {
            soul_map.insert("timezone".to_owned(), json!(soul.timezone));
        }
        if !soul.language.trim().is_empty() {
            soul_map.insert("language".to_owned(), json!(soul.language));
        }
        if !soul.name.trim().is_empty() {
            soul_map.insert("name".to_owned(), json!(soul.name));
        }
        if let Some(instructions) = &soul.instructions {
            soul_map.insert("instructions".to_owned(), json!(instructions));
        }
        if let Some(src_soul) = rec_cfg
            .and_then(|c| c.get("soul"))
            .and_then(Value::as_object)
        {
            for (k, v) in src_soul {
                soul_map.insert(k.clone(), v.clone());
            }
        } else if let Some(instr) = rec_cfg.and_then(|c| c.get("instructions")) {
            soul_map.insert("instructions".to_owned(), instr.clone());
        }
        if !soul_map.is_empty() {
            out.insert("soul".to_owned(), Value::Object(soul_map));
        }

        let mut model_map = serde_json::Map::new();
        if !model.model.trim().is_empty() {
            model_map.insert("model".to_owned(), json!(model.model));
        }
        if let Some(effort) = model.reasoning_effort {
            model_map.insert("reasoning_effort".to_owned(), json!(effort.as_str()));
        }
        if let Some(src_model) = rec_cfg
            .and_then(|c| c.get("model"))
            .and_then(Value::as_object)
        {
            for (k, v) in src_model {
                model_map.insert(k.clone(), v.clone());
            }
        }
        if !model_map.is_empty() {
            out.insert("model".to_owned(), Value::Object(model_map));
        }

        if let Some(rec_obj) = rec_cfg.and_then(Value::as_object) {
            for (k, v) in rec_obj {
                if k != "soul" && k != "model" && k != "instructions" {
                    out.insert(k.clone(), v.clone());
                }
            }
        }
        Value::Object(out)
    }

    pub fn config_get_soul(&self, params: &Value) -> Result<Value, AdminError> {
        match params.get("soul_id").and_then(Value::as_str) {
            None | Some(crate::souls::DEFAULT_SOUL_ID) => {
                let rec = {
                    let reg = self.souls.lock_unpoisoned("souls registry lock");
                    reg.ensure_healthy()?;
                    reg.soul_record(crate::souls::DEFAULT_SOUL_ID)
                };
                let mut base = self.config_get()?;
                if let Some(obj) = base.as_object_mut() {
                    obj.insert(
                        "soul_id".to_owned(),
                        Value::String(crate::souls::DEFAULT_SOUL_ID.to_owned()),
                    );
                    if let Some(ref r) = rec {
                        obj.insert("epoch".to_owned(), json!(r.epoch));
                    }
                    obj.insert(
                        "soul_config".to_owned(),
                        self.default_soul_config_merged(rec.as_ref().map(|r| &r.config_redacted)),
                    );
                }
                Ok(base)
            }
            Some(sid) => {
                let rec = {
                    let reg = self.souls.lock_unpoisoned("souls registry lock");
                    reg.ensure_healthy()?;
                    reg.soul_record(sid)
                };
                let rec = rec.ok_or_else(|| AdminError::soul_not_found(sid))?;
                let mut base = self.config_get()?;
                if let Some(obj) = base.as_object_mut() {
                    obj.insert("soul_id".to_owned(), Value::String(sid.to_owned()));
                    obj.insert("epoch".to_owned(), json!(rec.epoch));
                    obj.insert("soul_config".to_owned(), rec.config_redacted.clone());
                }
                Ok(base)
            }
        }
    }

    /// Derives the effective [`GatewayConfig`] for a registered non-default soul.
    pub fn soul_effective_config(&self, sid: &str) -> Result<GatewayConfig, AdminError> {
        let rec = self
            .souls
            .lock_unpoisoned("souls registry lock")
            .soul_record(sid)
            .ok_or_else(|| AdminError::soul_not_found(sid))?;
        crate::runtime::soul_effective_gateway_config(&self.config_snapshot(), &rec)
            .map(|(cfg, _)| cfg)
            .map_err(AdminError::server)
    }

    /// `(soul_id, display_name)` for approval entries: the registry record's display name when
    /// present, else the configured default-soul name, else the raw id.
    pub(super) fn approval_soul_identity(&self, soul_id: &str) -> (String, String) {
        let from_registry = {
            let reg = self.souls.lock_unpoisoned("souls registry lock");
            reg.soul_record(soul_id)
                .map(|rec| rec.display_name)
                .filter(|name| !name.trim().is_empty())
        };
        if let Some(name) = from_registry {
            return (soul_id.to_owned(), name);
        }
        if soul_id == crate::souls::DEFAULT_SOUL_ID {
            let configured = self
                .config
                .lock_unpoisoned("owner config lock")
                .soul
                .name
                .trim()
                .to_owned();
            if !configured.is_empty() {
                return (soul_id.to_owned(), configured);
            }
        }
        (soul_id.to_owned(), soul_id.to_owned())
    }

    pub async fn all_souls_memory_stats(
        &self,
    ) -> Result<std::collections::BTreeMap<String, crate::SoulMemoryStats>, AdminError> {
        self.handle
            .all_souls_memory_stats()
            .await
            .map_err(|e| AdminError::server(e.to_string()))
    }

    pub fn souls_list(&self) -> Result<Value, AdminError> {
        let mut out = self
            .souls
            .lock_unpoisoned("souls registry lock")
            .list_value()?;
        if let Some(arr) = out.get_mut("souls").and_then(Value::as_array_mut) {
            for item in arr {
                if let Some(obj) = item.as_object_mut()
                    && obj.get("is_default").and_then(Value::as_bool) == Some(true)
                {
                    let existing = obj.get("config").cloned();
                    obj.insert(
                        "config".to_owned(),
                        self.default_soul_config_merged(existing.as_ref()),
                    );
                }
            }
        }
        Ok(out)
    }

    pub fn souls_get(&self, params: &Value) -> Result<Value, AdminError> {
        let soul_id = params
            .get("soul_id")
            .and_then(Value::as_str)
            .ok_or_else(|| AdminError::invalid_params("missing string param 'soul_id'"))?;
        self.souls
            .lock_unpoisoned("souls registry lock")
            .get_value(soul_id)
    }

    /// Registers the live `soul_created` notification hook (web SSE bridge).
    pub fn set_soul_created_hook(&self, hook: OwnerLiveHook) {
        *self
            .soul_created_hook
            .lock_unpoisoned("soul created hook lock") = Some(hook);
    }

    /// Registers the live `schedule_fired` / `promise_alert` notification hook
    /// (web SSE bridge) invoked by the concierge schedule pump when a job comes due.
    pub fn set_schedule_fired_hook(&self, hook: OwnerLiveHook) {
        *self
            .schedule_fired_hook
            .lock_unpoisoned("schedule fired hook lock") = Some(hook);
    }

    /// Emits a live schedule-due notification to the registered web hook, if any.
    pub fn notify_schedule_fired(&self, payload: Value) {
        let hook = self
            .schedule_fired_hook
            .lock_unpoisoned("schedule fired hook lock")
            .clone();
        if let Some(hook) = hook {
            hook(payload);
        }
    }

    /// Refuses a model that is not there: the assistant could not answer with it.
    fn check_model(&self, params: &Value) -> Result<(), AdminError> {
        let alias = params
            .pointer("/config_patch/model/alias")
            .or_else(|| params.pointer("/config_patch/model"))
            .and_then(Value::as_str);
        let registry = crate::model_registry::read_registry(&self.config_snapshot().registry);
        match (alias, registry) {
            (Some(alias), Some(registry)) if registry.model(alias).is_none() => Err(
                AdminError::invalid_params(format!("there is no model '{alias}'")),
            ),
            _ => Ok(()),
        }
    }

    pub fn souls_create(&self, params: &Value) -> Result<Value, AdminError> {
        self.check_model(params)?;
        let now_ms = self.handle.clock().now().as_millis();
        let created = self
            .souls
            .lock_unpoisoned("souls registry lock")
            .create_soul(params, "owner", true, now_ms)?;
        let name = created["display_name"].as_str().unwrap_or_default();
        self.note_change(Did::Added, Thing::Assistant, name, "");
        // Live sidebar update (BUG-07): notify the web SSE bridge immediately so the
        // new bot appears without a reload.
        let hook = self
            .soul_created_hook
            .lock_unpoisoned("soul created hook lock")
            .clone();
        if let Some(hook) = hook {
            hook(json!({
                "type": "soul_created",
                "soul_id": created.get("soul_id").cloned().unwrap_or(Value::Null),
                "soul": created.clone(),
            }));
        }
        Ok(created)
    }

    pub fn souls_activate(&self, soul_id: &str) -> Result<Value, AdminError> {
        self.souls
            .lock_unpoisoned("souls registry lock")
            .activate_soul(soul_id)
    }

    pub(super) fn update_soul_record(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .update_soul(params, "owner", true, now_ms)
    }

    /// What the registry knows about an assistant.
    pub(crate) fn soul_record(&self, soul_id: &str) -> Option<crate::souls::SoulRecord> {
        self.souls
            .lock_unpoisoned("souls registry lock")
            .soul_record(soul_id)
    }

    /// Tells the open pages that a preference they keep themselves was changed for them.
    pub(crate) fn notify_preference(&self, name: &str, value: &Value) {
        let hook = self
            .channels_changed_hook
            .lock_unpoisoned("channels changed hook lock")
            .clone();
        if let Some(hook) = hook {
            hook(json!({ "type": "preference", "name": name, "value": value }));
        }
    }

    /// Changes an assistant so that its next message uses the change. The main assistant answers
    /// with the app's own `[model]`, `[valve]` and `[soul]`, so those parts go to the settings file.
    pub async fn souls_update(&self, params: &Value) -> Result<Value, AdminError> {
        self.check_model(params)?;
        let about = parts_of(params);
        let mut params = params.clone();
        if params["soul_id"] == crate::souls::DEFAULT_SOUL_ID
            && let Some(patch) = params
                .get_mut("config_patch")
                .and_then(Value::as_object_mut)
        {
            let mut shared = take_keys(patch, &["model", "valve"]);
            if let Some(soul) = patch.get_mut("soul").and_then(Value::as_object_mut) {
                let own = take_keys(soul, &["instructions", "timezone", "language"]);
                if !own.is_empty() {
                    shared.insert("soul".to_owned(), Value::Object(own));
                }
            }
            if !shared.is_empty() {
                self.config_apply(&Value::Object(shared)).await?;
            }
        }
        let changed = self.update_soul_record(&params)?;
        let cfg = self.config.lock_unpoisoned("config lock").clone();
        let _ = self.handle.reload_valve(&cfg).await;
        let name = changed["display_name"].as_str().unwrap_or_default();
        self.note_change(Did::Changed, Thing::Assistant, name, &about);
        Ok(changed)
    }

    pub fn set_channels_changed_hook(&self, hook: OwnerLiveHook) {
        *self
            .channels_changed_hook
            .lock_unpoisoned("channels changed hook lock") = Some(hook);
    }

    pub fn notify_channels_changed(&self) {
        if let Some(hook) = self
            .channels_changed_hook
            .lock_unpoisoned("channels changed hook lock")
            .clone()
        {
            hook(json!({ "type": "channels_changed" }));
        }
    }

    /// Returns all gateway-owned channels and pairs.
    #[must_use]
    pub fn channels_list(&self) -> Vec<crate::channels::ChannelRecord> {
        self.handle
            .channels()
            .lock_unpoisoned("channels store lock")
            .list()
    }

    #[must_use]
    pub fn channel_get(&self, id_or_place: &str) -> Option<crate::channels::ChannelRecord> {
        self.handle
            .channels()
            .lock_unpoisoned("channels store lock")
            .get(id_or_place)
    }

    #[must_use]
    pub fn channel_by_place(&self, place: &str) -> Option<crate::channels::ChannelRecord> {
        self.handle
            .channels()
            .lock_unpoisoned("channels store lock")
            .get_by_place(place)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn channel_create(
        &self,
        title: &str,
        members: &[String],
        main: Option<&str>,
        folder: Option<String>,
        level: crate::channels::ChannelLevel,
        director: Option<String>,
    ) -> Result<crate::channels::ChannelRecord, crate::channels::ChannelError> {
        let now_ms = self.handle.clock().now().as_millis();
        let rec = self
            .handle
            .channels()
            .lock_unpoisoned("channels store lock")
            .create(title, members, main, folder, level, director, now_ms)?;
        self.note_change(Did::Added, Thing::Channel, &rec.title, "");
        self.notify_channels_changed();
        Ok(rec)
    }

    pub fn channel_update(
        &self,
        id_or_place: &str,
        patch: crate::channels::ChannelPatch,
    ) -> Result<crate::channels::ChannelRecord, crate::channels::ChannelError> {
        let rec = self
            .handle
            .channels()
            .lock_unpoisoned("channels store lock")
            .update(id_or_place, patch)?;
        self.note_change(Did::Changed, Thing::Channel, &rec.title, "");
        self.notify_channels_changed();
        Ok(rec)
    }

    pub fn channel_delete(
        &self,
        id_or_place: &str,
    ) -> Result<crate::channels::ChannelRecord, crate::channels::ChannelError> {
        let rec = self
            .handle
            .channels()
            .lock_unpoisoned("channels store lock")
            .delete(id_or_place)?;
        self.note_change(Did::Deleted, Thing::Channel, &rec.title, "");
        self.notify_channels_changed();
        Ok(rec)
    }

    pub fn channel_ensure_pair(
        &self,
        a: &str,
        b: &str,
        title: String,
    ) -> Result<crate::channels::ChannelRecord, crate::channels::ChannelError> {
        let now_ms = self.handle.clock().now().as_millis();
        let existed = self
            .handle
            .channels()
            .lock_unpoisoned("channels store lock")
            .get(&crate::channels::pair_id(a, b))
            .is_some();
        let rec = self
            .handle
            .channels()
            .lock_unpoisoned("channels store lock")
            .ensure_pair(a, b, title, now_ms)?;
        if !existed {
            self.notify_channels_changed();
        }
        Ok(rec)
    }

    pub(crate) fn soul_ids(&self) -> Vec<String> {
        self.souls.lock_unpoisoned("souls registry lock").soul_ids()
    }

    /// The id and the name of the assistant that answers at `place`: the one that the app is
    /// `linked` to, the one that the place was given to, or the main one.
    pub(crate) fn assistant_at(
        &self,
        linked: Option<&str>,
        place: &monoharness_protocol::PlaceId,
    ) -> (String, String) {
        let given = || {
            let souls = self.souls.lock_unpoisoned("souls registry lock");
            souls.place_bindings().get(place.as_str()).cloned()
        };
        let id = (linked.map(ToOwned::to_owned))
            .or_else(given)
            .unwrap_or_else(|| crate::souls::DEFAULT_SOUL_ID.to_owned());
        self.approval_soul_identity(&id)
    }

    /// Runs the stateless harness director (`ModelPurpose::Classify`) to pick recipients and
    /// optionally a running task id when steps 1–5 of deterministic routing do not settle it.
    #[allow(clippy::too_many_arguments)]
    pub fn run_channel_director(
        &self,
        place: &str,
        members: &[crate::channel_routing::RoutingMember],
        main: &str,
        director_setting: Option<&str>,
        recent_messages: &[(String, String)],
        user_text: &str,
        running_tasks: &[(String, String)],
        last_asking_soul: Option<&str>,
    ) -> (crate::channel_routing::RouteInfo, Option<String>) {
        let general_director = self.config_snapshot().channels.director;
        let setting = director_setting
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                let g = general_director.trim();
                if g.is_empty() { "auto" } else { g }
            });
        if setting.eq_ignore_ascii_case("off") {
            return (
                crate::channel_routing::RouteInfo {
                    to: vec![main.to_owned()],
                    in_turn: false,
                    sure: false,
                    why: crate::channel_routing::RouteWhy::Off,
                    note: None,
                },
                None,
            );
        }
        let (provider, default_model) = self.handle.metered_classify_route();
        let model = if setting.eq_ignore_ascii_case("auto") {
            default_model
        } else {
            setting.to_owned()
        };
        let mut req = crate::channel_routing::build_director_request(
            &model,
            members,
            recent_messages,
            user_text,
            running_tasks,
            last_asking_soul,
        );
        req.reasoning_effort = self.handle.live_model().lowest_side_call_effort_for_soul(
            crate::souls::DEFAULT_SOUL_ID,
            ModelPurpose::Classify,
        );
        match first_answer(DIRECTOR_PATIENCE, move || provider.invoke(&req)) {
            Ok(success) => {
                let (route, task_id) =
                    crate::channel_routing::parse_director_output(&success.raw_text, members, main);
                let route = if route.why == crate::channel_routing::RouteWhy::Unsure
                    && route.note.as_deref() == Some("director output unreadable")
                {
                    crate::channel_routing::director_fallback(
                        main,
                        members,
                        last_asking_soul,
                        "director output unreadable",
                    )
                } else {
                    route
                };
                (route, task_id)
            }
            Err(err) => {
                self.runlog.warn(
                    "director",
                    &format!("channel director failed at {place}: {err}"),
                );
                (
                    crate::channel_routing::director_fallback(
                        main,
                        members,
                        last_asking_soul,
                        "director unavailable",
                    ),
                    None,
                )
            }
        }
    }

    pub fn notify_message_changed(&self, place: &str, message_id: &str) {
        self.emit_message_changed(place, message_id, None);
    }

    pub fn notify_message_route(&self, place: &str, message_id: &str, route: &Value) {
        self.emit_message_changed(place, message_id, Some(route));
    }

    fn emit_message_changed(&self, place: &str, message_id: &str, route: Option<&Value>) {
        if let Some(hook) = self
            .channels_changed_hook
            .lock_unpoisoned("channels changed hook lock")
            .clone()
        {
            let msg_val = message_id
                .parse::<u64>()
                .map_or_else(|_| json!(message_id), |n| json!(n));
            let mut ev = json!({
                "type": "message_changed",
                "place": place,
                "message_id": msg_val,
            });
            if let Some(route) = route {
                ev["route"] = route.clone();
            }
            hook(ev);
        }
    }

    pub async fn retract_soul_events(
        &self,
        soul_id: &str,
        place: &str,
        event_ids: Vec<monoharness_protocol::EventId>,
    ) -> Result<Option<monoharness_protocol::EventId>, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.handle
            .retract_events(soul_id, place, self.owner_actor.clone(), event_ids, now_ms)
            .await
            .map_err(|e| AdminError::server(e.to_string()))
    }

    pub async fn messages_search(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<crate::runtime::MessageSearchHit>, AdminError> {
        self.handle
            .search_messages(query, self.owner_actor.clone(), None, limit)
            .await
            .map_err(|e| AdminError::server(e.to_string()))
    }

    pub async fn channel_append_link(
        &self,
        soul_id: &str,
        place: &str,
        linked_place: &str,
        linked_title: &str,
        text: &str,
    ) -> Result<u64, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.handle
            .append_channel_link(
                soul_id,
                place,
                self.owner_actor.clone(),
                linked_place,
                linked_title,
                text,
                now_ms,
            )
            .await
            .map_err(|e| AdminError::server(e.to_string()))
    }

    pub fn souls_delete(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        let name = self.soul_display_name(params["soul_id"].as_str().unwrap_or_default());
        let out = self
            .souls
            .lock_unpoisoned("souls registry lock")
            .delete_soul(params, "owner", true, now_ms)?;
        if let Some(sid) = params["soul_id"].as_str() {
            self.handle.stop_plugins_of(sid);
        }
        self.note_change(Did::Deleted, Thing::Assistant, &name, "");
        if let Some(sid) = params.get("soul_id").and_then(Value::as_str)
            && let Ok(changed) = self
                .handle
                .channels()
                .lock_unpoisoned("channels store lock")
                .remove_member(sid)
            && changed
        {
            self.notify_channels_changed();
        }
        Ok(out)
    }

    pub fn souls_grant(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .issue_grant(params, "owner", now_ms)
    }

    pub fn souls_grant_revoke(&self, params: &Value) -> Result<Value, AdminError> {
        let now_ms = self.handle.clock().now().as_millis();
        self.souls
            .lock_unpoisoned("souls registry lock")
            .revoke_grant(params, "owner", now_ms)
    }

    /// Refuses unknown / tombstoned souls with [`crate::souls::ERR_SOUL_NOT_FOUND`].
    pub fn require_soul_known(&self, soul_id: Option<&str>) -> Result<(), AdminError> {
        match soul_id {
            Some(sid) if !self.soul_routable_known(sid) => Err(AdminError::soul_not_found(sid)),
            _ => Ok(()),
        }
    }
}

/// Takes the named entries out of `from`.
fn take_keys(
    from: &mut serde_json::Map<String, Value>,
    keys: &[&str],
) -> serde_json::Map<String, Value> {
    keys.iter()
        .filter_map(|key| Some(((*key).to_owned(), from.remove(*key)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::first_answer;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    #[test]
    fn a_slow_queue_is_asked_a_second_time_and_a_quick_one_only_once() {
        // The first call takes `slow` and says `first`; every later one answers at once.
        let run = |slow: Duration, first: Result<u64, u64>| {
            let calls = Arc::new(AtomicU64::new(0));
            let counted = Arc::clone(&calls);
            let begun = Instant::now();
            let answer = first_answer(Duration::from_millis(50), move || {
                if counted.fetch_add(1, Ordering::SeqCst) > 0 {
                    return Ok(2);
                }
                std::thread::sleep(slow);
                first
            });
            (answer, calls.load(Ordering::SeqCst), begun.elapsed())
        };
        let (answer, calls, _) = run(Duration::ZERO, Ok(1));
        assert_eq!((answer, calls), (Ok(1), 1));
        let (answer, calls, took) = run(Duration::from_secs(5), Ok(1));
        assert_eq!((answer, calls), (Ok(2), 2));
        assert!(took < Duration::from_secs(4), "{took:?}");
        assert_eq!(run(Duration::ZERO, Err(7)).0, Err(7));
    }
}
