//! Single-owner Core task, bounded 3-class `IngressQueue`, `next_due()` timer driver,
//! and clean lifecycle management.

use crate::sync_util::{DEFAULT_BOUNDED_QUEUE_CAP, UnpoisonedMutexExt};
use core::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use monoharness_core::{
    ContextPlan, Core, CoreConfig, CoreError, DoorDecision, Effect, EventKind, EventRecord,
    ExpectationBook, Input, ModelPurpose, NumericFeatures, QueueClass, QueueOverflow, Store,
    StoreError, ThreeClassQueue,
};
use monoharness_protocol::{
    ActionId, ActorId, ApprovalResolveParams, ApprovalResolveResult, Audience, BodyId, EventId,
    ExpectKind, OpaquePayload, OriginActor, PlaceId, Taint, Time, Waist2Error,
};
use monoharness_reason::{ModelProvider, TokenUsage};
use monoharness_store::{ConfigLoadError, SegmentedStore, StoreConfig};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::clock::Clock;
use crate::commands::CommandRegistry;
use crate::config::{BodyTransportConfig, EmbedBackendKind, GatewayConfig, PluginConfig};
use crate::cues::CueRecorder;
use crate::identity::IdentityResolver;
use crate::logging::{DiagnosticSink, LogLevel};
use crate::prequeue::{PreQueueService, build_embedder_from_config_async};
use crate::provider::{
    DailyBudgetTracker, GatewayModelExecutor, LastWakeContextStats, LiveModel, PersistedModelUsage,
    TurnRegistry, UsedRoute, build_model_routes_async, purpose_from_name,
};
use crate::seams::{DoorController, GatewaySeams};
use crate::waist2::{BodyRouter, BodyRpcError};

mod approvals;
mod dispatch;
mod handle;
mod memory_admin;
mod owed;
pub(crate) use self::memory_admin::extract_plain_message_text;
mod soul;
mod start;
mod wake;

use self::approvals::{handle_resolve_approval, persist_door_approval_events, settle_expired};
use self::dispatch::{
    checkpoint_all_bundle_wals, derive_wake_hint, dispatch_step_effects, drain_pending_usage,
    last_error_of_failed_turn, maybe_send_user_visible_fallbacks, persist_usage_to_bundles,
    refresh_waiting_plan, seed_app_and_soul_budgets, spawn_model_effect,
};
use self::handle::CommitmentOp;
pub(crate) use self::handle::ControlCommand;
pub use self::handle::MessageSearchHit;
pub use self::handle::{
    BodyConnectOutcome, GatewayError, GatewayHandle, IngressEnvelope, IngressQueue,
    SeedSessionMessage, TakeoverSnapshot, TurnOutcome,
};
use self::memory_admin::CommitmentListItem;
pub use self::memory_admin::{PromiseListItem, SoulMemoryStats, promise_list_items};
use self::memory_admin::{append_channel_link_inner, search_messages_inner};
use self::memory_admin::{
    collect_all_souls_memory_stats, handle_commitment_op, hard_forget_all_stores,
    inventory_all_stores, list_all_store_actors, list_learned_skills_for_soul_inner,
    list_promises_for_soul_inner, seed_session_messages_inner, with_soul_store,
};
pub use self::soul::apply_soul_config_overlay;
use self::soul::{
    Soul, SoulBundleArgs, SoulCore, ensure_soul_bundle, offer_capabilities, place_bound_soul,
    revalidate_soul_bundle, seed_bundle_owners, soul_capability_view, spoofed_addressee,
    start_soul_plugins, soul_own_daily_token_budget,
};
pub(crate) use self::soul::{
    capabilities_for_soul_view, soul_effective_gateway_config, soul_plugin_env, soul_secrets_path,
};
pub(crate) use self::start::{SoulBudgets, SoulSupervisors};
pub use self::start::{GatewayOptions, GatewayRuntime};
use self::start::shutdown_all_soul_supervisors;
use self::wake::{WakeCoordinator, is_percept_trigger, turn_of_step, wake_key, wake_key_for_plan};

/// Statistics asserting single-owner non-concurrent execution of `Core::step`.
#[derive(Debug, Clone, Default)]
pub struct OwnershipStats {
    active_calls: Arc<AtomicUsize>,
    max_concurrent_calls: Arc<AtomicUsize>,
    total_steps: Arc<AtomicUsize>,
}

impl OwnershipStats {
    fn enter_step(&self) {
        let prev = self.active_calls.fetch_add(1, Ordering::SeqCst);
        let concurrent = prev + 1;
        self.max_concurrent_calls
            .fetch_max(concurrent, Ordering::SeqCst);
        assert_eq!(
            prev, 0,
            "Core::step invoked concurrently by {concurrent} tasks — ownership invariant violated"
        );
    }

    fn exit_step(&self) {
        self.active_calls.fetch_sub(1, Ordering::SeqCst);
        self.total_steps.fetch_add(1, Ordering::SeqCst);
    }

    /// Maximum observed concurrent `Core::step` calls (MUST always be `<= 1`).
    #[must_use]
    pub fn max_concurrent_calls(&self) -> usize {
        self.max_concurrent_calls.load(Ordering::SeqCst)
    }

    /// Total completed `Core::step` calls.
    #[must_use]
    pub fn total_steps(&self) -> usize {
        self.total_steps.load(Ordering::SeqCst)
    }
}

struct PendingProgressCheck {
    place: String,
    main_soul: String,
    sender_soul: String,
    recent: Vec<(String, String)>,
}

struct OwnerTaskContext {
    ingress: IngressQueue,
    control_rx: mpsc::Receiver<ControlCommand>,
    usage_rx: mpsc::Receiver<PersistedModelUsage>,
    router: BodyRouter,
    model_exec: GatewayModelExecutor,
    budget: DailyBudgetTracker,
    diagnostics: DiagnosticSink,
    clock: Arc<dyn Clock>,
    stats: OwnershipStats,
    pre_queue_service: Option<Arc<PreQueueService>>,
    guest_notice_cooldown: std::collections::HashMap<
        (monoharness_protocol::PlaceId, monoharness_protocol::ActorId),
        Time,
    >,
    owed: owed::Owed,
    burst_debounce_ms: u64,
    burst_max_wait_ms: u64,
    soul_data_root: std::path::PathBuf,
    soul_budgets: SoulBudgets,
    base_config: GatewayConfig,
    provider_secrets: Arc<std::sync::RwLock<monoharness_reason::ProviderSecrets>>,
    main_provider_override: Option<Arc<dyn ModelProvider>>,
    promises_snapshot: Arc<Mutex<Vec<PromiseListItem>>>,
    /// Dispatcher-recorded ownership index for dispatched actions and held
    /// approvals, keyed by action id. Inserted only at trusted dispatcher
    /// points (dispatch + pending persist + bundle replay seeding).
    action_owners: std::collections::BTreeMap<ActionId, Vec<ActionOwner>>,
    /// Messages on their way to another chat than the one of their turn, by assistant.
    written_elsewhere: std::collections::BTreeMap<(String, ActionId), monoharness_protocol::Action>,
    /// Shared user-memory store (see `user_memory` module); promotion of
    /// soul belief/fact events happens in `process_one` when permitted.
    user_memory: Option<Arc<crate::user_memory::UserMemoryStore>>,
    plugin_configs: Vec<crate::config::PluginConfig>,
    plugin_secrets_path: Option<std::path::PathBuf>,
    plugin_config_dir: Option<std::path::PathBuf>,
    plugin_rbac_enabled: bool,
    soul_supervisors: SoulSupervisors,
    event_seqs: Arc<Mutex<std::collections::BTreeMap<String, tokio::sync::watch::Sender<u64>>>>,
    souls_changed: tokio::sync::watch::Sender<u64>,
    channels: Arc<Mutex<crate::channels::ChannelStore>>,
    /// Finished channel/pair speeches waiting to be delivered as peer percepts to other members.
    pending_peer_forwards: Vec<(String, String, monoharness_protocol::Percept)>,
    soul_health: crate::provider::SoulHealthTracker,
    /// Queued async `Classify` progress checks for inter-assistant exchanges.
    pending_progress_checks: Vec<PendingProgressCheck>,
    /// Owner notices queued inside `process_one`, written once the mutable soul borrow ends.
    pending_owner_notices: Vec<(String, ActorId, String)>,
    /// Souls already notified about the current silent/timed-out provider disruption.
    silent_notified_souls: std::collections::BTreeSet<String>,
}

fn publish_soul_seq(
    event_seqs: &Arc<Mutex<std::collections::BTreeMap<String, tokio::sync::watch::Sender<u64>>>>,
    souls_changed: &tokio::sync::watch::Sender<u64>,
    soul_id: &str,
    seq: u64,
) {
    let mut inserted = false;
    {
        let mut map = event_seqs.lock_unpoisoned("event seqs lock");
        if let Some(tx) = map.get(soul_id) {
            tx.send_if_modified(|cur| {
                if seq > *cur {
                    *cur = seq;
                    true
                } else {
                    false
                }
            });
        } else {
            let (tx, _rx) = tokio::sync::watch::channel(seq);
            map.insert(soul_id.to_owned(), tx);
            inserted = true;
        }
    }
    if inserted {
        souls_changed.send_modify(|rev| *rev = rev.saturating_add(1));
    }
}

/// One ownership record in the dispatcher's action index.
#[derive(Clone)]
struct ActionOwner {
    soul_id: String,
    h_act: Option<String>,
}

/// Diagnostic tracing for the intermittent suite hang (env-gated, remove
/// once root-caused): each line marks a completed await point so the last
/// line before a stall names the operation that never returned.
fn trace_await(site: &str, detail: &str) {
    if std::env::var_os("MH_TRACE_AWAITS").is_some() {
        eprintln!("[trace-await] {site} {detail}");
    }
}

fn trace_input_label(input: &Input) -> &'static str {
    match input {
        Input::Percept(_) => "Percept",
        Input::Receipt(_) => "Receipt",
        Input::Tick => "Tick",
        Input::ModelResult { .. } => "ModelResult",
        Input::ModelFailure { .. } => "ModelFailure",
        Input::BodyState(_) => "BodyState",
        _ => "Other",
    }
}

fn index_insert(
    owners: &mut std::collections::BTreeMap<ActionId, Vec<ActionOwner>>,
    action_id: ActionId,
    soul_id: &str,
    h_act: Option<String>,
) {
    let entries = owners.entry(action_id).or_default();
    if !entries
        .iter()
        .any(|o| o.soul_id == soul_id && o.h_act == h_act)
    {
        entries.push(ActionOwner {
            soul_id: soul_id.to_owned(),
            h_act,
        });
    }
}

/// Receipts carry no `h_act`: routable only when every record for the action
/// agrees on one soul. Ambiguous or unknown ⇒ `None` (fail-closed).
fn lookup_receipt_soul(
    owners: &std::collections::BTreeMap<ActionId, Vec<ActionOwner>>,
    action_id: &ActionId,
) -> Option<String> {
    let entries = owners.get(action_id)?;
    let mut distinct: Vec<&str> = Vec::new();
    for e in entries {
        if !distinct.contains(&e.soul_id.as_str()) {
            distinct.push(e.soul_id.as_str());
        }
    }
    if distinct.len() == 1 {
        Some(distinct[0].to_owned())
    } else {
        None
    }
}

/// Approvals carry `h_act`: unique `(action_id, h_act)` match wins even when
/// the same `action_id` exists under another soul with a different `h_act`.
fn lookup_approval_soul(
    owners: &std::collections::BTreeMap<ActionId, Vec<ActionOwner>>,
    action_id: &ActionId,
    h_act: &str,
) -> Option<String> {
    let mut distinct: Vec<&str> = Vec::new();
    for e in owners.get(action_id)? {
        if e.h_act.as_deref() == Some(h_act) && !distinct.contains(&e.soul_id.as_str()) {
            distinct.push(e.soul_id.as_str());
        }
    }
    if distinct.len() == 1 {
        Some(distinct[0].to_owned())
    } else {
        None
    }
}

fn index_remove_soul(
    owners: &mut std::collections::BTreeMap<ActionId, Vec<ActionOwner>>,
    action_id: &ActionId,
    soul_id: &str,
) {
    if let Some(entries) = owners.get_mut(action_id) {
        entries.retain(|o| o.soul_id != soul_id);
        if entries.is_empty() {
            owners.remove(action_id);
        }
    }
}

/// Drops the owners of actions that `events` settle: a settled action takes no receipt and no
/// approval any more, so the index holds open actions only.
fn forget_settled_owners(
    owners: &mut std::collections::BTreeMap<ActionId, Vec<ActionOwner>>,
    soul_id: &str,
    events: &[EventRecord],
) {
    for event in events {
        if let Some(monoharness_core::EventDetail::Receipt {
            action_id, outcome, ..
        }) = &event.detail
            && *outcome != monoharness_protocol::ReceiptOutcome::Held
        {
            index_remove_soul(owners, action_id, soul_id);
        }
    }
}

/// Notes in its own chat what an assistant wrote there from another one, so that whoever opens
/// that chat reads it and the assistant knows of it when an answer comes. `sent` are the messages
/// on their way.
fn note_words_written_elsewhere<S: Store>(
    core: &mut Core<S>,
    sent: &mut std::collections::BTreeMap<(String, ActionId), monoharness_protocol::Action>,
    events: &[EventRecord],
) -> Result<bool, monoharness_core::CoreError> {
    let mut noted = false;
    for event in events {
        let Some(monoharness_core::EventDetail::Receipt {
            action_id, outcome, ..
        }) = &event.detail
        else {
            continue;
        };
        let soul = core.state().soul_actor_id.clone();
        let key = (soul.as_str().to_owned(), action_id.clone());
        if *outcome == monoharness_protocol::ReceiptOutcome::Held || !sent.contains_key(&key) {
            continue;
        }
        let Some(action) = sent.remove(&key) else {
            continue;
        };
        let Some(place) = action.places.first().cloned() else {
            continue;
        };
        if *outcome != monoharness_protocol::ReceiptOutcome::Done {
            continue;
        }
        let text = memory_admin::extract_plain_message_text(action.payload.as_bytes());
        let mut readers = action.audience.members;
        readers.insert(soul.clone());
        core.append_seeded_event(EventRecord::new_root(
            EventKind::Action,
            event.timestamp_ms,
            soul,
            place,
            monoharness_protocol::Audience::new(readers),
            action.origin_actor,
            action.taint,
            monoharness_core::NumericFeatures::default(),
            monoharness_protocol::OpaquePayload(text.into_bytes()),
            Vec::new(),
            Some(monoharness_core::EventDetail::Action {
                action_id: ActionId::new(format!("there-{action_id}")),
                capability_id: action.capability_id,
                h_act: None,
                correlation_id: None,
            }),
        ))?;
        noted = true;
    }
    Ok(noted)
}

struct IngressCloseGuard(IngressQueue);

impl Drop for IngressCloseGuard {
    fn drop(&mut self) {
        self.0.mark_closed();
    }
}

pub(crate) fn jiff_cron_mapper(
    timezone: &str,
    epoch_ms: i64,
) -> Option<monoharness_core::LocalCronFields> {
    let tz = jiff::tz::TimeZone::get(timezone.trim()).unwrap_or(jiff::tz::TimeZone::UTC);
    let ts = jiff::Timestamp::from_millisecond(epoch_ms).ok()?;
    let zoned = ts.to_zoned(tz.clone());
    let offset = zoned.offset();
    let ambiguous = tz.to_ambiguous_timestamp(zoned.datetime()).offset();
    let repeated =
        matches!(ambiguous, jiff::tz::AmbiguousOffset::Fold { after, .. } if after == offset);
    let minute_before = jiff::Timestamp::from_millisecond(epoch_ms - 60_000).ok()?;
    let gained = offset.seconds() - tz.to_offset(minute_before).seconds();
    Some(monoharness_core::LocalCronFields {
        repeated,
        skipped: u32::try_from(gained / 60).unwrap_or(0),
        minute: u32::try_from(zoned.minute()).ok()?,
        hour: u32::try_from(zoned.hour()).ok()?,
        dom: u32::try_from(zoned.day()).ok()?,
        month: u32::try_from(zoned.month()).ok()?,
        dow: u32::try_from(zoned.weekday().to_sunday_zero_offset()).ok()?,
    })
}

fn effective_soul_config(
    base: &GatewayConfig,
    reg: Option<&crate::souls::SoulRegistry>,
    soul_id: &str,
) -> Option<GatewayConfig> {
    let rec = reg?.soul_record(soul_id)?;
    if rec.state == "tombstoned" {
        return None;
    }
    soul_effective_gateway_config(base, &rec)
        .ok()
        .map(|(eff, _)| eff)
}

async fn run_core_owner_task<S, F>(
    open_store: F,
    core_config: CoreConfig,
    mut doors: Box<dyn DoorController>,
    mut ctx: OwnerTaskContext,
    ready_tx: oneshot::Sender<Result<(), GatewayError>>,
) where
    S: Store + Send + 'static,
    F: FnOnce() -> Result<S, StoreError>,
{
    let _ingress_close_guard = IngressCloseGuard(ctx.ingress.clone());

    let store: Box<dyn Store + Send> = match open_store() {
        Ok(s) => Box::new(s),
        Err(err) => {
            let _ = ready_tx.send(Err(GatewayError::Store(err.to_string())));
            return;
        }
    };

    let core_config_template = core_config.clone();
    let mut core = match Core::open(store, core_config) {
        Ok(c) => c,
        Err(err) => {
            let _ = ready_tx.send(Err(GatewayError::Core(err.to_string())));
            return;
        }
    };
    core.set_soul_timezone(
        &ctx.base_config.soul.timezone,
        Some(monoharness_core::LocalCronMapper(jiff_cron_mapper)),
    );
    let startup_now = ctx.clock.now();
    let _ = monoharness_core::ensure_night_sleep_monitor(&mut core, startup_now);
    let startup_events = core
        .store()
        .read_in_order(None, usize::MAX)
        .unwrap_or_default();
    let default_budget = seed_app_and_soul_budgets(
        &ctx.budget,
        &ctx.soul_budgets,
        &startup_events,
        &ctx.soul_data_root,
        startup_now,
    );

    let (used, limit, _) = dispatch::effective_budget(&ctx.budget, &default_budget, startup_now);
    core.set_daily_budget(used as f64, limit.unwrap_or(0) as f64);
    let startup_reg = (!ctx.soul_data_root.as_os_str().is_empty())
        .then(|| crate::souls::SoulRegistry::load_readonly(&ctx.soul_data_root));
    let default_eff_cfg = effective_soul_config(
        &ctx.base_config,
        startup_reg.as_ref(),
        crate::souls::DEFAULT_SOUL_ID,
    );
    if let Some(ref eff) = default_eff_cfg {
        doors.reload_valve(eff.policy_sections());
        core.set_soul_timezone(
            &eff.soul.timezone,
            Some(monoharness_core::LocalCronMapper(jiff_cron_mapper)),
        );
    }

    doors.replay_from_store_events(&startup_events);
    for (action_id, h_act) in doors.pending_approvals() {
        index_insert(
            &mut ctx.action_owners,
            action_id,
            crate::souls::DEFAULT_SOUL_ID,
            Some(h_act),
        );
    }
    doors.sync_state_epoch(core.state().epoch);
    publish_soul_seq(
        &ctx.event_seqs,
        &ctx.souls_changed,
        crate::souls::DEFAULT_SOUL_ID,
        core.state().last_seq.as_u64(),
    );

    let mut wake_by_soul: std::collections::BTreeMap<String, WakeCoordinator> =
        std::collections::BTreeMap::new();
    wake_by_soul.insert(
        crate::souls::DEFAULT_SOUL_ID.to_owned(),
        WakeCoordinator::default(),
    );

    let startup_at = ctx.clock.now();
    let sleep_not_before = startup_at.saturating_add_ms(core.config().sleep_idle_ms);
    let mut default_soul = Soul {
        core,
        doors,
        language: default_eff_cfg
            .as_ref()
            .map_or_else(|| ctx.base_config.soul.language.clone(), |eff| eff.soul.language.clone()),
        budget: default_budget,
        epoch: None,
    };
    if default_soul.core.state().startup_recovery_pending {
        let now = ctx.clock.now();
        default_soul.doors.sync_runtime_state(
            default_soul.core.state().last_seq,
            now,
            used,
            &ctx.router.all_capabilities(),
        );
        default_soul
            .doors
            .sync_state_epoch(default_soul.core.state().epoch);
        ctx.stats.enter_step();
        let recovery_res = default_soul
            .core
            .recover_startup(now, &mut *default_soul.doors);
        ctx.stats.exit_step();
        persist_door_approval_events(&mut default_soul.core, &mut *default_soul.doors, &mut ctx);
        match recovery_res {
            Ok(effects) => {
                dispatch_step_effects(
                    &mut default_soul,
                    &mut ctx,
                    wake_by_soul
                        .entry(crate::souls::DEFAULT_SOUL_ID.to_owned())
                        .or_default(),
                    effects,
                    None,
                    now,
                );
            }
            Err(err) => {
                ctx.diagnostics.log(
                    now,
                    LogLevel::Error,
                    "gateway.core",
                    &format!("startup recovery failed: {err}"),
                );
            }
        }
    }

    let _ = ready_tx.send(Ok(()));

    let mut souls: std::collections::BTreeMap<String, Soul> = std::collections::BTreeMap::new();
    souls.insert(crate::souls::DEFAULT_SOUL_ID.to_owned(), default_soul);
    let mut last_fired_by_soul: std::collections::HashMap<String, Option<Time>> =
        std::collections::HashMap::new();

    loop {
        // 1. Drain all pending ingress items in strict A > B > C order.
        while let Some((_class, mut env)) = ctx.ingress.try_pop() {
            // Untagged receipts resolve their origin soul from the ownership
            // index; unknown/ambiguous ownership fails closed (dropped with
            // a log line), never delivered to the default core.
            if env.soul_id.is_none()
                && let Input::Receipt(receipt) = &env.input
                && let Some(owner) = lookup_receipt_soul(&ctx.action_owners, &receipt.action_id)
            {
                env.soul_id = Some(owner);
            }
            let mut target_id = env
                .soul_id
                .clone()
                .unwrap_or_else(|| crate::souls::DEFAULT_SOUL_ID.to_owned());
            if env.soul_id.is_none() {
                if let Input::Receipt(receipt) = &env.input {
                    // Single-soul deployments have no ownership ambiguity:
                    // receipts for actions dispatched outside the dispatcher
                    // (legacy direct-router paths) keep their historical
                    // default-core routing. Multi-soul registries fail closed.
                    let reg = crate::souls::SoulRegistry::load_readonly(&ctx.soul_data_root);
                    let ids = reg.soul_ids();
                    if ids.is_empty() || (ids.len() == 1 && ids[0] == crate::souls::DEFAULT_SOUL_ID)
                    {
                        // fall through with untagged envelope -> default soul
                    } else {
                        ctx.diagnostics.log(
                            ctx.clock.now(),
                            LogLevel::Error,
                            "gateway.souls",
                            &format!(
                                "dropping receipt for action {}: ownership unknown or ambiguous",
                                receipt.action_id.as_str()
                            ),
                        );
                        if let Some(ack) = env.ack {
                            let _ = ack.send(Err(GatewayError::Core(
                                "receipt ownership unknown or ambiguous".to_owned(),
                            )));
                        }
                        continue;
                    }
                }
                if let Input::Percept(p) = &env.input {
                    if let Some(bound) = place_bound_soul(&ctx.soul_data_root, &p.place) {
                        target_id = bound;
                    }
                    if let Some(spoofed) = spoofed_addressee(&ctx.soul_data_root, p, &target_id) {
                        ctx.diagnostics.log(
                            ctx.clock.now(),
                            LogLevel::Error,
                            "gateway.souls",
                            &format!(
                                "refusing percept at {} addressed to soul {spoofed} but routed to {target_id}",
                                p.place.as_str()
                            ),
                        );
                        if let Some(ack) = env.ack {
                            let _ = ack.send(Err(GatewayError::Core(format!(
                                "percept addressed to soul {spoofed} refused"
                            ))));
                        }
                        continue;
                    }
                }
            }
            let mut ensure_err = if souls.contains_key(&target_id) {
                match revalidate_soul_bundle(
                    &mut souls,
                    &ctx.soul_data_root,
                    &target_id,
                    &ctx.soul_supervisors,
                ) {
                    Ok(()) => None,
                    Err(e) if e.starts_with("soul epoch stale:") => {
                        ctx.model_exec.live_model().remove_soul_routes(&target_id);
                        ctx.model_exec.remove_soul_render_config(&target_id);
                        None
                    }
                    Err(e) => {
                        ctx.model_exec.live_model().remove_soul_routes(&target_id);
                        ctx.model_exec.remove_soul_render_config(&target_id);
                        Some(e)
                    }
                }
            } else {
                None
            };
            if ensure_err.is_none() && !souls.contains_key(&target_id) {
                let args = SoulBundleArgs::from_ctx(&ctx, &core_config_template);
                if let Err(e) = ensure_soul_bundle(&mut souls, &args, &target_id).await {
                    ensure_err = Some(e);
                }
            }
            seed_bundle_owners(&souls, &mut ctx, &target_id);
            if let Some(reason) = ensure_err {
                ctx.diagnostics.log(
                    ctx.clock.now(),
                    LogLevel::Warn,
                    "gateway.souls",
                    &format!("refusing turn for soul {target_id}: {reason}"),
                );
                if let Some(ack) = env.ack {
                    let _ = ack.send(Err(GatewayError::Core(reason)));
                }
                continue;
            }
            trace_await(
                "ingress",
                &format!("soul={target_id} input={}", trace_input_label(&env.input)),
            );
            let lf = last_fired_by_soul.entry(target_id.clone()).or_insert(None);
            process_envelope(&mut souls, &target_id, &mut wake_by_soul, env, &mut ctx, lf);
            drain_pending_peer_forwards(
                &mut souls,
                &mut wake_by_soul,
                &mut ctx,
                &mut last_fired_by_soul,
                &core_config_template,
            )
            .await;
        }

        // 2. Drain pending model usage events, non-blocking control commands, and expired burst
        //    debounce batches before sleeping.
        drain_pending_usage(&mut souls, &mut ctx);
        while let Ok(cmd) = ctx.control_rx.try_recv() {
            if handle_control_command(
                cmd,
                &mut souls,
                &mut ctx,
                &mut wake_by_soul,
                &core_config_template,
            )
            .await
            {
                return;
            }
        }
        let flush_now = ctx.clock.now();
        for (sid, coord) in wake_by_soul.iter_mut() {
            if let Some(soul) = souls.get_mut(sid) {
                coord.flush_expired_debounces(soul, &mut ctx, flush_now);
            }
        }
        for (sid, percept) in ctx.owed.due(flush_now, |soul, place| {
            ctx.router.body_at(Some(soul), place).is_some()
        }) {
            let input = Input::Percept(Box::new(percept));
            if let Err(err) = ctx.ingress.try_submit_for_soul(Some(sid), input, None) {
                ctx.diagnostics.log(
                    flush_now,
                    LogLevel::Warn,
                    "gateway.model",
                    &format!("a message was not asked again: {err}"),
                );
            }
        }
        let mut question_ends: Option<Time> = ctx.owed.next();
        for (sid, soul) in souls.iter_mut() {
            let expired = soul.doors.drain_expired_takeovers(flush_now);
            if !expired.is_empty() {
                let owner_actor = soul
                    .doors
                    .owner()
                    .unwrap_or_else(|| ActorId::new("per_owner"));
                for (place, ended) in expired {
                    append_takeover_verdict(
                        soul,
                        &owner_actor,
                        &place,
                        flush_now,
                        "expired",
                        Some(&ended),
                        &ctx,
                    );
                    let _ = maybe_trigger_takeover_catchup(soul, &ctx, &place, &ended, flush_now);
                }
            }
            question_ends = question_ends
                .into_iter()
                .chain(soul.doors.next_takeover_expiry())
                .min();
            let coord = wake_by_soul.entry(sid.clone()).or_default();
            // One millisecond later it has run out.
            let end = settle_expired(soul, &mut ctx, coord, flush_now)
                .map(|until| until.saturating_add_ms(1));
            question_ends = question_ends.into_iter().chain(end).min();
        }
        drain_pending_peer_forwards(
            &mut souls,
            &mut wake_by_soul,
            &mut ctx,
            &mut last_fired_by_soul,
            &core_config_template,
        )
        .await;

        // 3. Compute nearest due time from Core, deferring overdue idle sleep consolidation
        //    until the freshly started daemon has been idle for `sleep_idle_ms`.
        let mut due_by_soul: Vec<(String, Time)> = Vec::new();
        for (sid, soul) in souls.iter() {
            let due = soul.core.next_due_with_sleep_floor(sleep_not_before);
            let last = last_fired_by_soul.get(sid).copied().flatten();
            if due != last {
                last_fired_by_soul.insert(sid.clone(), None);
            }
            if let Some(d) = due
                && last != Some(d)
            {
                due_by_soul.push((sid.clone(), d));
            }
        }
        due_by_soul.sort_by_key(|(_, d)| *d);
        let active_due = due_by_soul.first().map(|(_, d)| *d);
        let debounce_due = wake_by_soul
            .values()
            .filter_map(|c| c.earliest_debounce_deadline())
            .chain(question_ends)
            .min();

        // 4. Wait for next ingress, usage event, control command, debounce batch, or Core timer.
        let due_fut = async {
            match active_due {
                Some(deadline) => ctx.clock.sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };
        let debounce_fut = async {
            match debounce_due {
                Some(deadline) => ctx.clock.sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            biased;
            cmd = ctx.control_rx.recv() => {
                match cmd {
                    Some(c) => {
                        if handle_control_command(c, &mut souls, &mut ctx, &mut wake_by_soul, &core_config_template).await {
                            return;
                        }
                    }
                    None => {
                        drain_pending_usage(&mut souls, &mut ctx);
                        return;
                    }
                }
            }
            Some(usage) = ctx.usage_rx.recv() => {
                persist_usage_to_bundles(&mut souls, &ctx, usage);
                drain_pending_usage(&mut souls, &mut ctx);
            }
            _ = ctx.ingress.notified() => {}
            _ = debounce_fut => {
                let flush_now = ctx.clock.now();
                for (sid, coord) in wake_by_soul.iter_mut() {
                    if let Some(soul) = souls.get_mut(sid) {
                        coord.flush_expired_debounces(soul, &mut ctx, flush_now);
                    }
                }
            }
            _ = due_fut => {
                if let Some(due_time) = active_due {
                    for (sid, d) in due_by_soul.iter().filter(|(_, d)| *d == due_time) {
                        last_fired_by_soul.insert(sid.clone(), Some(*d));
                        if let Err(err) = ctx.ingress.try_submit_for_soul(Some(sid.clone()), Input::Tick, None) {
                            ctx.diagnostics.log(ctx.clock.now(), LogLevel::Warn, "gateway.timer", &format!("failed to enqueue scheduled Tick: {err}"));
                        }
                    }
                }
            }
        }
    }
}

/// Whether the assistant is meant: every message in a private chat, and in a group what is
/// addressed to it. What the owner writes to people there is not.
fn asks_for_an_answer(message: &monoharness_protocol::Percept) -> bool {
    let said: serde_json::Value =
        serde_json::from_slice(message.payload.as_bytes()).unwrap_or_default();
    let is_group = matches!(said["chat_kind"].as_str(), Some("group" | "channel"));
    said["from_me"] != true
        && said["type"] != "reaction"
        && (!is_group || !message.addressees.is_empty())
}

/// How many messages of a chat are searched for one that its app hands over again.
const HANDED_OVER_AGAIN: usize = 100;

/// Whether the log has this message of an app already. The app did not hear that it was accepted, as
/// when the gateway was killed in between, and hands it over again.
fn is_in_the_log<S: Store>(core: &Core<S>, message: &monoharness_protocol::Percept) -> bool {
    let said: serde_json::Value =
        serde_json::from_slice(message.payload.as_bytes()).unwrap_or_default();
    // The same reaction can be given, taken back and given again.
    if !said["message_id"].is_string() || said["type"] == "reaction" {
        return false;
    }
    let there = core.store().read_place_tail(
        &message.place,
        &[EventKind::Percept],
        None,
        HANDED_OVER_AGAIN,
    );
    (there.unwrap_or_default().iter()).any(|event| {
        event.actor == message.actor
            && (event.payload == message.payload
                || same_without_uncalled_mark(event.payload.as_bytes(), &said))
    })
}

fn same_without_uncalled_mark(stored: &[u8], incoming: &serde_json::Value) -> bool {
    let Ok(mut stored_json) = serde_json::from_slice::<serde_json::Value>(stored) else {
        return false;
    };
    if let Some(obj) = stored_json.as_object_mut() {
        obj.remove(monoharness_protocol::UNCALLED_MEMBER);
    }
    let mut incoming_clean = incoming.clone();
    if let Some(obj) = incoming_clean.as_object_mut() {
        obj.remove(monoharness_protocol::UNCALLED_MEMBER);
    }
    stored_json == incoming_clean
}

fn process_envelope(
    souls: &mut std::collections::BTreeMap<String, Soul>,
    target_id: &str,
    coords: &mut std::collections::BTreeMap<String, WakeCoordinator>,
    env: IngressEnvelope,
    ctx: &mut OwnerTaskContext,
    last_fired_due: &mut Option<Time>,
) {
    drain_pending_usage(souls, ctx);
    let coord = coords.entry(target_id.to_owned()).or_default();
    if let Some(soul) = souls.get_mut(target_id) {
        process_one(soul, env, ctx, coord, last_fired_due);
    }
    let notices = std::mem::take(&mut ctx.pending_owner_notices);
    if !notices.is_empty() {
        let now_ms = ctx.clock.now().as_millis();
        for (soul_id, owner_actor, text) in notices {
            let item = SeedSessionMessage {
                role: "assistant".to_owned(),
                text,
                timestamp_ms: now_ms,
                untrusted: false,
                source: None,
            };
            let place = format!("web:{soul_id}");
            match seed_session_messages_inner(souls, &soul_id, &place, &owner_actor, &[item]) {
                Ok(written) if written > 0 => {
                    if let Some(soul) = souls.get(&soul_id) {
                        publish_soul_seq(
                            &ctx.event_seqs,
                            &ctx.souls_changed,
                            &soul_id,
                            soul.core.state().last_seq.as_u64(),
                        );
                    }
                }
                Ok(_) => {}
                Err(err) => ctx.diagnostics.log(
                    ctx.clock.now(),
                    LogLevel::Warn,
                    "gateway.model",
                    &format!("failed to deliver owner silence notice: {err}"),
                ),
            }
        }
    }
}

/// Whether `message` is a non-owner external chat failure caused by provider silence/timeout.
fn is_silence_timeout_detail(detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    lower.contains("timeout")
        || lower.contains("timed out")
        || lower.contains("no response")
        || lower.contains("no part of the answer")
}

/// Whether `name` looks like a raw transport place or JID rather than a human display name.
fn is_raw_chat_address(name: &str, place: &str) -> bool {
    let trimmed = name.trim();
    trimmed.is_empty()
        || trimmed == place
        || trimmed.contains('@')
        || place
            .split_once(':')
            .is_some_and(|(app, _)| trimmed.starts_with(&format!("{app}:")))
}

/// Human name shown in the chat list for `place`, or `None` when none is known.
fn chat_display_name(core: &SoulCore, ctx: &OwnerTaskContext, place: &PlaceId) -> Option<String> {
    if let Some(name) = crate::owner::person_name_at(&ctx.base_config.persons, place.as_str())
        .filter(|name| !is_raw_chat_address(name, place.as_str()))
    {
        return Some(name);
    }
    let recent = core
        .store()
        .read_place_tail(place, &[EventKind::Percept], None, 20)
        .ok()?;
    recent.iter().rev().find_map(|ev| {
        let name = crate::concierge::chats::AppMessage::read(place.as_str(), ev.payload.as_bytes())
            .and_then(|msg| msg.chat)?;
        let trimmed = name.trim();
        (!is_raw_chat_address(trimmed, place.as_str())).then(|| trimmed.to_owned())
    })
}

/// Queues one owner notice per provider silence disruption on someone else's external chat.
fn queue_owner_silence_notices(
    core: &SoulCore,
    ctx: &mut OwnerTaskContext,
    (soul_id, soul_language): (&str, &str),
    owner_actor: Option<ActorId>,
    is_digest_turn: bool,
    new_events: &[EventRecord],
    effects: &[Effect],
) {
    let dispatched_speak = effects
        .iter()
        .any(|e| matches!(e, Effect::Dispatch(a) if a.capability_id.as_str() == "chat.speak"));
    let asks_again = effects.iter().any(|e| matches!(e, Effect::Model { .. }));
    if dispatched_speak || asks_again || is_digest_turn {
        return;
    }
    let owner = owner_actor.unwrap_or_else(|| ActorId::new("per_owner"));
    for ev in new_events {
        let Some(monoharness_core::EventDetail::Failure { detail, .. }) = &ev.detail else {
            continue;
        };
        if ev.kind != EventKind::Failure
            || detail == crate::provider::CANCELLED_BY_OWNER
            || !is_silence_timeout_detail(detail)
            || !ctx.router.is_external_chat_place(Some(soul_id), &ev.place)
            || ev.origin_actor.actor_id() == &owner
        {
            continue;
        }
        if ctx.silent_notified_souls.insert(soul_id.to_owned()) {
            let chat_name = chat_display_name(core, ctx, &ev.place);
            let text = crate::notices::render_provider_silent(soul_language, chat_name.as_deref());
            ctx.pending_owner_notices
                .push((soul_id.to_owned(), owner.clone(), text));
        }
    }
}

fn process_one(
    soul: &mut Soul,
    mut env: IngressEnvelope,
    ctx: &mut OwnerTaskContext,
    wake_coord: &mut WakeCoordinator,
    last_fired_due: &mut Option<Time>,
) {
    let now = ctx.clock.now();
    let (used, limit, _) = dispatch::effective_budget(&ctx.budget, &soul.budget, now);
    let valve_limit = ctx
        .base_config
        .model
        .daily_token_budget
        .into_iter()
        .chain(soul.budget.snapshot(now).1)
        .min();
    let valve_used = dispatch::valve_budget_used(&ctx.budget, &soul.budget, valve_limit, now);
    let core = &mut soul.core;
    let doors = &mut *soul.doors;
    if let Input::Percept(message) = &env.input
        && env.ack.is_some()
        && !message.place.as_str().starts_with("web:")
        && is_in_the_log(core, message)
    {
        if let Some(ack) = env.ack {
            let _ = ack.send(Ok(TurnOutcome {
                effects_spawned: 0,
                turn_id: None,
                next_due: core.next_due(),
            }));
        }
        return;
    }
    core.set_daily_budget(used as f64, limit.unwrap_or(0) as f64);
    let (soul_caps, settled) = soul_capability_view(ctx, core.state().soul_actor_id.as_str());
    offer_capabilities(core, ctx, &soul_caps, settled);
    doors.sync_runtime_state(core.state().last_seq, now, valve_used, &soul_caps);
    doors.sync_state_epoch(core.state().epoch);
    sync_peer_loop_state(core.state(), doors);
    if let Input::Percept(message) = &env.input {
        doors.admit_assistant(message);
    }
    let owner_talking_place = match &env.input {
        Input::Percept(message) if monoharness_valve::AppMarks::of(message).is_owner_talking() => {
            // The owner answers there; what the assistant was about to say is dropped.
            ctx.model_exec.stop_answering(
                core.state().soul_actor_id.as_str(),
                message.place.as_str(),
                &ctx.ingress,
                now,
            );
            Some(message.place.clone())
        }
        _ => None,
    };
    core.set_group_prefixes(&[
        crate::channels::CHANNEL_PLACE_PREFIX,
        crate::channels::PAIR_PLACE_PREFIX,
    ]);
    core.set_model_context_window(
        ctx.model_exec
            .live_model()
            .context_window_for_soul(core.state().soul_actor_id.as_str(), ModelPurpose::Reason),
    );
    if let Input::ResumeTurns { approved } = &mut env.input {
        *approved = doors.approved_action_ids();
    }
    let prev_seq = core.state().last_seq;
    let is_tick = matches!(env.input, Input::Tick);
    let is_body_state = matches!(env.input, Input::BodyState(_));
    let finished_wake = match &env.input {
        Input::ModelResult { request_id, .. } | Input::ModelFailure { request_id, .. } => {
            Some(*request_id)
        }
        _ => None,
    };
    if let Some(request_id) = finished_wake
        && let Some(comp) = ctx
            .model_exec
            .take_compaction(core.state().soul_actor_id.as_str(), request_id)
        && let Err(err) = core.record_context_compaction(
            comp.place,
            comp.source_event_ids,
            comp.kept_event_ids,
            comp.summary.as_deref(),
            now,
        )
    {
        ctx.diagnostics.log(
            now,
            LogLevel::Warn,
            "gateway.compaction",
            &format!("failed to persist context.compacted marker: {err}"),
        );
    }
    let message_key = match &env.input {
        Input::Percept(message) => Some(wake_key(
            message.place.clone(),
            message.audience.members.iter().cloned().collect(),
        )),
        _ => None,
    };
    let question = match &env.input {
        Input::Percept(message)
            if asks_for_an_answer(message)
                && ctx.router.is_external_chat_place(
                    Some(core.state().soul_actor_id.as_str()),
                    &message.place,
                ) =>
        {
            Some(message.clone())
        }
        _ => None,
    };
    let model_answered = matches!(env.input, Input::ModelResult { .. });
    let answered_place = match &env.input {
        Input::ModelResult { request_id, .. } => core
            .turn_cause_and_place_for_request(*request_id)
            .map(|(_, place)| place),
        _ => None,
    };
    doors.set_wake_hint(derive_wake_hint(core, &env.input));
    ctx.stats.enter_step();
    let step_res = core.step(env.input, now, doors);
    ctx.stats.exit_step();
    persist_door_approval_events(core, doors, ctx);
    let pending_digests = doors.take_pending_digest_holds();
    if let Some(place) = owner_talking_place
        && let Some(entry) = doors.takeover_for(&place, now)
    {
        let owner_actor = doors.owner().unwrap_or_else(|| ActorId::new("per_owner"));
        append_takeover_verdict_on_core(
            core,
            &owner_actor,
            &place,
            now,
            "takeover",
            Some(&entry),
            ctx,
        );
    }
    let new_events = if core.state().last_seq > prev_seq {
        let latest_seq = core
            .store()
            .last_seq()
            .unwrap_or(core.state().last_seq)
            .as_u64();
        publish_soul_seq(
            &ctx.event_seqs,
            &ctx.souls_changed,
            core.state().soul_actor_id.as_str(),
            latest_seq,
        );
        core.store()
            .read_after_seq(Some(prev_seq), usize::MAX)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let refused = new_events.iter().any(|event| {
        matches!(&event.detail, Some(monoharness_core::EventDetail::DoorVerdict {
            door: monoharness_core::DoorKind::Inbound, verdict, ..
        }) if verdict.starts_with("refuse"))
    });
    if let Some(question) = question.filter(|_| !refused) {
        ctx.owed
            .heard(core.state().soul_actor_id.as_str(), &question, now);
    }
    if !new_events.is_empty() {
        doors.sync_item_audiences(&new_events);
        forget_settled_owners(
            &mut ctx.action_owners,
            core.state().soul_actor_id.as_str(),
            &new_events,
        );
        queue_channel_peer_forwards(core.state().soul_actor_id.as_str(), &new_events, ctx);
        match note_words_written_elsewhere(core, &mut ctx.written_elsewhere, &new_events) {
            Ok(false) => {}
            Ok(true) => publish_soul_seq(
                &ctx.event_seqs,
                &ctx.souls_changed,
                core.state().soul_actor_id.as_str(),
                core.state().last_seq.as_u64(),
            ),
            Err(e) => ctx.diagnostics.log(
                now,
                LogLevel::Warn,
                "gateway.chat",
                &format!("words written in another chat are not noted there: {e}"),
            ),
        }
    }
    if !pending_digests.is_empty() {
        let mut recorded_any = false;
        for hold in pending_digests {
            let mut caused_by = hold.caused_by;
            for ev in &new_events {
                let matches_action = matches!(
                    &ev.detail,
                    Some(monoharness_core::EventDetail::Action { action_id, .. })
                        | Some(monoharness_core::EventDetail::Receipt { action_id, .. })
                        if action_id == &hold.action_id
                );
                if matches_action {
                    for id in &ev.caused_by {
                        if !caused_by.contains(id) {
                            caused_by.push(*id);
                        }
                    }
                    if !caused_by.contains(&ev.id) {
                        caused_by.push(ev.id);
                    }
                }
            }
            match core.record_held_digest(
                hold.action_id,
                hold.place,
                hold.audience,
                hold.capability_id,
                hold.payload,
                hold.scheduled_at_ms,
                hold.reason.as_str(),
                caused_by,
                now,
            ) {
                Ok(_) => recorded_any = true,
                Err(err) => ctx.diagnostics.log(
                    now,
                    LogLevel::Warn,
                    "valve",
                    &format!("failed to persist held digest: {err}"),
                ),
            }
        }
        if recorded_any {
            let latest_seq = core
                .store()
                .last_seq()
                .unwrap_or(core.state().last_seq)
                .as_u64();
            publish_soul_seq(
                &ctx.event_seqs,
                &ctx.souls_changed,
                core.state().soul_actor_id.as_str(),
                latest_seq,
            );
        }
    }
    // Shared-user-memory promotion: belief events are copied (with provenance) into the
    // shared store when this soul's registry config allows writes. Private soul memory (raw
    // history, promises, personality) never promotes, nor how much an actor is trusted
    // (`ActorFacts`), which is numbers and no words.
    if let Some(um) = &ctx.user_memory {
        let has_candidates = new_events
            .iter()
            .any(|e| e.kind == EventKind::BeliefChanged);
        if has_candidates {
            let soul_str = core.state().soul_actor_id.as_str().to_owned();
            let reg = crate::souls::SoulRegistry::load_readonly(&ctx.soul_data_root);
            let (_cats, write) = reg.user_memory_access(&soul_str);
            if write {
                for e in &new_events {
                    if e.kind != EventKind::BeliefChanged {
                        continue;
                    }
                    let text: String = String::from_utf8_lossy(e.payload.as_bytes())
                        .chars()
                        .take(500)
                        .collect();
                    let text = text.trim().to_owned();
                    if text.is_empty() {
                        continue;
                    }
                    let fact = crate::user_memory::UserFact {
                        person_id: e.actor.as_str().to_owned(),
                        category: "preference".to_owned(),
                        key: None,
                        text: text.clone(),
                        origin_soul_id: soul_str.clone(),
                        source_event_id: Some(e.seq.0),
                        created_ms: now.as_millis(),
                    };
                    match um.record_with_id(&fact) {
                        Ok(fact_id) => {
                            let target_msg_id = new_events
                                .iter()
                                .rev()
                                .find(|ev| {
                                    ev.kind == EventKind::Action
                                        && matches!(
                                            &ev.detail,
                                            Some(monoharness_core::EventDetail::Action {
                                                capability_id,
                                                ..
                                            }) if capability_id.as_str() == "chat.speak"
                                        )
                                })
                                .or_else(|| {
                                    new_events
                                        .iter()
                                        .rev()
                                        .find(|ev| ev.kind == EventKind::Percept)
                                })
                                .map_or_else(
                                    || e.id.as_u64().to_string(),
                                    |ev| ev.id.as_u64().to_string(),
                                );
                            let kept = crate::channels::KeptItem {
                                id: fact_id.to_string(),
                                text,
                            };
                            let _ = ctx
                                .channels
                                .lock_unpoisoned("channels store lock")
                                .set_kept(&target_msg_id, kept);
                        }
                        Err(err) => {
                            ctx.diagnostics.log(
                                now,
                                LogLevel::Warn,
                                "gateway.user_memory",
                                &format!("user fact promotion failed: {err}"),
                            );
                        }
                    }
                }
            }
        }
    }
    match step_res {
        Ok(effects) => {
            if is_body_state && let Some(pq) = &ctx.pre_queue_service {
                for entry in pq.core_capability_catalog() {
                    core.register_capability_item(entry);
                }
            }
            let goes_on = effects.iter().any(|effect| match effect {
                Effect::Model { .. } => true,
                Effect::Dispatch(action) => action.capability_id.as_str() != "chat.speak",
                _ => false,
            });
            if model_answered {
                ctx.silent_notified_souls
                    .remove(core.state().soul_actor_id.as_str());
            }
            for effect in &effects {
                if let Effect::Dispatch(action) = effect
                    && matches!(action.capability_id.as_str(), "chat.speak" | "chat.react")
                {
                    for place in &action.places {
                        (ctx.owed).settled(core.state().soul_actor_id.as_str(), place);
                    }
                }
            }
            let failed = new_events.iter().any(|ev| {
                ev.kind == EventKind::Failure
                    || dispatch::app_was_away(ev, &new_events)
                    || dispatch::is_budget_exhausted_event(ev)
            });
            if let Some(place) = answered_place.filter(|_| !goes_on && !failed) {
                ctx.owed
                    .settled(core.state().soul_actor_id.as_str(), &place);
            }
            dispatch::owe_what_was_not_sent(core, ctx, &new_events, now);
            let last_error = last_error_of_failed_turn(core, ctx, &new_events);
            let is_digest_turn = new_events.iter().any(|ev| {
                ev.kind == EventKind::Failure
                    && ev.caused_by.iter().any(|id| {
                        core.turn_cause_and_place_for_request(*id)
                            .is_some_and(|(cause, _)| cause == monoharness_core::TurnCause::Digest)
                    })
            });
            let owner_actor = doors.owner();
            maybe_send_user_visible_fallbacks(
                ctx,
                (core.state().soul_actor_id.as_str(), &soul.language),
                owner_actor.as_ref(),
                &soul.budget,
                last_error.as_deref(),
                is_digest_turn,
                &new_events,
                &effects,
                now,
            );
            queue_owner_silence_notices(
                core,
                ctx,
                (core.state().soul_actor_id.as_str(), &soul.language),
                doors.owner(),
                is_digest_turn,
                &new_events,
                &effects,
            );
            let effects_spawned = effects.len();
            if let Some(key) = &message_key
                && !effects.iter().any(|e| matches!(e, Effect::Model { .. }))
            {
                wake_coord.slide_debounce(key, ctx.burst_debounce_ms, ctx.burst_max_wait_ms, now);
            }
            dispatch_step_effects(soul, ctx, wake_coord, effects, finished_wake, now);
            if let Some(owner_actor) = owner_actor.as_ref()
                && new_events.iter().any(dispatch::is_budget_exhausted_event)
            {
                dispatch::seed_budget_threshold_notice(soul, ctx, owner_actor, now);
                if soul.core.state().soul_actor_id.as_str() == crate::souls::DEFAULT_SOUL_ID {
                    dispatch::seed_app_budget_threshold_notice(soul, ctx, owner_actor, now);
                }
            }
            if !is_tick {
                *last_fired_due = None;
            }
            trace_await(
                "ack-ok",
                &format!("soul={}", soul.core.state().soul_actor_id.as_str()),
            );
            if let Some(ack) = env.ack {
                let _ = ack.send(Ok(TurnOutcome {
                    effects_spawned,
                    turn_id: message_key.and_then(|_| turn_of_step(&new_events)),
                    next_due: soul.core.next_due(),
                }));
            }
        }
        Err(err) => {
            let msg = ctx.diagnostics.redact(&err.to_string());
            ctx.diagnostics.log(
                now,
                LogLevel::Error,
                "gateway.core",
                &format!("Core::step failed: {msg}"),
            );
            let is_written = soul.core.state().last_seq > prev_seq;
            if let Some(finished) = finished_wake {
                dispatch_step_effects(soul, ctx, wake_coord, Vec::new(), Some(finished), now);
            }
            if let Some(ack) = env.ack {
                // Only what the log could not take, and has nothing of, is worth another try.
                let _ = ack.send(Err(match err {
                    CoreError::Store(_) if !is_written => GatewayError::Store(msg),
                    _ => GatewayError::Core(msg),
                }));
            }
        }
    }
}

/// Control dispatch over the unified `souls` map. Approval resolves route by
/// the ownership index; unknown or ambiguous ownership fails closed.
async fn handle_control_command(
    cmd: ControlCommand,
    souls: &mut std::collections::BTreeMap<String, Soul>,
    ctx: &mut OwnerTaskContext,
    wake_by_soul: &mut std::collections::BTreeMap<String, WakeCoordinator>,
    template: &CoreConfig,
) -> bool {
    let default_id = crate::souls::DEFAULT_SOUL_ID;
    match cmd {
        ControlCommand::ResolveApproval {
            params,
            from_in_band_body,
            reply,
        } => {
            trace_await(
                "control-resolve-routed",
                &format!("action={}", params.action_id.as_str()),
            );
            let mut owner =
                lookup_approval_soul(&ctx.action_owners, &params.action_id, params.h_act.as_str());
            if owner.is_none() {
                // Restart case: lazily open and seed every registered soul once, then re-check.
                let ids = crate::souls::SoulRegistry::load_readonly(&ctx.soul_data_root).soul_ids();
                for sid in &ids {
                    if sid == default_id {
                        continue;
                    }
                    if !souls.contains_key(sid) {
                        let args = SoulBundleArgs::from_ctx(ctx, template);
                        let _ = ensure_soul_bundle(souls, &args, sid).await;
                    }
                    seed_bundle_owners(souls, ctx, sid);
                }
                owner = lookup_approval_soul(
                    &ctx.action_owners,
                    &params.action_id,
                    params.h_act.as_str(),
                );
            }
            match owner {
                Some(soul_id) => handle_resolve_approval(
                    souls,
                    ctx,
                    wake_by_soul,
                    *params,
                    from_in_band_body,
                    reply,
                    &soul_id,
                ),
                None => {
                    let _ = reply.send(Err(Waist2Error::invalid_receipt_transition(
                        "approval ownership unknown or ambiguous",
                    )));
                    false
                }
            }
        }
        ControlCommand::ReadEvents { reply } => {
            trace_await("control-read-events", "");
            let res = with_soul_store(souls, ctx, default_id, |store| {
                store.read_in_order(None, usize::MAX)
            });
            let _ = reply.send(res);
            false
        }
        ControlCommand::NextDue { reply } => {
            let core = &souls
                .get(default_id)
                .expect("default soul always present")
                .core;
            let now_ms = ctx.clock.now().as_millis();
            *ctx.promises_snapshot
                .lock_unpoisoned("promises snapshot lock") =
                promise_list_items(&core.state().expectation_book, now_ms);
            let _ = reply.send(core.next_due());
            false
        }
        ControlCommand::ListPromises { reply } => {
            let items = list_promises_for_soul_inner(souls, ctx, default_id);
            if let Ok(list) = &items {
                *ctx.promises_snapshot
                    .lock_unpoisoned("promises snapshot lock") = list.clone();
            }
            let _ = reply.send(items);
            false
        }
        ControlCommand::ReadEventsForSoul { soul_id, reply } => {
            let res = with_soul_store(souls, ctx, &soul_id, |store| {
                store.read_in_order(None, usize::MAX)
            });
            let _ = reply.send(res);
            false
        }
        ControlCommand::ReadEventsAfterSeq {
            soul_id,
            after,
            limit,
            reply,
        } => {
            let res = with_soul_store(souls, ctx, &soul_id, |store| {
                Ok((
                    store.last_seq()?.as_u64(),
                    store.read_after_seq(after, limit)?,
                ))
            });
            let _ = reply.send(res);
            false
        }
        ControlCommand::LastSeqForSoul { soul_id, reply } => {
            let res = with_soul_store(souls, ctx, &soul_id, |store| Ok(store.last_seq()?.as_u64()));
            let _ = reply.send(res);
            false
        }
        ControlCommand::PlaceTailForSoul {
            soul_id,
            place,
            kinds,
            before,
            limit,
            reply,
        } => {
            let res = with_soul_store(souls, ctx, &soul_id, |store| {
                store.read_place_tail(&place, &kinds, before, limit)
            });
            let _ = reply.send(res);
            false
        }
        ControlCommand::GetEventForSoul { soul_id, id, reply } => {
            let res = with_soul_store(souls, ctx, &soul_id, |store| store.get(id));
            let _ = reply.send(res);
            false
        }
        ControlCommand::HasUnfinishedWork { soul_id, reply } => {
            let res = souls.get(&soul_id).map(|s| s.core.has_unfinished_work());
            let _ = reply.send(Ok(res));
            false
        }
        ControlCommand::OpenTurns {
            soul_id,
            opens,
            reply,
        } => {
            if opens {
                let args = SoulBundleArgs::from_ctx(ctx, template);
                let _ = ensure_soul_bundle(souls, &args, &soul_id).await;
            }
            let open = souls
                .get(&soul_id)
                .map(|s| s.core.open_turns())
                .unwrap_or_default();
            let _ = reply.send(open);
            false
        }
        ControlCommand::TurnReport {
            soul_id,
            turn_id,
            reply,
        } => {
            let res = match souls.get(&soul_id) {
                Some(s) => s
                    .core
                    .turn_report(&turn_id)
                    .map_err(|e| GatewayError::Core(e.to_string())),
                None => Err(GatewayError::Core(format!("soul not found: {soul_id}"))),
            };
            let _ = reply.send(res);
            false
        }
        ControlCommand::ListPromisesForSoul { soul_id, reply } => {
            let res = list_promises_for_soul_inner(souls, ctx, &soul_id);
            let _ = reply.send(res);
            false
        }
        ControlCommand::Commitment { soul_id, op } => {
            let key = soul_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(default_id);
            handle_commitment_op(souls.get_mut(key).map(|s| &mut s.core), op, ctx.clock.now());
            false
        }
        ControlCommand::ListLearnedSkillsForSoul { soul_id, reply } => {
            let res = list_learned_skills_for_soul_inner(souls, &soul_id);
            let _ = reply.send(res);
            false
        }
        ControlCommand::SearchMessages {
            query,
            owner_actor,
            of_soul,
            limit,
            reply,
        } => {
            let of_soul = of_soul.as_deref();
            let res = search_messages_inner(souls, ctx, &query, &owner_actor, of_soul, limit);
            let _ = reply.send(res);
            false
        }
        ControlCommand::RetractEvents {
            soul_id,
            place,
            owner_actor,
            event_ids,
            timestamp_ms,
            reply,
        } => {
            let res = match souls.get_mut(&soul_id) {
                Some(soul) => {
                    let soul_actor = soul.core.state().soul_actor_id.clone();
                    soul.core
                        .record_retracted_events(
                            PlaceId::new(place),
                            Audience::new([owner_actor, soul_actor]),
                            event_ids,
                            Time::from_millis(timestamp_ms),
                        )
                        .map_err(|e| GatewayError::Core(e.to_string()))
                }
                None => Err(GatewayError::Core(format!("unknown soul '{soul_id}'"))),
            };
            let _ = reply.send(res);
            false
        }
        ControlCommand::AppendChannelLink {
            soul_id,
            place,
            owner_actor,
            linked_place,
            linked_title,
            text,
            timestamp_ms,
            reply,
        } => {
            let res = append_channel_link_inner(
                souls,
                &soul_id,
                &place,
                &owner_actor,
                &linked_place,
                &linked_title,
                &text,
                timestamp_ms,
            );
            if res.is_ok()
                && let Some(soul) = souls.get(&soul_id)
            {
                let seq = soul.core.state().last_seq.as_u64();
                publish_soul_seq(&ctx.event_seqs, &ctx.souls_changed, &soul_id, seq);
            }
            let _ = reply.send(res);
            false
        }
        ControlCommand::SeedSessionMessages {
            soul_id,
            place,
            owner_actor,
            items,
            reply,
        } => {
            if !souls.contains_key(&soul_id) {
                let args = SoulBundleArgs::from_ctx(ctx, template);
                let _ = ensure_soul_bundle(souls, &args, &soul_id).await;
            }
            let res = seed_session_messages_inner(souls, &soul_id, &place, &owner_actor, &items);
            if let Ok(written) = &res
                && *written > 0
                && let Some(soul) = souls.get(&soul_id)
            {
                let seq = soul.core.state().last_seq.as_u64();
                publish_soul_seq(&ctx.event_seqs, &ctx.souls_changed, &soul_id, seq);
            }
            let _ = reply.send(res);
            false
        }
        ControlCommand::ReloadValve { config, reply } => {
            let plugins_changed = ctx.plugin_configs != config.plugins;
            let mut applied = false;
            ctx.model_exec.reload_render_config(&config);
            ctx.soul_health.set_timezone(&config.soul.timezone);
            ctx.router.apply_config(config.policy_sections());
            ctx.base_config = *config.clone();
            ctx.plugin_configs = config.plugins.clone();
            ctx.plugin_rbac_enabled = config.rbac.is_some();
            let reload_now = ctx.clock.now();
            ctx.budget.set_limit(config.model.daily_token_budget);
            let (app_used, app_limit) = ctx.budget.snapshot(reload_now);
            let app_open = app_limit.is_none_or(|l| app_used < l);
            let reg_opt = (!ctx.soul_data_root.as_os_str().is_empty())
                .then(|| crate::souls::SoulRegistry::load_readonly(&ctx.soul_data_root));
            if let Some(default_soul) = souls.get_mut(default_id) {
                let own_limit = reg_opt
                    .as_ref()
                    .and_then(|r| r.soul_record(default_id))
                    .filter(|rec| rec.state != "tombstoned")
                    .and_then(|rec| soul_own_daily_token_budget(&rec));
                default_soul.budget.set_limit(own_limit);
                let (d_used, d_limit) = default_soul.budget.snapshot(reload_now);
                let (eff_used, eff_limit, _) =
                    dispatch::effective_budget(&ctx.budget, &default_soul.budget, reload_now);
                if app_open && d_limit.is_none_or(|l| d_used < l) {
                    ctx.owed.wake_budget_waiters(default_id, reload_now);
                }
                let default_eff_cfg = effective_soul_config(&config, reg_opt.as_ref(), default_id);
                let eff = default_eff_cfg.as_ref().unwrap_or(&*config);
                applied = default_soul.doors.reload_valve(eff.policy_sections());
                default_soul.language.clone_from(&eff.soul.language);
                default_soul
                    .core
                    .set_daily_budget(eff_used as f64, eff_limit.unwrap_or(0) as f64);
                default_soul.core.set_soul_timezone(
                    &eff.soul.timezone,
                    Some(monoharness_core::LocalCronMapper(jiff_cron_mapper)),
                );
            }

            if let Some(reg) = reg_opt {
                for (sid, soul) in souls.iter_mut() {
                    if sid == default_id {
                        continue;
                    }
                    if let Some(rec) = reg.soul_record(sid)
                        && rec.state != "tombstoned"
                        && let Ok((eff_cfg, _)) = soul_effective_gateway_config(&config, &rec)
                    {
                        soul.budget.set_limit(soul_own_daily_token_budget(&rec));
                        let (s_used, s_limit) = soul.budget.snapshot(reload_now);
                        let (eff_used, eff_limit, _) =
                            dispatch::effective_budget(&ctx.budget, &soul.budget, reload_now);
                        soul.core
                            .set_daily_budget(eff_used as f64, eff_limit.unwrap_or(0) as f64);
                        if app_open && s_limit.is_none_or(|l| s_used < l) {
                            ctx.owed.wake_budget_waiters(sid, reload_now);
                        }
                        soul.core.set_soul_timezone(
                            &eff_cfg.soul.timezone,
                            Some(monoharness_core::LocalCronMapper(jiff_cron_mapper)),
                        );
                        applied |= soul.doors.reload_valve(eff_cfg.policy_sections());
                        soul.language.clone_from(&eff_cfg.soul.language);
                        ctx.model_exec.set_soul_render_config(sid, &eff_cfg);
                        if plugins_changed {
                            let args = SoulBundleArgs::from_ctx(ctx, template);
                            start_soul_plugins(&args, &reg, &rec, &eff_cfg).await;
                        }
                    }
                }
            }
            let _ = reply.send(applied);
            false
        }
        ControlCommand::Shutdown { reply } => {
            drain_pending_usage(souls, ctx);
            checkpoint_all_bundle_wals(souls);
            shutdown_all_soul_supervisors(&ctx.soul_supervisors).await;
            let _ = reply.send(());
            true
        }
        ControlCommand::MemoryInventory { actors, reply } => {
            let res = inventory_all_stores(souls, ctx, actors.as_deref());
            let _ = reply.send(res);
            false
        }
        ControlCommand::AllSoulsMemoryStats { reply } => {
            let res = collect_all_souls_memory_stats(souls, ctx);
            let _ = reply.send(res);
            false
        }
        ControlCommand::ListStoreActors { reply } => {
            let res = list_all_store_actors(souls, ctx);
            let _ = reply.send(res);
            false
        }
        ControlCommand::LivePendingApprovalIds { reply } => {
            let default_has_live = souls
                .get(default_id)
                .is_some_and(|s| s.doors.has_live_approval_manager());
            if !default_has_live {
                let _ = reply.send(None);
                return false;
            }
            if !ctx.soul_data_root.as_os_str().is_empty() {
                let ids = crate::souls::SoulRegistry::load_readonly(&ctx.soul_data_root).soul_ids();
                for sid in &ids {
                    if sid == default_id || souls.contains_key(sid) {
                        continue;
                    }
                    let args = SoulBundleArgs::from_ctx(ctx, template);
                    let _ = ensure_soul_bundle(souls, &args, sid).await;
                }
            }
            let mut out: Vec<String> = Vec::new();
            for soul in souls.values() {
                for (aid, _) in soul.doors.pending_approvals() {
                    let s = aid.as_str().to_owned();
                    if !out.contains(&s) {
                        out.push(s);
                    }
                }
            }
            let _ = reply.send(Some(out));
            false
        }
        ControlCommand::TakeoverStatus {
            soul_id,
            place,
            reply,
        } => {
            let sid = soul_id.as_deref().unwrap_or(default_id);
            let now = ctx.clock.now();
            let place_id = PlaceId::new(&place);
            let can_reply = crate::concierge::chats::is_connected_app(&place)
                && ctx.router.can_reply_to_place(Some(sid), &place_id);
            let (entry, default_minutes) = souls.get(sid).map_or(
                (
                    None,
                    ctx.base_config.valve.owner_takeover_minutes.clamp(1, 1440),
                ),
                |soul| {
                    (
                        soul.doors.takeover_for(&place_id, now),
                        soul.doors.takeover_duration_minutes(),
                    )
                },
            );
            let _ = reply.send(build_takeover_snapshot(
                &place,
                entry.as_ref(),
                default_minutes,
                can_reply,
                now.as_millis(),
            ));
            false
        }
        ControlCommand::WouldAnswerInbound {
            soul_id,
            percept,
            reply,
        } => {
            let sid = soul_id.as_deref().unwrap_or(default_id);
            let now = ctx.clock.now();
            let allowed = souls
                .get(sid)
                .is_some_and(|soul| soul.doors.would_answer_inbound(&percept, now));
            let _ = reply.send(allowed);
            false
        }
        ControlCommand::TakeoverStart {
            soul_id,
            place,
            duration_minutes,
            source,
            reply,
        } => {
            let res = async {
                let args = SoulBundleArgs::from_ctx(ctx, template);
                ensure_soul_bundle(souls, &args, &soul_id)
                    .await
                    .map_err(GatewayError::Core)?;
                let now = ctx.clock.now();
                let place_id = PlaceId::new(&place);
                let can_reply = crate::concierge::chats::is_connected_app(&place)
                    && ctx.router.can_reply_to_place(Some(&soul_id), &place_id);
                let soul = souls
                    .get_mut(&soul_id)
                    .ok_or_else(|| GatewayError::Core(format!("unknown soul '{soul_id}'")))?;
                ctx.model_exec
                    .stop_answering(&soul_id, &place, &ctx.ingress, now);
                let default_minutes = soul.doors.takeover_duration_minutes();
                let entry = soul
                    .doors
                    .set_takeover(place_id.clone(), now, duration_minutes, source)
                    .unwrap_or(monoharness_valve::PlaceTakeover {
                        started_at: now,
                        expires_at: now.saturating_add_ms(
                            u64::from(duration_minutes.unwrap_or(default_minutes).clamp(1, 1440))
                                * 60_000,
                        ),
                        duration_minutes: duration_minutes
                            .unwrap_or(default_minutes)
                            .clamp(1, 1440),
                        source,
                    });
                let owner_actor = soul
                    .doors
                    .owner()
                    .unwrap_or_else(|| ActorId::new("per_owner"));
                append_takeover_verdict(
                    soul,
                    &owner_actor,
                    &place_id,
                    now,
                    "takeover",
                    Some(&entry),
                    ctx,
                );
                Ok(build_takeover_snapshot(
                    &place,
                    Some(&entry),
                    default_minutes,
                    can_reply,
                    now.as_millis(),
                ))
            }
            .await;
            let _ = reply.send(res);
            false
        }
        ControlCommand::TakeoverReturn {
            soul_id,
            place,
            reply,
        } => {
            let res = async {
                let args = SoulBundleArgs::from_ctx(ctx, template);
                ensure_soul_bundle(souls, &args, &soul_id)
                    .await
                    .map_err(GatewayError::Core)?;
                let now = ctx.clock.now();
                let place_id = PlaceId::new(&place);
                let can_reply = crate::concierge::chats::is_connected_app(&place)
                    && ctx.router.can_reply_to_place(Some(&soul_id), &place_id);
                let soul = souls
                    .get_mut(&soul_id)
                    .ok_or_else(|| GatewayError::Core(format!("unknown soul '{soul_id}'")))?;
                let default_minutes = soul.doors.takeover_duration_minutes();
                let prior = soul.doors.clear_takeover(&place_id);
                let catchup_triggered = if let Some(ended) = prior {
                    let owner_actor = soul
                        .doors
                        .owner()
                        .unwrap_or_else(|| ActorId::new("per_owner"));
                    append_takeover_verdict(
                        soul,
                        &owner_actor,
                        &place_id,
                        now,
                        "return",
                        Some(&ended),
                        ctx,
                    );
                    maybe_trigger_takeover_catchup(soul, ctx, &place_id, &ended, now)
                } else {
                    false
                };
                Ok((
                    build_takeover_snapshot(
                        &place,
                        None,
                        default_minutes,
                        can_reply,
                        now.as_millis(),
                    ),
                    catchup_triggered,
                ))
            }
            .await;
            let _ = reply.send(res);
            false
        }
        ControlCommand::RecordOwnerReply {
            soul_id,
            place,
            owner_actor,
            text,
            timestamp_ms,
            reply,
        } => {
            let res = async {
                let args = SoulBundleArgs::from_ctx(ctx, template);
                ensure_soul_bundle(souls, &args, &soul_id)
                    .await
                    .map_err(GatewayError::Core)?;
                let now = Time::from_millis(timestamp_ms);
                let place_id = PlaceId::new(&place);
                let can_reply = crate::concierge::chats::is_connected_app(&place)
                    && ctx.router.can_reply_to_place(Some(&soul_id), &place_id);
                let soul = souls
                    .get_mut(&soul_id)
                    .ok_or_else(|| GatewayError::Core(format!("unknown soul '{soul_id}'")))?;
                ctx.model_exec
                    .stop_answering(&soul_id, &place, &ctx.ingress, now);
                let audience = soul
                    .core
                    .store()
                    .read_place_tail(&place_id, &[EventKind::Percept], None, 5)
                    .ok()
                    .and_then(|tail| {
                        tail.into_iter()
                            .rev()
                            .find(|e| !e.audience.is_empty())
                            .map(|e| e.audience)
                    })
                    .unwrap_or_else(|| Audience::new([owner_actor.clone()]));
                let msg_id = format!(
                    "webui-owner-{timestamp_ms}-{}",
                    soul.core.state().last_seq.as_u64()
                );
                let payload_json = serde_json::json!({
                    "type": "text",
                    "text": text,
                    "from_me": true,
                    "source": "webui_takeover",
                    "message_id": msg_id,
                });
                let payload_bytes = serde_json::to_vec(&payload_json)
                    .map_err(|e| GatewayError::Core(e.to_string()))?;
                let rec = EventRecord::new_root(
                    EventKind::Percept,
                    now,
                    owner_actor.clone(),
                    place_id.clone(),
                    audience,
                    monoharness_protocol::OriginActor::new(owner_actor.clone()),
                    monoharness_protocol::Taint::Trusted,
                    monoharness_core::NumericFeatures::default(),
                    monoharness_protocol::OpaquePayload::from_bytes(payload_bytes),
                    Vec::new(),
                    None,
                );
                let event_id = soul
                    .core
                    .append_seeded_event(rec)
                    .map_err(|e| GatewayError::Core(e.to_string()))?;
                let default_minutes = soul.doors.takeover_duration_minutes();
                let entry = soul
                    .doors
                    .set_takeover(
                        place_id.clone(),
                        now,
                        None,
                        monoharness_valve::TakeoverSource::Explicit,
                    )
                    .unwrap_or(monoharness_valve::PlaceTakeover {
                        started_at: now,
                        expires_at: now.saturating_add_ms(u64::from(default_minutes) * 60_000),
                        duration_minutes: default_minutes,
                        source: monoharness_valve::TakeoverSource::Explicit,
                    });
                append_takeover_verdict(
                    soul,
                    &owner_actor,
                    &place_id,
                    now,
                    "takeover",
                    Some(&entry),
                    ctx,
                );
                Ok((
                    event_id.as_u64(),
                    build_takeover_snapshot(
                        &place,
                        Some(&entry),
                        default_minutes,
                        can_reply,
                        now.as_millis(),
                    ),
                ))
            }
            .await;
            let _ = reply.send(res);
            false
        }
        ControlCommand::HardForget {
            actors,
            reason,
            reply,
        } => {
            let res = hard_forget_all_stores(souls, ctx, &actors, &reason);
            let _ = reply.send(res);
            false
        }
    }
}

/// Tells the doors who speaks for a machine and how long such speakers have been among themselves.
/// Channels and pairs are left out: their exchanges have limits of their own.
fn sync_peer_loop_state(state: &monoharness_core::CoreState, doors: &mut dyn DoorController) {
    let automated = state
        .actor_facts
        .iter()
        .filter_map(|(actor, facts)| facts.automated_peer.then_some(actor.clone()))
        .collect();
    let turns = state
        .consecutive_automated_turns_by_place
        .iter()
        .filter(|(place, _)| !crate::channels::is_group_place(place.as_str()))
        .map(|(place, n)| (place.clone(), *n))
        .collect();
    doors.sync_peer_loop_state(state.soul_actor_id.clone(), automated, turns);
    let of_the_owner = state
        .actor_facts
        .iter()
        .filter(|(_, facts)| facts.automated_peer && facts.trusted_origin)
        .map(|(actor, _)| actor.clone())
        .chain([ActorId::new("director")])
        .collect();
    doors.admit_assistants(of_the_owner);
}

/// Projects an optional [`monoharness_valve::PlaceTakeover`] into the wire [`TakeoverSnapshot`].
pub(crate) fn build_takeover_snapshot(
    place: &str,
    entry: Option<&monoharness_valve::PlaceTakeover>,
    default_minutes: u32,
    can_reply: bool,
    now_ms: u64,
) -> TakeoverSnapshot {
    if let Some(t) = entry.filter(|t| now_ms < t.expires_at.as_millis()) {
        let expires_ms = t.expires_at.as_millis();
        let remaining_seconds = expires_ms.saturating_sub(now_ms).div_ceil(1_000);
        let source = match t.source {
            monoharness_valve::TakeoverSource::Explicit => "explicit",
            monoharness_valve::TakeoverSource::OwnerReply => "owner_reply",
        };
        TakeoverSnapshot {
            place: place.to_owned(),
            active: true,
            holder: "owner".to_owned(),
            expires_at_ms: Some(expires_ms),
            remaining_seconds,
            duration_minutes: t.duration_minutes,
            can_reply,
            started_at_ms: Some(t.started_at.as_millis()),
            source: Some(source.to_owned()),
        }
    } else {
        TakeoverSnapshot {
            place: place.to_owned(),
            active: false,
            holder: "assistant".to_owned(),
            expires_at_ms: None,
            remaining_seconds: 0,
            duration_minutes: default_minutes.clamp(1, 1440),
            can_reply,
            started_at_ms: None,
            source: None,
        }
    }
}

fn append_takeover_verdict(
    soul: &mut Soul,
    owner_actor: &ActorId,
    place: &PlaceId,
    now: Time,
    action: &str,
    entry: Option<&monoharness_valve::PlaceTakeover>,
    ctx: &OwnerTaskContext,
) {
    append_takeover_verdict_on_core(&mut soul.core, owner_actor, place, now, action, entry, ctx);
}

fn append_takeover_verdict_on_core<S: monoharness_core::Store>(
    core: &mut monoharness_core::Core<S>,
    owner_actor: &ActorId,
    place: &PlaceId,
    now: Time,
    action: &str,
    entry: Option<&monoharness_valve::PlaceTakeover>,
    ctx: &OwnerTaskContext,
) {
    let payload_json = match (action, entry) {
        ("takeover", Some(t)) => {
            let source = match t.source {
                monoharness_valve::TakeoverSource::Explicit => "explicit",
                monoharness_valve::TakeoverSource::OwnerReply => "owner_reply",
            };
            serde_json::json!({
                "action": "takeover",
                "started_at_ms": t.started_at.as_millis(),
                "expires_at_ms": t.expires_at.as_millis(),
                "duration_minutes": t.duration_minutes,
                "source": source,
            })
        }
        _ => serde_json::json!({ "action": action }),
    };
    let payload_bytes = serde_json::to_vec(&payload_json).unwrap_or_default();
    let rec = EventRecord::new_root(
        EventKind::DoorVerdict,
        now,
        owner_actor.clone(),
        place.clone(),
        Audience::new([owner_actor.clone()]),
        monoharness_protocol::OriginActor::new(owner_actor.clone()),
        monoharness_protocol::Taint::Trusted,
        monoharness_core::NumericFeatures::default(),
        monoharness_protocol::OpaquePayload::from_bytes(payload_bytes),
        Vec::new(),
        Some(monoharness_core::EventDetail::DoorVerdict {
            door: monoharness_core::DoorKind::Inbound,
            target_event_id: None,
            rule: monoharness_valve::TAKEOVER_RULE.to_owned(),
            verdict: action.to_owned(),
            removed_ids: Vec::new(),
        }),
    );
    if core.append_seeded_event(rec).is_ok() {
        let latest_seq = core
            .store()
            .last_seq()
            .unwrap_or(core.state().last_seq)
            .as_u64();
        publish_soul_seq(
            &ctx.event_seqs,
            &ctx.souls_changed,
            core.state().soul_actor_id.as_str(),
            latest_seq,
        );
    }
}

/// Queues a catch-up reasoning wake when takeover ends and inbound messages arrived during the
/// takeover window that the assistant has not answered yet.
fn maybe_trigger_takeover_catchup(
    soul: &mut Soul,
    ctx: &OwnerTaskContext,
    place: &PlaceId,
    ended: &monoharness_valve::PlaceTakeover,
    now: Time,
) -> bool {
    let start_ms = ended.started_at.as_millis();
    let end_ms = now.as_millis();
    let Ok(events) = soul.core.store().read_place_tail(
        place,
        &[
            EventKind::Percept,
            EventKind::Action,
            EventKind::Receipt,
            EventKind::Failure,
        ],
        None,
        500,
    ) else {
        return false;
    };
    let mut done_speak_actions: std::collections::HashSet<ActionId> =
        std::collections::HashSet::new();
    let mut stopped_for_owner = false;
    for ev in &events {
        match (&ev.kind, &ev.detail) {
            (
                EventKind::Receipt,
                Some(monoharness_core::EventDetail::Receipt {
                    action_id,
                    capability_id,
                    outcome,
                    reason_code,
                    ..
                }),
            ) => {
                if capability_id.as_str() == "chat.speak"
                    && *outcome == monoharness_protocol::ReceiptOutcome::Done
                {
                    done_speak_actions.insert(action_id.clone());
                }
                if reason_code.as_deref() == Some("owner_is_talking") {
                    stopped_for_owner = true;
                }
            }
            (EventKind::Failure, Some(monoharness_core::EventDetail::Failure { detail, .. }))
                if detail == crate::provider::CANCELLED_BY_OWNER =>
            {
                stopped_for_owner = true;
            }
            _ => {}
        }
    }
    let mut last_assistant_speak_ms = 0u64;
    for ev in &events {
        if ev.kind == EventKind::Action
            && let Some(monoharness_core::EventDetail::Action {
                action_id,
                capability_id,
                ..
            }) = &ev.detail
            && capability_id.as_str() == "chat.speak"
            && done_speak_actions.contains(action_id)
        {
            last_assistant_speak_ms = last_assistant_speak_ms.max(ev.timestamp_ms.as_millis());
        }
    }

    let mut window_messages: Vec<(bool, String, String)> = Vec::new();
    let mut latest_inbound: Option<EventRecord> = None;
    let mut latest_inbound_ms = 0u64;
    let mut chat_kind: Option<String> = None;
    let mut chat_title: Option<String> = None;

    for ev in &events {
        if ev.kind != EventKind::Percept {
            continue;
        }
        let ts = ev.timestamp_ms.as_millis();
        let parsed: serde_json::Value =
            serde_json::from_slice(ev.payload.as_bytes()).unwrap_or_default();
        if parsed["history"].as_bool() == Some(true)
            || parsed["catchup"].as_bool() == Some(true)
            || parsed["type"].as_str() == Some("reaction")
        {
            continue;
        }
        let from_me =
            monoharness_valve::AppMarks::of_place_payload(ev.place.as_str(), ev.payload.as_bytes())
                .from_me;
        let in_window = ts >= start_ms && ts <= end_ms;
        let dropped_before_takeover =
            !from_me && stopped_for_owner && ts > last_assistant_speak_ms && ts < start_ms;
        if !in_window && !dropped_before_takeover {
            continue;
        }
        let text = extract_plain_message_text(ev.payload.as_bytes());
        if text.is_empty() {
            continue;
        }
        let sender = if from_me {
            "Owner".to_owned()
        } else {
            if let Some(k) = parsed["chat_kind"].as_str() {
                chat_kind = Some(k.to_owned());
            }
            if let Some(t) = parsed["chat_title"].as_str() {
                chat_title = Some(t.to_owned());
            }
            latest_inbound = Some(ev.clone());
            latest_inbound_ms = latest_inbound_ms.max(ts);
            parsed["sender_name"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Customer")
                .to_owned()
        };
        window_messages.push((from_me, sender, text));
    }

    let Some(inbound) = latest_inbound else {
        return false;
    };
    if latest_inbound_ms <= last_assistant_speak_ms {
        return false;
    }

    let skip = window_messages.len().saturating_sub(40);
    let mut transcript = String::new();
    for (from_me, sender, text) in window_messages.into_iter().skip(skip) {
        let clipped: String = text.chars().take(300).collect();
        let line = if from_me {
            format!("- Owner (answered during takeover): {clipped}\n")
        } else {
            format!("- {sender}: {clipped}\n")
        };
        if transcript.len() + line.len() > 4_000 {
            break;
        }
        transcript.push_str(&line);
    }
    let prompt_text = format!(
        "[Catch-up after owner takeover ended]\nMessages during takeover (oldest first):\n{transcript}\nReview the messages above carefully. Do NOT repeat or contradict anything the owner already answered. If everything is already handled by the owner, reply with NO_REPLY. Otherwise, answer only what is still unanswered concisely."
    );
    let mut payload = serde_json::json!({
        "type": "text",
        "catchup": true,
        "text": prompt_text,
        "takeover_started_at_ms": start_ms,
        "takeover_ended_at_ms": end_ms,
    });
    if let Some(k) = chat_kind {
        payload["chat_kind"] = serde_json::Value::String(k);
    }
    if let Some(t) = chat_title {
        payload["chat_title"] = serde_json::Value::String(t);
    }
    let payload_bytes = serde_json::to_vec(&payload).unwrap_or_default();
    let soul_actor = soul.core.state().soul_actor_id.clone();
    let mut percept = monoharness_protocol::Percept::minimal(
        inbound.actor,
        place.clone(),
        inbound.audience,
        now,
        monoharness_protocol::OpaquePayload::from_bytes(payload_bytes),
    );
    percept.taint = monoharness_protocol::Taint::Untrusted;
    percept.addressees = vec![soul_actor.clone()];
    ctx.ingress
        .try_submit_for_soul(
            Some(soul_actor.as_str().to_owned()),
            Input::Percept(Box::new(percept)),
            None,
        )
        .is_ok()
}

/// Wakes who answers after `member`, when several answer the same message in a channel.
fn queue_next_of_round(member: &str, ended: &EventRecord, ctx: &mut OwnerTaskContext) {
    let next = {
        let mut channels = ctx.channels.lock_unpoisoned("channels store lock");
        if channels.get_by_place(ended.place.as_str()).is_none() {
            return;
        }
        let round = &mut channels.exchange_mut(ended.place.as_str()).round;
        round
            .turn_ended(member)
            .map(|(next, words)| (next, words, ActorId::new(&round.asked_by)))
    };
    if let Some((next, words, asked_by)) = next {
        let audience = ended.audience.members.clone();
        let mut percept = director_percept(
            ended.place.clone(),
            audience,
            &next,
            words,
            ended.timestamp_ms,
        );
        percept.taint = monoharness_protocol::Taint::Trusted;
        percept.origin_actor = Some(monoharness_protocol::OriginActor::new(asked_by));
        ctx.pending_peer_forwards
            .push((next, "director".to_owned(), percept));
    }
}

/// What the harness itself tells one assistant in a channel. The person does not see it.
#[must_use]
pub fn director_percept(
    place: PlaceId,
    audience: impl IntoIterator<Item = ActorId>,
    target: &str,
    words: &str,
    now: Time,
) -> monoharness_protocol::Percept {
    let target = ActorId::new(target);
    let audience = audience.into_iter().chain([target.clone()]);
    let mut percept = monoharness_protocol::Percept::minimal(
        ActorId::new("director"),
        place,
        monoharness_protocol::Audience::new(audience),
        now,
        monoharness_protocol::OpaquePayload::from_bytes(words.as_bytes()),
    );
    percept.taint = monoharness_protocol::Taint::Untrusted;
    percept.addressees = vec![target];
    percept.length = Some(words.len() as u64);
    percept
}

/// Queues finished `chat.speak` actions in group channels/pairs for delivery to other members
/// as edge-attested `automated_peer` percepts (never thinking, tool calls, results or memory).
fn queue_channel_peer_forwards(
    sender_soul_id: &str,
    new_events: &[EventRecord],
    ctx: &mut OwnerTaskContext,
) {
    for ev in new_events {
        if let Some(monoharness_core::EventDetail::Verdict { label, .. }) = &ev.detail
            && matches!(
                label.as_str(),
                "turn.completed" | "turn.failed" | "turn.cancelled"
            )
        {
            queue_next_of_round(sender_soul_id, ev, ctx);
        }
        if ev.kind != EventKind::Action {
            continue;
        }
        let Some(monoharness_core::EventDetail::Action { capability_id, .. }) = &ev.detail else {
            continue;
        };
        if capability_id.as_str() != "chat.speak" {
            continue;
        }
        let place = ev.place.as_str();
        if !crate::channels::is_group_place(place) {
            continue;
        }
        let text = extract_plain_message_text(ev.payload.as_bytes());
        if text.is_empty() {
            continue;
        }
        let Some(ch) = ctx
            .channels
            .lock_unpoisoned("channels store lock")
            .get_by_place(place)
        else {
            continue;
        };
        let registry = crate::souls::SoulRegistry::load_readonly(&ctx.soul_data_root);
        let members: Vec<crate::channel_routing::RoutingMember> = ch
            .members
            .iter()
            .map(|id| crate::channel_routing::RoutingMember {
                soul_id: id.clone(),
                display_name: registry.name_of(id),
                bio: None,
                instructions_excerpt: None,
            })
            .collect();
        let mut called =
            crate::channel_routing::members_called_by_assistant(&text, sender_soul_id, &members);
        let mut wake_targets: Vec<String> = Vec::new();
        let mut summary_target: Option<(String, String)> = None;
        let cost_cap = crate::channel_routing::exchange_cost_cap_usd(
            registry
                .soul_record(sender_soul_id)
                .and_then(|r| r.daily_limit_usd()),
            ctx.base_config.channels.exchange_cost_share,
        );
        let turn_cost_usd = ctx.soul_health.since_start(sender_soul_id);
        {
            let mut ch_store = ctx.channels.lock_unpoisoned("channels store lock");
            let ex = ch_store.exchange_mut(place);
            let nobody_called = called.is_empty();
            called.retain(|member| !ex.round.comes_later(member));
            // A question to nobody in particular is a question to the person.
            if nobody_called && crate::channel_routing::ends_with_question(&text) {
                ex.last_asking_soul = Some(sender_soul_id.to_owned());
            }
            if !called.is_empty() {
                let max_answers = ctx.base_config.channels.exchange_max_answers;
                let prev_cost = ex
                    .last_soul_costs
                    .insert(sender_soul_id.to_owned(), turn_cost_usd)
                    .unwrap_or(turn_cost_usd);
                let step_cost = (turn_cost_usd - prev_cost).max(0.0);
                match ex.check_exchange_limits(
                    sender_soul_id,
                    &text,
                    step_cost,
                    max_answers,
                    cost_cap,
                ) {
                    crate::channel_routing::ExchangeAction::Continue => {
                        if ex.needs_progress_check() {
                            ctx.pending_progress_checks.push(PendingProgressCheck {
                                place: place.to_owned(),
                                main_soul: ch.main.clone(),
                                sender_soul: sender_soul_id.to_owned(),
                                recent: ex.recent_exchanges.clone(),
                            });
                        }
                        wake_targets = called;
                    }
                    // The person does not follow a conversation of two assistants; it just ends.
                    crate::channel_routing::ExchangeAction::SummarizeAndEnd(_) if ch.pair => {}
                    crate::channel_routing::ExchangeAction::SummarizeAndEnd(reason) => {
                        summary_target = Some((
                            ch.main.clone(),
                            format!(
                                "The assistant exchange ended ({reason}). Give the person one concise summary of what is settled and what remains open."
                            ),
                        ));
                    }
                }
            }
        }
        let sender_actor = ActorId::new(sender_soul_id);
        for member in &ch.members {
            if member == sender_soul_id {
                continue;
            }
            let should_wake = wake_targets.iter().any(|w| w == member);
            let mut members = ev.audience.members.clone();
            members.insert(ActorId::new(member));
            members.insert(sender_actor.clone());
            let mut percept = monoharness_protocol::Percept::minimal(
                sender_actor.clone(),
                ev.place.clone(),
                monoharness_protocol::Audience::new(members),
                ev.timestamp_ms,
                monoharness_protocol::OpaquePayload::from_bytes(text.as_bytes()),
            );
            // Peer-originated content is always untrusted; only a call with `@Name` wakes.
            percept.taint = monoharness_protocol::Taint::Untrusted;
            percept.addressees = if should_wake {
                vec![ActorId::new(member)]
            } else {
                Vec::new()
            };
            percept.length = Some(text.len() as u64);
            ctx.pending_peer_forwards
                .push((member.clone(), sender_soul_id.to_owned(), percept));
        }
        if let Some((target_soul, words)) = summary_target {
            let audience = ev.audience.members.clone();
            let percept = director_percept(
                ev.place.clone(),
                audience,
                &target_soul,
                &words,
                ev.timestamp_ms,
            );
            ctx.pending_peer_forwards
                .push((target_soul, "director".to_owned(), percept));
        }
    }
}

async fn drain_pending_peer_forwards(
    souls: &mut std::collections::BTreeMap<String, Soul>,
    wake_by_soul: &mut std::collections::BTreeMap<String, WakeCoordinator>,
    ctx: &mut OwnerTaskContext,
    last_fired_by_soul: &mut std::collections::HashMap<String, Option<Time>>,
    template: &CoreConfig,
) {
    // Run any queued exchange progress checks off the async worker thread.
    if !ctx.pending_progress_checks.is_empty() {
        let checks = std::mem::take(&mut ctx.pending_progress_checks);
        let live = ctx.model_exec.live_model().clone();
        let budget = ctx.budget.clone();
        let default_budget = {
            let mut guard = ctx.soul_budgets.lock_unpoisoned("soul budgets lock");
            guard
                .entry(crate::souls::DEFAULT_SOUL_ID.to_owned())
                .or_insert_with(|| DailyBudgetTracker::new(ctx.clock.now(), None))
                .clone()
        };
        let diag = ctx.diagnostics.clone();
        let clock = Arc::clone(&ctx.clock);
        let usage_tx = ctx.model_exec.usage_sink();
        for PendingProgressCheck {
            place,
            main_soul,
            sender_soul,
            recent,
        } in checks
        {
            let (provider, model) = live.metered_route_for(
                ModelPurpose::Classify,
                budget.clone(),
                default_budget.clone(),
                ctx.soul_health.clone(),
                diag.clone(),
                Arc::clone(&clock),
                usage_tx.clone(),
            );
            let mut req = crate::channel_routing::build_exchange_progress_request(&model, &recent);
            req.reasoning_effort = live.lowest_side_call_effort_for_soul(
                crate::souls::DEFAULT_SOUL_ID,
                ModelPurpose::Classify,
            );
            let verdict = tokio::task::spawn_blocking(move || match provider.invoke(&req) {
                Ok(s) => crate::channel_routing::parse_exchange_progress(&s.raw_text),
                Err(_) => crate::channel_routing::ExchangeProgressVerdict::Progress,
            })
            .await
            .unwrap_or(crate::channel_routing::ExchangeProgressVerdict::Progress);
            if matches!(
                verdict,
                crate::channel_routing::ExchangeProgressVerdict::Finished
                    | crate::channel_routing::ExchangeProgressVerdict::Looping
            ) {
                // Stop further peer wakes for this exchange and ask `main` to summarize once.
                let reason = match verdict {
                    crate::channel_routing::ExchangeProgressVerdict::Finished => "finished",
                    crate::channel_routing::ExchangeProgressVerdict::Looping => "looping",
                    crate::channel_routing::ExchangeProgressVerdict::Progress => "progress",
                };
                ctx.pending_peer_forwards
                    .retain(|(_, _, p)| p.place.as_str() != place || p.addressees.is_empty());
                if crate::channels::is_pair_place(&place) {
                    continue;
                }
                let prompt_text = format!(
                    "The assistant exchange ended ({reason}). Give the person one concise summary of what is settled and what remains open."
                );
                let percept = director_percept(
                    PlaceId::new(&place),
                    [ActorId::new(&sender_soul)],
                    &main_soul,
                    &prompt_text,
                    clock.now(),
                );
                ctx.pending_peer_forwards
                    .push((main_soul, "director".to_owned(), percept));
            }
        }
    }
    while !ctx.pending_peer_forwards.is_empty() {
        let batch = std::mem::take(&mut ctx.pending_peer_forwards);
        for (target_id, sender_id, percept) in batch {
            if !souls.contains_key(&target_id) {
                let args = SoulBundleArgs::from_ctx(ctx, template);
                if ensure_soul_bundle(souls, &args, &target_id).await.is_err() {
                    continue;
                }
            }
            let sender_actor = ActorId::new(&sender_id);
            let needs_facts = souls.get(&target_id).is_some_and(|s| {
                !s.core
                    .state()
                    .actor_facts
                    .get(&sender_actor)
                    .is_some_and(|f| f.automated_peer)
            });
            let lf = last_fired_by_soul.entry(target_id.clone()).or_insert(None);
            if needs_facts {
                let facts = monoharness_protocol::ActorFacts {
                    protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
                    actor_id: sender_actor,
                    alpha_0: 1.0,
                    beta_0: 1.0,
                    teacher_weight: 0.0,
                    trusted_origin: true,
                    automated_peer: true,
                };
                process_envelope(
                    souls,
                    &target_id,
                    wake_by_soul,
                    IngressEnvelope {
                        soul_id: Some(target_id.clone()),
                        input: Input::ActorFacts(facts),
                        ack: None,
                    },
                    ctx,
                    lf,
                );
            }
            process_envelope(
                souls,
                &target_id,
                wake_by_soul,
                IngressEnvelope {
                    soul_id: Some(target_id.clone()),
                    input: Input::Percept(Box::new(percept)),
                    ack: None,
                },
                ctx,
                lf,
            );
        }
    }
}

#[cfg(test)]
mod tests;
