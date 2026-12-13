//! Panic-safe terminal guard and the TUI event loop. The gateway is reached only through the
//! [`GatewayClient`] trait (`crate::client`): this TUI either hosts the gateway (it won the
//! data-dir lock; plugins are started by the gateway's supervisor) or attaches to the process
//! that holds the lock. Also: non-blocking LLM titler tasks and the interactive pairing handoff.

use std::collections::{BTreeSet, HashMap};
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event,
};
use crossterm::execute;
use crossterm::style::Print;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use monoharness_core::{
    ContextPlan, DecisionOutcome, DecisionTrace, DoorDecision, Doors, EventDetail, EventKind,
    EventRecord, LogSeq,
};
use monoharness_gateway::{
    AdminServer, BodyTransportConfig, CAPABILITY_APPROVAL_PROMPT, Clock, ConfigError, CueRecorder,
    DiagnosticSink, DoorController, EmbedBackendKind, GatewayConfig, GatewayOptions, GatewayOwner,
    GatewayRuntime, GatewaySeams, LoadedGatewayEnv, LockError, OwnerMode, OwnerParams,
    PluginEnvContext, PluginSupervisor, ResolvedPaths, RestartPolicy, RunLog, RunLogLevel,
    SystemClock, ValveDoorController, acquire_data_dir_lock, build_valve_config,
    build_valve_snapshot, load_approval_secrets, load_or_init_gateway_env, load_plugin_env_secrets,
    read_data_dir_lock_pid, resolve_approval_mac_key, resolve_paths, resolve_paths_with,
};
use monoharness_protocol::{
    Action, ActionId, ActorId, ApprovalResolveParams, Audience, CURRENT_PROTOCOL_VERSION,
    CapabilityDescriptor, ChannelId, CorrelationId, OpaquePayload, OriginActor, Percept, PlaceId,
    Receipt, Taint, Time, Waist2Error,
};
use monoharness_reason::{LocalEmbedSidecar, ModelProvider, ProviderSecrets};
use monoharness_valve::{ApprovalLogRecord, Valve, sign_approval_resolution};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::mpsc;

use crate::attachments::{
    PendingAttachment, PendingAttachmentKind, build_percept_payload_and_attachments,
    parse_image_dimensions,
};
use crate::client::{
    ClientKind, CommandReply, GatewayClient, InProcessClient, InProcessParts, RuntimeEvent,
    SocketClient, plugin_info_state,
};
use crate::clipboard::{ClipboardContent, copy_to_clipboard, read_clipboard_image_or_text};
use crate::config::{
    LocalChatStore, TuiPreferences, all_plugin_presets, discover_builtin_binary,
    find_plugin_preset, list_secret_keys, merged_plugin_ids,
};
use crate::doctor::{DoctorInput, format_report, run_doctor};
use crate::effects::TuiEffects;
use crate::render::render_to_buffer;
use crate::settings::{PluginUiState, SecretsUiSummary, SetupWizardState};
use crate::state::{AppAction, ChatTimelineItem, HitRegions, PendingApprovalCard, TuiAppState};
use crate::titler::{
    TitleTrigger, extract_topic_ngrams, run_titler, should_request_title,
    should_request_title_with_embeddings,
};

/// Options controlling [`run_tui`] startup.
#[derive(Debug, Clone, Default)]
pub struct TuiLaunchOptions {
    pub config_path: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub start_in_lab: bool,
    pub with_plugins: bool,
}

/// Panic-safe terminal guard ensuring raw mode, alternate screen, and mouse capture are always restored.
pub struct TerminalGuard {
    mouse_enabled: bool,
    active: bool,
}

impl TerminalGuard {
    /// Enters raw mode, alternate screen, and optionally mouse capture, installing a panic hook.
    pub fn enter(mouse_enabled: bool) -> Result<Self, String> {
        install_panic_hook();
        enable_raw_mode().map_err(|e| format!("failed to enable raw mode: {e}"))?;
        let mut stdout = io::stdout();
        if let Err(e) = execute!(
            stdout,
            EnterAlternateScreen,
            EnableBracketedPaste,
            EnableFocusChange
        ) {
            let _ = disable_raw_mode();
            return Err(format!("failed to enter alternate screen: {e}"));
        }
        if mouse_enabled && let Err(e) = execute!(stdout, EnableMouseCapture) {
            let _ = execute!(
                stdout,
                DisableFocusChange,
                DisableBracketedPaste,
                LeaveAlternateScreen
            );
            let _ = disable_raw_mode();
            return Err(format!("failed to enable mouse capture: {e}"));
        }
        if mouse_enabled {
            enable_any_event_mouse(&mut stdout);
        }
        Ok(Self {
            mouse_enabled,
            active: true,
        })
    }

    /// Toggles mouse capture on the live terminal.
    pub fn set_mouse_capture(&mut self, enabled: bool) {
        if self.mouse_enabled == enabled || !self.active {
            return;
        }
        let mut stdout = io::stdout();
        if enabled {
            let _ = execute!(stdout, EnableMouseCapture);
            enable_any_event_mouse(&mut stdout);
        } else {
            let _ = execute!(stdout, DisableMouseCapture);
        }
        self.mouse_enabled = enabled;
    }

    /// Temporarily suspends raw mode, mouse capture, and alternate screen for an interactive child.
    pub fn suspend_for_subprocess(&mut self) {
        if !self.active {
            return;
        }
        restore_terminal_raw();
        self.active = false;
    }

    /// Restores raw mode, alternate screen, and mouse capture after a child subprocess exits.
    pub fn resume_after_subprocess(&mut self) -> Result<(), String> {
        if self.active {
            return Ok(());
        }
        enable_raw_mode().map_err(|e| format!("failed to re-enable raw mode: {e}"))?;
        let mut stdout = io::stdout();
        execute!(
            stdout,
            EnterAlternateScreen,
            EnableBracketedPaste,
            EnableFocusChange
        )
        .map_err(|e| format!("failed to re-enter alternate screen: {e}"))?;
        if self.mouse_enabled {
            execute!(stdout, EnableMouseCapture)
                .map_err(|e| format!("failed to re-enable mouse capture: {e}"))?;
            enable_any_event_mouse(&mut stdout);
        }
        self.active = true;
        Ok(())
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if self.active {
            restore_terminal_raw();
            self.active = false;
        }
    }
}

/// Re-asserts any-event mouse tracking (DECSET 1003) after capture enable.
/// Crossterm requests it, but terminal backends/multiplexers can drop 1003
/// during init or suspend/resume, which silently kills hover (Moved) events
/// while clicks/drags keep working. DisableMouseCapture already writes
/// 1003l, so only the enable side needs re-asserting.
fn enable_any_event_mouse(stdout: &mut io::Stdout) {
    let _ = execute!(stdout, Print("\x1b[?1003h"));
}

fn restore_terminal_raw() {
    let mut stdout = io::stdout();
    let _ = execute!(
        stdout,
        DisableFocusChange,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen
    );
    let _ = disable_raw_mode();
}

fn install_panic_hook() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal_raw();
            prev(info);
        }));
    });
}

/// Launches the interactive MonoHarness TUI on the active terminal.
pub fn run_tui(options: TuiLaunchOptions) -> Result<u8, String> {
    run_tui_with_provider(options, None)
}

/// Offending config key of a configuration error, when it can be named.
#[must_use]
pub fn config_error_key(err: &ConfigError) -> Option<String> {
    match err {
        ConfigError::MissingField { key }
        | ConfigError::InvalidType { key, .. }
        | ConfigError::InvalidValue { key, .. } => Some(key.clone()),
        ConfigError::OutOfRange { key, .. } => Some((*key).to_owned()),
        _ => None,
    }
}

/// Launches the interactive MonoHarness TUI with an optional injected [`ModelProvider`].
pub fn run_tui_with_provider(
    options: TuiLaunchOptions,
    provider_override: Option<Arc<dyn ModelProvider>>,
) -> Result<u8, String> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("monoharness TUI requires an interactive TTY (stdin/stdout)".to_owned());
    }

    // A configuration error no longer exits: the TUI opens on it (banner, /settings, /retry).
    let (mut loaded, config_error) =
        match load_or_init_gateway_env(options.config_path.as_deref(), |k| std::env::var(k).ok()) {
            Ok(l) => (l, None),
            Err(e) => {
                let paths =
                    resolve_paths_with(options.config_path.as_deref(), |k| std::env::var(k).ok())
                        .map_err(|_| e.to_string())?;
                (
                    LoadedGatewayEnv {
                        config: GatewayConfig::default(),
                        secrets: ProviderSecrets::default(),
                        paths,
                        created_default: false,
                        migration: None,
                    },
                    Some(e),
                )
            }
        };

    if let Some(custom_data) = &options.data_dir {
        loaded.paths.data_dir = custom_data.clone();
    }

    let prefs_path = TuiPreferences::path_for_config(&loaded.paths.config_path);
    let prefs = TuiPreferences::load_from_path(&prefs_path)?;

    let chats_path = LocalChatStore::path_for_data_dir(&loaded.paths.data_dir);
    let chats = LocalChatStore::load_from_path(&chats_path)?;

    let (top_keys, env_keys) = list_secret_keys(&loaded.paths.secrets_path).unwrap_or_default();
    let secrets_summary = SecretsUiSummary {
        model_api_key_set: loaded.secrets.model_api_key.is_some(),
        model_endpoint: loaded.secrets.model_endpoint.clone(),
        top_level_keys: top_keys,
        env_keys,
    };

    let owner_actor = owner_actor_from_cfg(Some(&loaded.config));
    let needs_wizard = provider_override.is_none()
        && config_error.is_none()
        && loaded.ensure_startup_ready().is_err();

    let mut state = TuiAppState::new(
        loaded.paths.clone(),
        loaded.config.clone(),
        prefs,
        chats,
        secrets_summary,
        owner_actor.clone(),
    );
    if let Some(err) = &config_error {
        state.set_config_error(err.to_string(), config_error_key(err));
    }
    announce_migration(&mut state, &loaded);
    if options.start_in_lab {
        state.lab_mode = true;
    }
    if needs_wizard {
        let plugin_ids = merged_plugin_ids(&loaded.config.effective_plugins());
        state.wizard = Some(SetupWizardState::new(
            &loaded.config,
            loaded.secrets.model_endpoint.as_deref(),
            plugin_ids,
        ));
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("failed to start tokio runtime: {e}"))?;

    let mut guard = TerminalGuard::enter(state.prefs.mouse_support)?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal =
        Terminal::new(backend).map_err(|e| format!("failed to initialize terminal: {e}"))?;

    let exit_res = rt.block_on(async {
        run_tui_event_loop(
            &mut terminal,
            &mut guard,
            &mut state,
            loaded,
            options,
            provider_override,
        )
        .await
    });

    drop(terminal);
    drop(guard);
    exit_res
}

/// Tells the owner, once, that this start migrated the legacy provider files: what changed and
/// where the backups are. The next start finds nothing left to migrate, so nothing repeats.
pub(crate) fn announce_migration(state: &mut TuiAppState, loaded: &LoadedGatewayEnv) {
    let Some(migration) = &loaded.migration else {
        return;
    };
    let chat_id = state.chats.active_chat_id.clone();
    state.push_timeline_item(
        &chat_id,
        ChatTimelineItem::SystemNotice {
            text: migration.notice(&loaded.paths),
            is_error: false,
        },
    );
}

/// How much of the display the event loop must repaint after an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Redraw {
    None,
    /// Clear and repaint.
    Clear,
    /// Clear, repaint and drop pending input (after the interactive `pair` child used the tty).
    ClearAndDrain,
}

/// Suspends the process like a shell `Ctrl+Z`: leave the alternate screen, stop, restore on resume.
fn suspend_process(guard: &mut TerminalGuard) {
    guard.suspend_for_subprocess();
    #[cfg(unix)]
    {
        use rustix::process::{Signal, getpid, kill_process};
        // Stops here until the shell sends SIGCONT, then execution continues below.
        let _ = kill_process(getpid(), Signal::TSTP);
    }
    let _ = guard.resume_after_subprocess();
}

/// Maps log events and actions back to the TUI turn that caused them, using the correlation id
/// the TUI puts on every percept (`tui-turn-<n>`) and the `caused_by` chain.
#[derive(Debug, Default)]
pub(crate) struct TurnTracker {
    events: HashMap<u64, u64>,
    actions: HashMap<String, u64>,
    /// Percept event of each turn (the root of its trace).
    roots: HashMap<u64, u64>,
}

pub(crate) const TURN_CORRELATION_PREFIX: &str = "tui-turn-";

impl TurnTracker {
    fn observe(&mut self, ev: &EventRecord) {
        let turn = match &ev.detail {
            Some(EventDetail::PerceptMeta {
                correlation_id: Some(c),
                ..
            }) => c
                .as_str()
                .strip_prefix(TURN_CORRELATION_PREFIX)
                .and_then(|n| n.parse::<u64>().ok()),
            _ => ev
                .caused_by
                .iter()
                .find_map(|c| self.events.get(&c.0).copied()),
        };
        let Some(turn) = turn else {
            return;
        };
        if matches!(&ev.detail, Some(EventDetail::PerceptMeta { .. })) {
            self.roots.entry(turn).or_insert(ev.id.0);
        }
        self.events.insert(ev.id.0, turn);
        if let Some(EventDetail::Action { action_id, .. }) = &ev.detail {
            self.actions.insert(action_id.as_str().to_owned(), turn);
        }
    }

    /// Percept event that started `turn`, when the log already shows it.
    pub(crate) fn root_of_turn(&self, turn: u64) -> Option<u64> {
        self.roots.get(&turn).copied()
    }

    /// Turn that caused `action_id`, when the log already shows it.
    pub(crate) fn turn_of_action(&self, action_id: &str) -> Option<u64> {
        self.actions.get(action_id).copied()
    }
}

/// Mutable bookkeeping of the event loop that follows the gateway's event log.
#[derive(Default)]
pub(crate) struct LogFollower {
    /// Per-soul events.since offsets (key: soul_id; "" = legacy implicit default).
    seen_by_soul: std::collections::HashMap<String, usize>,
    resolved_approvals: BTreeSet<ActionId>,
    pub(crate) tracker: TurnTracker,
}

/// Everything the event loop needs to boot (or re-boot) the gateway connection.
struct BootInputs<'a> {
    loaded: &'a mut LoadedGatewayEnv,
    options: &'a TuiLaunchOptions,
    provider_override: &'a Option<Arc<dyn ModelProvider>>,
    tx: &'a mpsc::UnboundedSender<RuntimeEvent>,
}

/// Boots or attaches and syncs the initial state (commands, plugin states, link, notices).
async fn connect_gateway(
    state: &mut TuiAppState,
    inputs: &mut BootInputs<'_>,
    follower: &mut LogFollower,
) -> Option<Arc<dyn GatewayClient>> {
    // Load cached `models.dev` effort registry immediately (0 ms) and refresh in background (24h TTL).
    let effort_cache_dir = state.paths.data_dir.join("cache").join("models");
    if state.catalog.effort_registry.is_none() {
        state.catalog.effort_registry =
            monoharness_reason::read_effort_registry_cache(&effort_cache_dir);
    }
    let tx_eff = inputs.tx.clone();
    tokio::task::spawn_blocking(move || {
        if let Some(reg) = monoharness_reason::refresh_effort_registry_if_stale(&effort_cache_dir) {
            let _ = tx_eff.send(RuntimeEvent::Catalog(
                crate::catalog_ui::CatalogEvent::EffortRegistry(reg),
            ));
        }
    });

    match boot_gateway(
        inputs.loaded,
        inputs.options,
        inputs.provider_override.clone(),
        inputs.tx.clone(),
    )
    .await
    {
        Ok(client) => {
            state.gateway_offline = false;
            state.gateway_link = match client.kind() {
                ClientKind::Hosting => "hosting",
                ClientKind::Attached => "attached",
            }
            .to_owned();
            // Souls first: selection + chat binding decide every scoped call below.
            // -32601 = legacy gateway: stay in single-soul mode (no soul_id sent).
            match client.souls_list().await {
                Ok(page) => {
                    state.apply_souls_page(page);
                    if let Some(notice) = state.soul_notice.take() {
                        let active = state.chats.active_chat_id.clone();
                        state.push_timeline_item(
                            &active,
                            ChatTimelineItem::SystemNotice {
                                text: notice,
                                is_error: true,
                            },
                        );
                    }
                }
                Err(e) if e.code == -32601 => {}
                Err(e) => {
                    state.set_toast(format!("Soul list unavailable: {e}"), true);
                }
            }
            if let Ok(st) = client.status().await {
                state.apply_status_soul_hint(&st);
            }
            let soul = state.selected_soul_id.clone();
            if let Ok(cmds) = client.commands(soul.clone()).await {
                state.gateway_commands = cmds;
            }
            if let Ok(plugins) = client.plugins_list(soul.clone()).await {
                sync_soul_plugins(state, &plugins);
            }
            follower.set_seen(
                soul.as_deref(),
                client
                    .events_since(soul.clone(), usize::MAX)
                    .await
                    .map_or(0, |p| p.total),
            );
            state.chat_disabled_reason = client.chat_unavailable_reason();
            for w in &state.ux.keymap.warnings {
                client.log(RunLogLevel::Warn, "keybindings", w);
            }
            if client.kind() == ClientKind::Attached {
                let who = read_data_dir_lock_pid(&state.paths.data_dir)
                    .map_or_else(|| "another process".to_owned(), |p| format!("pid {p}"));
                state.push_timeline_item(
                    &state.chats.active_chat_id.clone(),
                    ChatTimelineItem::SystemNotice {
                        text: state.strings().attached_notice(&who),
                        is_error: false,
                    },
                );
                for action in [
                    crate::settings_runtime::SettingsAction::LoadConfigSchema,
                    crate::settings_runtime::SettingsAction::LoadConfigSnapshot {
                        soul_id: soul.clone(),
                    },
                    crate::settings_runtime::SettingsAction::LoadRbacHints {
                        soul_id: soul.clone(),
                    },
                ] {
                    tokio::spawn(crate::settings_runtime::run_settings_action(
                        action,
                        Arc::clone(&client),
                        inputs.tx.clone(),
                    ));
                }
            }
            Some(client)
        }
        Err(err) => {
            state.gateway_offline = true;
            state.set_toast(err.clone(), true);
            state.push_timeline_item(
                &state.chats.active_chat_id.clone(),
                ChatTimelineItem::SystemNotice {
                    text: format!("Gateway boot notice: {err}"),
                    is_error: true,
                },
            );
            None
        }
    }
}

async fn run_tui_event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    guard: &mut TerminalGuard,
    state: &mut TuiAppState,
    mut loaded: LoadedGatewayEnv,
    options: TuiLaunchOptions,
    provider_override: Option<Arc<dyn ModelProvider>>,
) -> Result<u8, String> {
    let (tx, mut rx) = mpsc::unbounded_channel::<RuntimeEvent>();
    if should_check_updates_at_startup() {
        spawn_startup_update_check(tx.clone());
    }
    let mut effects = TuiEffects::new();
    let mut hit = HitRegions::default();
    let mut client: Option<Arc<dyn GatewayClient>> = None;
    let mut follower = LogFollower::default();

    if state.wizard.is_none() && state.config_error.is_none() {
        let mut inputs = BootInputs {
            loaded: &mut loaded,
            options: &options,
            provider_override: &provider_override,
            tx: &tx,
        };
        client = connect_gateway(state, &mut inputs, &mut follower).await;
    }
    state.gateway_offline = client.is_none();

    state.terminal_colors = crate::terminal_theme::query_terminal_colors();
    let (key_tx, mut key_rx) = mpsc::unbounded_channel::<Event>();
    std::thread::spawn(move || {
        loop {
            match crossterm::event::poll(Duration::from_millis(50)) {
                Ok(true) => {
                    if let Ok(ev) = crossterm::event::read()
                        && key_tx.send(ev).is_err()
                    {
                        break;
                    }
                }
                Ok(false) => {}
                Err(_) => break,
            }
        }
    });

    let mut tick_interval = tokio::time::interval(Duration::from_millis(80));
    tick_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut frame_interval = tokio::time::interval(Duration::from_millis(16));
    frame_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_draw = Instant::now();
    let mut active_turn_chat_id: Option<String> = None;
    let mut needs_redraw = true;
    let mut interaction_poll_tick: u32 = 0;

    loop {
        if needs_redraw || effects.is_running() || state.is_busy() || state.sidebar_is_animating() {
            let now = Instant::now();
            let elapsed_ms = now.duration_since(last_draw).as_millis().clamp(1, 250) as u32;
            last_draw = now;
            if state.is_busy() {
                state.thinking_elapsed_ms = state.turn.elapsed_ms();
            }
            terminal
                .draw(|frame| {
                    render_to_buffer(
                        frame.area(),
                        frame.buffer_mut(),
                        state,
                        &mut effects,
                        &mut hit,
                        elapsed_ms,
                    );
                })
                .map_err(|e| format!("terminal draw failed: {e}"))?;
            needs_redraw = false;
        }

        if state.should_quit {
            break;
        }

        tokio::select! {
            biased;
            maybe_ev = key_rx.recv() => {
                let Some(ev) = maybe_ev else { break; };
                let viewport = terminal.size().map(|s| ratatui::layout::Rect::new(0, 0, s.width, s.height)).unwrap_or_default();
                let was_settings_open = state.settings.open;
                let outcome = state.handle_terminal_event(ev, &hit, viewport);
                needs_redraw = outcome.redraw;
                let mut redraw = if outcome.clear { Redraw::Clear } else { Redraw::None };
                if !was_settings_open
                    && state.settings.open
                    && let Some(c) = client.as_ref()
                    && c.kind() == ClientKind::Attached
                {
                    for action in [
                        crate::settings_runtime::SettingsAction::LoadConfigSnapshot {
                            soul_id: state.selected_soul_id.clone(),
                        },
                        crate::settings_runtime::SettingsAction::LoadRbacHints {
                            soul_id: state.selected_soul_id.clone(),
                        },
                    ] {
                        tokio::spawn(crate::settings_runtime::run_settings_action(
                            action,
                            Arc::clone(c),
                            tx.clone(),
                        ));
                    }
                }
                for action in outcome.actions {
                    let r = handle_app_action(
                        action,
                        state,
                        guard,
                        &mut loaded,
                        &options,
                        &provider_override,
                        &mut client,
                        &mut follower,
                        &mut active_turn_chat_id,
                        &tx,
                        &mut effects,
                    )
                    .await;
                    redraw = redraw.max(r);
                }
                if redraw >= Redraw::Clear {
                    if redraw == Redraw::ClearAndDrain {
                        // The interactive child consumed the terminal; drop whatever it left behind.
                        while key_rx.try_recv().is_ok() {}
                        while crossterm::event::poll(Duration::ZERO).unwrap_or(false) {
                            let _ = crossterm::event::read();
                        }
                    }
                    let _ = terminal.clear();
                    needs_redraw = true;
                }
            }
            maybe_rt = rx.recv() => {
                if let Some(RuntimeEvent::Gov(resp)) = maybe_rt {
                    let installed_ok = resp.tag == crate::views::GovTag::MarketplaceInstall
                        && resp.result.is_ok();
                    for a in state.gov.apply(resp) {
                        if let AppAction::Gov(r) = a {
                            spawn_gov(&client, &tx, state, r);
                        }
                    }
                    if installed_ok {
                        state.reload_config_from_disk();
                    }
                    needs_redraw = true;
                } else if let Some(rt_ev) = maybe_rt {
                    // A reply is routed by the turn that caused its action: bring the log up to
                    // date first so the action is known.
                    if matches!(&rt_ev, RuntimeEvent::AssistantReply { action_id: Some(_), .. })
                        && let Some(c) = &client
                    {
                        poll_new_gateway_events(c, state, &mut follower, &mut active_turn_chat_id).await;
                    }
                    let soul_before = state.selected_soul_id.clone();
                    let was_souls_delete = matches!(
                        &rt_ev,
                        RuntimeEvent::Souls(crate::client::SoulsEvent::SoulDeleted(_))
                    );
                    let refresh_soul_cfg = match &rt_ev {
                        RuntimeEvent::Settings(
                            crate::settings_runtime::SettingsEvent::Done {
                                soul_id: Some(sid),
                                result: Ok(()),
                                ..
                            },
                        ) => Some(sid.clone()),
                        _ => None,
                    };
                    handle_runtime_event(
                        rt_ev,
                        state,
                        &mut active_turn_chat_id,
                        &mut effects,
                        &follower.tracker,
                        &mut client,
                    );
                    if was_souls_delete && soul_before != state.selected_soul_id {
                        refresh_soul_scoped_data(state, &mut client, &mut follower, &tx).await;
                    }
                    if let (Some(sid), Some(c)) = (refresh_soul_cfg, client.as_ref()) {
                        tokio::spawn(crate::settings_runtime::run_settings_action(
                            crate::settings_runtime::SettingsAction::LoadConfigSnapshot {
                                soul_id: Some(sid),
                            },
                            Arc::clone(c),
                            tx.clone(),
                        ));
                    }
                    needs_redraw = true;
                }
            }
            _ = frame_interval.tick() => {
                if state.tick_sidebar_animation() {
                    needs_redraw = true;
                }
            }
            _ = tick_interval.tick() => {
                if let Some(c) = &client {
                    state.gov.now_ms = c.now().as_millis();
                    state.gov.lab_mode = state.lab_mode;
                    state.gov.selected_soul_id = state.selected_soul_id.clone();
                    state.gov.soul_scoping_supported = state.soul_scoping_supported;
                    for r in state.gov.due_requests() {
                        spawn_gov(&client, &tx, state, r);
                    }
                    interaction_poll_tick = interaction_poll_tick.wrapping_add(1);
                    let poll_mod = if state.active_interaction.is_some() { 4 } else { 10 };
                    if interaction_poll_tick.is_multiple_of(poll_mod) {
                        let c_ix = Arc::clone(c);
                        let tx_ix = tx.clone();
                        let soul_ix = state.selected_soul_id.clone();
                        tokio::spawn(async move {
                            if let Ok(list) = c_ix.interactions_list(soul_ix).await {
                                let _ = tx_ix.send(RuntimeEvent::Interactions(list));
                            }
                        });
                        let c_pr = Arc::clone(c);
                        let tx_pr = tx.clone();
                        let soul_pr = state.selected_soul_id.clone();
                        tokio::spawn(async move {
                            if let Ok(v) = c_pr
                                .gov_call(
                                    "promises.list".to_owned(),
                                    crate::client::with_soul_id(
                                        serde_json::json!({}),
                                        soul_pr.as_deref(),
                                    ),
                                )
                                .await
                                && let Ok(items) = serde_json::from_value::<
                                    Vec<monoharness_gateway::PromiseListItem>,
                                >(
                                    v.get("promises").cloned().unwrap_or_default(),
                                )
                            {
                                let _ = tx_pr.send(RuntimeEvent::Promises(items));
                            }
                        });
                    }
                }
                state.utc_offset_minutes =
                    chrono::Local::now().offset().local_minus_utc() / 60;
                state.refresh_greeting();
                state.evaluate_lull();
                if let Some(toast) = &mut state.toast {
                    toast.ticks_remaining = toast.ticks_remaining.saturating_sub(1);
                    if toast.ticks_remaining == 0 {
                        state.toast = None;
                        needs_redraw = true;
                    }
                }
                if state.is_busy() {
                    effects.advance_tick();
                    // The owner step returns before a model call finishes: a turn whose model is
                    // still thinking is not silent, so the grace window starts over.
                    if state.turn.grace_expired()
                        && state.turn_effects > 0
                        && let Some(c) = &client
                        && let Ok(st) = c.status().await
                        && (soul_status_busy(&st, state.selected_soul_id.as_deref())
                            || st["model_calls_in_flight"].as_u64().unwrap_or(0) > 0
                            || st["queue_depth"].as_u64().unwrap_or(0) > 0)
                    {
                        state.turn.rearm_grace();
                    }
                    let turn_seq = state.turn.seq();
                    if state.tick_turn() {
                        if let Some(c) = &client {
                            c.log(
                                RunLogLevel::Info,
                                "turn",
                                &format!(
                                    "turn.no_reply: turn {turn_seq} finished without a reply (effects_spawned={})",
                                    state.turn_effects
                                ),
                            );
                        }
                        active_turn_chat_id = None;
                    }
                    if let Some(c) = &client {
                        poll_new_gateway_events(c, state, &mut follower, &mut active_turn_chat_id).await;
                    }
                    needs_redraw = true;
                } else if effects.is_running() {
                    needs_redraw = true;
                }
            }
        }

        // Submit queued messages (typed while busy) in order once the running turn ended.
        while let Some(action) = state.next_queued_action() {
            needs_redraw = true;
            handle_app_action(
                action,
                state,
                guard,
                &mut loaded,
                &options,
                &provider_override,
                &mut client,
                &mut follower,
                &mut active_turn_chat_id,
                &tx,
                &mut effects,
            )
            .await;
        }

        // Conversation housekeeping: trace fetches, preview subscription, notification bytes.
        crate::conv::pump(state, &client, &tx);
    }

    if let Some(c) = client {
        c.shutdown().await;
    }
    Ok(0)
}

async fn load_reset_data(
    client: Option<&dyn GatewayClient>,
    soul_id: Option<String>,
) -> crate::reset_modal::ResetLoadData {
    use crate::reset_modal::{ResetLoadData, parse_inventory_response, parse_people_response};
    let Some(client) = client else {
        return ResetLoadData {
            error: Some("Mono is not running".to_owned()),
            ..ResetLoadData::default()
        };
    };
    let all = client
        .gov_call(
            "memory.inventory".to_string(),
            crate::client::with_soul_id(serde_json::json!({ "scope": "all" }), soul_id.as_deref()),
        )
        .await;
    let yours = client
        .gov_call(
            "memory.inventory".to_string(),
            crate::client::with_soul_id(
                serde_json::json!({ "scope": "yours" }),
                soul_id.as_deref(),
            ),
        )
        .await;
    let people = client
        .gov_call(
            "people.list".to_string(),
            crate::client::with_soul_id(serde_json::json!({}), soul_id.as_deref()),
        )
        .await;
    ResetLoadData {
        all_events: all
            .as_ref()
            .ok()
            .and_then(|v| parse_inventory_response(v).0),
        yours_events: yours
            .as_ref()
            .ok()
            .and_then(|v| parse_inventory_response(v).0),
        persons: people.map_or_else(|_| Vec::new(), |v| parse_people_response(&v)),
        error: all
            .err()
            .map(|e| e.to_string())
            .or_else(|| yours.err().map(|e| e.to_string())),
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_app_action(
    action: AppAction,
    state: &mut TuiAppState,
    guard: &mut TerminalGuard,
    loaded: &mut LoadedGatewayEnv,
    options: &TuiLaunchOptions,
    provider_override: &Option<Arc<dyn ModelProvider>>,
    client: &mut Option<Arc<dyn GatewayClient>>,
    follower: &mut LogFollower,
    active_turn_chat_id: &mut Option<String>,
    tx: &mpsc::UnboundedSender<RuntimeEvent>,
    effects: &mut TuiEffects,
) -> Redraw {
    let mut needs_full_redraw = Redraw::None;
    match action {
        AppAction::ToggleMouseCapture(enabled) => {
            guard.set_mouse_capture(enabled);
        }
        AppAction::CompleteSetupWizard | AppAction::RetryBoot => {
            let mut inputs = BootInputs {
                loaded,
                options,
                provider_override,
                tx,
            };
            try_boot_after_reload(state, &mut inputs, client, follower).await;
        }
        AppAction::ReloadConfig => {
            if !state.is_selected_soul_default() && !state.soul_scoping_supported {
                state.set_toast(
                    "Config reload for this soul is unavailable: gateway does not support per-soul scoping yet",
                    true,
                );
                return needs_full_redraw;
            }
            if let Some(c) = client.as_ref() {
                match c.config_reload(state.selected_soul_id.clone()).await {
                    Ok(v) => {
                        state.reload_config_from_disk();
                        if let Ok(plugins) = c.plugins_list(state.selected_soul_id.clone()).await {
                            sync_soul_plugins(state, &plugins);
                        }
                        for action in [
                            crate::settings_runtime::SettingsAction::LoadConfigSnapshot {
                                soul_id: state.selected_soul_id.clone(),
                            },
                            crate::settings_runtime::SettingsAction::LoadRbacHints {
                                soul_id: state.selected_soul_id.clone(),
                            },
                        ] {
                            tokio::spawn(crate::settings_runtime::run_settings_action(
                                action,
                                Arc::clone(c),
                                tx.clone(),
                            ));
                        }
                        state.set_toast(format_reload_toast(&v), false);
                    }
                    Err(e) => {
                        state.set_toast(format!("Reload failed: {e}"), true);
                    }
                }
            } else if state.config_error.is_some() {
                let mut inputs = BootInputs {
                    loaded,
                    options,
                    provider_override,
                    tx,
                };
                try_boot_after_reload(state, &mut inputs, client, follower).await;
            } else {
                state.reload_config_from_disk();
                state.set_toast("Reloaded config from disk", false);
            }
        }
        AppAction::Catalog(action) => match client.as_ref() {
            Some(c) => {
                tokio::spawn(crate::catalog_ui::run_action(
                    action,
                    Arc::clone(c),
                    tx.clone(),
                    catalog_soul_ctx(state),
                ));
            }
            None => {
                if !matches!(action, crate::catalog_ui::CatalogAction::LoadProviders) {
                    state.open_setup_wizard();
                    state.set_toast(state.strings().gateway_offline_setup.as_str(), false);
                }
            }
        },
        AppAction::RunDoctor => {
            let input = DoctorInput {
                strings: state.strings(),
                paths: state.paths.clone(),
                link: if state.gateway_link.is_empty() {
                    "none".to_owned()
                } else {
                    state.gateway_link.clone()
                },
            };
            let tx_d = tx.clone();
            tokio::task::spawn_blocking(move || {
                let _ = tx_d.send(RuntimeEvent::Doctor(format_report(&run_doctor(&input))));
            });
            state.set_toast("Running /doctor checks…", false);
        }
        AppAction::SendUserMessage {
            chat_id,
            place_id: _,
            text,
            attachments,
        } => {
            if let Some(block) = state.soul_send_block() {
                state.push_timeline_item(
                    &chat_id,
                    ChatTimelineItem::SystemNotice {
                        text: block.clone(),
                        is_error: true,
                    },
                );
                state.set_toast(block, true);
                state.finish_busy();
                return needs_full_redraw;
            }
            *active_turn_chat_id = Some(chat_id.clone());
            // Background auto-titler. With an embedder the topic shift is the cosine against the
            // chat's stored centroid; without one the n-gram Jaccard rule decides.
            let user_embedding = match client.as_ref() {
                Some(c) if state.prefs.auto_chat_title => tokio::time::timeout(
                    Duration::from_secs(2),
                    c.embed_text(state.selected_soul_id.clone(), text.clone()),
                )
                .await
                .ok()
                .flatten(),
                _ => None,
            };
            let trigger = {
                let auto = state.prefs.auto_chat_title;
                let chat = state.chats.active_chat_mut();
                let centroid = chat.topic_centroid();
                let trig = if user_embedding.is_some() && centroid.is_some() {
                    should_request_title_with_embeddings(
                        chat,
                        &text,
                        user_embedding.as_deref(),
                        centroid.as_deref(),
                        auto,
                    )
                } else {
                    should_request_title(chat, &text, auto)
                };
                chat.turns_since_retitle = chat.turns_since_retitle.saturating_add(1);
                if let Some(emb) = &user_embedding {
                    let n = chat.turns_since_retitle.max(1);
                    chat.update_topic_centroid(emb, n);
                }
                let kw = extract_topic_ngrams(&text);
                if chat.topic_ngrams.is_empty() {
                    chat.topic_ngrams = kw;
                } else {
                    for k in kw {
                        if !chat.topic_ngrams.contains(&k) {
                            chat.topic_ngrams.push(k);
                        }
                    }
                }
                trig
            };
            state.persist_chats();

            if trigger != TitleTrigger::None
                && let Some(c) = client.as_ref()
                && let Some((tp, model)) = c.titler_route(state.selected_soul_id.clone())
            {
                let cur_title = if trigger == TitleTrigger::TopicShift {
                    Some(state.chats.active_chat().title.clone())
                } else {
                    None
                };
                let recent = vec![text.clone()];
                let first_message = text.clone();
                let classify_limit = state.gateway_cfg.model.output_limits.classify;
                let new_kw = extract_topic_ngrams(&text);
                let tx_title = tx.clone();
                let cid = chat_id.clone();
                let c_log = Arc::clone(c);
                tokio::task::spawn_blocking(move || {
                    let mut failures = Vec::new();
                    let title = run_titler(
                        &tp,
                        &model,
                        cur_title.as_deref(),
                        &recent,
                        classify_limit,
                        &cid,
                        &first_message,
                        &mut |m| failures.push(m.to_owned()),
                    );
                    for f in failures {
                        c_log.log(
                            RunLogLevel::Warn,
                            "titler",
                            &format!("chat title request failed: {f}"),
                        );
                    }
                    if let Some(title) = title {
                        let _ = tx_title.send(RuntimeEvent::ChatTitleReady {
                            chat_id: cid,
                            title,
                            keywords: new_kw,
                            is_topic_shift: trigger == TitleTrigger::TopicShift,
                        });
                    }
                });
            }

            let Some(c) = client.clone() else {
                state.finish_busy();
                *active_turn_chat_id = None;
                state.push_timeline_item(
                    &chat_id,
                    ChatTimelineItem::SystemNotice {
                        text: "Provider not configured yet. Open /settings -> Providers to set model_api_key."
                            .to_owned(),
                        is_error: true,
                    },
                );
                return needs_full_redraw;
            };

            let known: Vec<ActorId> = state
                .lab_session
                .known_actors
                .iter()
                .filter(|a| {
                    a.as_str() != "soul" && Some(a.as_str()) != state.selected_soul_id.as_deref()
                })
                .map(ActorId::new)
                .collect();
            c.register_actors(state.selected_soul_id.clone(), &known);
            let turn = state.turn.seq();
            let now = c.now();
            let mut percept = build_tui_percept(state, &c.owner_actor(), &text, &attachments, now);
            percept.correlation_id = Some(CorrelationId::new(format!(
                "{TURN_CORRELATION_PREFIX}{turn}"
            )));
            let tx_msg = tx.clone();
            let soul_tag = state.selected_soul_id.clone();
            tokio::spawn(async move {
                match c.submit_turn(percept, soul_tag.clone()).await {
                    Err(err) => {
                        let _ = tx_msg.send(RuntimeEvent::TurnError {
                            turn,
                            error: err.message,
                            soul_id: soul_tag,
                        });
                    }
                    Ok(effects_spawned) => {
                        let _ = tx_msg.send(RuntimeEvent::TurnFinished {
                            turn,
                            effects_spawned,
                            soul_id: soul_tag,
                        });
                    }
                }
            });
        }
        AppAction::Gov(req) => spawn_gov(client, tx, state, req),
        AppAction::SwitchSoul(id) => match state.try_switch_soul(&id) {
            Ok(()) => refresh_soul_scoped_data(state, client, follower, tx).await,
            Err(e) => state.set_toast(e, true),
        },
        AppAction::RefreshSoulScoped => {
            refresh_soul_scoped_data(state, client, follower, tx).await;
        }
        AppAction::ApplySoulsPage(page) => {
            let prev_selected = state.selected_soul_id.clone();
            state.apply_souls_page(page);
            state
                .gov
                .souls_panel
                .refresh_souls(state.souls.clone(), state.default_soul_id.clone());
            if prev_selected != state.selected_soul_id {
                refresh_soul_scoped_data(state, client, follower, tx).await;
            }
        }
        AppAction::OpenSettingsTab { tab, soul_id } => {
            if state.selected_soul_id.as_deref() != Some(soul_id.as_str()) {
                match state.try_switch_soul(&soul_id) {
                    Ok(()) => refresh_soul_scoped_data(state, client, follower, tx).await,
                    Err(e) => {
                        state.set_toast(e, true);
                        return needs_full_redraw;
                    }
                }
            }
            let acts = state.open_settings_at(tab);
            for a in acts {
                match a {
                    AppAction::Settings(sa) => {
                        if let Some(c) = client.as_ref() {
                            tokio::spawn(crate::settings_runtime::run_settings_action(
                                sa,
                                Arc::clone(c),
                                tx.clone(),
                            ));
                        } else {
                            tokio::spawn(
                                crate::settings_runtime::run_settings_action_without_client(
                                    sa,
                                    tx.clone(),
                                ),
                            );
                        }
                    }
                    AppAction::Catalog(ca) => {
                        if let Some(c) = client.as_ref() {
                            tokio::spawn(crate::catalog_ui::run_action(
                                ca,
                                Arc::clone(c),
                                tx.clone(),
                                catalog_soul_ctx(state),
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        AppAction::CreateSoul(mut params) => {
            if params.approval_id.is_none() {
                params.approval_id = state.last_resolved_soul_approval.clone();
            }
            if let Some(c) = client.clone() {
                let tx_s = tx.clone();
                tokio::spawn(async move {
                    let ev = match c.souls_create(params).await {
                        Ok(view) => crate::client::SoulsEvent::SoulCreated(view),
                        Err(e) => crate::client::SoulsEvent::OpFailed {
                            op: "souls.create",
                            code: e.code,
                            message: e.message,
                        },
                    };
                    let _ = tx_s.send(RuntimeEvent::Souls(ev));
                });
            } else {
                state.set_toast("No gateway connection".to_owned(), true);
            }
        }
        AppAction::UpdateSoul(mut params) => {
            if params.approval_id.is_none() {
                params.approval_id = state.last_resolved_soul_approval.clone();
            }
            if let Some(c) = client.clone() {
                let tx_s = tx.clone();
                tokio::spawn(async move {
                    let ev = match c.souls_update(params).await {
                        Ok(view) => crate::client::SoulsEvent::SoulUpdated(view),
                        Err(e) => crate::client::SoulsEvent::OpFailed {
                            op: "souls.update",
                            code: e.code,
                            message: e.message,
                        },
                    };
                    let _ = tx_s.send(RuntimeEvent::Souls(ev));
                });
            } else {
                state.set_toast("No gateway connection".to_owned(), true);
            }
        }
        AppAction::DeleteSoul(mut params) => {
            if params.approval_id.is_none() {
                params.approval_id = state.last_resolved_soul_approval.clone();
            }
            if let Some(c) = client.clone() {
                let tx_s = tx.clone();
                tokio::spawn(async move {
                    let ev = match c.souls_delete(params).await {
                        Ok(view) => crate::client::SoulsEvent::SoulDeleted(view),
                        Err(e) => crate::client::SoulsEvent::OpFailed {
                            op: "souls.delete",
                            code: e.code,
                            message: e.message,
                        },
                    };
                    let _ = tx_s.send(RuntimeEvent::Souls(ev));
                });
            } else {
                state.set_toast("No gateway connection".to_owned(), true);
            }
        }
        AppAction::IssueGrant(params) => {
            if let Some(c) = client.clone() {
                let tx_s = tx.clone();
                tokio::spawn(async move {
                    let ev = match c.souls_grant(params).await {
                        Ok(grant) => crate::client::SoulsEvent::GrantIssued(grant),
                        Err(e) => crate::client::SoulsEvent::OpFailed {
                            op: "souls.grant",
                            code: e.code,
                            message: e.message,
                        },
                    };
                    let _ = tx_s.send(RuntimeEvent::Souls(ev));
                });
            } else {
                state.set_toast("No gateway connection".to_owned(), true);
            }
        }
        AppAction::RevokeGrant(grant_id) => {
            if let Some(c) = client.clone() {
                let tx_s = tx.clone();
                tokio::spawn(async move {
                    let ev = match c.souls_grant_revoke(grant_id.clone()).await {
                        Ok(()) => crate::client::SoulsEvent::GrantRevoked(grant_id),
                        Err(e) => crate::client::SoulsEvent::OpFailed {
                            op: "souls.grant_revoke",
                            code: e.code,
                            message: e.message,
                        },
                    };
                    let _ = tx_s.send(RuntimeEvent::Souls(ev));
                });
            } else {
                state.set_toast("No gateway connection".to_owned(), true);
            }
        }
        AppAction::SubmitDelegation(mut params) => {
            if params.approval_id.is_none() {
                params.approval_id = state.last_resolved_soul_approval.clone();
            }
            if let Some(c) = client.clone() {
                let tx_s = tx.clone();
                tokio::spawn(async move {
                    let ev = match c.delegations_submit(params).await {
                        Ok(task) => crate::client::SoulsEvent::DelegationSubmitted(task),
                        Err(e) => crate::client::SoulsEvent::OpFailed {
                            op: "delegations.submit",
                            code: e.code,
                            message: e.message,
                        },
                    };
                    let _ = tx_s.send(RuntimeEvent::Souls(ev));
                });
            } else {
                state.set_toast("No gateway connection".to_owned(), true);
            }
        }
        AppAction::CancelDelegation(task_id) => {
            if let Some(c) = client.clone() {
                let tx_s = tx.clone();
                tokio::spawn(async move {
                    let ev = match c.delegations_cancel(task_id).await {
                        Ok(task) => crate::client::SoulsEvent::DelegationCancelled(task),
                        Err(e) => crate::client::SoulsEvent::OpFailed {
                            op: "delegations.cancel",
                            code: e.code,
                            message: e.message,
                        },
                    };
                    let _ = tx_s.send(RuntimeEvent::Souls(ev));
                });
            } else {
                state.set_toast("No gateway connection".to_owned(), true);
            }
        }
        AppAction::OpenPromiseChat(promise_id) => state.open_promise_chat(&promise_id),
        AppAction::Reset(action) => {
            let client = client.clone();
            let tx = tx.clone();
            let soul = state.selected_soul_id.clone();
            tokio::spawn(async move {
                use crate::reset_modal::{ResetAction, ResetEvent};
                match action {
                    ResetAction::Load => {
                        let data = load_reset_data(client.as_deref(), soul.clone()).await;
                        let _ = tx.send(RuntimeEvent::Reset(ResetEvent::Loaded(data)));
                    }
                    ResetAction::LoadPerson(actor_id) => {
                        let (events, actors) = match client.as_deref() {
                            Some(c) => match c
                                .gov_call(
                                    "memory.inventory".to_string(),
                                    crate::client::with_soul_id(
                                        serde_json::json!({ "scope": "person", "person_id": actor_id }),
                                        soul.as_deref(),
                                    ),
                                )
                                .await
                            {
                                Ok(v) => {
                                    let (e, a) = crate::reset_modal::parse_inventory_response(&v);
                                    (e.unwrap_or(0), a.unwrap_or(0))
                                }
                                Err(_) => (0, 0),
                            },
                            None => (0, 0),
                        };
                        let _ = tx.send(RuntimeEvent::Reset(ResetEvent::PersonInventory {
                            actor_id,
                            events,
                            actors,
                        }));
                    }
                    ResetAction::Forget {
                        scope,
                        person_id,
                        confirmation,
                    } => {
                        let result = match client.as_deref() {
                            Some(c) => {
                                let mut params = serde_json::json!({ "scope": scope, "confirmation": confirmation });
                                if let Some(pid) = &person_id {
                                    params["person_id"] = serde_json::json!(pid);
                                }
                                params = crate::client::with_soul_id(params, soul.as_deref());
                                match c.gov_call("memory.forget".to_string(), params).await {
                                    Ok(v) => Ok(crate::reset_modal::parse_forget_response(&v)),
                                    Err(e) => Err(e.to_string()),
                                }
                            }
                            None => Err("Mono is not running".to_owned()),
                        };
                        let _ = tx.send(RuntimeEvent::Reset(ResetEvent::Forged { scope, result }));
                    }
                }
            });
        }

        AppAction::Conv(conv_action) => {
            if crate::conv::run_action(conv_action, state, guard, client, tx).await {
                needs_full_redraw = Redraw::ClearAndDrain;
            }
        }
        AppAction::Settings(action) => match client.as_ref() {
            Some(c) => {
                tokio::spawn(crate::settings_runtime::run_settings_action(
                    action,
                    Arc::clone(c),
                    tx.clone(),
                ));
            }
            None => {
                tokio::spawn(crate::settings_runtime::run_settings_action_without_client(
                    action,
                    tx.clone(),
                ));
            }
        },
        AppAction::SubmitInteraction { id: _, payload } => {
            if let Some(c) = client.as_ref() {
                let mut payload = payload;
                if let Some(s) = state.selected_soul_id.clone() {
                    payload = crate::client::with_soul_id(payload, Some(&s));
                }
                match c.interactions_submit(payload).await {
                    Ok(_) => {
                        state.set_toast("Saved securely", false);
                        if let Ok(list) = c.interactions_list(state.selected_soul_id.clone()).await
                        {
                            state.sync_interactions(&list);
                        }
                    }
                    Err(e) => state.set_toast(format!("Submit failed: {e}"), true),
                }
            }
        }
        AppAction::CancelInteraction { id } => {
            if let Some(c) = client.as_ref() {
                let _ = c.interactions_cancel(id).await;
                state.set_toast("Cancelled", false);
                if let Ok(list) = c.interactions_list(state.selected_soul_id.clone()).await {
                    state.sync_interactions(&list);
                }
            }
        }
        AppAction::ResolveApproval {
            action_id,
            h_act,
            state_epoch,
            approved,
        } => {
            if let Some(c) = client.as_ref() {
                let now = c.now();
                let sig = sign_approval_resolution(
                    &c.approval_mac_key(),
                    &action_id,
                    &h_act,
                    state_epoch,
                    approved,
                    now,
                );
                let resolved_soul_manage = state
                    .pending_approval
                    .as_ref()
                    .filter(|card| {
                        card.action_id == action_id && card.capability_id == "soul.manage"
                    })
                    .is_some()
                    || state.gov.approvals.items.iter().any(|i| {
                        i.action_id == action_id.as_str() && i.capability == "soul.manage"
                    });
                let resolved_action_id = action_id.as_str().to_owned();
                let params = ApprovalResolveParams {
                    headers: monoharness_protocol::Waist2Headers::new(format!(
                        "tui-approval-{}",
                        action_id.as_str()
                    )),
                    action_id,
                    h_act,
                    state_epoch,
                    approved,
                    resolver: c.owner_actor(),
                    resolved_at_ms: now,
                    signature: Some(sig),
                    out_of_band_channel: true,
                };
                match c.resolve_approval(params).await {
                    Ok(()) => {
                        if resolved_soul_manage {
                            state.last_resolved_soul_approval = Some(resolved_action_id.clone());
                        }
                        state.set_toast(
                            if approved {
                                "Approval granted"
                            } else {
                                "Action denied"
                            },
                            false,
                        );
                    }
                    Err(e) => {
                        state.set_toast(format!("Approval failed: {e}"), true);
                    }
                }
            }
            // The badge and the panel follow the resolution without waiting for the next poll.
            spawn_gov(client, tx, state, crate::views::approvals::request());
        }
        AppAction::StartPlugin { soul_id, id: pid } => {
            if soul_id.is_some()
                && !state.is_selected_soul_default()
                && !state.soul_scoping_supported
            {
                state.set_toast(
                    "Per-soul plugin scoping is unavailable on this gateway".to_owned(),
                    true,
                );
                state.set_plugin_state(&pid, PluginUiState::Stopped);
                return needs_full_redraw;
            }
            let allow_reload_retry = state.is_selected_soul_default();
            if let Some(c) = client.clone() {
                let tx_p = tx.clone();
                tokio::spawn(async move {
                    let mut res = c.plugins_start(soul_id.clone(), pid.clone()).await;
                    if res.is_err() && allow_reload_retry {
                        // A plugin installed in the UI is not known to the gateway yet: let the
                        // owner reload the config file (starts enabled new plugins), then retry.
                        let _ = c.config_apply(serde_json::json!({})).await;
                        res = c.plugins_start(soul_id.clone(), pid.clone()).await;
                    }
                    // An adapter that needs pairing / a secret already published `NeedsSetup`.
                    if let Err(e) = res
                        && !e.message.contains(": needs ")
                    {
                        let _ = tx_p.send(RuntimeEvent::PluginState {
                            soul_id: soul_id.clone(),
                            id: pid,
                            state: PluginUiState::Failed(e.message),
                        });
                    }
                });
            } else {
                state.set_plugin_state(&pid, PluginUiState::Stopped);
            }
        }
        AppAction::StopPlugin { soul_id, id: pid } => {
            if soul_id.is_some()
                && !state.is_selected_soul_default()
                && !state.soul_scoping_supported
            {
                state.set_toast(
                    "Per-soul plugin scoping is unavailable on this gateway".to_owned(),
                    true,
                );
                state.set_plugin_state(&pid, PluginUiState::Stopped);
                return needs_full_redraw;
            }
            if let Some(c) = client.clone() {
                let tx_p = tx.clone();
                let id = pid.clone();
                tokio::spawn(async move {
                    if let Err(e) = c.plugins_stop(soul_id.clone(), id.clone()).await {
                        let _ = tx_p.send(RuntimeEvent::PluginState {
                            soul_id: soul_id.clone(),
                            id,
                            state: PluginUiState::Failed(e.message),
                        });
                    }
                });
            }
            state.set_plugin_state(&pid, PluginUiState::Stopped);
            state.set_toast(format!("Stopped plugin '{pid}'"), false);
        }
        AppAction::PairPlugin(pid) => {
            if !state.is_selected_soul_default() {
                state.set_toast(
                    format!(
                        "Pairing is not available for soul '{}' yet - it would pair the default soul",
                        state.selected_soul_display()
                    ),
                    true,
                );
                return needs_full_redraw;
            }
            let res =
                run_interactive_pair_subprocess(guard, &loaded.paths, &state.gateway_cfg, &pid);
            match res {
                Ok(0) => state.set_toast(format!("Paired '{pid}' successfully"), false),
                Ok(130) => state.set_toast(format!("Pairing '{pid}' cancelled"), false),
                Ok(124) => state.set_toast(
                    format!("Pairing '{pid}' timed out — try again or use phone pairing"),
                    true,
                ),
                Ok(code) => {
                    state.set_toast(format!("Pairing '{pid}' exited with code {code}"), true)
                }
                Err(e) => state.set_toast(e, true),
            }
            let palette = crate::theme::ThemePalette::for_preset(state.prefs.theme);
            effects.trigger_modal_dissolve(state.prefs.motion, &palette);
            needs_full_redraw = Redraw::ClearAndDrain;
        }
        AppAction::SubmitGatewayCommand(raw) => {
            if let Some(block) = state.soul_send_block() {
                let active_id = state.chats.active_chat_id.clone();
                state.push_timeline_item(
                    &active_id,
                    ChatTimelineItem::SystemNotice {
                        text: block.clone(),
                        is_error: true,
                    },
                );
                state.set_toast(block, true);
                return needs_full_redraw;
            }
            if let Some(c) = client.as_ref() {
                let actor = state.lab_session.current_actor.as_str().to_owned();
                let place = state.chats.active_chat().place_id.clone();
                let reply = c
                    .run_command(
                        raw.clone(),
                        Some(actor),
                        Some(place),
                        state.selected_soul_id.clone(),
                    )
                    .await;
                let active_id = state.chats.active_chat_id.clone();
                let (text, is_error) = match reply {
                    Ok(CommandReply::Handled(reply_text)) => (reply_text, false),
                    Ok(CommandReply::Denied(reason)) => (reason, true),
                    Ok(CommandReply::Forward {
                        body_id,
                        command,
                        args,
                    }) => (format!("Forwarded /{command} {args} to {body_id}"), false),
                    Ok(CommandReply::Unknown) => (
                        format!("Unknown command '{raw}'. Type /help for commands."),
                        true,
                    ),
                    Err(e) => (format!("Command failed: {e}"), true),
                };
                state.push_timeline_item(
                    &active_id,
                    ChatTimelineItem::SystemNotice { text, is_error },
                );
            }
        }
        AppAction::CopyToClipboard(text) => {
            if let Err(err) = copy_to_clipboard(&text) {
                state.set_toast(format!("Clipboard copy failed: {err}"), true);
            }
        }
        AppAction::ResetDisplay => {
            needs_full_redraw = Redraw::Clear;
        }
        AppAction::Suspend => {
            suspend_process(guard);
            needs_full_redraw = Redraw::Clear;
        }
        AppAction::PasteFromClipboard => {
            if state.has_open_overlay() {
                use crate::core::input::{ClipboardPort, SystemClipboard};
                match SystemClipboard.read_text() {
                    Ok(Some(text)) => {
                        let _ = state.handle_paste(&text);
                    }
                    Ok(None) => {
                        state.set_toast("Clipboard has no text or is unavailable", false);
                    }
                    Err(err) => {
                        state.set_toast(format!("Clipboard read failed: {err}"), true);
                    }
                }
            } else {
                match read_clipboard_image_or_text() {
                    Some(ClipboardContent::ImagePng(bytes)) => {
                        let dims = parse_image_dimensions(&bytes);
                        let byte_len = bytes.len();
                        let att = PendingAttachment {
                            id: 0,
                            kind: PendingAttachmentKind::Image {
                                width: dims.map(|d| d.0),
                                height: dims.map(|d| d.1),
                                mime: "image/png".to_owned(),
                            },
                            label: "clipboard.png".to_owned(),
                            source_path: None,
                            bytes: Some(bytes),
                            byte_len,
                        };
                        let id = state.composer.add_attachment(att);
                        state.filter_autocomplete();
                        state.set_toast(format!("Attached clipboard image #{id}"), false);
                    }
                    Some(ClipboardContent::Text(text)) => {
                        let _ = state.handle_paste(&text);
                    }
                    None => {
                        state.set_toast("Clipboard is empty or unavailable", false);
                    }
                }
            }
        }
    }
    needs_full_redraw
}

fn format_reload_toast(v: &serde_json::Value) -> String {
    let valve = v
        .pointer("/reloaded/valve")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let plugins = v
        .pointer("/reloaded/plugins")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            let names: Vec<&str> = arr.iter().filter_map(serde_json::Value::as_str).collect();
            if names.is_empty() {
                "none".to_owned()
            } else {
                names.join(",")
            }
        })
        .unwrap_or_else(|| "none".to_owned());
    let provider = v
        .pointer("/reloaded/provider")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let restart = crate::settings_runtime::extract_restart_required(v);
    let base = format!("Reloaded config (valve={valve}, plugins={plugins}, provider={provider})");
    if restart.is_empty() {
        base
    } else {
        format!("{base} — restart required for: {}", restart.join(", "))
    }
}

async fn try_boot_after_reload(
    state: &mut TuiAppState,
    inputs: &mut BootInputs<'_>,
    client: &mut Option<Arc<dyn GatewayClient>>,
    follower: &mut LogFollower,
) {
    if client.is_none() && reload_config(state, inputs.loaded, inputs.options) {
        *client = connect_gateway(state, inputs, follower).await;
        state.gateway_offline = client.is_none();
        if client.is_some() {
            state.set_toast("Gateway booted", false);
        }
    }
}

/// Reloads the config for a wizard completion or `/retry`. Returns `true` when the gateway
/// should be booted now, `false` when the config is still not usable (the banner is updated).
fn reload_config(
    state: &mut TuiAppState,
    loaded: &mut LoadedGatewayEnv,
    options: &TuiLaunchOptions,
) -> bool {
    match load_or_init_gateway_env(options.config_path.as_deref(), |k| std::env::var(k).ok()) {
        Ok(reloaded) => {
            *loaded = reloaded;
            if let Some(custom_data) = &options.data_dir {
                loaded.paths.data_dir = custom_data.clone();
            }
            state.gateway_cfg = loaded.config.clone();
            state.model_name = loaded.config.model.model.clone();
            state.valve_mode = loaded.config.valve.mode.clone();
            state.refresh_secrets_summary();
            state.config_error = None;
            loaded.ensure_startup_ready().is_ok()
        }
        Err(e) => {
            state.set_config_error(e.to_string(), config_error_key(&e));
            state.set_toast("Configuration is still invalid", true);
            false
        }
    }
}

pub(crate) fn handle_runtime_event(
    rt_ev: RuntimeEvent,
    state: &mut TuiAppState,
    active_turn_chat_id: &mut Option<String>,
    effects: &mut TuiEffects,
    tracker: &TurnTracker,
    client: &mut Option<Arc<dyn GatewayClient>>,
) {
    let palette = crate::theme::ThemePalette::for_preset(state.prefs.theme);
    match rt_ev {
        RuntimeEvent::AssistantReply {
            chat_id,
            text,
            duration_ms,
            action_id,
            soul_id,
        } => {
            if !reply_soul_matches(state, soul_id.as_deref()) {
                return;
            }
            let turn = action_id.as_deref().and_then(|a| tracker.turn_of_action(a));
            let reply_text = text.clone();
            let disposition = state.on_assistant_reply(turn, chat_id, text, duration_ms);
            if disposition == crate::state::ReplyDisposition::CurrentTurn {
                *active_turn_chat_id = None;
            }
            let turn_no = turn.unwrap_or_else(|| state.turn.seq());
            state.conv_after_reply(turn_no, tracker.root_of_turn(turn_no), &reply_text);
            effects.trigger_message_fade_in(state.prefs.motion, &palette);
        }
        RuntimeEvent::ApprovalPrompt(card) => {
            if !reply_soul_matches(state, card.soul_id.as_deref()) {
                return;
            }
            state.conv_on_approval(&card.summary);
            state.pending_approval = Some(card);
        }
        RuntimeEvent::TurnError {
            turn,
            error,
            soul_id,
        } => {
            if !reply_soul_matches(state, soul_id.as_deref()) {
                return;
            }
            let cid = match state.on_turn_error(turn) {
                Some(chat) => {
                    *active_turn_chat_id = None;
                    chat
                }
                None => state.chats.active_chat_id.clone(),
            };
            state.push_timeline_item(
                &cid,
                ChatTimelineItem::SystemNotice {
                    text: format!("Turn error: {error}"),
                    is_error: true,
                },
            );
        }
        RuntimeEvent::TurnFinished {
            turn,
            effects_spawned,
            soul_id,
        } => {
            if !reply_soul_matches(state, soul_id.as_deref()) {
                return;
            }
            // Replies arrive asynchronously via chat.speak; arm the grace window, `tick_turn`
            // ends a silent turn once it passes.
            if state.turn.is_current(turn) {
                state.turn_effects = effects_spawned;
            }
            state.on_turn_finished(turn);
        }
        RuntimeEvent::PluginState {
            soul_id,
            id,
            state: pstate,
        } => {
            if !reply_soul_matches(state, soul_id.as_deref()) {
                return;
            }
            state.set_plugin_state(&id, pstate);
        }
        RuntimeEvent::ChatTitleReady {
            chat_id,
            title,
            keywords,
            is_topic_shift,
        } => {
            if let Some(chat) = state.chats.chats.iter_mut().find(|c| c.id == chat_id)
                && !chat.title_locked
            {
                chat.title = title;
                chat.turns_since_retitle = 0;
                if is_topic_shift {
                    chat.topic_ngrams = keywords;
                }
                state.persist_chats();
            }
        }
        RuntimeEvent::Reset(ev) => match ev {
            crate::reset_modal::ResetEvent::Loaded(data) => state.apply_reset_loaded(data),
            crate::reset_modal::ResetEvent::PersonInventory {
                actor_id,
                events,
                actors,
            } => state.apply_reset_person_inventory(&actor_id, events, actors),
            crate::reset_modal::ResetEvent::Forged { scope, result } => {
                state.apply_reset_forged(&scope, result)
            }
        },
        RuntimeEvent::Gov(_) => {}
        RuntimeEvent::UpdateAvailable(notice) => {
            state.gov.status.available_update = Some(notice.clone());
            state.available_update = Some(notice);
        }
        RuntimeEvent::Souls(ev) => state.on_souls_event(ev),
        RuntimeEvent::Conv(ev) => state.conv_event(ev),
        RuntimeEvent::Log(entry) => state.on_log_entry(entry),
        RuntimeEvent::Promises(items) => {
            if state.selected_soul_id.is_some()
                && !state.is_selected_soul_default()
                && !state.soul_scoping_supported
            {
                return;
            }
            let newly = state.apply_promises(items);
            if let Some(first) = newly.first() {
                let label: String = first.chars().take(60).collect();
                state.set_toast(format!("Janji jatuh tempo: {label}"), false);
                state.conv.notify.reply(&label);
            }
        }
        RuntimeEvent::Cue(cue) => {
            if !state.is_busy() {
                return;
            }
            state.thinking_phase = match cue.kind {
                monoharness_gateway::LifecycleCueKind::WorkingCue => "Working…".to_owned(),
                monoharness_gateway::LifecycleCueKind::ProgressNote => "Still working…".to_owned(),
            };
        }
        RuntimeEvent::Doctor(report) => {
            let active = state.chats.active_chat_id.clone();
            state.push_timeline_item(
                &active,
                ChatTimelineItem::SystemNotice {
                    text: report,
                    is_error: false,
                },
            );
        }
        RuntimeEvent::Catalog(ev) => {
            let updated_soul = match &ev {
                crate::catalog_ui::CatalogEvent::ModelSelected {
                    result: Ok(()),
                    updated_soul: Some(view),
                    ..
                } => Some(view.clone()),
                _ => None,
            };
            if let Some(sel) = state.catalog.apply(ev) {
                state.model_name = sel.model.clone();
                state.gateway_cfg.model.model = sel.model;
                if sel.provider_changed {
                    state.gateway_cfg.model.provider_base_url = None;
                }
                state.gateway_cfg.model.catalog_provider = Some(sel.provider);
                state.gateway_cfg.model.provider =
                    monoharness_gateway::ModelProviderKind::OpenAiCompatible;
            }
            if let Some(view) = updated_soul {
                state.upsert_soul_view(&view);
                state
                    .gov
                    .souls_panel
                    .refresh_souls(state.souls.clone(), state.default_soul_id.clone());
            }
            if let Some((text, is_error)) = state.catalog.take_toast() {
                state.set_toast(text, is_error);
            }
        }
        RuntimeEvent::Settings(ev) => state.on_settings_event(ev),
        RuntimeEvent::Interactions(list) => state.sync_interactions(&list),
        RuntimeEvent::OwnerGone => {
            if client.take().is_some() {
                state.finish_busy();
                *active_turn_chat_id = None;
                state.chat_disabled_reason = Some(state.strings().connection_lost.to_owned());
                let active = state.chats.active_chat_id.clone();
                state.push_timeline_item(
                    &active,
                    ChatTimelineItem::SystemNotice {
                        text: {
                            let lost = state.strings().connection_lost.clone();
                            let mut notice =
                                format!("{}. Restart the TUI to host Mono or attach again.", lost);
                            if let Some(id) = state.selected_soul_id.clone() {
                                notice.push_str(&format!(" Selected soul '{id}' is unavailable."));
                            }
                            if let Some(first) = notice.chars().next() {
                                notice.replace_range(
                                    ..first.len_utf8(),
                                    &first.to_uppercase().to_string(),
                                );
                            }
                            notice
                        },
                        is_error: true,
                    },
                );
                state.set_toast(state.strings().connection_lost.as_str(), true);
            }
        }
    }
}

impl LogFollower {
    fn seen_for(&self, soul_id: Option<&str>) -> usize {
        // Absent key = never polled for this soul: start at 0 (boot/switch paths
        // seed explicitly when they want to skip backlog).
        self.seen_by_soul
            .get(soul_id.unwrap_or(""))
            .copied()
            .unwrap_or(0)
    }

    fn set_seen(&mut self, soul_id: Option<&str>, seen: usize) {
        self.seen_by_soul
            .insert(soul_id.unwrap_or("").to_owned(), seen);
    }
}

/// Stamps a gov request with the selected soul and spawns it (single stamping path).
fn spawn_gov(
    client: &Option<Arc<dyn GatewayClient>>,
    tx: &mpsc::UnboundedSender<RuntimeEvent>,
    state: &TuiAppState,
    mut req: crate::views::GovRequest,
) {
    if client.is_none()
        && matches!(
            req.tag,
            crate::views::GovTag::MarketplaceCatalog
                | crate::views::GovTag::MarketplaceInfo
                | crate::views::GovTag::MarketplaceInstall
        )
    {
        spawn_offline_marketplace_gov(tx, state, req);
        return;
    }
    req.stamp(&state.selected_soul_id);
    crate::views::spawn(client, tx, req);
}

fn spawn_offline_marketplace_gov(
    tx: &mpsc::UnboundedSender<RuntimeEvent>,
    state: &TuiAppState,
    req: crate::views::GovRequest,
) {
    let tx = tx.clone();
    let paths = state.paths.clone();
    let locale = match &state.prefs.language {
        crate::locale::LanguageSetting::Id => Some("id".to_owned()),
        crate::locale::LanguageSetting::En => Some("en".to_owned()),
        crate::locale::LanguageSetting::Other(tag) => Some(tag.clone()),
        crate::locale::LanguageSetting::Auto => None,
    };
    let params = req.params_value();
    let tag = req.tag;
    let soul_id = req.soul_id;
    tokio::spawn(async move {
        let result = match tag {
            crate::views::GovTag::MarketplaceCatalog => offline_marketplace_catalog(&paths),
            crate::views::GovTag::MarketplaceInfo => {
                let id = params
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                offline_marketplace_info(&paths, id, locale.as_deref())
            }
            crate::views::GovTag::MarketplaceInstall => {
                offline_marketplace_install(&paths, &params).await
            }
            _ => Err("offline action unsupported".to_owned()),
        };
        let _ = tx.send(RuntimeEvent::Gov(crate::views::GovResponse {
            tag,
            result,
            soul_id,
        }));
    });
}

fn offline_marketplace_catalog(paths: &ResolvedPaths) -> Result<serde_json::Value, String> {
    let catalog = monoharness_gateway::official_catalog().map_err(|e| e.to_string())?;
    let mut out = catalog.to_query_value();
    let install_root = monoharness_gateway::marketplace::plugin_install_root();
    let cfg = monoharness_gateway::load_config_file(&paths.config_path, &paths.secrets_path)
        .unwrap_or_default();
    let online_plugins: Vec<serde_json::Value> = monoharness_gateway::all_plugin_presets()
        .into_iter()
        .filter_map(|p| {
            let repo = monoharness_gateway::official_release_repo(&p.id)?;
            let installed_bin = monoharness_gateway::marketplace::installed_plugin_binary_path(
                &install_root,
                &p.id,
                &p.binary,
            );
            let discovered = if installed_bin.is_file() {
                Some(installed_bin)
            } else {
                monoharness_gateway::discover_builtin_binary(&p)
            };
            let configured = cfg.plugins.iter().any(|cp| cp.id == p.id);
            let enabled = cfg.plugins.iter().any(|cp| cp.id == p.id && cp.enabled);
            Some(serde_json::json!({
                "id": p.id,
                "display_name": p.display_name,
                "description": p.description,
                "kind": p.kind.as_str(),
                "tier": p.tier.as_str(),
                "binary": p.binary,
                "release_repo": repo,
                "secrets": p.secret_hints,
                "pairing_required": p.needs_pairing,
                "installed": discovered.is_some(),
                "installed_path": discovered.map(|d| d.display().to_string()),
                "configured": configured,
                "enabled": enabled,
            }))
        })
        .collect();
    if let serde_json::Value::Object(ref mut map) = out {
        map.insert(
            "online_plugins".to_owned(),
            serde_json::Value::Array(online_plugins),
        );
    }
    Ok(out)
}

fn offline_marketplace_info(
    paths: &ResolvedPaths,
    id: &str,
    locale: Option<&str>,
) -> Result<serde_json::Value, String> {
    let catalog = monoharness_gateway::official_catalog().map_err(|e| e.to_string())?;
    match catalog.info_query_value_for_locale(id, locale) {
        Ok(v) => Ok(v),
        Err(monoharness_gateway::MarketplaceError::UnknownPlugin(_)) => {
            let preset = monoharness_gateway::find_plugin_preset(id)
                .ok_or_else(|| format!("unknown marketplace plugin '{id}'"))?;
            let repo = monoharness_gateway::official_release_repo(id)
                .ok_or_else(|| format!("unknown marketplace plugin '{id}'"))?;
            let install_root = monoharness_gateway::marketplace::plugin_install_root();
            let installed_bin = monoharness_gateway::marketplace::installed_plugin_binary_path(
                &install_root,
                &preset.id,
                &preset.binary,
            );
            let discovered = if installed_bin.is_file() {
                Some(installed_bin)
            } else {
                monoharness_gateway::discover_builtin_binary(&preset)
            };
            let cfg =
                monoharness_gateway::load_config_file(&paths.config_path, &paths.secrets_path)
                    .unwrap_or_default();
            let configured = cfg.plugins.iter().any(|cp| cp.id == preset.id);
            Ok(serde_json::json!({
                "schema_version": catalog.schema_version,
                "catalog_version": catalog.catalog_version,
                "publisher": catalog.publisher,
                "entry": {
                    "id": preset.id,
                    "display_name": preset.display_name,
                    "description": preset.description,
                    "kind": preset.kind.as_str(),
                    "tier": preset.tier.as_str(),
                    "binary": preset.binary,
                    "release_repo": repo,
                    "requested_access": {
                        "secrets": preset.secret_hints,
                        "pairing_required": preset.needs_pairing,
                    },
                    "installed": discovered.is_some(),
                    "installed_path": discovered.map(|d| d.display().to_string()),
                    "configured": configured,
                },
                "resolved_copy": {
                    "display_name": preset.display_name,
                    "summary": preset.description,
                    "description": preset.description,
                }
            }))
        }
        Err(e) => Err(e.to_string()),
    }
}

async fn offline_marketplace_install(
    paths: &ResolvedPaths,
    params: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let target = params
        .get("repo")
        .or_else(|| params.get("id"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing string param 'id' or 'repo'".to_owned())?;
    let from_source = params
        .get("from_source")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let allow_unverified = params
        .get("allow_unverified")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let ver_owned = params
        .get("version")
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned);

    let (plugin_id, repo_spec, is_official, preset_opt) =
        if monoharness_gateway::looks_like_github_target(target) {
            let spec = monoharness_gateway::parse_github_repo_spec(target)?;
            let id = spec.default_plugin_id();
            let preset = monoharness_gateway::find_plugin_preset(&id);
            let official =
                monoharness_gateway::official_release_repo(&id).is_some_and(|r| r == spec.slug());
            (id, spec, official, preset)
        } else {
            let preset = monoharness_gateway::find_plugin_preset(target)
                .ok_or_else(|| format!("unknown marketplace plugin '{target}'"))?;
            let repo_slug = monoharness_gateway::official_release_repo(target)
                .ok_or_else(|| format!("plugin '{target}' has no public online release"))?;
            let spec = monoharness_gateway::parse_github_repo_spec(repo_slug)?;
            (target.to_owned(), spec, true, Some(preset))
        };

    let pid_clone = plugin_id.clone();
    let preset_bin = preset_opt.as_ref().map(|p| p.binary.to_owned());
    let outcome = tokio::task::spawn_blocking(move || {
        let req = monoharness_gateway::marketplace::GithubInstallRequest {
            plugin_id: &pid_clone,
            repo: &repo_spec,
            version: ver_owned.as_deref(),
            explicit_bin: None,
            preset_bin: preset_bin.as_deref(),
            allow_unverified,
            is_official,
            json_mode: true,
        };
        monoharness_gateway::marketplace::install_via_github(from_source, &req, None)
    })
    .await
    .map_err(|e| format!("install task failed: {e}"))??;

    let kind = preset_opt
        .as_ref()
        .map(|p| p.kind.as_str())
        .unwrap_or("capability");
    let args = preset_opt
        .as_ref()
        .map(|p| p.default_args.clone())
        .unwrap_or_default();
    let deps = preset_opt
        .as_ref()
        .map(|p| p.dependencies.clone())
        .unwrap_or_default();
    let opt_deps = preset_opt
        .as_ref()
        .map(|p| p.optional_dependencies.clone())
        .unwrap_or_default();
    let needs_setup = preset_opt
        .as_ref()
        .is_some_and(|p| p.needs_pairing || !p.secret_hints.is_empty());

    let mut plugin_entry = serde_json::json!({
        "kind": kind,
        "transport": "stdio",
        "command": outcome.installed_path.display().to_string(),
        "args": args,
        "enabled": !needs_setup,
    });
    if !deps.is_empty() {
        plugin_entry["dependencies"] = serde_json::json!(deps);
    }
    if !opt_deps.is_empty() {
        plugin_entry["optional_dependencies"] = serde_json::json!(opt_deps);
    }
    let mut plugins_patch = serde_json::Map::new();
    plugins_patch.insert(plugin_id.clone(), plugin_entry);
    let patch = serde_json::json!({ "plugins": plugins_patch });
    monoharness_gateway::apply_config_patch_to_file(
        &paths.config_path,
        &paths.secrets_path,
        &patch,
    )
    .map_err(|e| e.to_string())?;

    Ok(serde_json::json!({
        "ok": true,
        "id": plugin_id,
        "installed_path": outcome.installed_path.display().to_string(),
        "provenance": outcome.provenance.as_str(),
        "integrity": outcome.integrity,
        "repo": outcome.repo_slug,
        "version": outcome.resolved_version,
        "enabled": !needs_setup,
        "needs_setup": needs_setup,
    }))
}

fn should_check_updates_at_startup() -> bool {
    if cfg!(test) {
        return false;
    }
    !std::env::var("MONOHARNESS_NO_UPDATE_CHECK")
        .ok()
        .is_some_and(|v| {
            let t = v.trim();
            t == "1" || t.eq_ignore_ascii_case("true")
        })
}

/// Parses GitHub `/releases/latest` JSON into `(tag_name, html_url)`.
pub fn parse_latest_release_json(raw: &str) -> Result<(String, String), String> {
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid release metadata JSON: {e}"))?;
    let tag_name = val
        .get("tag_name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "release metadata missing 'tag_name'".to_owned())?
        .to_owned();
    let html_url = val
        .get("html_url")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned();
    Ok((tag_name, html_url))
}

/// Compares a tag like `"v0.2.0"` against `current` (`"0.1.0"`).
#[must_use]
pub fn is_newer_version(latest_tag: &str, current: &str) -> bool {
    let parse = |s: &str| -> Option<(u64, u64, u64)> {
        let clean = s.trim().trim_start_matches('v');
        let clean = clean.split('-').next().unwrap_or(clean);
        let mut parts = clean.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next().unwrap_or("0").parse().ok()?;
        Some((major, minor, patch))
    };
    match (parse(latest_tag), parse(current)) {
        (Some(lat), Some(cur)) => lat > cur,
        _ => latest_tag.trim().trim_start_matches('v') != current.trim().trim_start_matches('v'),
    }
}

fn spawn_startup_update_check(tx: mpsc::UnboundedSender<RuntimeEvent>) {
    tokio::spawn(async move {
        let repo = std::env::var("MONO_GITHUB_REPO")
            .unwrap_or_else(|_| "AMQStudio/MonoHarness".to_owned());
        let url = std::env::var("MONO_UPDATE_CHECK_URL")
            .unwrap_or_else(|_| format!("https://api.github.com/repos/{repo}/releases/latest"));
        let res = tokio::time::timeout(Duration::from_secs(6), async move {
            let output = tokio::process::Command::new("curl")
                .args([
                    "-fsSL",
                    "--max-time",
                    "5",
                    "-H",
                    "Accept: application/vnd.github+json",
                    "-H",
                    "User-Agent: MonoHarness-TUI",
                    &url,
                ])
                .output()
                .await
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let body = String::from_utf8_lossy(&output.stdout);
            parse_latest_release_json(&body).ok()
        })
        .await;
        if let Ok(Some((version, url))) = res
            && is_newer_version(&version, env!("CARGO_PKG_VERSION"))
        {
            let _ = tx.send(RuntimeEvent::UpdateAvailable(crate::client::UpdateNotice {
                version,
                url,
            }));
        }
    });
}

fn sync_soul_plugins(state: &mut TuiAppState, plugins: &[monoharness_gateway::PluginInfo]) {
    let prev_ids: Vec<String> = state.plugins.iter().map(|p| p.id.clone()).collect();
    for pid in prev_ids {
        state.set_plugin_state(&pid, PluginUiState::Stopped);
    }
    for p in plugins {
        state.set_plugin_state(&p.id, plugin_info_state(p));
    }
}

/// Whether the selected soul entry in status shows queued/in-flight work.
fn soul_status_busy(status: &serde_json::Value, soul_id: Option<&str>) -> bool {
    let Some(id) = soul_id else {
        return false;
    };
    let entries = status.get("souls").and_then(|v| {
        v.as_array()
            .or_else(|| v.get("souls").and_then(serde_json::Value::as_array))
    });
    let Some(entry) = entries.and_then(|a| {
        a.iter()
            .find(|e| e.get("soul_id").and_then(serde_json::Value::as_str) == Some(id))
    }) else {
        return false;
    };
    entry
        .get("queue_depth")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
        > 0
        || entry
            .get("model_calls_in_flight")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            > 0
}

/// A runtime reply/approval/plugin event belongs to the chat only when its soul tag
/// matches the selection (untagged events count only for the default soul).
fn reply_soul_matches(state: &TuiAppState, soul_id: Option<&str>) -> bool {
    match (state.selected_soul_id.as_deref(), soul_id) {
        (None, _) => true,
        (Some(sel), Some(got)) => sel == got,
        (Some(_), None) => state.is_selected_soul_default(),
    }
}

/// Refetches every soul-scoped surface after a selection change.
async fn refresh_soul_scoped_data(
    state: &mut TuiAppState,
    client: &mut Option<Arc<dyn GatewayClient>>,
    follower: &mut LogFollower,
    tx: &mpsc::UnboundedSender<RuntimeEvent>,
) {
    let Some(c) = client.clone() else {
        return;
    };
    let soul = state.selected_soul_id.clone();
    if let Ok(st) = c.status().await {
        state.apply_status_soul_hint(&st);
    }
    state.gov.selected_soul_id = soul.clone();
    state.gov.soul_scoping_supported = state.soul_scoping_supported;
    if let Ok(cmds) = c.commands(soul.clone()).await {
        state.gateway_commands = cmds;
    }
    if let Ok(plugins) = c.plugins_list(soul.clone()).await {
        sync_soul_plugins(state, &plugins);
    }
    follower.set_seen(
        soul.as_deref(),
        c.events_since(soul.clone(), usize::MAX)
            .await
            .map_or(0, |p| p.total),
    );
    tokio::spawn(crate::settings_runtime::run_settings_action(
        crate::settings_runtime::SettingsAction::LoadConfigSnapshot {
            soul_id: soul.clone(),
        },
        Arc::clone(&c),
        tx.clone(),
    ));
    tokio::spawn(crate::settings_runtime::run_settings_action(
        crate::settings_runtime::SettingsAction::LoadRbacHints {
            soul_id: soul.clone(),
        },
        Arc::clone(&c),
        tx.clone(),
    ));
}

/// Catalog soul context: scoped mutations/reads only for a non-default soul;
/// default ctx keeps the legacy default-soul paths byte-identical.
fn catalog_soul_ctx(state: &TuiAppState) -> crate::catalog_ui::CatalogSoulCtx {
    if state.settings.open {
        return match &state.settings.scope {
            crate::settings::SettingsScope::Global => crate::catalog_ui::CatalogSoulCtx::default(),
            crate::settings::SettingsScope::Bot {
                soul_id,
                is_default,
                ..
            } => {
                if *is_default {
                    crate::catalog_ui::CatalogSoulCtx::default()
                } else {
                    crate::catalog_ui::CatalogSoulCtx {
                        soul_id: Some(soul_id.clone()),
                        expected_epoch: state
                            .souls
                            .iter()
                            .find(|s| s.soul_id == *soul_id)
                            .map(|s| s.epoch),
                        scoped_supported: state.soul_scoping_supported,
                    }
                }
            }
        };
    }
    if state.is_selected_soul_default() {
        return crate::catalog_ui::CatalogSoulCtx::default();
    }
    crate::catalog_ui::CatalogSoulCtx {
        soul_id: state.selected_soul_id.clone(),
        expected_epoch: state.selected_soul().map(|s| s.epoch),
        scoped_supported: state.soul_scoping_supported,
    }
}

pub(crate) async fn poll_new_gateway_events(
    client: &Arc<dyn GatewayClient>,
    state: &mut TuiAppState,
    follower: &mut LogFollower,
    active_turn_chat_id: &mut Option<String>,
) {
    let soul = state.selected_soul_id.clone();
    // Fail closed: without proven per-soul scoping, another soul's log must never
    // be polled as (or into) the selected soul's chat.
    if soul.is_some() && !state.is_selected_soul_default() && !state.soul_scoping_supported {
        return;
    }
    let from = follower.seen_for(soul.as_deref());
    let Ok(page) = client.events_since(soul.clone(), from).await else {
        return;
    };
    state.daily_tokens_used = page.budget_used;
    state.daily_token_budget = page.budget_limit.max(1);
    state.estimated_cost_usd = page.cost_usd;
    if page.events.is_empty() {
        follower.set_seen(soul.as_deref(), page.total);
        return;
    }
    let active_id = active_turn_chat_id
        .clone()
        .unwrap_or_else(|| state.chats.active_chat_id.clone());
    for ev in &page.events {
        follower.tracker.observe(ev);
        process_event(
            ev,
            state,
            &mut follower.resolved_approvals,
            active_turn_chat_id,
            &active_id,
        );
    }
    follower.set_seen(soul.as_deref(), page.total);
}

pub(crate) fn process_event(
    ev: &EventRecord,
    state: &mut TuiAppState,
    resolved_approvals: &mut BTreeSet<ActionId>,
    active_turn_chat_id: &mut Option<String>,
    active_id: &str,
) {
    let active_id = active_id.to_owned();
    if let Some(detail) = &ev.detail {
        match detail {
            EventDetail::Decision { outcome, trace, .. } => {
                if let Some(tr) = trace {
                    let line = format_decision_trace(tr);
                    state.last_decision_trace = Some(line.clone());
                    state.push_timeline_item(
                        &active_id,
                        ChatTimelineItem::BrainTrace { summary: line },
                    );
                }
                if *outcome == DecisionOutcome::Silent || *outcome == DecisionOutcome::DoorBlocked {
                    state.finish_busy();
                    *active_turn_chat_id = None;
                }
            }
            EventDetail::Action { capability_id, .. }
                if capability_id.as_str() != "chat.speak"
                    && capability_id.as_str() != CAPABILITY_APPROVAL_PROMPT =>
            {
                state.thinking_phase = format!("Running {}…", capability_id.as_str());
                state.push_timeline_item(
                    &active_id,
                    ChatTimelineItem::CapabilityStep {
                        capability: capability_id.as_str().to_owned(),
                        status: "running".to_owned(),
                        detail: String::new(),
                    },
                );
            }
            EventDetail::Receipt {
                capability_id,
                outcome,
                reason_code,
                detail: receipt_detail,
                ..
            } if capability_id.as_str() != "chat.speak"
                && capability_id.as_str() != CAPABILITY_APPROVAL_PROMPT =>
            {
                let detail_text = if matches!(
                    outcome,
                    monoharness_protocol::ReceiptOutcome::Refused
                        | monoharness_protocol::ReceiptOutcome::Failed
                ) {
                    match (reason_code, receipt_detail) {
                        (Some(code), Some(msg)) => format!("{code}: {msg}"),
                        (Some(code), None) => code.clone(),
                        (None, Some(msg)) => msg.clone(),
                        (None, None) => String::new(),
                    }
                } else {
                    String::new()
                };
                state.push_timeline_item(
                    &active_id,
                    ChatTimelineItem::CapabilityStep {
                        capability: capability_id.as_str().to_owned(),
                        status: format!("{outcome:?}").to_lowercase(),
                        detail: detail_text,
                    },
                );
            }
            EventDetail::Failure { detail, .. }
                if detail == monoharness_gateway::CANCELLED_BY_OWNER =>
            {
                // The owner's own interrupt: the cancel result already ended the turn and
                // showed "Interrupted."; this recorded failure must not end a later turn.
            }
            EventDetail::Failure {
                component, detail, ..
            } => {
                state.finish_busy();
                state.conv_mark_turn_error();
                *active_turn_chat_id = None;
                let text = crate::catalog_ui::provider_failure_notice(component, detail)
                    .unwrap_or_else(|| format!("[{component}] {detail}"));
                state.push_timeline_item(
                    &active_id,
                    ChatTimelineItem::SystemNotice {
                        text,
                        is_error: true,
                    },
                );
            }
            _ => {}
        }
    }
    if let Some(EventDetail::DoorVerdict { rule, verdict, .. }) = &ev.detail
        && ev.kind == EventKind::DoorVerdict
    {
        // A draft shown for this turn is replaced by the verdict (held or denied).
        state.conv_on_valve_verdict(rule, verdict);
    }
    if ev.kind == EventKind::DoorVerdict
        && let Ok(rec) = serde_json::from_slice::<ApprovalLogRecord>(ev.payload.as_bytes())
    {
        match rec {
            ApprovalLogRecord::Held { pending, .. } => {
                if !resolved_approvals.contains(&pending.action_id) {
                    state.conv_on_approval(pending.capability_id.as_str());
                    let show_card = state.selected_soul_id.is_none()
                        || state.is_selected_soul_default()
                        || state.soul_scoping_supported;
                    if show_card {
                        state.pending_approval = Some(PendingApprovalCard {
                            action_id: pending.action_id,
                            h_act: pending.h_act,
                            state_epoch: pending.state_epoch,
                            capability_id: pending.capability_id.as_str().to_owned(),
                            summary: pending.reason.unwrap_or_else(|| {
                                format!(
                                    "Place(s): {}",
                                    pending
                                        .places
                                        .iter()
                                        .map(PlaceId::as_str)
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                )
                            }),
                            selected_approve: true,
                            soul_id: None,
                            operation: None,
                            target_soul_id: None,
                        });
                    }
                    state.finish_busy();
                }
            }
            ApprovalLogRecord::Resolved { action_id, .. } => {
                resolved_approvals.insert(action_id.clone());
                if state
                    .pending_approval
                    .as_ref()
                    .is_some_and(|c| c.action_id == action_id && c.capability_id == "soul.manage")
                {
                    state.last_resolved_soul_approval = Some(action_id.as_str().to_owned());
                }
                if state
                    .pending_approval
                    .as_ref()
                    .is_some_and(|c| c.action_id == action_id)
                {
                    state.pending_approval = None;
                }
            }
            ApprovalLogRecord::GrantConsumed { .. } => {}
        }
    }
}

fn format_decision_trace(trace: &DecisionTrace) -> String {
    let outcome = match trace.outcome {
        DecisionOutcome::Go => "Go",
        DecisionOutcome::Silent => "Silent",
        DecisionOutcome::Note => "Note",
        DecisionOutcome::DoorBlocked => "DoorBlocked",
        DecisionOutcome::Processed => "Processed",
    };
    format!(
        "[brain: {outcome} | reason={:?} | p_go={:.2} | draw={:.2}]",
        trace.reason, trace.probability, trace.draw
    )
}

/// Hosts the gateway when this process wins the data-dir lock, otherwise attaches to the holder.
pub(crate) async fn boot_gateway(
    loaded: &LoadedGatewayEnv,
    options: &TuiLaunchOptions,
    provider_override: Option<Arc<dyn ModelProvider>>,
    tx: mpsc::UnboundedSender<RuntimeEvent>,
) -> Result<Arc<dyn GatewayClient>, String> {
    let owner_actor = owner_actor_from_cfg(Some(&loaded.config));
    let approval_secrets =
        load_approval_secrets(Some(&loaded.paths.secrets_path), |k| std::env::var(k).ok())
            .map_err(|e| e.to_string())?;
    let mac_key = resolve_approval_mac_key(&approval_secrets);

    let store_dir = options
        .data_dir
        .clone()
        .or_else(|| loaded.config.data_dir.clone())
        .unwrap_or_else(|| loaded.paths.data_dir.clone());

    match acquire_data_dir_lock(&store_dir) {
        Ok(lock) => {
            let client = host_gateway(
                loaded,
                options,
                provider_override,
                tx,
                lock,
                store_dir,
                owner_actor,
                mac_key,
            )
            .await?;
            Ok(Arc::new(client))
        }
        Err(LockError::Held(held)) => {
            let who = held
                .pid
                .map_or_else(|| "another process".to_owned(), |p| format!("pid {p}"));
            let client =
                SocketClient::connect(&store_dir, owner_actor, mac_key, &loaded.secrets, tx)
                    .await
                    .map_err(|e| {
                        format!(
                            "data dir '{}' is hosted by {who} but attaching failed: {e}",
                            store_dir.display()
                        )
                    })?;
            Ok(Arc::new(client))
        }
        Err(other) => Err(format!("failed to take the data-dir lock: {other}")),
    }
}

#[allow(clippy::too_many_arguments)]
async fn host_gateway(
    loaded: &LoadedGatewayEnv,
    _options: &TuiLaunchOptions,
    provider_override: Option<Arc<dyn ModelProvider>>,
    tx: mpsc::UnboundedSender<RuntimeEvent>,
    lock: monoharness_gateway::DataDirLock,
    store_dir: PathBuf,
    owner_actor: ActorId,
    mac_key: [u8; 32],
) -> Result<InProcessClient, String> {
    let valve_cfg = build_valve_config(&loaded.config);
    let snapshot = build_valve_snapshot(&loaded.config, &owner_actor, SystemClock::new().now());

    let mut valve =
        tokio::task::spawn_blocking(move || Valve::with_default_policies(valve_cfg, snapshot))
            .await
            .map_err(|e| format!("valve task failed: {e}"))?
            .map_err(|e| format!("valve verification failed: {e}"))?;
    valve.set_approval_attestation_key(mac_key);

    let dynamic_actors = Arc::new(Mutex::new(BTreeSet::new()));
    let door_controller = TuiDoorController {
        inner: ValveDoorController::new(valve),
        dynamic_actors: Arc::clone(&dynamic_actors),
    };

    let mut cfg = loaded.config.clone();
    cfg.data_dir = Some(store_dir.clone());

    let embed_sidecar = if provider_override.is_none() {
        maybe_start_embed_sidecar(&mut cfg)?
    } else {
        None
    };

    let clock = Arc::new(SystemClock::new());
    let diagnostics = DiagnosticSink::new(&loaded.secrets);
    let attachments = monoharness_gateway::open_attachment_seam(
        &store_dir,
        Some(&loaded.paths.secrets_path),
        clock.clone(),
    )
    .map_err(|e| format!("attachment store startup failed: {e}"))?;
    let runtime = GatewayRuntime::start_segmented_with_configured_core(
        cfg.clone(),
        &loaded.secrets,
        store_dir.clone(),
        door_controller,
        GatewayOptions {
            clock: clock.clone(),
            provider: provider_override,
            diagnostics,
            cues: CueRecorder::new(),
            seams: GatewaySeams {
                attachments: Some(attachments),
                ..GatewaySeams::default()
            },
            plugin_secrets_path: Some(loaded.paths.secrets_path.clone()),
            plugin_config_dir: loaded
                .paths
                .config_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .or_else(|| Some(PathBuf::from("."))),
        },
    )
    .await
    .map_err(|e| format!("gateway startup failed: {e}"))?;

    let handle = runtime.handle();
    let clock_dyn: Arc<dyn Clock> = clock.clone();
    let runlog = RunLog::new(
        Arc::clone(&clock_dyn),
        handle.diagnostics().clone(),
        Some(store_dir.join("logs").join("tui.log")),
    );
    runlog.attach_diagnostics(handle.diagnostics());
    let supervisor = PluginSupervisor::new(
        handle.clone(),
        PluginEnvContext {
            config_dir: Some(crate::config::config_dir_from_path(
                &loaded.paths.config_path,
            )),
            data_dir: Some(store_dir.clone()),
            plugin_env: load_plugin_env_secrets(&loaded.paths.secrets_path).unwrap_or_default(),
            rbac_enabled: cfg.rbac.is_some(),
        },
        clock_dyn,
        runlog.clone(),
        RestartPolicy::default(),
        cfg.effective_plugins(),
    );
    let owner = Arc::new(GatewayOwner::new(OwnerParams {
        handle: handle.clone(),
        supervisor,
        runlog: runlog.clone(),
        mode: OwnerMode::Tui,
        config: cfg,
        config_path: loaded.paths.config_path.clone(),
        secrets_path: loaded.paths.secrets_path.clone(),
        data_dir: store_dir.clone(),
        owner_actor: owner_actor.clone(),
    }));
    // This TUI also serves the admin socket so another TUI can attach to it.
    let admin = match AdminServer::start(&lock, &store_dir, Arc::clone(&owner)).await {
        Ok(a) => Some(a),
        Err(e) => {
            runlog.warn("gateway", &format!("admin socket not served: {e}"));
            None
        }
    };

    let client = InProcessClient::new(
        InProcessParts {
            owner: Arc::clone(&owner),
            runtime,
            lock,
            admin,
            owner_actor,
            mac_key,
            clock,
            dynamic_actors,
            embed_sidecar,
        },
        tx,
    )
    .await?;

    // Enabled plugins start now (dependency order, crash backoff); states arrive as events.
    let supervisor = owner.supervisor().clone();
    tokio::spawn(async move { supervisor.start_enabled().await });
    Ok(client)
}

fn owner_actor_from_cfg(cfg: Option<&GatewayConfig>) -> ActorId {
    cfg.and_then(|c| c.persons.iter().find(|p| p.is_owner))
        .map(|p| p.actor_id.clone())
        .unwrap_or_else(|| ActorId::new("per_owner"))
}

pub(crate) fn build_tui_percept(
    state: &TuiAppState,
    owner_actor: &ActorId,
    text: &str,
    attachments: &[PendingAttachment],
    now: Time,
) -> Percept {
    let actor = if state.lab_mode {
        state.lab_session.current_actor.clone()
    } else {
        owner_actor.clone()
    };
    let soul_actor = ActorId::new(state.selected_soul_actor());
    let audience = if state.lab_mode && state.lab_session.is_group {
        Audience::new(
            state
                .lab_session
                .audience
                .members
                .iter()
                .map(|a| {
                    if a.as_str() == "soul" {
                        soul_actor.clone()
                    } else {
                        a.clone()
                    }
                })
                .collect::<Vec<_>>(),
        )
    } else {
        Audience::new([actor.clone(), soul_actor.clone()])
    };
    let taint = if &actor == owner_actor {
        Taint::Trusted
    } else {
        Taint::Untrusted
    };
    let (expanded_text, attachment_handles) = build_percept_payload_and_attachments(
        text,
        attachments,
        &state.paths.config_path,
        &state.paths.data_dir,
        actor.as_str(),
        state.is_workspace_plugin_active(),
        now,
    );
    let lower = expanded_text.to_ascii_lowercase();
    let soul_display_lower = format!("@{}", state.selected_soul_display().to_ascii_lowercase());
    let mentions_soul = lower.contains("@mono")
        || lower.contains("@soul")
        || lower.contains(&soul_display_lower)
        || lower.contains(&format!("@{}", state.selected_soul_actor()));
    let (addressees, named) = if state.lab_mode && state.lab_session.is_group {
        if mentions_soul {
            (vec![soul_actor.clone()], vec![soul_actor.clone()])
        } else {
            (Vec::new(), Vec::new())
        }
    } else {
        (vec![soul_actor.clone()], Vec::new())
    };

    Percept {
        protocol_version: CURRENT_PROTOCOL_VERSION,
        timestamp_ms: now,
        actor: actor.clone(),
        place: PlaceId::new("cli:terminal"),
        audience,
        origin_actor: Some(OriginActor::new(actor)),
        taint,
        payload: OpaquePayload::from_bytes(expanded_text.as_bytes()),
        addressees,
        named,
        orient: Vec::new(),
        reply_to: None,
        correlation_id: None,
        channel: Some(ChannelId::new(state.chats.active_chat().place_id.as_str())),
        delta_obs: None,
        channel_prediction: None,
        length: Some(expanded_text.len() as u64),
        negative_flag: None,
        repair: None,
        continued_attention: None,
        f_modal: None,
        embeddings: Vec::new(),
        attachments: attachment_handles,
        dialogue_act_gap: None,
        peer_expertise_margin: None,
    }
}

fn run_interactive_pair_subprocess(
    guard: &mut TerminalGuard,
    paths: &ResolvedPaths,
    cfg: &GatewayConfig,
    plugin_id: &str,
) -> Result<u8, String> {
    let configured = cfg
        .effective_plugins()
        .into_iter()
        .find(|p| p.id == plugin_id);
    let binary = if let Some(p) = configured {
        match p.transport {
            BodyTransportConfig::Stdio { command, .. } => command,
            BodyTransportConfig::UnixSocket { path } => {
                return Err(format!(
                    "plugin '{plugin_id}' uses unix_socket ({}) and has no pair binary",
                    path.display()
                ));
            }
        }
    } else if let Some(preset) = find_plugin_preset(plugin_id) {
        discover_builtin_binary(&preset)
            .ok_or_else(|| format!("binary '{}' for '{plugin_id}' not found", preset.binary))?
            .display()
            .to_string()
    } else {
        return Err(format!("plugin '{plugin_id}' not configured or built-in"));
    };

    let cfg_dir = crate::config::config_dir_from_path(&paths.config_path);
    let plugin_config = cfg_dir.join("plugins").join(format!("{plugin_id}.toml"));
    let state_dir = paths.data_dir.join("plugins").join(plugin_id);
    std::fs::create_dir_all(&state_dir)
        .map_err(|e| format!("failed to create plugin state dir: {e}"))?;
    let db_path = state_dir.join("session.db");
    let plugin_env = load_plugin_env_secrets(&paths.secrets_path).unwrap_or_default();

    guard.suspend_for_subprocess();

    let mut cmd = StdCommand::new(&binary);
    cmd.arg("pair").arg("--db").arg(&db_path);
    cmd.env("MONOHARNESS_PLUGIN_CONFIG", &plugin_config);
    cmd.env("MONOHARNESS_PLUGIN_STATE_DIR", &state_dir);
    cmd.env("MONOHARNESS_BODY_STATE_DIR", &state_dir);
    for (k, secret) in &plugin_env {
        let v = secret.expose();
        if !v.is_empty() && std::env::var_os(k).is_none() {
            cmd.env(k, v);
        }
    }
    cmd.stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    let res = cmd
        .status()
        .map_err(|e| format!("failed to launch '{binary}': {e}"));

    let resume_res = guard.resume_after_subprocess();
    let status = res?;
    resume_res?;

    Ok(match status.code() {
        Some(c) => u8::try_from(c.clamp(0, 255)).unwrap_or(1),
        None => 1,
    })
}

fn maybe_start_embed_sidecar(cfg: &mut GatewayConfig) -> Result<Option<LocalEmbedSidecar>, String> {
    if cfg.embed.backend != EmbedBackendKind::EmbeddingGemma2Http {
        return Ok(None);
    }
    if cfg
        .embed
        .endpoint_url
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || std::env::var("MONOHARNESS_EMBED_ENDPOINT").is_ok_and(|s| !s.trim().is_empty())
    {
        return Ok(None);
    }

    let ws_root = find_workspace_root_for_tui();
    let script = ws_root.join("lab/adapters/eval_helpers/embeddinggemma2_sidecar.py");
    let model_dir = cfg
        .embed
        .model_path
        .clone()
        .unwrap_or_else(|| ws_root.join("lab/datasets/embedder_models/embeddinggemma-2"));
    if !script.is_file() || !model_dir.is_dir() {
        return Ok(None);
    }
    cfg.embed.model_path = Some(model_dir.clone());
    let sidecar = LocalEmbedSidecar::start(&script, &model_dir, &ws_root)?;
    cfg.embed.endpoint_url = Some(sidecar.url().to_owned());
    Ok(Some(sidecar))
}

fn find_workspace_root_for_tui() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    if manifest
        .join("lab/adapters/eval_helpers/embeddinggemma2_sidecar.py")
        .is_file()
    {
        return manifest;
    }
    std::env::current_dir().unwrap_or(manifest)
}

struct TuiDoorController {
    inner: ValveDoorController,
    dynamic_actors: Arc<Mutex<BTreeSet<ActorId>>>,
}

impl TuiDoorController {
    fn sync_dynamic_actors(&mut self) {
        let guard = self.dynamic_actors.lock().expect("dynamic actors lock");
        let known = &mut self.inner.valve_mut().snapshot_mut().known_actors;
        for actor in guard.iter() {
            known.insert(actor.clone());
        }
    }
}

impl Doors for TuiDoorController {
    fn observe_item_audiences(
        &mut self,
        items: &[(
            monoharness_protocol::EventId,
            monoharness_protocol::Audience,
        )],
    ) {
        self.inner.observe_item_audiences(items);
    }

    fn inbound(&mut self, percept: &mut Percept) -> DoorDecision {
        self.sync_dynamic_actors();
        self.inner.inbound(percept)
    }

    fn context(&mut self, plan: &mut ContextPlan) -> DoorDecision {
        self.sync_dynamic_actors();
        self.inner.context(plan)
    }

    fn action(&mut self, action: &mut Action) -> DoorDecision {
        self.inner.action(action)
    }
}

impl DoorController for TuiDoorController {
    fn reload_valve(&mut self, config: &GatewayConfig) -> bool {
        self.inner.reload_valve(config)
    }

    fn sync_runtime_state(
        &mut self,
        log_seq: LogSeq,
        now: Time,
        daily_tokens_used: u64,
        capabilities: &[CapabilityDescriptor],
    ) {
        self.inner
            .sync_runtime_state(log_seq, now, daily_tokens_used, capabilities);
    }

    fn sync_state_epoch(&mut self, state_epoch: u64) {
        self.inner.sync_state_epoch(state_epoch);
    }

    fn replay_from_store_events(&mut self, events: &[EventRecord]) {
        self.inner.replay_from_store_events(events);
    }

    fn sync_item_audiences(&mut self, events: &[EventRecord]) {
        self.inner.sync_item_audiences(events);
    }

    fn resolve_approval(
        &mut self,
        params: &ApprovalResolveParams,
    ) -> Option<Result<monoharness_protocol::ApprovalResolveResult, Waist2Error>> {
        self.inner.resolve_approval(params)
    }

    fn record_in_band_rejection_audit(&mut self, params: &ApprovalResolveParams, detail: &str) {
        self.inner.record_in_band_rejection_audit(params, detail);
    }

    fn take_pending_approval_events(&mut self) -> Vec<EventRecord> {
        self.inner.take_pending_approval_events()
    }

    fn take_approved_action(&mut self, action_id: &ActionId) -> Option<Action> {
        self.inner.take_approved_action(action_id)
    }

    fn take_pending_denial_receipt(&mut self, action_id: &ActionId) -> Option<Receipt> {
        self.inner.take_pending_denial_receipt(action_id)
    }
}

/// Resolves config, secrets, and data paths cleanly for tests/callers.
pub fn resolve_tui_paths(config_path: Option<&Path>) -> Result<ResolvedPaths, String> {
    resolve_paths(config_path).map_err(|e| e.to_string())
}

/// Ensures built-in plugin presets count matches catalog.
#[must_use]
pub fn builtin_plugin_count() -> usize {
    all_plugin_presets().len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::LocalChatStore;
    use monoharness_reason::{ScriptedModelProvider, ScriptedReply};
    use serde_json::json;

    fn target_tmp() -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tui-unit-tests");
        std::fs::create_dir_all(&base).expect("mkdir target tmp");
        tempfile::TempDir::new_in(base).expect("tempdir on disk")
    }

    fn speak_reply(text: &str) -> String {
        json!({
            "protocol_version": { "major": 1, "minor": 0 },
            "acts": [
                {
                    "act": "think", "thought": "answer the owner", "motivation": 4,
                    "confidence_0_20": 18, "used_ids": [], "importance": 0.6,
                    "basis": "observed", "value": null, "cost": null, "domain": null
                },
                {
                    "act": "act", "capability_id": "chat.speak", "places": ["cli:terminal"],
                    "people": ["per_owner"], "payload": text.as_bytes(), "motivation": 4,
                    "confidence_0_20": 18, "used_ids": [], "expected": null, "domain": null
                }
            ]
        })
        .to_string()
    }

    /// A migrated start shows one notice naming the new provider and the backups; a start with
    /// nothing migrated shows none.
    #[test]
    fn migration_notice_is_announced_once() {
        let dir = target_tmp();
        let paths = ResolvedPaths {
            config_path: dir.path().join("monoharness.toml"),
            secrets_path: dir.path().join("secrets.toml"),
            data_dir: dir.path().join("data"),
        };
        let mut loaded = LoadedGatewayEnv {
            config: GatewayConfig::default(),
            secrets: ProviderSecrets::default(),
            paths: paths.clone(),
            created_default: false,
            migration: Some(monoharness_gateway::LegacyMigration {
                provider: "opencode-go".to_owned(),
                created_custom: false,
                key_moved: true,
            }),
        };
        let new_state = |loaded: &LoadedGatewayEnv| {
            TuiAppState::new(
                paths.clone(),
                loaded.config.clone(),
                TuiPreferences::default(),
                crate::config::LocalChatStore::default(),
                SecretsUiSummary::default(),
                ActorId::new("per_owner"),
            )
        };
        let notices = |state: &TuiAppState| -> Vec<String> {
            state
                .timelines
                .values()
                .flatten()
                .filter_map(|i| match i {
                    ChatTimelineItem::SystemNotice { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect()
        };
        let mut first = new_state(&loaded);
        announce_migration(&mut first, &loaded);
        let shown = notices(&first);
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(
            shown[0].contains("opencode-go") && shown[0].contains("monoharness.toml.bak"),
            "{}",
            shown[0]
        );

        loaded.migration = None; // the next start: nothing left to migrate
        let mut second = new_state(&loaded);
        announce_migration(&mut second, &loaded);
        assert!(notices(&second).is_empty());
    }

    /// Two real turns through a hosted gateway: each reply's `chat.speak` action maps back to the
    /// turn that submitted it, so a late reply cannot be taken for the next turn's reply.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn chat_speak_actions_map_back_to_their_submitting_turn() {
        let dir = target_tmp();
        let cfg_dir = dir.path().join("config");
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let mut config = GatewayConfig::default();
        config.model.provider = monoharness_gateway::ModelProviderKind::Scripted;
        config.runtime.model_timeout_ms = 20_000;
        let paths = ResolvedPaths {
            config_path: cfg_dir.join("monoharness.toml"),
            secrets_path: cfg_dir.join("secrets.toml"),
            data_dir: data_dir.clone(),
        };
        let loaded = LoadedGatewayEnv {
            config: config.clone(),
            secrets: ProviderSecrets::default(),
            paths: paths.clone(),
            created_default: false,
            migration: None,
        };
        let mut provider = ScriptedModelProvider::new();
        provider.set_fallback(ScriptedReply::text(speak_reply("pong")));
        let options = TuiLaunchOptions {
            data_dir: Some(data_dir),
            ..TuiLaunchOptions::default()
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let client = boot_gateway(&loaded, &options, Some(Arc::new(provider)), tx)
            .await
            .expect("host gateway");
        assert_eq!(client.kind(), ClientKind::Hosting);

        let mut state = TuiAppState::new(
            paths,
            config,
            TuiPreferences::default(),
            LocalChatStore::default(),
            SecretsUiSummary::default(),
            client.owner_actor(),
        );
        let mut follower = LogFollower::default();
        let mut active = None;
        let mut seen: Vec<(u64, String)> = Vec::new();
        for text in ["ping one", "ping two"] {
            state.finish_busy();
            let chat_id = state.chats.active_chat_id.clone();
            let turn = state.turn.begin(&chat_id);
            let mut percept =
                build_tui_percept(&state, &client.owner_actor(), text, &[], client.now());
            percept.correlation_id = Some(CorrelationId::new(format!(
                "{TURN_CORRELATION_PREFIX}{turn}"
            )));
            client
                .submit_turn(percept, None)
                .await
                .expect("submit turn");
            let action_id = loop {
                let ev = tokio::time::timeout(Duration::from_secs(20), rx.recv())
                    .await
                    .expect("reply in time")
                    .expect("channel open");
                if let RuntimeEvent::AssistantReply {
                    action_id: Some(a), ..
                } = ev
                {
                    break a;
                }
            };
            poll_new_gateway_events(&client, &mut state, &mut follower, &mut active).await;
            seen.push((turn, action_id));
        }
        for (turn, action_id) in &seen {
            assert_eq!(
                follower.tracker.turn_of_action(action_id),
                Some(*turn),
                "action {action_id} must map to turn {turn}"
            );
        }
        assert_ne!(seen[0].1, seen[1].1);
        client.shutdown().await;
    }

    /// The same call through `SocketClient` (attached) and `InProcessClient` (hosting) answers
    /// alike: the TUI code cannot tell the implementations apart.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn socket_client_status_matches_the_in_process_client() {
        let dir = target_tmp();
        let cfg_dir = dir.path().join("config");
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let mut config = GatewayConfig::default();
        config.model.provider = monoharness_gateway::ModelProviderKind::Scripted;
        let paths = ResolvedPaths {
            config_path: cfg_dir.join("monoharness.toml"),
            secrets_path: cfg_dir.join("secrets.toml"),
            data_dir: data_dir.clone(),
        };
        let loaded = LoadedGatewayEnv {
            config,
            secrets: ProviderSecrets::default(),
            paths,
            created_default: false,
            migration: None,
        };
        let options = TuiLaunchOptions {
            data_dir: Some(data_dir.clone()),
            ..TuiLaunchOptions::default()
        };
        let provider: Arc<dyn ModelProvider> = Arc::new(ScriptedModelProvider::new());
        let (tx_host, _rx_host) = mpsc::unbounded_channel();
        let host = boot_gateway(&loaded, &options, Some(Arc::clone(&provider)), tx_host)
            .await
            .expect("host");
        assert_eq!(host.kind(), ClientKind::Hosting);

        // A second boot on the same data dir cannot take the lock and attaches instead.
        let (tx_att, _rx_att) = mpsc::unbounded_channel();
        let attached = boot_gateway(&loaded, &options, Some(provider), tx_att)
            .await
            .expect("attach");
        assert_eq!(attached.kind(), ClientKind::Attached);

        let local = host.status().await.expect("in-process status");
        let remote = attached.status().await.expect("socket status");
        assert_eq!(local, remote);
        assert_eq!(
            remote["owner"]["pid"],
            serde_json::json!(std::process::id())
        );
        assert_eq!(remote["owner"]["mode"], serde_json::json!("tui"));
        assert_eq!(
            host.plugins_list(None).await.unwrap(),
            attached.plugins_list(None).await.unwrap()
        );
        assert_eq!(
            host.commands(None).await.unwrap(),
            attached.commands(None).await.unwrap()
        );
        attached.shutdown().await;
        host.shutdown().await;
    }

    /// Souls CRUD, error codes and the delegation ledger answer identically through
    /// the in-process and socket clients (the TUI cannot tell transports apart).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn souls_and_delegations_match_between_host_and_attached() {
        use crate::client::{
            CreateSoulParams, DeleteSoulParams, SubmitDelegationParams, UpdateSoulParams,
        };
        let dir = target_tmp();
        let cfg_dir = dir.path().join("config");
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let mut config = GatewayConfig::default();
        config.model.provider = monoharness_gateway::ModelProviderKind::Scripted;
        let paths = ResolvedPaths {
            config_path: cfg_dir.join("monoharness.toml"),
            secrets_path: cfg_dir.join("secrets.toml"),
            data_dir: data_dir.clone(),
        };
        let loaded = LoadedGatewayEnv {
            config,
            secrets: ProviderSecrets::default(),
            paths,
            created_default: false,
            migration: None,
        };
        let options = TuiLaunchOptions {
            data_dir: Some(data_dir.clone()),
            ..TuiLaunchOptions::default()
        };
        let provider: Arc<dyn ModelProvider> = Arc::new(ScriptedModelProvider::new());
        let (tx_host, _rx_host) = mpsc::unbounded_channel();
        let host = boot_gateway(&loaded, &options, Some(Arc::clone(&provider)), tx_host)
            .await
            .expect("host");
        let (tx_att, _rx_att) = mpsc::unbounded_channel();
        let attached = boot_gateway(&loaded, &options, Some(provider), tx_att)
            .await
            .expect("attach");

        let host_list = host.souls_list().await.expect("host souls");
        let att_list = attached.souls_list().await.expect("attached souls");
        assert_eq!(host_list, att_list);
        assert_eq!(host_list.default_soul_id, "soul");

        let created = attached
            .souls_create(CreateSoulParams {
                display_name: "Parity".to_owned(),
                soul_id: Some("parity-1".to_owned()),
                config_patch: None,
                idempotency_key: "parity-create-1".to_owned(),
                grant_id: None,
                approval_id: None,
            })
            .await
            .expect("create via attached");
        assert_eq!(created.soul_id, "parity-1");
        assert_eq!(created.epoch, 1);
        let replay = host
            .souls_create(CreateSoulParams {
                display_name: "Parity".to_owned(),
                soul_id: Some("parity-1".to_owned()),
                config_patch: None,
                idempotency_key: "parity-create-1".to_owned(),
                grant_id: None,
                approval_id: None,
            })
            .await
            .expect("idempotent replay via host");
        assert_eq!(replay.soul_id, "parity-1");
        let after = host.souls_list().await.expect("host list after create");
        assert_eq!(
            after
                .souls
                .iter()
                .filter(|s| s.soul_id == "parity-1")
                .count(),
            1
        );

        let updated = attached
            .souls_update(UpdateSoulParams {
                soul_id: "parity-1".to_owned(),
                display_name: Some("Parity2".to_owned()),
                config_patch: None,
                expected_epoch: 1,
                idempotency_key: "parity-upd-1".to_owned(),
                grant_id: None,
                approval_id: None,
            })
            .await
            .expect("epoch-checked update");
        assert_eq!(updated.epoch, 2);
        let stale = host
            .souls_update(UpdateSoulParams {
                soul_id: "parity-1".to_owned(),
                display_name: None,
                config_patch: None,
                expected_epoch: 1,
                idempotency_key: "parity-upd-2".to_owned(),
                grant_id: None,
                approval_id: None,
            })
            .await
            .unwrap_err();
        assert_eq!(stale.code, -32015);

        let del_default = DeleteSoulParams {
            soul_id: "soul".to_owned(),
            expected_epoch: 1,
            grant_id: None,
            approval_id: None,
        };
        assert_eq!(
            host.souls_delete(del_default.clone())
                .await
                .unwrap_err()
                .code,
            -32014
        );
        assert_eq!(
            attached.souls_delete(del_default).await.unwrap_err().code,
            -32014
        );
        assert_eq!(
            host.souls_get("nope".to_owned()).await.unwrap_err().code,
            -32010
        );
        assert_eq!(
            attached
                .souls_get("nope".to_owned())
                .await
                .unwrap_err()
                .code,
            -32010
        );

        let task = attached
            .delegations_submit(SubmitDelegationParams {
                sender_soul_id: "parity-1".to_owned(),
                target_soul_id: "soul".to_owned(),
                text: "hello mono".to_owned(),
                idempotency_key: "parity-del-1".to_owned(),
                grant_id: None,
                approval_id: None,
                reply_to_task_id: None,
            })
            .await
            .expect("delegation submit");
        assert!(task.task_id.starts_with("task-"), "{}", task.task_id);
        let listed = host
            .delegations_list(Some("parity-1".to_owned()), 50)
            .await
            .expect("host delegation list");
        assert!(listed.iter().any(|t| t.task_id == task.task_id));
        let cancelled = host
            .delegations_cancel(task.task_id.clone())
            .await
            .expect("delegation cancel");
        assert!(
            cancelled.state == "cancelled" || cancelled.cancel_requested,
            "{cancelled:?}"
        );

        let got = attached
            .souls_get("parity-1".to_owned())
            .await
            .expect("get created");
        host.souls_delete(DeleteSoulParams {
            soul_id: "parity-1".to_owned(),
            expected_epoch: got.epoch,
            grant_id: None,
            approval_id: None,
        })
        .await
        .expect("delete created soul");

        attached.shutdown().await;
        host.shutdown().await;
    }
}
