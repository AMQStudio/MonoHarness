//! Request rendering, attachment resolution, and executor configuration.

use super::*;
use crate::concierge::chats::AppMessage;
use crate::supervisor::{PluginInfo, PluginState};

/// Snapshot of the most recent reasoning wake's context budget & cache telemetry (for `/context`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastWakeContextStats {
    pub timestamp_ms: u64,
    pub place: Option<PlaceId>,
    pub bytes_used: usize,
    pub bytes_budget: usize,
    pub recalled_count: usize,
    pub dropped_count: usize,
    pub static_prefix_digest_hex: String,
    pub model_id: String,
    pub provider_id: String,
}

/// Live configuration subset needed to populate [`RenderExtras`] and `/status`.
#[derive(Debug, Clone)]
pub(crate) struct RenderRuntimeConfig {
    pub soul_name: String,
    pub soul_language: String,
    pub soul_timezone: String,
    pub persons: Vec<PersonMappingConfig>,
    pub rbac: Option<monoharness_valve::RbacConfig>,
    pub plugin_display_names: BTreeMap<String, String>,
    pub plugin_kinds: BTreeMap<String, String>,
    pub plugins: Vec<crate::config::PluginConfig>,
    pub valve_mode: String,
    pub valve_answer_everyone: bool,
    pub valve_answers_others: bool,
    pub valve_always_answer: Vec<String>,
    pub valve_toggles: BTreeMap<String, bool>,
    pub data_dir: Option<PathBuf>,
    pub reasoning_effort: Option<monoharness_reason::ReasoningEffort>,
    pub temperature: Option<f32>,
    pub max_output_tokens: Option<u32>,
    pub output_limits: monoharness_reason::OutputLimitProfile,
    /// Test-seam override: free-text soul instructions injected on Reason wakes.
    pub soul_instructions: Option<String>,
    /// Test-seam override: per-soul concurrent reasoning cap.
    pub soul_max_concurrent_turns: Option<u32>,
}

impl RenderRuntimeConfig {
    pub(crate) fn from_config(config: &GatewayConfig) -> Self {
        let mut plugin_display_names = BTreeMap::new();
        let mut plugin_kinds = BTreeMap::new();
        for p in &config.plugins {
            if let Some(name) = p
                .display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                plugin_display_names.insert(p.id.clone(), name.to_owned());
            }
            plugin_kinds.insert(p.id.clone(), p.kind.as_str().to_owned());
        }
        let mut valve_toggles = BTreeMap::new();
        valve_toggles.insert("budget_guard".to_owned(), config.valve.budget_guard);
        valve_toggles.insert("cedar_abac".to_owned(), config.valve.cedar_abac);
        valve_toggles.insert("chain_brake".to_owned(), config.valve.chain_brake);
        valve_toggles.insert("line2_scope".to_owned(), config.valve.line2_scope);
        valve_toggles.insert("pending_approval".to_owned(), config.valve.pending_approval);
        valve_toggles.insert("proactive_cap".to_owned(), config.valve.proactive_cap);
        valve_toggles.insert("quiet_hours".to_owned(), config.valve.quiet_hours);
        valve_toggles.insert("taint_blocking".to_owned(), config.valve.taint_blocking);
        Self {
            soul_name: config.soul.name.clone(),
            soul_language: config.soul.language.clone(),
            soul_timezone: config.soul.timezone.clone(),
            persons: config.persons.clone(),
            rbac: config.rbac.clone(),
            plugin_display_names,
            plugin_kinds,
            plugins: config.plugins.clone(),
            valve_mode: config.valve.mode.clone(),
            valve_answer_everyone: config.valve.answer_everyone,
            valve_answers_others: config.valve.answer_everyone
                || !config.valve.answered().is_empty(),
            valve_always_answer: (config.valve.always_answer.iter().cloned())
                .chain((config.valve.guest_in.iter()).map(|group| format!("{group} as a guest")))
                .collect(),
            valve_toggles,
            data_dir: config.data_dir.clone(),
            reasoning_effort: config.model.reasoning_effort,
            temperature: config.model.temperature,
            max_output_tokens: config.model.max_output_tokens,
            output_limits: config.model.output_limits.clone(),
            soul_instructions: config.soul.instructions.clone(),
            soul_max_concurrent_turns: None,
        }
    }

    pub(crate) fn owner_actor_id(&self) -> ActorId {
        self.persons
            .iter()
            .find(|p| p.is_owner)
            .map_or_else(|| ActorId::new("per_owner"), |p| p.actor_id.clone())
    }
}

/// What the owner lets `caller` do, for the assistant that answers them. `None` when the owner said
/// nothing about them or did not limit them.
fn what_is_allowed(persons: &[PersonMappingConfig], caller: &ActorId) -> Option<String> {
    let alone = caller.as_str().strip_suffix(crate::config::AMONG_OTHERS);
    let id = alone.unwrap_or(caller.as_str());
    let person = persons.iter().find(|p| p.actor_id.as_str() == id);
    let everybody = (persons.iter())
        .find(|p| p.actor_id.as_str() == monoharness_valve::EVERYBODY)
        .filter(|_| person.is_none_or(|p| p.limits.is_some()));
    let mut text = person.and_then(|p| p.name.clone()).map_or_else(
        || "somebody the owner has not named.".to_owned(),
        |name| {
            let is_group = |p: &PersonMappingConfig| {
                (p.accounts.iter()).any(|a| a.body_id.as_str() == crate::config::GROUP)
            };
            if person.is_some_and(is_group) {
                format!("somebody in the group {name}. What follows counts for everybody there.")
            } else {
                format!("{name}, whom the owner knows.")
            }
        },
    );
    let limits: Vec<_> = (person.into_iter().chain(everybody))
        .filter_map(|p| p.limits.as_ref())
        .collect();
    if limits.is_empty() {
        return None;
    }
    if person.is_some_and(|p| p.limits.as_ref().is_some_and(|l| l.is_nothing())) {
        text.push_str(
            " The owner took back what they could ask before: tell them only what everybody may know, also when others here may ask more, and that the rest is no longer for them.",
        );
    }
    let may: Vec<_> = (limits.iter().map(|l| l.may.trim()))
        .filter(|may| !may.is_empty())
        .collect();
    if !may.is_empty() {
        text.push_str(&format!(" The owner allows: {}.", may.join("; ")));
    }
    let looks: Vec<_> = (person.filter(|_| alone.is_none()).into_iter())
        .chain(everybody)
        .filter_map(|p| p.limits.as_ref())
        .flat_map(|limits| &limits.sees)
        .map(|look| {
            let tool = look.tool.replace('.', "_");
            format!("{tool} with {}", serde_json::json!(look.with))
        })
        .collect();
    if !looks.is_empty() {
        text.push_str(&format!(
            " When they ask about it, look it up now, even if you could not answer it earlier in this chat: {}.",
            looks.join(", ")
        ));
    }
    if alone.is_some() {
        text.push_str(
            " Others read along in this group: what is for this person alone, they get in a private chat.",
        );
    }
    text.push_str(" Anything else is for the owner to answer.");
    Some(text)
}

/// Said to the assistant about an attachment that is no picture. Many models refuse files, and a
/// refused file would break every later turn of the chat.
const IS_A_FILE: &str = "a file you have not read yet";

/// Per-blob cap for multimodal provider pass-through.
pub(super) const MAX_PASSTHROUGH_ATTACHMENT_BYTES: u64 = 5 * 1024 * 1024;
/// Per-request attachment count cap for multimodal pass-through.
pub(super) const MAX_PASSTHROUGH_ATTACHMENTS: usize = 8;
/// Per-request total attachment byte cap for multimodal pass-through.
pub(super) const MAX_PASSTHROUGH_TOTAL_BYTES: u64 = 20 * 1024 * 1024;

/// Resolves a data-driven display label for `body_id` strictly from plugin-declared
/// `_meta.display_name`, `[plugins.<id>].display_name`, or generic `friendly_plugin_label`
/// (zero hardcoded platform tables).
pub(crate) fn resolve_body_display_label(
    body_id: &BodyId,
    body_display_names: &BTreeMap<BodyId, String>,
    plugin_display_names: &BTreeMap<String, String>,
) -> String {
    if let Some(declared) = body_display_names
        .get(body_id)
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return declared.to_owned();
    }
    let raw = body_id.as_str();
    let stripped = raw.strip_prefix("body-").unwrap_or(raw);
    if let Some(cfg_name) = plugin_display_names
        .get(raw)
        .or_else(|| plugin_display_names.get(stripped))
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return cfg_name.to_owned();
    }
    crate::capabilities::friendly_plugin_label(stripped, None)
}

pub(super) fn encode_hex_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

impl GatewayModelExecutor {
    /// The last cards of a chat and what the person did with them, which nobody tells the assistant
    /// otherwise. Those of more than a day ago are part of the talk by now.
    fn cards_at(&self, place: &str) -> Vec<String> {
        const DAY_MS: u64 = 24 * 60 * 60 * 1000;
        let store = self.channels.read_unpoisoned("channels store lock");
        let Some(store) = store.as_ref() else {
            return Vec::new();
        };
        let since = self.clock.now().as_millis().saturating_sub(DAY_MS);
        let mut cards = store
            .lock_unpoisoned("channels store lock")
            .proposals_for_place(place);
        cards.retain(|card| card.at_ms >= since && !card.title.is_empty());
        cards.sort_by_key(|card| card.at_ms);
        let last = cards.len().saturating_sub(4);
        cards[last..]
            .iter()
            .map(|card| {
                let now = match card.state.as_str() {
                    "open" => "waits for the person",
                    "cancelled" => "the person said no",
                    "undone" => "the person took it back",
                    other => other,
                };
                format!("\"{}\" {now}", card.title)
            })
            .collect()
    }

    /// Creates a model executor over explicit per-purpose `routes`.
    #[must_use]
    pub fn with_routes(
        routes: ModelRoutes,
        config: &GatewayConfig,
        budget: DailyBudgetTracker,
        diagnostics: DiagnosticSink,
        cues: CueRecorder,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let live = LiveModel::new(routes);
        Self {
            circuit_breakers: live.circuits().clone(),
            live,
            timeout_ms: effective_model_timeout_ms(config.runtime.model_timeout_ms),
            silence_timeout_ms: monoharness_reason::DEFAULT_SILENCE_TIMEOUT_MS,
            max_output_tokens: config.model.max_output_tokens,
            temperature: config.model.temperature,
            working_cue_ms: config.runtime.working_cue_ms,
            progress_note_ms: config.runtime.progress_note_ms,
            budget,
            soul_budgets: Default::default(),
            usage_tx: None,
            diagnostics,
            cues,
            clock,
            turns: TurnRegistry::default(),
            preview: crate::preview::PreviewHub::default(),
            wait_places: Arc::new(Mutex::new(std::collections::HashMap::new())),
            render_cfg: Arc::new(RwLock::new(RenderRuntimeConfig::from_config(config))),
            soul_render_cfgs: Arc::new(RwLock::new(BTreeMap::new())),
            router: None,
            user_memory: None,
            user_memory_root: None,
            plugin_supervisor: Arc::new(RwLock::new(None)),
            soul_supervisors: crate::runtime::SoulSupervisors::default(),
            discovery_cache: Arc::new(RwLock::new(None)),
            last_wake_stats: Arc::new(Mutex::new(None)),
            last_prompt_tokens: Arc::new(Mutex::new(HashMap::new())),
            pending_compactions: Arc::new(Mutex::new(HashMap::new())),
            attachment_store: Arc::new(RwLock::new(None)),
            channels: Arc::new(RwLock::new(None)),
            soul_health: SoulHealthTracker::default(),
            watches: Watches::default(),
            apps_to_have: AppsToHave::default(),
        }
    }

    /// Attaches the shared per-soul health and USD usage tracker.
    pub(crate) fn attach_soul_health(&mut self, tracker: SoulHealthTracker) {
        self.soul_health = tracker;
    }

    #[cfg(test)]
    pub(crate) fn set_silence_timeout_ms(&mut self, ms: u64) {
        self.silence_timeout_ms = ms.max(1);
    }

    /// Effective per-soul USD daily limit from the soul registry (`config_redacted.daily_limit`).
    pub(super) fn soul_daily_limit_for(&self, soul_id: &str) -> Option<f64> {
        let root = self.user_memory_root.as_ref()?;
        let reg = crate::souls::SoulRegistry::load_readonly(root);
        reg.soul_record(soul_id)?
            .config_redacted
            .get("daily_limit")
            .and_then(serde_json::Value::as_f64)
    }

    /// Attaches the shared user-memory store + registry root for wake injection.
    pub(crate) fn attach_user_memory(
        &mut self,
        store: Arc<crate::user_memory::UserMemoryStore>,
        data_root: std::path::PathBuf,
    ) {
        self.user_memory = Some(store);
        self.user_memory_root = Some(data_root);
    }

    /// Attaches the live [`crate::waist2::BodyRouter`] so prompt rendering resolves data-driven
    /// place labels and connected bodies without hardcoded platform tables.
    pub(crate) fn attach_router(&mut self, router: crate::waist2::BodyRouter) {
        self.router = Some(router);
    }

    /// Shared handle to the optional live [`crate::supervisor::PluginSupervisor`] (wired by
    /// [`crate::GatewayOwner::new`] so owner-scoped `[RUNTIME]` reflects live plugin states).
    pub(crate) fn plugin_supervisor_handle(
        &self,
    ) -> Arc<RwLock<Option<crate::supervisor::PluginSupervisor>>> {
        Arc::clone(&self.plugin_supervisor)
    }

    pub(crate) fn soul_supervisors(&self) -> crate::runtime::SoulSupervisors {
        Arc::clone(&self.soul_supervisors)
    }

    /// The plugins that work for `soul_id`. The main assistant has the shared ones, every other one
    /// a set of its own, or none.
    fn plugins_of(&self, soul_id: &str) -> Vec<(PluginInfo, Option<String>)> {
        let own = (self.soul_supervisors).lock_unpoisoned("soul supervisors lock");
        if soul_id != crate::souls::DEFAULT_SOUL_ID {
            let own = own.get(soul_id).map(|own| own.list()).unwrap_or_default();
            return own.into_iter().map(|info| (info, None)).collect();
        }
        let held: Vec<(String, PluginInfo)> = own
            .iter()
            .flat_map(|(soul, own)| own.list().into_iter().map(|info| (soul.clone(), info)))
            .collect();
        drop(own);
        let shared = (self.plugin_supervisor).read_unpoisoned("plugin supervisor lock");
        let shared = shared.iter().flat_map(|shared| shared.list()).collect();
        as_held(shared, &held)
    }

    /// `configured` and the plugins that ship in this program, which stand in no settings.
    fn with_builtins(
        &self,
        configured: &[crate::config::PluginConfig],
    ) -> Vec<crate::config::PluginConfig> {
        let shared = (self.plugin_supervisor).read_unpoisoned("plugin supervisor lock");
        let builtins = (shared.as_ref()).map_or_else(Vec::new, |shared| shared.builtins());
        crate::plugins::merge_builtin_plugins(&builtins, configured.to_vec()).0
    }

    pub(crate) fn watches(&self) -> Watches {
        Arc::clone(&self.watches)
    }

    pub(crate) fn apps_to_have(&self) -> AppsToHave {
        Arc::clone(&self.apps_to_have)
    }

    /// Shared handle to the optional live [`monoharness_reason::DiscoveryCache`] so
    /// outgoing requests use provider-reported output limits when cached.
    pub(crate) fn discovery_cache_handle(
        &self,
    ) -> Arc<RwLock<Option<Arc<monoharness_reason::DiscoveryCache>>>> {
        Arc::clone(&self.discovery_cache)
    }

    /// Hot-reloads non-secret prompt-rendering metadata (timezone, person names, roles, plugin labels).
    pub(crate) fn reload_render_config(&self, config: &GatewayConfig) {
        let mut next = RenderRuntimeConfig::from_config(config);
        let mut guard = self.render_cfg.write_unpoisoned("render cfg lock");
        if next.data_dir.is_none() {
            next.data_dir = guard.data_dir.clone();
        }
        *guard = next;
    }

    /// Registers or updates a non-default soul's prompt-rendering metadata.
    pub(crate) fn set_soul_render_config(&self, soul_id: &str, config: &GatewayConfig) {
        let mut next = RenderRuntimeConfig::from_config(config);
        let base_guard = self.render_cfg.read_unpoisoned("render cfg lock");
        if next.data_dir.is_none() {
            next.data_dir = base_guard.data_dir.clone();
        }
        drop(base_guard);
        self.soul_render_cfgs
            .write_unpoisoned("soul render cfg lock")
            .insert(soul_id.to_owned(), next);
    }

    /// Evicts a non-default soul's cached prompt-rendering metadata.
    pub(crate) fn remove_soul_render_config(&self, soul_id: &str) {
        self.soul_render_cfgs
            .write_unpoisoned("soul render cfg lock")
            .remove(soul_id);
    }

    /// Attaches the custody store used for multimodal attachment pass-through.
    pub(crate) fn attach_attachment_store(
        &self,
        store: Arc<Mutex<crate::attachments::AttachmentStore>>,
    ) {
        *self
            .attachment_store
            .write_unpoisoned("attachment store lock") = Some(store);
    }

    /// Attaches the shared gateway channel store for volatile channel prompt context.
    pub(crate) fn attach_channels(&self, store: Arc<Mutex<crate::channels::ChannelStore>>) {
        *self.channels.write_unpoisoned("channels store lock") = Some(store);
    }

    /// Effective soul instructions: explicit override first, then the souls registry
    /// (loaded read-only from the attached data root, mirroring user-memory injection).
    fn soul_instructions_for(&self, soul_id: &str) -> Option<String> {
        let overridden = if soul_id == crate::souls::DEFAULT_SOUL_ID {
            self.render_cfg
                .read_unpoisoned("render cfg lock")
                .soul_instructions
                .clone()
        } else {
            self.soul_render_cfgs
                .read_unpoisoned("soul render cfg lock")
                .get(soul_id)
                .and_then(|c| c.soul_instructions.clone())
        };
        if overridden.is_some() {
            return overridden;
        }
        let root = self.user_memory_root.as_ref()?;
        let reg = crate::souls::SoulRegistry::load_readonly(root);
        reg.soul_record(soul_id)?
            .instructions()
            .filter(|s| !s.is_empty())
    }

    /// Effective per-soul concurrent-turn cap: override first, then registry `limits`.
    pub(super) fn soul_max_concurrent_turns_for(&self, soul_id: &str) -> Option<u32> {
        let overridden = if soul_id == crate::souls::DEFAULT_SOUL_ID {
            self.render_cfg
                .read_unpoisoned("render cfg lock")
                .soul_max_concurrent_turns
        } else {
            self.soul_render_cfgs
                .read_unpoisoned("soul render cfg lock")
                .get(soul_id)
                .and_then(|c| c.soul_max_concurrent_turns)
        };
        if overridden.is_some() {
            return overridden;
        }
        let root = self.user_memory_root.as_ref()?;
        let reg = crate::souls::SoulRegistry::load_readonly(root);
        reg.soul_record(soul_id)?.soul_limits().max_concurrent_turns
    }

    /// Shared handle to live render config (also consumed by `/status`).
    pub(crate) fn render_cfg_handle(&self) -> Arc<RwLock<RenderRuntimeConfig>> {
        Arc::clone(&self.render_cfg)
    }

    /// Returns the most recent reasoning wake's context stats (for `/context`).
    #[must_use]
    pub fn last_wake_context_stats(&self) -> Option<LastWakeContextStats> {
        self.last_wake_stats
            .lock_unpoisoned("last wake stats lock")
            .clone()
    }

    /// Shared handle to last-wake context stats (exposed on [`crate::GatewayHandle`] and `/context`).
    pub(crate) fn last_wake_stats_handle(&self) -> Arc<Mutex<Option<LastWakeContextStats>>> {
        Arc::clone(&self.last_wake_stats)
    }

    /// Attaches a usage persistence channel so completed/failed calls emit [`PersistedModelUsage`].
    #[must_use]
    pub(crate) fn with_usage_sink(mut self, usage_tx: UsageSink) -> Self {
        self.usage_tx = Some(usage_tx);
        self
    }

    /// The owner-only draft preview hub (see [`crate::preview`]).
    #[must_use]
    pub fn preview(&self) -> &crate::preview::PreviewHub {
        &self.preview
    }

    /// Returns the swappable provider routes (shared with the gateway handle).
    #[must_use]
    pub fn live_model(&self) -> &LiveModel {
        &self.live
    }

    /// Returns the shared [`CircuitBreakerRegistry`] tracking per-`(provider, model)` circuits.
    #[must_use]
    pub fn circuit_breakers(&self) -> &CircuitBreakerRegistry {
        &self.circuit_breakers
    }

    /// Returns the registry of in-flight model calls (used by `turn.cancel`).
    #[must_use]
    pub fn turns(&self) -> &TurnRegistry {
        &self.turns
    }

    /// Returns the owner-configured `[model].reasoning_effort` override (`None` = `auto`).
    #[must_use]
    pub(crate) fn configured_reasoning_effort(
        &self,
    ) -> Option<monoharness_reason::ReasoningEffort> {
        self.render_cfg
            .read_unpoisoned("render cfg lock")
            .reasoning_effort
    }

    pub fn prepare_request_for_soul(
        &self,
        soul_id: &str,
        purpose: ModelPurpose,
        plan: &ContextPlan,
        store: &dyn Store,
    ) -> Option<monoharness_reason::ModelRequest> {
        let route = self.live.route_for_soul(soul_id, purpose)?;
        let soul_rcfg = if soul_id == crate::souls::DEFAULT_SOUL_ID {
            None
        } else {
            self.soul_render_cfgs
                .read_unpoisoned("soul render cfg lock")
                .get(soul_id)
                .cloned()
        };
        let mut req = self.prepare_request_with_route(
            purpose,
            plan,
            store,
            &route,
            soul_rcfg.as_ref(),
            soul_id,
        );
        // Shared user memory injection (Reason wakes only): facts for the
        // persons visible in this plan, filtered by the soul's registry
        // read categories. Private soul memory is never injected here.
        if purpose == ModelPurpose::Reason
            && let (Some(um), Some(root)) = (&self.user_memory, &self.user_memory_root)
        {
            let mut persons: Vec<String> = Vec::new();
            if let Some(scope) = &plan.visible_scope {
                for m in &scope.audience.members {
                    persons.push(m.as_str().to_owned());
                }
            }
            for card in &plan.sections.source_cards {
                persons.push(card.actor_id.as_str().to_owned());
            }
            persons.sort();
            persons.dedup();
            let reg = crate::souls::SoulRegistry::load_readonly(root);
            let (categories, _) = reg.user_memory_access(soul_id);
            if !categories.is_empty() && !persons.is_empty() {
                let mut facts = um.facts_for(&persons, &categories);
                if let Some(start) = plan.visible_scope.as_ref().and_then(|s| s.history_start) {
                    facts.retain(|fact| fact.created_ms >= start.at_ms.as_millis());
                }
                if !facts.is_empty() {
                    let msg = monoharness_reason::ModelMessage::text(
                        monoharness_reason::MessageRole::System,
                        crate::user_memory::UserMemoryStore::format_block(&facts),
                    );
                    let at = if req.messages.len() > 1 {
                        1
                    } else {
                        req.messages.len()
                    };
                    req.messages.insert(at, msg);
                }
            }
        }
        // Living room Board injection (Reason wakes only): owner-curated notes,
        // decisions, and references for this `(soul_id, place)`.
        if purpose == ModelPurpose::Reason
            && let Some(root) = &self.user_memory_root
            && let Some(active_place) = plan.place.as_ref().or_else(|| {
                plan.visible_scope
                    .as_ref()
                    .and_then(|s| s.target_place.as_ref())
            })
        {
            let mut board_items =
                crate::board::load_board_for_context(root, soul_id, active_place.as_str());
            if board_items.is_empty()
                && crate::channels::is_group_place(active_place.as_str())
                && let Some(ch_store) = self
                    .channels
                    .read_unpoisoned("channels store lock")
                    .as_ref()
                    .cloned()
                && let Some(ch) = ch_store
                    .lock_unpoisoned("channels store lock")
                    .get_by_place(active_place.as_str())
                && ch.main != soul_id
            {
                board_items =
                    crate::board::load_board_for_context(root, &ch.main, active_place.as_str());
            }
            if !board_items.is_empty() {
                let msg = monoharness_reason::ModelMessage::text(
                    monoharness_reason::MessageRole::System,
                    crate::board::format_board_block(&board_items),
                );
                let at = if req.messages.len() > 1 {
                    1
                } else {
                    req.messages.len()
                };
                req.messages.insert(at, msg);
            }
        }
        Some(req)
    }

    /// Resolves plan-visible attachment handles into provider parts (Reason wakes only).
    /// Runs after the context door gated the plan in the owner task, so the door
    /// decision on surviving segments is Allow; expiry and VisibleScope are still
    /// re-verified by `resolve_authorized_attachment` before any part is attached.
    /// Every failure degrades to a text metadata part; the turn never fails here.
    pub(super) fn attach_resolved_attachments(
        &self,
        req: &mut monoharness_reason::ModelRequest,
        plan: &ContextPlan,
        store: &dyn Store,
        soul_id: &str,
    ) {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut pending: Vec<(AttachmentHandle, String, Option<EventId>)> = Vec::new();
        for seg in plan_segments(plan) {
            for handle in &seg.attachments {
                if seen.insert(handle.handle_id.clone()) {
                    pending.push((
                        handle.clone(),
                        seg.origin_actor.actor_id().as_str().to_owned(),
                        seg.event_id,
                    ));
                }
            }
        }
        if pending.is_empty() {
            return;
        }
        // Every attach failure below logs its reason: the text note alone
        // was invisible in production logs.
        let Some(custody) = self
            .attachment_store
            .read_unpoisoned("attachment store lock")
            .clone()
        else {
            for (handle, _, _) in &pending {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.attachments",
                    &format!(
                        "attachment {} unavailable: attachment custody store unavailable",
                        handle.handle_id
                    ),
                );
            }
            return;
        };
        let Some(scope) = plan.visible_scope.as_ref() else {
            for (handle, _, _) in &pending {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.attachments",
                    &format!(
                        "attachment {} unavailable: no visible scope in plan",
                        handle.handle_id
                    ),
                );
            }
            return;
        };
        let Some(user_idx) = req
            .messages
            .iter()
            .rposition(|m| m.role == MessageRole::User)
        else {
            for (handle, _, _) in &pending {
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.attachments",
                    &format!(
                        "attachment {} unavailable: no user message in request",
                        handle.handle_id
                    ),
                );
            }
            return;
        };
        let now = self.clock.now();
        let door = monoharness_core::DoorDecision::Allow;
        let mut attached = 0usize;
        let mut total: u64 = 0;
        for (handle, origin_actor, event_id) in pending {
            let mut reason: Option<&'static str> = None;
            let mut part: Option<monoharness_reason::ResolvedAttachment> = None;
            let (place, audience) = event_id
                .and_then(|eid| store.get(eid).ok().flatten())
                .map(|rec| (rec.place, rec.audience))
                .unzip();
            if attached >= MAX_PASSTHROUGH_ATTACHMENTS
                || total >= MAX_PASSTHROUGH_TOTAL_BYTES
                || handle.byte_len > MAX_PASSTHROUGH_ATTACHMENT_BYTES
            {
                reason = Some("size limit");
            } else if now > handle.expires_at_ms {
                reason = Some("expired");
            } else {
                match audience.as_ref() {
                    None => reason = Some("unknown audience"),
                    Some(aud) if !scope.allows_in(place.as_ref(), aud, event_id, now) => {
                        reason = Some("scope denied");
                    }
                    Some(_) => {}
                }
            }
            if reason.is_none()
                && let Some(audience) = audience.as_ref()
            {
                let mut scopes = vec![soul_id.to_owned()];
                if origin_actor != soul_id {
                    scopes.push(origin_actor);
                }
                // Web uploads live in the `web` custody
                // scope until promotion rewrites the handle; trying that scope last keeps
                // images visible on later turns of the same session even when the promoted
                // actor scope differs from both soul and origin ids.
                if !scopes.iter().any(|s| s == "web") {
                    scopes.push("web".to_owned());
                }
                for sc in &scopes {
                    let reader = crate::attachments::ScopedAttachmentBlobReader::new(
                        Arc::clone(&custody),
                        sc.clone(),
                        now,
                    );
                    let Ok(bytes) = reader.fetch_bytes(&handle) else {
                        continue;
                    };
                    if bytes.len() as u64 > MAX_PASSTHROUGH_ATTACHMENT_BYTES {
                        reason = Some("size limit");
                        break;
                    }
                    let mime = crate::attachments::sniff_attachment_mime(&bytes)
                        .filter(|mime| mime.starts_with("image/"));
                    let Some(mime) = mime else {
                        reason = Some(IS_A_FILE);
                        break;
                    };
                    let mut normalized = handle.clone();
                    normalized.modality_slot = monoharness_protocol::ModalitySlot::Image;
                    let access = AttachmentAccessContext {
                        visible_scope: scope,
                        door_decision: &door,
                        item_place: place.as_ref(),
                        item_audience: audience,
                        item_event_id: event_id,
                        now,
                    };
                    if let Ok(resolved) = monoharness_reason::resolve_authorized_attachment(
                        &normalized,
                        access,
                        &reader,
                        Some(mime),
                    ) {
                        total = total.saturating_add(bytes.len() as u64);
                        part = Some(resolved);
                        break;
                    }
                }
                if part.is_none() && reason.is_none() {
                    reason = Some("not in custody for this scope");
                }
            }
            match part {
                Some(resolved) => {
                    req.messages[user_idx]
                        .parts
                        .push(MessagePart::Attachment(resolved));
                    attached += 1;
                }
                None => {
                    let why = reason.unwrap_or("unavailable");
                    if why != IS_A_FILE {
                        self.diagnostics.log(
                            self.clock.now(),
                            LogLevel::Warn,
                            "gateway.attachments",
                            &format!("attachment {} unavailable: {why}", handle.handle_id),
                        );
                    }
                    let note = if why == IS_A_FILE {
                        format!(
                            "[attachment: {why}. Open it with a tool that takes a blob_ref, blob_ref=\"{}\"]",
                            handle.handle_id
                        )
                    } else {
                        format!("[attachment:{} unavailable: {}]", handle.handle_id, why)
                    };
                    req.messages[user_idx].parts.push(MessagePart::Text(note));
                }
            }
        }
    }

    fn prepare_request_with_route(
        &self,
        purpose: ModelPurpose,
        plan: &ContextPlan,
        store: &dyn Store,
        route: &Route,
        rcfg_override: Option<&RenderRuntimeConfig>,
        soul_id: &str,
    ) -> monoharness_reason::ModelRequest {
        let request_id = plan.trigger_event_id.unwrap_or(EventId::new(0));
        let mut extras = RenderExtras::default();
        if let Err(err) = extras.populate_payloads_from_store(plan, store) {
            self.diagnostics.log(
                self.clock.now(),
                LogLevel::Warn,
                "gateway.render",
                &format!("failed to populate ContextPlan payloads for {request_id}: {err}"),
            );
        }
        let model_name = route.model.clone();
        let provider_label = route.label.clone();

        // Populate data-driven RenderExtras strictly within VisibleScope (Δ_NI = 0).
        let rcfg = rcfg_override
            .cloned()
            .unwrap_or_else(|| self.render_cfg.read_unpoisoned("render cfg lock").clone());
        if !rcfg.soul_timezone.trim().is_empty() {
            extras.timezone = Some(rcfg.soul_timezone.clone());
        }

        // 1. Place labels strictly for PlaceIds already present in `plan`.
        if let Some(router) = &self.router {
            let mut plan_places: BTreeSet<PlaceId> = BTreeSet::new();
            if let Some(p) = &plan.place {
                plan_places.insert(p.clone());
            }
            if let Some(p) = plan
                .visible_scope
                .as_ref()
                .and_then(|s| s.target_place.as_ref())
            {
                plan_places.insert(p.clone());
            }
            if let Some(p) = plan
                .sections
                .self_guide_snapshot
                .as_ref()
                .and_then(|g| g.visible_scope_summary.target_place.as_ref())
            {
                plan_places.insert(p.clone());
            }
            for seg in plan_segments(plan) {
                if let Some(p) = &seg.place {
                    plan_places.insert(p.clone());
                }
            }
            let body_display_names = router.body_display_names();
            let groups = group_names(plan, store);
            for place in plan_places {
                if let Some(bid) = router.body_at(Some(soul_id), &place) {
                    let label = resolve_body_display_label(
                        &bid,
                        &body_display_names,
                        &rcfg.plugin_display_names,
                    );
                    let label = match groups.get(&place) {
                        Some(group) => format!("{label}, group \"{group}\""),
                        None => label,
                    };
                    if !label.is_empty() {
                        extras.place_labels.insert(place, label);
                    }
                }
            }
        }

        // 2. Actor display names & RoleDefinition.{label, context} strictly within `plan` (Δ_NI = 0).
        let mut visible_actors: BTreeSet<ActorId> = BTreeSet::new();
        if let Some(scope) = &plan.visible_scope {
            for member in &scope.audience.members {
                visible_actors.insert(member.clone());
            }
        }
        for card in &plan.sections.source_cards {
            visible_actors.insert(card.actor_id.clone());
        }
        for seg in plan_segments(plan) {
            visible_actors.insert(seg.origin_actor.actor_id().clone());
        }

        let owner_actor = rcfg.owner_actor_id();
        for actor_id in &visible_actors {
            let person = rcfg.persons.iter().find(|p| &p.actor_id == actor_id);
            let is_owner = actor_id == &owner_actor || person.is_some_and(|p| p.is_owner);
            let display_name = person.and_then(|p| p.name.clone());

            let (role_label, role_context) = if let Some(rbac) = &rcfg.rbac {
                let defs = rbac.effective_roles(actor_id);
                let label = defs
                    .first()
                    .map(|d| d.label.clone().unwrap_or_else(|| d.name.clone()))
                    .or_else(|| is_owner.then(|| "owner".to_owned()));
                let contexts: Vec<String> = defs
                    .iter()
                    .filter_map(|d| d.context.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                let ctx_str = (!contexts.is_empty()).then(|| contexts.join("; "));
                (label, ctx_str)
            } else if is_owner {
                (Some("owner".to_owned()), None)
            } else if let Some(p) = person
                && !p.roles.is_empty()
            {
                (Some(p.roles.join(", ")), None)
            } else {
                (None, None)
            };

            if display_name.is_some() || role_label.is_some() || role_context.is_some() || is_owner
            {
                extras.actor_labels.insert(
                    actor_id.clone(),
                    ActorRenderMeta {
                        display_name,
                        role_label,
                        role_context,
                        is_owner,
                    },
                );
            }
        }

        // 3. RBAC-scoped RuntimeRenderSnapshot (owner-only topology & budget omitted for non-owners).
        let caller_actor = plan
            .sections
            .trigger
            .as_ref()
            .map(|s| s.origin_actor.actor_id())
            .or_else(|| {
                plan.sections
                    .coalesced_triggers
                    .last()
                    .map(|s| s.origin_actor.actor_id())
            });
        let caller_is_owner = caller_actor.is_some_and(|a| a == &owner_actor);
        let caller_role = if caller_is_owner {
            "owner".to_owned()
        } else if let Some(caller) = caller_actor {
            let registered = rcfg.persons.iter().any(|p| &p.actor_id == caller);
            rcfg.rbac
                .as_ref()
                .and_then(|r| r.effective_roles(caller).first().map(|d| d.name.clone()))
                .unwrap_or_else(|| {
                    if registered {
                        "member".to_owned()
                    } else {
                        "guest".to_owned()
                    }
                })
        } else {
            "system".to_owned()
        };

        let allowed = caller_actor
            .filter(|_| !caller_is_owner)
            .and_then(|caller| what_is_allowed(&rcfg.persons, caller));
        let mut rt_snap = RuntimeRenderSnapshot {
            allowed,
            soul_name: Some(rcfg.soul_name.clone()),
            soul_language: Some(rcfg.soul_language.clone()),
            caller_role: Some(caller_role),
            caller_is_owner,
            ..RuntimeRenderSnapshot::default()
        };

        if caller_is_owner {
            if !rcfg.soul_timezone.trim().is_empty() {
                rt_snap.soul_timezone = Some(rcfg.soul_timezone.clone());
            }
            rt_snap.provider_id = Some(provider_label.clone());
            rt_snap.model_id = Some(model_name.clone());
            rt_snap.model_context_window = route.context_window;
            rt_snap.reasoning_effort = rcfg.reasoning_effort.map(|e| e.as_str().to_owned());
            let (used, limit) = self.budget.snapshot(self.clock.now());
            rt_snap.daily_tokens_used = Some(used);
            rt_snap.daily_token_limit = limit;
            if let Some(router) = &self.router {
                let body_display_names = router.body_display_names();
                let mut labels: BTreeSet<String> = BTreeSet::new();
                for bid in router.connected_bodies() {
                    let label = resolve_body_display_label(
                        &bid,
                        &body_display_names,
                        &rcfg.plugin_display_names,
                    );
                    if !label.is_empty() {
                        labels.insert(label);
                    }
                }
                rt_snap.connected_bodies = labels.into_iter().collect();
                rt_snap.watches = self
                    .watches
                    .read_unpoisoned("watches lock")
                    .get(soul_id)
                    .cloned()
                    .unwrap_or_default();
            }
            rt_snap.plugins = self
                .plugins_of(soul_id)
                .into_iter()
                .map(|(info, held_by)| {
                    let error_summary = match info.state {
                        PluginState::Failed => info.reason.clone(),
                        PluginState::NeedsSetup if info.needs.is_empty() => info.reason.clone(),
                        _ => None,
                    };
                    RuntimePluginStatus {
                        kind: rcfg.plugin_kinds.get(&info.id).cloned(),
                        id: info.id,
                        state: info.state.as_str().to_owned(),
                        needs: info.needs,
                        error_summary,
                        held_by,
                    }
                })
                .collect();
            rt_snap.valve_mode = Some(rcfg.valve_mode.clone());
            rt_snap.answer_everyone = Some(rcfg.valve_answer_everyone);
            rt_snap.answers_others = rcfg.valve_answers_others;
            rt_snap.always_answered = rcfg.valve_always_answer.clone();
            rt_snap.answers_in = self.messaging_apps_of(soul_id, &rcfg);
            rt_snap.valve_toggles = Some(rcfg.valve_toggles.clone());
            rt_snap.rbac_fallback_role = rcfg.rbac.as_ref().and_then(|r| r.fallback_role.clone());
            let synthetic_guest = ActorId::new("__guest_probe__");
            rt_snap.rbac_guest_can_converse = Some(monoharness_valve::agent_converse_permitted(
                rcfg.rbac.as_ref(),
                Some(&owner_actor),
                &synthetic_guest,
                None,
                false,
                rcfg.valve_answer_everyone,
            ));
            rt_snap.available_catalog_plugins = self
                .apps_to_have
                .read_unpoisoned("apps to have lock")
                .iter()
                .filter(|(id, _)| !rcfg.plugin_kinds.contains_key(id))
                .map(|(id, about)| format!("{id} ({about})"))
                .collect();
            if soul_id == crate::souls::DEFAULT_SOUL_ID
                && let (Some(um), Some(root)) = (&self.user_memory, &self.user_memory_root)
            {
                rt_snap.open_questions =
                    crate::concierge::records::open_questions_for_owner(um, root, soul_id);
            }
        }
        if let Some(place) = plan.place.as_ref().filter(|_| caller_is_owner) {
            rt_snap.cards = self.cards_at(place.as_str());
        }
        extras.runtime = Some(rt_snap);

        if purpose == ModelPurpose::Reason
            && let Some(active_place) = plan.place.as_ref().or_else(|| {
                plan.visible_scope
                    .as_ref()
                    .and_then(|s| s.target_place.as_ref())
            })
            && crate::channels::is_group_place(active_place.as_str())
            && let Some(ch_store) = self
                .channels
                .read_unpoisoned("channels store lock")
                .as_ref()
                .cloned()
        {
            let rec = ch_store
                .lock_unpoisoned("channels store lock")
                .get_by_place(active_place.as_str());
            if let Some(ch) = rec {
                let reg = self
                    .user_memory_root
                    .as_ref()
                    .map(|root| crate::souls::SoulRegistry::load_readonly(root));
                let other_count = ch
                    .members
                    .iter()
                    .filter(|m| m.as_str() != soul_id)
                    .count()
                    .max(1);
                let per_member_cap =
                    (monoharness_reason::channel_routing::DIRECTOR_INSTRUCTIONS_TOTAL_CHARS
                        / other_count)
                        .min(monoharness_reason::channel_routing::DIRECTOR_INSTRUCTIONS_MAX_CHARS);
                let describe = |mid: &str, include_instructions: bool| -> String {
                    let info = reg.as_ref().and_then(|r| r.soul_record(mid));
                    let name = info
                        .as_ref()
                        .map(|r| r.display_name.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| mid.to_owned());
                    let desc = info.as_ref().and_then(|r| {
                        r.config_redacted
                            .get("soul")
                            .and_then(|s| s.get("description").or_else(|| s.get("bio")))
                            .or_else(|| r.config_redacted.get("description"))
                            .and_then(serde_json::Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                            .or_else(|| {
                                include_instructions
                                    .then(|| r.instructions())
                                    .flatten()
                                    .and_then(|inst| {
                                        let clipped =
                                            crate::channel_routing::clip_director_instructions(
                                                &inst,
                                            )?;
                                        let mut chars = clipped.chars();
                                        let head: String =
                                            chars.by_ref().take(per_member_cap).collect();
                                        if chars.next().is_some() {
                                            Some(format!("{}…", head.trim_end()))
                                        } else {
                                            Some(head)
                                        }
                                    })
                            })
                    });
                    match desc {
                        Some(d) => format!("{mid} (\"{name}\": {d})"),
                        None => format!("{mid} (\"{name}\")"),
                    }
                };
                let members_desc: Vec<String> = ch
                    .members
                    .iter()
                    .map(|m| describe(m, m != soul_id))
                    .collect();
                extras.self_mentions.push(soul_id.to_owned());
                if let Some(self_name) = reg
                    .as_ref()
                    .and_then(|r| r.soul_record(soul_id))
                    .map(|r| r.display_name.trim().to_owned())
                    .filter(|s| !s.is_empty())
                {
                    extras.self_mentions.push(self_name);
                }
                for m in &ch.members {
                    if m != soul_id {
                        let peer_actor = ActorId::new(m.as_str());
                        let peer_name = reg.as_ref().map(|r| r.name_of(m));
                        extras.peer_assistants.insert(peer_actor.clone());
                        extras
                            .actor_labels
                            .entry(peer_actor)
                            .or_insert_with(|| ActorRenderMeta {
                                display_name: peer_name,
                                role_label: Some("assistant".to_owned()),
                                role_context: None,
                                is_owner: false,
                            });
                    }
                }
                let kind_label = if ch.pair { "pair" } else { "channel" };
                let ask_hint = if !ch.pair && ch.members.len() > 1 {
                    "before saying something is not recorded or that you do not know, check whether another member's description covers it and ask them silently with assistant.ask (to: their soul_id or name, need: the question) so the person gets one complete answer (do not say you do not know first). Write @Name in your reply only when you want them to speak publicly; name them without @ otherwise, and do not repeat what was said. A message marked colleague_replied already got a reply from another member: do not repeat their answer unless the person asks about it, or the message or colleague is also asking you."
                } else {
                    "write @Name with your question in your reply, only when you need their answer, since it wakes them; name them without @ otherwise, and do not repeat what was said. A message marked colleague_replied already got a reply from another member: do not repeat their answer unless the person asks about it, or the message or colleague is also asking you."
                };
                extras.channel_context = Some(format!(
                    "{kind_label}: \"{}\"; members: {}; you_are: {}; to_ask_a_member: {ask_hint}",
                    ch.title,
                    members_desc.join(", "),
                    describe(soul_id, false),
                ));
            }
        }
        // Compact volatile state line (<= 120 tokens, strictly outside static_prefix):
        // who exists, where we are, what runs, and who has a problem.
        if purpose == ModelPurpose::Reason {
            let now_ms = self.clock.now().as_millis();
            let place_label = plan
                .place
                .as_ref()
                .or_else(|| {
                    plan.visible_scope
                        .as_ref()
                        .and_then(|s| s.target_place.as_ref())
                })
                .map_or("unknown", PlaceId::as_str);
            let mut soul_ids: Vec<String> = self
                .user_memory_root
                .as_ref()
                .and_then(|root| {
                    let reg = crate::souls::SoulRegistry::load_readonly(root);
                    reg.list_value_unchecked()
                        .get("souls")
                        .and_then(serde_json::Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|s| {
                                    s.get("soul_id").and_then(serde_json::Value::as_str)
                                })
                                .map(ToOwned::to_owned)
                                .collect()
                        })
                })
                .unwrap_or_default();
            if soul_ids.is_empty() {
                soul_ids.push(soul_id.to_owned());
            }
            let running_plugins: Vec<String> = (self.plugins_of(soul_id).into_iter())
                .filter(|(info, held_by)| info.state == PluginState::Running && held_by.is_none())
                .map(|(info, _)| info.id)
                .take(6)
                .collect();
            let problems: Vec<String> = soul_ids
                .iter()
                .filter_map(|sid| {
                    let (tr, _, _) = self.soul_health.snapshot(sid, now_ms);
                    tr.map(|t| format!("{sid}:{}", t.code))
                })
                .take(4)
                .collect();
            let names = self
                .user_memory_root
                .as_ref()
                .map(|root| crate::souls::SoulRegistry::load_readonly(root));
            let mut state_line = format!(
                "state: here={place_label}; souls={}; runs={}",
                soul_ids
                    .iter()
                    .take(6)
                    .map(|id| match names.as_ref().map(|n| n.name_of(id)) {
                        Some(name) if name != *id => format!("{id} ({name})"),
                        _ => id.clone(),
                    })
                    .collect::<Vec<_>>()
                    .join(","),
                if running_plugins.is_empty() {
                    "none".to_owned()
                } else {
                    running_plugins.join(",")
                }
            );
            if !problems.is_empty() {
                state_line.push_str(&format!("; trouble={}", problems.join(",")));
            }
            // Hard cap <= 360 bytes (~90-100 tokens max).
            if state_line.len() > 360 {
                let mut end = 360;
                while !state_line.is_char_boundary(end) {
                    end -= 1;
                }
                state_line.truncate(end);
            }
            extras.channel_context = match extras.channel_context.take() {
                Some(prev) => Some(format!("{prev}\n{state_line}")),
                None => Some(state_line),
            };
        }

        if purpose == ModelPurpose::Reason {
            let stats = LastWakeContextStats {
                timestamp_ms: self.clock.now().as_millis(),
                place: plan.place.clone().or_else(|| {
                    plan.visible_scope
                        .as_ref()
                        .and_then(|s| s.target_place.clone())
                }),
                bytes_used: plan.sections.total_estimated_bytes,
                bytes_budget: plan.sections.budget_bytes,
                recalled_count: plan.sections.recalled.len(),
                dropped_count: plan.dropped_items.len(),
                static_prefix_digest_hex: encode_hex_bytes(&plan.static_prefix_digest),
                model_id: model_name.clone(),
                provider_id: provider_label,
            };
            *self.last_wake_stats.lock_unpoisoned("last wake stats lock") = Some(stats);
        }

        let native_tools = if purpose == ModelPurpose::Reason {
            let provider_supports_native_tools = route
                .provider
                .0
                .0
                .as_ref()
                .is_some_and(|p| p.supports_native_tools());
            if provider_supports_native_tools {
                build_native_tool_defs(plan)
            } else {
                NativeToolSet::default()
            }
        } else {
            NativeToolSet::default()
        };
        extras.native_tool_calling = !native_tools.direct.is_empty();

        let mut req =
            build_model_request_from_plan(plan, &extras, request_id, purpose, &model_name);
        if purpose == ModelPurpose::Reason {
            let mut insert_at = if req.messages.len() > 1 {
                1
            } else {
                req.messages.len()
            };
            if let Some(instructions) = self.soul_instructions_for(soul_id)
                && !instructions.trim().is_empty()
            {
                req.messages.insert(
                    insert_at,
                    monoharness_reason::ModelMessage::text(MessageRole::System, instructions),
                );
                insert_at += 1;
            }
            if let Some(data_dir) = rcfg.data_dir.as_deref()
                && let Some(skills_prompt) = crate::skills::load_active_skills_index_prompt(
                    data_dir,
                    &self.with_builtins(&rcfg.plugins),
                    soul_id,
                )
            {
                req.messages.insert(
                    insert_at,
                    monoharness_reason::ModelMessage::text(MessageRole::System, skills_prompt),
                );
            }
        }
        if purpose == ModelPurpose::Reason {
            self.attach_resolved_attachments(&mut req, plan, store, soul_id);
            req.native_tools = native_tools.direct;
            req.on_demand_tools = native_tools.on_demand;
        }
        req.timeout_ms = self.timeout_ms;
        let place_str = plan
            .place
            .as_ref()
            .or_else(|| {
                plan.visible_scope
                    .as_ref()
                    .and_then(|s| s.target_place.as_ref())
            })
            .map(PlaceId::as_str);
        let is_messaging_channel =
            place_str.is_some_and(|p| p != "web" && !p.starts_with("web:") && p.contains(':'));
        // Cap messaging replies to 4k tokens only when reasoning is explicitly off;
        // with reasoning active that cap would be consumed entirely by reasoning.
        let reasoning_off = rcfg.reasoning_effort == Some(monoharness_reason::ReasoningEffort::Off);
        let (route_provider, route_model) = self.live.route_identity_for(soul_id, purpose);
        let discovered_limit = self
            .discovery_cache
            .read_unpoisoned("discovery cache lock")
            .as_ref()
            .and_then(|cache| cache.get_cached(&route_provider, &route_model))
            .and_then(|m| m.effective_max_output_tokens());
        let base_limit =
            discovered_limit.unwrap_or_else(|| rcfg.output_limits.for_purpose(purpose));
        let default_limit =
            if purpose == ModelPurpose::Reason && is_messaging_channel && reasoning_off {
                base_limit.min(4_096)
            } else {
                base_limit
            };
        req.max_output_tokens = Some(
            rcfg.max_output_tokens
                .or(self.max_output_tokens)
                .unwrap_or(default_limit),
        );
        req.conversation_id = plan
            .place
            .as_ref()
            .or_else(|| {
                plan.visible_scope
                    .as_ref()
                    .and_then(|s| s.target_place.as_ref())
            })
            .map(|p| conversation_id_for(p.as_str()));
        req.temperature = rcfg.temperature.or(self.temperature);
        if let Some(place) = plan.place.as_ref().or_else(|| {
            plan.visible_scope
                .as_ref()
                .and_then(|s| s.target_place.as_ref())
        }) && let Ok(mut map) = self.wait_places.lock()
        {
            if map.len() > 1024 {
                map.clear();
            }
            map.insert(
                (request_id.as_u64(), req.conversation_id.clone()),
                place.clone(),
            );
        }
        // A draft preview is offered for a reasoning call triggered at the preview hub's own
        // place or a `web:` place while a listener is present. Whether the model reasons does
        // not matter: a provider that cannot stream answers with one whole reply.
        if purpose == ModelPurpose::Reason
            && self.preview.is_active()
            && plan.place.as_ref().is_some_and(|p| {
                p.as_str() == self.preview.place() || p.as_str().starts_with("web:")
            })
            && let Some(place) = plan.place.as_ref()
        {
            self.preview.mark_eligible_for_soul(
                Some(soul_id),
                request_id.as_u64(),
                req.conversation_id.clone(),
                place.as_str(),
            );
        }
        req
    }

    /// The names of the running messaging apps in which `soul_id` is the one who answers.
    fn messaging_apps_of(&self, soul_id: &str, rcfg: &RenderRuntimeConfig) -> Vec<String> {
        let Some(router) = &self.router else {
            return Vec::new();
        };
        let supervisor = self
            .plugin_supervisor
            .read_unpoisoned("plugin supervisor lock");
        let shared: BTreeMap<String, String> = (supervisor.iter())
            .flat_map(|all| all.list())
            .filter_map(|info| Some((info.body_id?, info.id)))
            .collect();
        let apps = router.connected_bodies().into_iter().filter_map(|body| {
            let id = match router.body_soul(&body) {
                Some(soul) if soul == soul_id => body.as_str().split('@').next()?.to_owned(),
                None if soul_id == crate::souls::DEFAULT_SOUL_ID => {
                    shared.get(body.as_str())?.clone()
                }
                _ => return None,
            };
            let is_app = rcfg.plugin_kinds.get(&id).map(String::as_str) == Some("adapter");
            is_app.then(|| rcfg.plugin_display_names.get(&id).cloned().unwrap_or(id))
        });
        let names: BTreeSet<String> = apps.collect();
        names.into_iter().collect()
    }

    /// Wires the shared per-soul [`DailyBudgetTracker`] map so every call counts once in the
    /// whole-app tracker and once in the calling assistant's own tracker.
    #[must_use]
    pub(crate) fn with_soul_budgets(mut self, soul_budgets: crate::runtime::SoulBudgets) -> Self {
        self.soul_budgets = soul_budgets;
        self
    }

    /// Returns the shared whole-app [`DailyBudgetTracker`].
    #[must_use]
    pub fn budget(&self) -> &DailyBudgetTracker {
        &self.budget
    }

    /// Returns a clone of the usage persistence sink, when configured.
    pub(crate) fn usage_sink(&self) -> Option<UsageSink> {
        self.usage_tx.clone()
    }
}

/// The plugins of the main assistant. One that is off there, and that another assistant has for
/// itself, such as a linked account, has the state it has there, with that assistant's id.
fn as_held(
    shared: Vec<PluginInfo>,
    held: &[(String, PluginInfo)],
) -> Vec<(PluginInfo, Option<String>)> {
    let holder = |info: &PluginInfo| {
        (held.iter())
            .filter(|_| info.state == PluginState::Stopped)
            .find(|(_, own)| own.id == info.id && own.state != PluginState::Stopped)
    };
    (shared.into_iter())
        .map(|info| match holder(&info) {
            Some((soul, own)) => (own.clone(), Some(soul.clone())),
            None => (info, None),
        })
        .collect()
}

/// Every segment the plan shows the model: transcript, recalled events,
/// coalesced triggers, the trigger and the task's own segments.
/// The names of the groups in `plan`, as their newest messages tell them. Instructions speak of a
/// group by its name, never by its id.
fn group_names(plan: &ContextPlan, store: &dyn Store) -> BTreeMap<PlaceId, String> {
    let mut names = BTreeMap::new();
    for id in plan_segments(plan).filter_map(|segment| segment.event_id) {
        let Ok(Some(event)) = store.get(id) else {
            continue;
        };
        let said = (event.kind == monoharness_core::EventKind::Percept)
            .then(|| AppMessage::read(event.place.as_str(), event.payload.as_bytes()));
        if let Some(name) = (said.flatten())
            .filter(|said| said.is_group)
            .and_then(|said| said.chat)
        {
            // Everybody in a group can give it a name, so the name must not end its own quotes.
            names.insert(event.place.clone(), name.replace('"', "'"));
        }
    }
    names
}

pub(super) fn plan_segments(
    plan: &ContextPlan,
) -> impl Iterator<Item = &monoharness_core::ContextSegment> {
    let s = &plan.sections;
    s.transcript
        .iter()
        .chain(s.recalled.iter())
        .chain(s.coalesced_triggers.iter())
        .chain(s.trigger.iter())
        .chain(
            s.task
                .iter()
                .flat_map(monoharness_core::ModelTask::segments),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AMONG_OTHERS, ANY_APP, GROUP, PersonAccountConfig, PersonLimits};

    #[test]
    fn an_app_that_another_assistant_has_is_not_off() {
        let info = |id: &str, state| PluginInfo {
            id: id.to_owned(),
            enabled: true,
            state,
            reason: None,
            pid: None,
            body_id: None,
            retry_at_ms: None,
            stderr_tail: Vec::new(),
            needs: Vec::new(),
        };
        let shared = vec![
            info("whatsapp", PluginState::Stopped),
            info("telegram", PluginState::Stopped),
            info("workspace", PluginState::Running),
        ];
        let held = [
            ("melati".to_owned(), info("whatsapp", PluginState::Running)),
            ("melati".to_owned(), info("telegram", PluginState::Stopped)),
            ("melati".to_owned(), info("workspace", PluginState::Failed)),
        ];
        let seen: Vec<_> = as_held(shared, &held)
            .into_iter()
            .map(|(info, holder)| (info.id, info.state, holder))
            .collect();
        assert_eq!(
            seen,
            [
                (
                    "whatsapp".to_owned(),
                    PluginState::Running,
                    Some("melati".to_owned())
                ),
                ("telegram".to_owned(), PluginState::Stopped, None),
                ("workspace".to_owned(), PluginState::Running, None),
            ]
        );
    }

    #[test]
    fn what_is_for_one_person_stays_out_of_a_group() {
        let allowed = |id: &str, body: &str, file: &str| PersonMappingConfig {
            actor_id: ActorId::new(id),
            name: Some(id.trim_start_matches("per_").to_owned()),
            is_owner: false,
            accounts: vec![PersonAccountConfig {
                body_id: BodyId::new(body),
                account_id: "1234567".to_owned(),
            }],
            roles: Vec::new(),
            limits: Some(PersonLimits {
                may: format!("ask about {file}"),
                sees: vec![monoharness_valve::Share {
                    tool: "files.read".to_owned(),
                    with: BTreeMap::from([("path".to_owned(), file.to_owned())]),
                    of: None,
                }],
            }),
        };
        let people = [
            allowed("per_fajar", ANY_APP, "stock"),
            allowed("per_board", GROUP, "cash"),
            allowed(monoharness_valve::EVERYBODY, ANY_APP, "prices"),
        ];
        let read = |id: &str| what_is_allowed(&people, &ActorId::new(id)).expect("text");

        let alone = read("per_fajar");
        assert!(alone.contains("\"stock\"") && alone.contains("\"prices\""));
        let among_others = read(&format!("per_fajar{AMONG_OTHERS}"));
        assert!(!among_others.contains("\"stock\"") && among_others.contains("\"prices\""));
        assert!(among_others.contains("private chat"));
        let board = read("per_board");
        assert!(board.contains("everybody there") && board.contains("\"cash\""));

        let mut people = people;
        people[0].limits = Some(PersonLimits {
            may: String::new(),
            sees: Vec::new(),
        });
        let left = what_is_allowed(&people, &ActorId::new("per_fajar")).expect("text");
        assert!(
            left.contains("took back") && !left.contains("\"stock\""),
            "{left}"
        );
    }
}
