//! Full interactive TUI application state, slash commands, mouse & keyboard reducers.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use monoharness_gateway::{
    CommandSpec, ConfigSchema, GatewayConfig, PluginConfig, PluginPreset, PluginTier,
    ResolvedPaths, RunLogLevel,
};
use monoharness_protocol::{ActionId, ActorId, Audience, HAct, PlaceId};
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthChar;

use crate::attachments::{
    FileAttachmentOutcome, PasteItem, PendingAttachment, PendingAttachmentKind,
    classify_paste_input, import_host_file_to_workspace, inspect_file_for_attachment,
};

use crate::config::{
    LocalChatStore, SidebarMode, StoredChatMessagePreview, TuiPreferences, config_dir_from_path,
    discover_builtin_binary, list_secret_keys,
};
use crate::core::hitmap::{HitMap, HitTarget, ScrollId};
use crate::core::input::{PasteCollapseStore, PasteTarget, TextInput, sanitize_paste};
use crate::core::overlay::{OverlayEntry, OverlayId, OverlayStack, is_key_press};
use crate::core::viewport::{is_horizontal_scroll, offset_from_scrollbar_y};
use crate::settings::{
    PluginUiEntry, PluginUiState, SecretsUiSummary, SettingsModalState, SettingsTab,
    SetupWizardState, WizardStep,
};
use crate::theme::ThemePreset;
use crate::turn::{NO_REPLY_NOTICE, QueuedMessage, TurnState};

/// A single item rendered inside a chat timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatTimelineItem {
    UserMessage {
        sender: String,
        text: String,
        timestamp_ms: u64,
        is_group: bool,
    },
    AssistantMessage {
        text: String,
        duration_ms: Option<u64>,
        timestamp_ms: u64,
    },
    CapabilityStep {
        capability: String,
        status: String,
        detail: String,
    },
    SystemNotice {
        text: String,
        is_error: bool,
    },
    BrainTrace {
        summary: String,
    },
}

/// Generic inline Valve `PendingApproval` card rendered in the chat viewport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApprovalCard {
    pub action_id: ActionId,
    pub h_act: HAct,
    pub state_epoch: u64,
    pub capability_id: String,
    pub summary: String,
    pub selected_approve: bool,
    /// Owning soul for soul.manage approvals (None on legacy/default holds).
    pub soul_id: Option<String>,
    pub operation: Option<String>,
    pub target_soul_id: Option<String>,
}

/// Slash command entry shown in the 2-column `/` autocomplete dropdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashCommandItem {
    pub name: String,
    pub usage: String,
    pub description: String,
    pub current_value: Option<String>,
    pub icon: &'static str,
    pub lab_only: bool,
    pub from_plugin: Option<String>,
}

/// Multi-line composer state with sent-message history and staged attachments.
#[derive(Debug, Clone)]
pub struct ComposerState {
    pub text: String,
    pub cursor: usize,
    pub history: Vec<String>,
    pub history_idx: Option<usize>,
    pub pending_attachments: Vec<PendingAttachment>,
    pub next_attachment_id: usize,
    pub paste_collapse: PasteCollapseStore,
}

impl Default for ComposerState {
    fn default() -> Self {
        Self {
            text: String::new(),
            cursor: 0,
            history: Vec::new(),
            history_idx: None,
            pending_attachments: Vec::new(),
            next_attachment_id: 1,
            paste_collapse: PasteCollapseStore::default(),
        }
    }
}

impl ComposerState {
    /// Inserts a character at the byte cursor.
    pub fn insert_char(&mut self, ch: char) {
        let ch = if ch == '\t' { ' ' } else { ch };
        if ch.is_control() && ch != '\n' {
            return;
        }
        let idx = self.cursor.min(self.text.len());
        self.text.insert(idx, ch);
        self.cursor = idx + ch.len_utf8();
    }

    /// Inserts a string slice at the byte cursor.
    pub fn insert_str(&mut self, s: &str) {
        let s = crate::width::sanitize(s, true);
        let s = s.as_str();
        if s.is_empty() {
            return;
        }
        let mut idx = self.cursor.min(self.text.len());
        while idx > 0 && !self.text.is_char_boundary(idx) {
            idx -= 1;
        }
        self.text.insert_str(idx, s);
        self.cursor = idx + s.len();
    }

    /// Assigns a monotonic draft ID, inserts the inline token (`📷 #1`, etc.),
    /// and stages `att` in `pending_attachments`.
    pub fn add_attachment(&mut self, mut att: PendingAttachment) -> usize {
        let id = self.next_attachment_id.max(1);
        self.next_attachment_id = id + 1;
        att.id = id;
        let token = format!("{} ", att.inline_token());
        self.insert_str(&token);
        self.pending_attachments.push(att);
        id
    }

    /// Removes attachment `id` and strips its inline token from the composer text.
    pub fn remove_attachment(&mut self, id: usize) -> Option<PendingAttachment> {
        let pos = self.pending_attachments.iter().position(|a| a.id == id)?;
        let removed = self.pending_attachments.remove(pos);
        let token = removed.inline_token();
        let with_space = format!("{token} ");
        if let Some(idx) = self.text.find(&with_space) {
            self.text.replace_range(idx..idx + with_space.len(), "");
        } else if let Some(idx) = self.text.find(&token) {
            self.text.replace_range(idx..idx + token.len(), "");
        }
        self.clamp_cursor();
        if self.pending_attachments.is_empty() && self.text.trim().is_empty() {
            self.next_attachment_id = 1;
        }
        Some(removed)
    }

    /// Removes all pending attachments, strips their inline tokens, and resets ID counter to `1`.
    pub fn clear_attachments(&mut self) {
        let removed = std::mem::take(&mut self.pending_attachments);
        for att in removed {
            let token = att.inline_token();
            let with_space = format!("{token} ");
            if let Some(idx) = self.text.find(&with_space) {
                self.text.replace_range(idx..idx + with_space.len(), "");
            } else if let Some(idx) = self.text.find(&token) {
                self.text.replace_range(idx..idx + token.len(), "");
            }
        }
        self.clamp_cursor();
        self.next_attachment_id = 1;
    }

    fn clamp_cursor(&mut self) {
        if self.cursor > self.text.len() {
            self.cursor = self.text.len();
        }
        while self.cursor > 0 && !self.text.is_char_boundary(self.cursor) {
            self.cursor -= 1;
        }
    }

    /// Inserts a newline at the byte cursor.
    pub fn insert_newline(&mut self) {
        self.insert_char('\n');
    }

    /// Deletes the character immediately before the cursor.
    pub fn backspace(&mut self) {
        let idx = self.cursor.min(self.text.len());
        if idx == 0 {
            return;
        }
        if let Some((prev_idx, _)) = self.text[..idx].char_indices().next_back() {
            self.text.drain(prev_idx..idx);
            self.cursor = prev_idx;
        }
    }

    /// Moves cursor one char left.
    pub fn move_left(&mut self) {
        let idx = self.cursor.min(self.text.len());
        if let Some((prev_idx, _)) = self.text[..idx].char_indices().next_back() {
            self.cursor = prev_idx;
        }
    }

    /// Moves cursor one char right.
    pub fn move_right(&mut self) {
        let idx = self.cursor.min(self.text.len());
        if let Some(ch) = self.text[idx..].chars().next() {
            self.cursor = idx + ch.len_utf8();
        }
    }

    /// Navigates backward through sent history.
    pub fn history_up(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next = match self.history_idx {
            None => self.history.len() - 1,
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_idx = Some(next);
        self.text = self.history[next].clone();
        self.cursor = self.text.len();
    }

    /// Navigates forward through sent history.
    pub fn history_down(&mut self) {
        let Some(cur) = self.history_idx else {
            return;
        };
        if cur + 1 >= self.history.len() {
            self.history_idx = None;
            self.text.clear();
            self.cursor = 0;
        } else {
            let next = cur + 1;
            self.history_idx = Some(next);
            self.text = self.history[next].clone();
            self.cursor = self.text.len();
        }
    }

    /// Clears composer and records non-empty input into history, expanding collapsed paste tokens.
    pub fn take_submitted(&mut self) -> String {
        let taken = std::mem::take(&mut self.text);
        let expanded = self.paste_collapse.expand(&taken);
        self.paste_collapse.clear();
        self.cursor = 0;
        self.history_idx = None;
        let trimmed = expanded.trim().to_owned();
        if !trimmed.is_empty() && self.history.last() != Some(&trimmed) {
            self.history.push(trimmed.clone());
        }
        expanded
    }

    /// Returns `true` when the composer begins with `/` on a single line (triggers autocomplete).
    #[must_use]
    pub fn is_slash_mode(&self) -> bool {
        let trimmed = self.text.trim_start();
        trimmed.starts_with('/') && !trimmed.contains('\n')
    }
}

/// `/lab` simulation state (hidden unless `lab_mode == true`).
#[derive(Debug, Clone)]
pub struct LabSimulationState {
    pub owner_actor: ActorId,
    pub current_actor: ActorId,
    pub place: PlaceId,
    pub is_group: bool,
    pub audience: Audience,
    pub known_actors: BTreeSet<String>,
}

impl LabSimulationState {
    /// Initializes simulation state for `owner_actor`.
    #[must_use]
    pub fn new(owner_actor: ActorId) -> Self {
        let mut known_actors = BTreeSet::new();
        known_actors.insert(owner_actor.as_str().to_owned());
        Self {
            current_actor: owner_actor.clone(),
            audience: Audience::new([owner_actor.clone(), ActorId::new("soul")]),
            owner_actor,
            place: PlaceId::new("cli:terminal"),
            is_group: false,
            known_actors,
        }
    }
}

/// A configuration error that kept the gateway from booting: the TUI still opens and shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigErrorState {
    /// Full error text.
    pub message: String,
    /// Offending config key (`model.provider`) when it can be named.
    pub key: Option<String>,
}

/// Settings tab that owns a config key.
#[must_use]
pub fn settings_tab_for_key(key: &str) -> SettingsTab {
    match key.split('.').next().unwrap_or("") {
        "soul" | "embed" => SettingsTab::SoulBrain,
        "model" => SettingsTab::Model,
        "valve" => SettingsTab::Valve,
        "rbac" | "person" | "persons" | "identity" => SettingsTab::Rbac,
        "runtime" => SettingsTab::Runtime,
        "plugins" | "plugin" | "bodies" => SettingsTab::Plugins,
        "secrets" | "api_key" | "endpoint" => SettingsTab::Providers,
        _ => SettingsTab::Appearance,
    }
}

/// Result of routing an assistant reply (see [`TuiAppState::on_assistant_reply`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyDisposition {
    /// The reply belongs to the running (or latest) turn and ended its busy state.
    CurrentTurn,
    /// The reply belongs to an earlier turn; the running turn stays busy.
    LateReply,
}

/// Brief transient status toast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastMessage {
    pub text: String,
    pub is_error: bool,
    pub ticks_remaining: u16,
}

/// Active drag-selection range in chat viewport screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatSelection {
    pub anchor: (u16, u16),
    pub current: (u16, u16),
    pub dragging: bool,
}

/// Hit-test rectangles recorded during every render frame for mouse wheel and click dispatch.
#[derive(Debug, Clone, Default)]
pub struct HitRegions {
    pub sidebar_area: Rect,
    pub sidebar_max_scroll: usize,
    pub chat_area: Rect,
    pub chat_scrollbar: Option<Rect>,
    pub chat_total_lines: usize,
    pub chat_visible_lines: usize,
    pub chat_viewport_lines: Vec<String>,
    pub attachment_cards: Vec<(Rect, usize)>,
    pub sidebar_chats: Vec<(Rect, String)>,
    pub sidebar_souls: Vec<(Rect, String)>,
    pub sidebar_new_chats: Vec<(Rect, String)>,
    pub sidebar_new_bot: Option<Rect>,
    pub sidebar_plugins: Vec<(Rect, String)>,
    pub sidebar_actors: Vec<(Rect, String)>,
    pub approval_approve: Option<Rect>,
    pub approval_deny: Option<Rect>,
    pub autocomplete_rows: Vec<(Rect, usize)>,
    pub autocomplete_area: Rect,
    pub autocomplete_total: usize,
    pub autocomplete_visible: usize,
    pub autocomplete_offset: usize,
    /// Generic list overlay (selector, item editor, palette, help): rows and scroll geometry.
    pub overlay_area: Rect,
    pub overlay_rows: Vec<(Rect, usize)>,
    pub overlay_total: usize,
    pub overlay_offset: usize,
    pub settings_area: Rect,
    pub log_area: Rect,
    pub log_total: usize,
    pub log_visible: usize,
    pub settings_back: Option<Rect>,
    pub settings_tabs: Vec<(Rect, SettingsTab)>,
    pub settings_sections: Vec<(Rect, usize)>,
    pub settings_options: Vec<(Rect, usize)>,
    pub wizard_buttons: Vec<(Rect, usize)>,
    /// Visible rows of each selectable message of the chat feed (timeline index).
    pub message_rows: Vec<(Rect, usize)>,
    /// Unified Z-ordered hit-test map for widgets, overlays, and scrollbars.
    pub hitmap: HitMap,
}

impl HitRegions {
    /// Clears all per-frame hit rectangles before rendering.
    pub fn clear(&mut self) {
        self.sidebar_area = Rect::default();
        self.sidebar_max_scroll = 0;
        self.chat_area = Rect::default();
        self.chat_scrollbar = None;
        self.chat_total_lines = 0;
        self.chat_visible_lines = 0;
        self.chat_viewport_lines.clear();
        self.attachment_cards.clear();
        self.sidebar_chats.clear();
        self.sidebar_souls.clear();
        self.sidebar_new_chats.clear();
        self.sidebar_new_bot = None;
        self.sidebar_plugins.clear();
        self.sidebar_actors.clear();
        self.approval_approve = None;
        self.approval_deny = None;
        self.autocomplete_rows.clear();
        self.autocomplete_area = Rect::default();
        self.autocomplete_total = 0;
        self.autocomplete_visible = 0;
        self.autocomplete_offset = 0;
        self.overlay_area = Rect::default();
        self.overlay_rows.clear();
        self.overlay_total = 0;
        self.overlay_offset = 0;
        self.settings_area = Rect::default();
        self.log_area = Rect::default();
        self.log_total = 0;
        self.log_visible = 0;
        self.settings_back = None;
        self.settings_tabs.clear();
        self.settings_sections.clear();
        self.settings_options.clear();
        self.wizard_buttons.clear();
        self.message_rows.clear();
        self.hitmap.clear();
    }
}

const fn rect_contains(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x.saturating_add(r.width) && y >= r.y && y < r.y.saturating_add(r.height)
}

/// Side-effect actions emitted by state reducers for the async runtime to execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppAction {
    SendUserMessage {
        chat_id: String,
        place_id: String,
        text: String,
        attachments: Vec<PendingAttachment>,
    },
    ResolveApproval {
        action_id: ActionId,
        h_act: HAct,
        state_epoch: u64,
        approved: bool,
    },
    StartPlugin {
        soul_id: Option<String>,
        id: String,
    },
    StopPlugin {
        soul_id: Option<String>,
        id: String,
    },
    PairPlugin(String),
    ToggleMouseCapture(bool),
    CompleteSetupWizard,
    SubmitGatewayCommand(String),
    CopyToClipboard(String),
    PasteFromClipboard,
    /// `/doctor`: run the diagnostic checks.
    RunDoctor,
    /// `/retry` or `Ctrl+R` in the config-error state: reload the config and boot the gateway.
    RetryBoot,
    /// `/reload`: reload `monoharness.toml`, RBAC, plugins, and provider live.
    ReloadConfig,
    /// `Alt+L`: clear the terminal and repaint everything.
    ResetDisplay,
    /// `Ctrl+Z`: leave the alternate screen, stop the process, restore on `SIGCONT`.
    Suspend,
    /// `/model`, `/provider` and `/usage` requests to the gateway (see `catalog_ui`).
    Catalog(crate::catalog_ui::CatalogAction),
    /// A governance / observability admin call for the panels in `crate::views`.
    Gov(crate::views::GovRequest),
    /// Opens the chat linked to a promise from the Promises tab.
    OpenPromiseChat(String),
    /// Conversation work for the async runtime (interrupt, editor, trace, preview).
    Conv(crate::conv::ConvAction),
    /// A settings write or plugin action (see `crate::settings_runtime`).
    Settings(crate::settings_runtime::SettingsAction),
    /// Submit an inline `InteractionPrompt` card directly to Gateway (`interactions.submit`).
    SubmitInteraction {
        id: String,
        payload: serde_json::Value,
    },
    /// Cancel an inline `InteractionPrompt` card (`interactions.cancel`).
    CancelInteraction {
        id: String,
    },
    /// `/reset` modal gateway work (inventory loads and forget execution).
    Reset(crate::reset_modal::ResetAction),
    /// Switch the selected soul (state switch + runtime scoped refresh).
    SwitchSoul(String),
    /// State already switched souls synchronously (e.g. sidebar chat click); runtime refreshes scoped surfaces.
    RefreshSoulScoped,
    /// Souls registry operations (async; results arrive as SoulsEvent).
    CreateSoul(crate::client::CreateSoulParams),
    UpdateSoul(crate::client::UpdateSoulParams),
    DeleteSoul(crate::client::DeleteSoulParams),
    IssueGrant(crate::client::GrantSoulParams),
    RevokeGrant(String),
    SubmitDelegation(crate::client::SubmitDelegationParams),
    CancelDelegation(String),
    /// Apply a souls.list page fetched by a gov poll (selection still validated).
    ApplySoulsPage(crate::client::SoulListPage),
    /// Open settings on a tab for a specific soul (switches selection first).
    OpenSettingsTab {
        tab: crate::settings::SettingsTab,
        soul_id: String,
    },
}

/// Navigable item inside the soul-grouped left sidebar tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarNavItem {
    SoulHeader {
        soul_id: String,
        display_name: String,
        is_default: bool,
        active: bool,
        expanded: bool,
    },
    Chat {
        chat_id: String,
        soul_id: String,
        title: String,
        active: bool,
        pinned: bool,
    },
    NewChat {
        soul_id: String,
    },
    NewBot,
    Plugin {
        id: String,
    },
    Actor {
        id: String,
        active: bool,
    },
}

/// Result of feeding one terminal event to [`TuiAppState::handle_terminal_event`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventOutcome {
    pub actions: Vec<AppAction>,
    /// The screen must be redrawn.
    pub redraw: bool,
    /// The terminal must be cleared first (full display reset).
    pub clear: bool,
}

/// Root state for the interactive MonoHarness TUI.
#[derive(Debug, Clone)]
pub struct TuiAppState {
    pub prefs: TuiPreferences,
    pub chats: LocalChatStore,
    pub timelines: HashMap<String, Vec<ChatTimelineItem>>,
    pub plugins: Vec<PluginUiEntry>,
    pub pending_approval: Option<PendingApprovalCard>,
    /// Active inline surface-agnostic interactive card from Gateway (`interactions.list`).
    pub active_interaction: Option<crate::interaction_ui::ActiveInteractionCard>,
    pub selection: Option<ChatSelection>,
    pub lab_mode: bool,
    pub lab_session: LabSimulationState,
    pub composer: ComposerState,
    pub autocomplete: Vec<SlashCommandItem>,
    pub autocomplete_idx: usize,
    /// First visible row of the slash menu (kept so the selection stays on screen).
    pub autocomplete_off: usize,
    pub settings: SettingsModalState,
    pub wizard: Option<SetupWizardState>,
    pub sidebar_scroll: usize,
    /// Collapsed soul IDs in the soul-grouped sidebar tree (empty = all expanded).
    pub collapsed_souls: BTreeSet<String>,
    /// Whether keyboard navigation focus is inside the sidebar tree.
    pub sidebar_focused: bool,
    /// Selected navigable item index inside `sidebar_tree_items()`.
    pub sidebar_cursor: usize,
    /// Pointer at the left edge hover-revealing the unpinned sidebar.
    pub sidebar_hover: bool,
    /// Sidebar openness animator (a3s-tui `Transition` driven).
    pub sidebar_anim: crate::sidebar_anim::SidebarAnimator,
    pub terminal_colors: Option<crate::terminal_theme::TerminalColors>,
    pub context_menu: Option<crate::context_menu::ChatContextMenu>,
    pub reset_modal: Option<crate::reset_modal::ResetModalState>,
    pub greeting: String,
    pub chat_scroll: usize,
    pub auto_scroll: bool,
    pub dragging_chat_scrollbar: bool,
    pub thinking: bool,
    pub thinking_phase: String,
    pub thinking_elapsed_ms: u64,
    pub turn: TurnState,
    /// Active promise expectations from the latest `promises.list` snapshot.
    pub promises: Vec<monoharness_gateway::PromiseListItem>,
    /// Promise ids acknowledged by opening their chat (session-local).
    pub promise_acks: BTreeSet<String>,
    /// Promise ids already announced as newly fired this session.
    pub promise_seen_fired: BTreeSet<String>,
    /// Local UTC offset in minutes (runtime tick edge; 0 in tests).
    pub utc_offset_minutes: i32,
    /// Resolved UI locale (from `prefs.language`, startup only).
    pub locale: crate::locale::UiLocale,
    /// Day seed for greeting/concierge rotation (set on the clock edge).
    pub greeting_seed: u64,
    /// Session-local concierge lull budgets/suppression.
    pub concierge_budgets: crate::concierge::ConciergeBudgets,
    /// Last user input activity (epoch ms; 0 = seed on first tick).
    pub last_activity_ms: u64,
    /// Currently showing lull hint, if any.
    pub lull_hint: Option<crate::concierge::LullHint>,
    pub last_decision_trace: Option<String>,
    pub daily_tokens_used: u64,
    pub daily_token_budget: u64,
    /// Cost so far in USD; `None` while any price is unknown (then the status bar hides it).
    pub estimated_cost_usd: Option<f64>,
    pub valve_mode: String,
    pub model_name: String,
    pub gateway_commands: Vec<CommandSpec>,
    /// Current soul registry rows (empty in legacy/offline mode).
    pub souls: Vec<crate::client::SoulSummary>,
    pub souls_tenant_id: Option<String>,
    pub default_soul_id: Option<String>,
    /// Selected soul for chat routing (None = legacy single-soul implicit default).
    pub selected_soul_id: Option<String>,
    /// Raw `soul_config` overlay JSON for the currently active non-default soul.
    pub active_soul_config: Option<serde_json::Value>,
    /// Visible notice when selection fell back to the default soul.
    pub soul_notice: Option<String>,
    /// Newer release detected by the non-blocking startup update check.
    pub available_update: Option<crate::client::UpdateNotice>,
    /// True only when gateway status proves per-soul turn routing: an explicit
    /// per_soul_turn_routing=true flag AND a souls registry entry for the default
    /// soul. status.souls alone is NOT proof (legacy/default stays usable).
    pub soul_scoping_supported: bool,
    /// Last resolved soul.manage approval id, attached to the next idempotent retry.
    pub last_resolved_soul_approval: Option<String>,
    pub toast: Option<ToastMessage>,
    pub should_quit: bool,
    pub paths: ResolvedPaths,
    pub gateway_cfg: GatewayConfig,
    /// Declarative configuration schema fetched from `config.schema` (or compiled-in default).
    pub config_schema: ConfigSchema,
    /// Raw TOML snapshot of `monoharness.toml` for reading dynamically registered schema keys.
    pub config_snapshot_toml: Option<toml::Value>,
    pub secrets_summary: SecretsUiSummary,
    /// `/log` overlay state and received runtime log entries.
    pub log: crate::log::LogView,
    /// `/model` picker, `/provider` and `/usage` overlays plus the provider/model data behind them.
    pub catalog: crate::catalog_ui::CatalogUi,
    /// Set while the gateway could not boot because of a configuration error.
    pub config_error: Option<ConfigErrorState>,
    /// Set when chat cannot be used although the gateway is reachable (attached while another
    /// TUI owns the terminal place).
    pub chat_disabled_reason: Option<String>,
    /// How this TUI reaches the gateway (`hosting`, `attached`), for the status line and `/doctor`.
    pub gateway_link: String,
    /// `true` when the live TUI runtime has no running/attached Gateway client (e.g. fresh install
    /// after skipping Setup Wizard). Drives honest offline indicators and read-only runtime locks.
    pub gateway_offline: bool,
    /// Effects the owner step of the latest finished turn spawned (for `turn.no_reply`).
    pub turn_effects: usize,
    /// `/approvals`, `/people`, `/policy`, `/activity`, `/events` and `/status` panels.
    pub gov: crate::views::GovState,
    /// Conversation features: interrupt/retry, history search, what-happened, notifications,
    /// draft preview (see `crate::conv`).
    pub conv: crate::conv::ConvState,
    /// Key map, help overlay and command palette.
    pub ux: crate::ui_global::UxState,
    /// Authoritative overlay Z-order stack governing render, key, paste, and mouse dispatch.
    pub overlays: OverlayStack,
    /// Last observed terminal viewport size.
    pub last_viewport: Rect,
    /// Currently dragged scrollbar metadata across any surface.
    pub active_scrollbar_drag: Option<(ScrollId, Rect, usize, usize)>,
}

impl TuiAppState {
    /// Constructs a [`TuiAppState`] from resolved paths, config, preferences, and local chats.
    #[must_use]
    pub fn new(
        paths: ResolvedPaths,
        gateway_cfg: GatewayConfig,
        prefs: TuiPreferences,
        chats: LocalChatStore,
        secrets_summary: SecretsUiSummary,
        owner_actor: ActorId,
    ) -> Self {
        let mut timelines = HashMap::new();
        for chat in &chats.chats {
            let items: Vec<ChatTimelineItem> = chat
                .messages
                .iter()
                .map(|m| {
                    if m.role == "user" {
                        ChatTimelineItem::UserMessage {
                            sender: m.sender.clone(),
                            text: m.text_preview.clone(),
                            timestamp_ms: m.timestamp_ms,
                            is_group: false,
                        }
                    } else {
                        ChatTimelineItem::AssistantMessage {
                            text: m.text_preview.clone(),
                            duration_ms: m.duration_ms,
                            timestamp_ms: m.timestamp_ms,
                        }
                    }
                })
                .collect();
            timelines.insert(chat.id.clone(), items);
        }

        let keymap = crate::keybindings::KeyMap::load(
            &crate::keybindings::KeyMap::path_for_config(&paths.config_path),
        );
        let config_schema = monoharness_gateway::config_schema();
        let config_snapshot_toml = std::fs::read_to_string(&paths.config_path)
            .ok()
            .and_then(|raw| toml::from_str::<toml::Value>(&raw).ok());
        let plugins =
            build_plugin_entries_with_presets(&gateway_cfg, &paths, &config_schema.plugin_presets);
        let settings = SettingsModalState::default();

        let locale = crate::locale::UiLocale::resolve_from_env(&prefs.language);
        let mut app = Self {
            locale,
            prefs,
            chats,
            timelines,
            plugins,
            pending_approval: None,
            active_interaction: None,
            selection: None,
            lab_mode: false,
            lab_session: LabSimulationState::new(owner_actor),
            composer: ComposerState::default(),
            autocomplete: Vec::new(),
            autocomplete_idx: 0,
            autocomplete_off: 0,
            settings,
            wizard: None,
            sidebar_scroll: 0,
            collapsed_souls: BTreeSet::new(),
            sidebar_focused: false,
            sidebar_cursor: 0,
            sidebar_hover: false,
            sidebar_anim: crate::sidebar_anim::SidebarAnimator::default(),
            terminal_colors: None,
            context_menu: None,
            reset_modal: None,
            greeting: String::new(),
            chat_scroll: 0,
            auto_scroll: true,
            dragging_chat_scrollbar: false,
            thinking: false,
            thinking_phase: "Reasoning…".to_owned(),
            thinking_elapsed_ms: 0,
            turn: TurnState::default(),
            promises: Vec::new(),
            promise_acks: BTreeSet::new(),
            promise_seen_fired: BTreeSet::new(),
            utc_offset_minutes: 0,
            greeting_seed: 0,
            concierge_budgets: crate::concierge::ConciergeBudgets::default(),
            last_activity_ms: 0,
            lull_hint: None,
            last_decision_trace: None,
            daily_tokens_used: 0,
            daily_token_budget: gateway_cfg.model.daily_token_budget.max(1),
            estimated_cost_usd: None,
            valve_mode: gateway_cfg.valve.mode.clone(),
            model_name: gateway_cfg.model.model.clone(),
            gateway_commands: Vec::new(),
            souls: Vec::new(),
            souls_tenant_id: None,
            default_soul_id: None,
            selected_soul_id: None,
            active_soul_config: None,
            soul_notice: None,
            available_update: None,
            soul_scoping_supported: false,
            last_resolved_soul_approval: None,
            toast: None,
            should_quit: false,
            paths,
            gateway_cfg,
            config_schema,
            config_snapshot_toml,
            secrets_summary,
            log: crate::log::LogView::default(),
            catalog: crate::catalog_ui::CatalogUi::default(),
            config_error: None,
            chat_disabled_reason: None,
            gateway_link: String::new(),
            gateway_offline: false,
            turn_effects: 0,
            gov: crate::views::GovState::default(),
            conv: crate::conv::ConvState::default(),
            ux: crate::ui_global::UxState {
                keymap,
                ..crate::ui_global::UxState::default()
            },
            overlays: OverlayStack::default(),
            last_viewport: Rect::new(0, 0, 80, 24),
            active_scrollbar_drag: None,
        };
        app.filter_autocomplete();
        app
    }

    /// Ack/seen key for a promise id, namespaced by the selected soul (ids are
    /// per-soul-log and may collide across souls).
    pub fn promise_key(&self, id: &str) -> String {
        format!(
            "{}\u{1}{}",
            self.selected_soul_id.as_deref().unwrap_or(""),
            id
        )
    }

    /// Selected soul row, if a registry page is loaded and contains it.
    #[must_use]
    pub fn selected_soul(&self) -> Option<&crate::client::SoulSummary> {
        let id = self.selected_soul_id.as_deref()?;
        self.souls.iter().find(|s| s.soul_id == id)
    }

    #[must_use]
    pub fn is_selected_soul_default(&self) -> bool {
        match (&self.selected_soul_id, &self.default_soul_id) {
            (Some(a), Some(b)) => a == b,
            (None, _) => true,
            (Some(_), None) => false,
        }
    }

    /// Display name for the selected soul (gateway_cfg name in legacy mode).
    #[must_use]
    pub fn selected_soul_display(&self) -> String {
        self.selected_soul()
            .map(|s| s.display_name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| self.gateway_cfg.soul.name.clone())
    }

    /// Actor id addressed in percepts for the selected soul (the registry soul_id
    /// IS the Core soul actor id; legacy mode addresses "soul").
    #[must_use]
    pub fn selected_soul_actor(&self) -> String {
        self.selected_soul_id
            .clone()
            .unwrap_or_else(|| "soul".to_owned())
    }

    /// Fail-closed send block for the selected soul, if any. A non-default soul is
    /// routable only when the gateway proves per-soul scoping in status.
    #[must_use]
    pub fn soul_send_block(&self) -> Option<String> {
        let id = self.selected_soul_id.as_ref()?;
        if !self.souls.is_empty() && self.selected_soul().is_none() {
            return Some(format!(
                "Selected soul '{id}' no longer exists. Nothing was sent."
            ));
        }
        if self.is_selected_soul_default() {
            return None;
        }
        if !self.soul_scoping_supported {
            return Some(format!(
                "Soul '{}' is not routable yet: this gateway does not support per-soul scoping. Nothing was sent.",
                self.selected_soul_display()
            ));
        }
        if let Some(s) = self.selected_soul()
            && !s.is_routable()
        {
            return Some(format!(
                "Soul '{}' is {} and cannot receive turns. Nothing was sent.",
                self.selected_soul_display(),
                s.state
            ));
        }
        None
    }

    /// Applies a souls.list page: binds legacy chats to the default soul, resolves the
    /// persisted selection (fallback to default with a visible notice), activates its chat.
    pub fn apply_souls_page(&mut self, page: crate::client::SoulListPage) {
        self.souls_tenant_id = Some(page.tenant_id.clone()).filter(|t| !t.is_empty());
        self.default_soul_id = Some(page.default_soul_id.clone());
        self.souls = page.souls;
        let default_id = page.default_soul_id.clone();
        let legacy: Vec<String> = self
            .chats
            .chats
            .iter()
            .filter(|c| c.soul_id.is_none())
            .map(|c| c.id.clone())
            .collect();
        for id in legacy {
            self.chats.bind_chat_to_soul(&id, &default_id);
        }
        let wanted = self.prefs.selected_soul_id.clone();
        let resolved = match &wanted {
            Some(w)
                if self
                    .souls
                    .iter()
                    .any(|s| s.soul_id == *w && s.is_routable()) =>
            {
                Some(w.clone())
            }
            _ => Some(default_id.clone()),
        };
        if wanted.is_some() && resolved != wanted {
            let fallback_name = self
                .souls
                .iter()
                .find(|s| s.soul_id == default_id)
                .map(|s| s.display_name.clone())
                .unwrap_or_else(|| "Mono".to_owned());
            self.soul_notice = Some(format!(
                "Selected soul '{}' is unavailable - switched to {fallback_name}",
                wanted.clone().unwrap_or_default()
            ));
        }
        self.selected_soul_id = resolved.clone();
        if self.prefs.selected_soul_id != resolved {
            self.prefs.selected_soul_id = resolved.clone();
            self.persist_prefs();
        }
        if let Some(id) = &resolved {
            self.chats.ensure_active_chat_for_soul(id);
        }
        self.persist_chats();
    }

    /// Upserts one soul view into the registry rows.
    pub fn upsert_soul_view(&mut self, view: &crate::client::SoulView) {
        let row = view.summary();
        if let Some(existing) = self.souls.iter_mut().find(|s| s.soul_id == row.soul_id) {
            *existing = row;
        } else {
            self.souls.push(row);
        }
        if view.is_default {
            self.default_soul_id = Some(view.soul_id.clone());
        }
    }

    /// Pure-state soul switch (the runtime performs scoped fetches afterwards).
    /// Blocked while a turn is running; transient surfaces never carry over.
    pub fn try_switch_soul(&mut self, soul_id: &str) -> Result<(), String> {
        if self.is_busy() {
            return Err("Finish or cancel the current turn before switching souls".to_owned());
        }
        if self.selected_soul_id.as_deref() == Some(soul_id) {
            return Ok(());
        }
        let Some(row) = self.souls.iter().find(|s| s.soul_id == soul_id).cloned() else {
            return Err(format!("Soul '{soul_id}' not found"));
        };
        if !row.is_routable() {
            return Err(format!(
                "Soul '{}' is {} and cannot be selected for chat",
                row.display_name, row.state
            ));
        }
        self.selected_soul_id = Some(soul_id.to_owned());
        self.active_soul_config = None;
        self.prefs.selected_soul_id = Some(soul_id.to_owned());
        self.persist_prefs();
        self.chats.ensure_active_chat_for_soul(soul_id);
        self.timelines
            .entry(self.chats.active_chat_id.clone())
            .or_default();
        self.auto_scroll = true;
        self.chat_scroll = 0;
        self.pending_approval = None;
        self.active_interaction = None;
        self.conv.preview.resolve();
        // Keep the subscription id: the pump unsubscribes it before resubscribing
        // for the new soul (subscription_soul mismatch drives the resubscribe).
        self.promises.clear();
        self.promise_acks.clear();
        self.promise_seen_fired.clear();
        self.turn_effects = 0;
        self.gov.on_soul_switch();
        self.persist_chats();
        Ok(())
    }

    /// Learns routing support from status: requires explicit per_soul_turn_routing=true
    /// (top-level, under souls, or under capabilities) plus a souls registry entry.
    pub fn apply_status_soul_hint(&mut self, status: &serde_json::Value) {
        let entries = status.get("souls").and_then(|v| {
            v.as_array()
                .or_else(|| v.get("souls").and_then(serde_json::Value::as_array))
        });
        let Some(entries) = entries else {
            self.soul_scoping_supported = false;
            return;
        };
        // Explicit capability flag required: mere presence of status.souls (registry
        // landed) must never unlock non-default routing before the dispatcher.
        let routing_flag = status
            .get("per_soul_turn_routing")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
            || status
                .pointer("/souls/per_soul_turn_routing")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
            || status
                .pointer("/capabilities/per_soul_turn_routing")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
        self.soul_scoping_supported = routing_flag
            && self.default_soul_id.as_ref().is_some_and(|d| {
                entries.iter().any(|e| {
                    e.get("soul_id").and_then(serde_json::Value::as_str) == Some(d.as_str())
                })
            });
        if self.soul_scoping_supported
            && let Some(id) = self.selected_soul_id.clone()
            && let Some(e) = entries
                .iter()
                .find(|e| e.get("soul_id").and_then(serde_json::Value::as_str) == Some(id.as_str()))
        {
            self.daily_token_budget = e
                .pointer("/budget/limit")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(self.daily_token_budget)
                .max(1);
            self.daily_tokens_used = e
                .pointer("/budget/used")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            if let Some(m) = e.get("model").and_then(serde_json::Value::as_str) {
                self.model_name = m.to_owned();
            }
        }
    }

    /// Applies an async souls/grants/delegations result.
    pub fn on_souls_event(&mut self, ev: crate::client::SoulsEvent) {
        use crate::client::SoulsEvent;
        match ev {
            SoulsEvent::SoulCreated(view) => {
                let name = view.display_name.clone();
                let id = view.soul_id.clone();
                self.upsert_soul_view(&view);
                self.gov
                    .souls_panel
                    .refresh_souls(self.souls.clone(), self.default_soul_id.clone());
                self.set_toast(format!("Created soul '{name}' ({id})"), false);
            }
            SoulsEvent::SoulUpdated(view) => {
                self.upsert_soul_view(&view);
                self.gov
                    .souls_panel
                    .refresh_souls(self.souls.clone(), self.default_soul_id.clone());
                self.set_toast(format!("Updated soul '{}'", view.display_name), false);
            }
            SoulsEvent::SoulDeleted(view) => {
                let was_selected = self.selected_soul_id.as_deref() == Some(view.soul_id.as_str());
                self.upsert_soul_view(&view);
                self.gov
                    .souls_panel
                    .refresh_souls(self.souls.clone(), self.default_soul_id.clone());
                if was_selected && let Some(def) = self.default_soul_id.clone() {
                    let _ = self.try_switch_soul(&def);
                    self.set_toast(
                        format!(
                            "Soul deleted - switched to {}",
                            self.selected_soul_display()
                        ),
                        false,
                    );
                } else {
                    self.set_toast(format!("Deleted soul '{}'", view.display_name), false);
                }
            }
            SoulsEvent::GrantIssued(g) => {
                self.set_toast(
                    format!(
                        "Grant {} issued for {} (expires {})",
                        g.grant_id, g.bot_soul_id, g.expires_at_ms
                    ),
                    false,
                );
                self.gov.souls_panel.grants.push(g);
            }
            SoulsEvent::GrantRevoked(id) => {
                self.set_toast(format!("Grant {id} revoked"), false);
                if let Some(g) = self
                    .gov
                    .souls_panel
                    .grants
                    .iter_mut()
                    .find(|g| g.grant_id == id)
                {
                    g.revoked = true;
                }
            }
            SoulsEvent::DelegationSubmitted(task) => {
                self.set_toast(
                    format!("Delegation {} queued ({})", task.task_id, task.state),
                    false,
                );
                self.gov.souls_panel.upsert_task(task);
            }
            SoulsEvent::DelegationCancelled(task) => {
                self.set_toast(format!("Delegation {} cancelled", task.task_id), false);
                self.gov.souls_panel.upsert_task(task);
            }
            SoulsEvent::OpFailed { op, code, message } => {
                let label = crate::client::souls_error_label(code);
                self.set_toast(format!("{op} failed: {label} - {message}"), true);
                self.gov.souls_panel.notice = Some(format!("{op} failed ({code}): {message}"));
            }
        }
    }

    /// Updates the inline [`ActiveInteractionCard`] from Gateway's `interactions.list` snapshot.
    pub fn sync_interactions(&mut self, sessions: &[monoharness_gateway::InteractionSession]) {
        if self.selected_soul_id.is_some()
            && !self.is_selected_soul_default()
            && !self.soul_scoping_supported
        {
            self.active_interaction = None;
            return;
        }
        if let Some(open) = sessions.iter().find(|s| s.state.is_open()) {
            match &mut self.active_interaction {
                Some(card) => card.sync_session(open.clone()),
                None => {
                    self.active_interaction = Some(
                        crate::interaction_ui::ActiveInteractionCard::new(open.clone()),
                    );
                }
            }
            return;
        }
        if let Some(prev) = self.active_interaction.take()
            && let Some(closed) = sessions.iter().find(|s| s.id == prev.session.id)
        {
            match &closed.state {
                monoharness_gateway::InteractionState::Completed { summary } => {
                    self.set_toast(summary.clone(), false);
                }
                monoharness_gateway::InteractionState::Failed { error } => {
                    self.set_toast(format!("Setup failed: {error}"), true);
                }
                monoharness_gateway::InteractionState::Cancelled => {
                    self.set_toast("Interaction cancelled", false);
                }
                _ => {}
            }
        }
    }

    /// Returns whether Gateway-runtime settings tabs should be locked read-only because no
    /// Gateway is running and there is no configuration error needing repair.
    #[must_use]
    pub const fn is_runtime_settings_locked(&self) -> bool {
        self.gateway_offline && self.config_error.is_none()
    }

    /// Opens the offline-capable Setup Wizard to configure a provider, model, and API key.
    pub fn open_setup_wizard(&mut self) {
        self.settings.close();
        self.catalog.screen = Default::default();
        let plugin_ids = crate::config::merged_plugin_ids(&self.gateway_cfg.effective_plugins());
        self.wizard = Some(SetupWizardState::new(
            &self.gateway_cfg,
            self.secrets_summary.model_endpoint.as_deref(),
            plugin_ids,
        ));
        self.sync_overlay_stack();
    }

    /// Returns whether the sidebar is currently visible for `viewport_width`.
    #[must_use]
    pub fn sidebar_visible(&self, viewport_width: u16) -> bool {
        if viewport_width < crate::render::MIN_SIDEBAR_COLS {
            return false;
        }
        match self.prefs.sidebar {
            SidebarMode::Open => true,
            SidebarMode::Closed => false,
            SidebarMode::Auto => viewport_width >= 120,
        }
    }

    /// Toggles sidebar between Open and Closed (`Ctrl+B`), persisting `tui.toml`.
    pub fn toggle_sidebar(&mut self, viewport_width: u16) {
        let currently_visible = self.sidebar_visible(viewport_width);
        self.prefs.sidebar = if currently_visible {
            SidebarMode::Closed
        } else {
            SidebarMode::Open
        };
        if self.prefs.sidebar == SidebarMode::Closed {
            self.sidebar_focused = false;
        }
        self.persist_prefs();
        if self.prefs.sidebar == SidebarMode::Open {
            self.sidebar_anim.show(self.prefs.motion);
        } else {
            self.sidebar_anim.hide(self.prefs.motion);
        }
    }

    /// Whether the sidebar should be treated as present for pointer routing:
    /// pinned-open, hover-revealed, or mid-animation in either layout.
    #[must_use]
    pub fn sidebar_effectively_visible(&self, viewport_width: u16) -> bool {
        crate::sidebar_anim::compute_layout(self, viewport_width).is_visible()
    }

    /// Whether a sidebar width transition is currently running.
    #[must_use]
    pub fn sidebar_is_animating(&self) -> bool {
        self.sidebar_anim.is_animating()
    }

    /// Advances the sidebar animation one frame; syncs the target with the
    /// logical visibility (prefs + hover). Returns true when a redraw is due.
    pub fn tick_sidebar_animation(&mut self) -> bool {
        let width = self.last_viewport.width;
        let pinned = self.sidebar_visible(width);
        let hover = !pinned
            && self.sidebar_hover
            && width >= crate::render::MIN_SIDEBAR_COLS
            && !self.has_open_overlay();
        let changed = self.sidebar_anim.sync(pinned || hover, self.prefs.motion);
        let was_animating = self.sidebar_anim.is_animating();
        self.sidebar_anim.tick();
        changed || was_animating
    }

    /// Toggles expand/collapse state for `soul_id` in the left sidebar tree.
    pub fn toggle_soul_collapsed(&mut self, soul_id: &str) {
        if !self.collapsed_souls.remove(soul_id) {
            self.collapsed_souls.insert(soul_id.to_owned());
        }
    }

    /// Selects a chat from the sidebar or palette, automatically switching `selected_soul_id`
    /// if the chat belongs to a different soul.
    pub fn select_sidebar_chat(&mut self, chat_id: &str) -> Result<Vec<AppAction>, String> {
        let Some(chat) = self.chats.chats.iter().find(|c| c.id == chat_id).cloned() else {
            return Err(format!("Chat '{chat_id}' not found"));
        };
        let target_soul = chat
            .soul_id
            .clone()
            .or_else(|| self.default_soul_id.clone());
        let mut actions = Vec::new();
        if let Some(sid) = target_soul.as_deref() {
            let known_soul = self.souls.iter().any(|s| s.soul_id == sid);
            if known_soul && self.selected_soul_id.as_deref() != Some(sid) {
                self.try_switch_soul(sid)?;
                actions.push(AppAction::RefreshSoulScoped);
            }
            self.chats.activate_chat_for_soul(sid, chat_id);
        } else {
            self.chats.active_chat_id = chat_id.to_owned();
        }
        self.ack_promises_for_chat(chat_id);
        self.timelines.entry(chat_id.to_owned()).or_default();
        self.auto_scroll = true;
        self.chat_scroll = usize::MAX;
        self.persist_chats();
        Ok(actions)
    }

    /// Creates a new chat bound to `soul_id`, switching the active soul if needed.
    pub fn create_chat_for_sidebar_soul(
        &mut self,
        soul_id: &str,
    ) -> Result<Vec<AppAction>, String> {
        let mut actions = Vec::new();
        if !self.souls.is_empty() && self.selected_soul_id.as_deref() != Some(soul_id) {
            self.try_switch_soul(soul_id)?;
            actions.push(AppAction::RefreshSoulScoped);
        }
        let created_id = if self.souls.is_empty() && self.selected_soul_id.is_none() {
            self.chats.create_chat(None).id.clone()
        } else {
            self.chats.create_chat_for_soul(soul_id, None)
        };
        self.timelines.entry(created_id).or_default();
        self.auto_scroll = true;
        self.chat_scroll = 0;
        self.persist_chats();
        self.set_toast("Created new chat", false);
        Ok(actions)
    }

    /// Opens the create-soul flow directly from the sidebar `+ New Bot` entry.
    pub fn open_new_bot_flow(&mut self) -> Vec<AppAction> {
        let actions = self.open_gov(crate::views::Panel::Souls);
        let now = self.gov.now();
        self.gov.souls_panel.mint_form_key(now);
        self.gov.prompt = Some(crate::views::Prompt {
            label: "New bot display name".to_owned(),
            text: String::new(),
            purpose: crate::views::PromptFor::SoulCreateName,
        });
        actions
    }

    /// Plugins belonging to the currently active soul.
    #[must_use]
    pub fn active_soul_plugins(&self) -> Vec<&PluginUiEntry> {
        if self.is_selected_soul_default() {
            return self.plugins.iter().filter(|p| p.installed).collect();
        }
        if let Some(sc) = &self.active_soul_config {
            if let Some(arr) = sc.get("plugins").and_then(serde_json::Value::as_array) {
                let allowed: BTreeSet<&str> =
                    arr.iter().filter_map(serde_json::Value::as_str).collect();
                return self
                    .plugins
                    .iter()
                    .filter(|p| p.installed && p.enabled && allowed.contains(p.id.as_str()))
                    .collect();
            }
            if sc.get("plugins").is_some_and(serde_json::Value::is_object) {
                return self
                    .plugins
                    .iter()
                    .filter(|p| {
                        p.installed && (p.enabled || !matches!(p.state, PluginUiState::Stopped))
                    })
                    .collect();
            }
        }
        self.plugins
            .iter()
            .filter(|p| p.installed && p.enabled)
            .collect()
    }

    /// Ordered navigable items in the soul-grouped sidebar tree.
    #[must_use]
    pub fn sidebar_nav_items(&self) -> Vec<SidebarNavItem> {
        let fired = self.fired_promises_by_chat();
        let fired_latest: std::collections::BTreeMap<String, u64> = fired
            .iter()
            .map(|(chat_id, (_, latest))| (chat_id.clone(), *latest))
            .collect();
        let ordered_chats = crate::chat_search::visible_chats_ordered(
            &self.chats,
            &self.timelines,
            self.conv.chat_filter.as_deref(),
            &fired_latest,
        );
        let filtering = self.conv.chat_filter.is_some();

        let soul_groups: Vec<(String, String, bool)> = if self.souls.is_empty() {
            vec![(
                self.selected_soul_id
                    .clone()
                    .unwrap_or_else(|| "soul".to_owned()),
                self.selected_soul_display(),
                true,
            )]
        } else {
            let mut groups: Vec<(String, String, bool)> = self
                .souls
                .iter()
                .filter(|s| s.state != "deleted")
                .map(|s| {
                    let is_def =
                        s.is_default || self.default_soul_id.as_deref() == Some(s.soul_id.as_str());
                    let name = if s.display_name.trim().is_empty() {
                        s.soul_id.clone()
                    } else {
                        s.display_name.clone()
                    };
                    (s.soul_id.clone(), name, is_def)
                })
                .collect();
            if groups.is_empty() {
                groups.push(("soul".to_owned(), self.selected_soul_display(), true));
            }
            groups
        };

        let mut items = Vec::new();
        for (sid, display_name, is_default) in soul_groups {
            let active_soul = self.selected_soul_id.as_deref() == Some(sid.as_str())
                || (self.selected_soul_id.is_none() && is_default);
            let soul_chats: Vec<_> = ordered_chats
                .iter()
                .copied()
                .filter(|c| {
                    c.soul_id.as_deref() == Some(sid.as_str())
                        || (c.soul_id.is_none() && is_default)
                })
                .collect();
            let expanded =
                !self.collapsed_souls.contains(&sid) || (filtering && !soul_chats.is_empty());
            items.push(SidebarNavItem::SoulHeader {
                soul_id: sid.clone(),
                display_name,
                is_default,
                active: active_soul,
                expanded,
            });
            if expanded {
                for chat in soul_chats {
                    items.push(SidebarNavItem::Chat {
                        chat_id: chat.id.clone(),
                        soul_id: sid.clone(),
                        title: if chat.pinned {
                            format!("* {}", chat.title)
                        } else {
                            chat.title.clone()
                        },
                        active: chat.id == self.chats.active_chat_id,
                        pinned: chat.pinned,
                    });
                }
                items.push(SidebarNavItem::NewChat { soul_id: sid });
            }
        }
        items.push(SidebarNavItem::NewBot);
        for plugin in self.active_soul_plugins() {
            items.push(SidebarNavItem::Plugin {
                id: plugin.id.clone(),
            });
        }
        if self.lab_mode {
            for actor in &self.lab_session.known_actors {
                items.push(SidebarNavItem::Actor {
                    id: actor.clone(),
                    active: self.lab_session.current_actor.as_str() == actor,
                });
            }
        }
        items
    }

    /// Keyboard navigation while the sidebar is visible and focused (Tab/BackTab enters/leaves).
    pub(crate) fn sidebar_focus_key(&mut self, key: KeyEvent) -> Option<Vec<AppAction>> {
        if !self.sidebar_effectively_visible(self.last_viewport.width)
            || !self.effective_overlay_stack().is_empty()
        {
            self.sidebar_focused = false;
            return None;
        }
        let toggle_focus = key.code == KeyCode::BackTab
            || (key.code == KeyCode::Tab
                && !self.slash_menu_open()
                && self.composer.text.is_empty());
        if toggle_focus {
            self.sidebar_focused = !self.sidebar_focused;
            if self.sidebar_focused {
                let items = self.sidebar_nav_items();
                if let Some(pos) = items
                    .iter()
                    .position(|it| matches!(it, SidebarNavItem::Chat { active: true, .. }))
                {
                    self.sidebar_cursor = pos;
                } else if !items.is_empty() {
                    self.sidebar_cursor = self.sidebar_cursor.min(items.len() - 1);
                }
            }
            return Some(Vec::new());
        }
        if !self.sidebar_focused {
            return None;
        }
        let items = self.sidebar_nav_items();
        if items.is_empty() {
            self.sidebar_focused = false;
            return None;
        }
        let cur = self.sidebar_cursor.min(items.len() - 1);
        self.sidebar_cursor = cur;
        match key.code {
            KeyCode::Esc => {
                self.sidebar_focused = false;
                Some(Vec::new())
            }
            KeyCode::Up => {
                self.sidebar_cursor = cur.checked_sub(1).unwrap_or(items.len() - 1);
                Some(Vec::new())
            }
            KeyCode::Down => {
                self.sidebar_cursor = (cur + 1) % items.len();
                Some(Vec::new())
            }
            KeyCode::Left => {
                match &items[cur] {
                    SidebarNavItem::SoulHeader {
                        soul_id,
                        expanded: true,
                        ..
                    } => {
                        self.collapsed_souls.insert(soul_id.clone());
                    }
                    SidebarNavItem::Chat { soul_id, .. } | SidebarNavItem::NewChat { soul_id } => {
                        if let Some(parent) = items.iter().position(|it| {
                            matches!(
                                it,
                                SidebarNavItem::SoulHeader { soul_id: s, .. } if s == soul_id
                            )
                        }) {
                            self.sidebar_cursor = parent;
                        }
                    }
                    _ => {}
                }
                Some(Vec::new())
            }
            KeyCode::Right => {
                if let SidebarNavItem::SoulHeader {
                    soul_id,
                    expanded: false,
                    ..
                } = &items[cur]
                {
                    self.collapsed_souls.remove(soul_id);
                }
                Some(Vec::new())
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                let item = items[cur].clone();
                match item {
                    SidebarNavItem::SoulHeader { soul_id, .. } => {
                        self.toggle_soul_collapsed(&soul_id);
                        Some(Vec::new())
                    }
                    SidebarNavItem::Chat { chat_id, .. } => {
                        match self.select_sidebar_chat(&chat_id) {
                            Ok(acts) => {
                                if key.code == KeyCode::Enter {
                                    self.sidebar_focused = false;
                                }
                                Some(acts)
                            }
                            Err(e) => {
                                self.set_toast(e, true);
                                Some(Vec::new())
                            }
                        }
                    }
                    SidebarNavItem::NewChat { soul_id } => {
                        match self.create_chat_for_sidebar_soul(&soul_id) {
                            Ok(acts) => {
                                self.sidebar_focused = false;
                                Some(acts)
                            }
                            Err(e) => {
                                self.set_toast(e, true);
                                Some(Vec::new())
                            }
                        }
                    }
                    SidebarNavItem::NewBot => {
                        self.sidebar_focused = false;
                        Some(self.open_new_bot_flow())
                    }
                    SidebarNavItem::Plugin { id } => {
                        self.sidebar_focused = false;
                        let acts = self.open_settings_at(SettingsTab::Plugins);
                        self.open_plugin_detail(&id);
                        Some(acts)
                    }
                    SidebarNavItem::Actor { id, .. } => {
                        if self.lab_mode {
                            self.lab_session.current_actor = ActorId::new(id.as_str());
                            self.set_toast(format!("Speaking as {id}"), false);
                        }
                        Some(Vec::new())
                    }
                }
            }
            _ => None,
        }
    }

    /// Shift+Up/Down chat switching and Shift+Delete delete-confirm while
    /// the sidebar is visible and no overlay is open. Returns `Some` only
    /// when the key takes its chat meaning (sidebar visible, no modal);
    /// otherwise `None` so closed-sidebar/modal behavior stays untouched.
    /// Switching mirrors the sidebar click path exactly (composer draft
    /// untouched). Shift+Delete arms the existing `delete_confirm` y/n
    /// flow, which converges with the context menu on `conv_delete_chat`.
    pub fn sidebar_chat_nav_key(&mut self, key: KeyEvent) -> Option<Vec<AppAction>> {
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let is_delete = key.code == KeyCode::Delete && shift;
        let is_nav = matches!(key.code, KeyCode::Up | KeyCode::Down) && shift;
        if !is_delete && !is_nav {
            return None;
        }
        if !self.sidebar_effectively_visible(self.last_viewport.width)
            || !self.effective_overlay_stack().is_empty()
        {
            return None;
        }
        if is_delete {
            self.conv.delete_confirm = Some(self.chats.active_chat_id.clone());
            self.sync_overlay_stack();
            return Some(Vec::new());
        }
        let fired_latest: std::collections::BTreeMap<String, u64> = self
            .fired_promises_by_chat()
            .iter()
            .map(|(chat_id, (_, latest))| (chat_id.clone(), *latest))
            .collect();
        let order: Vec<String> = crate::chat_search::visible_chats_ordered(
            &self.chats,
            &self.timelines,
            self.conv.chat_filter.as_deref(),
            &fired_latest,
        )
        .iter()
        .map(|c| c.id.clone())
        .collect();
        if order.len() <= 1 {
            return Some(Vec::new());
        }
        let current = order
            .iter()
            .position(|id| *id == self.chats.active_chat_id)
            .unwrap_or(0);
        let next = match key.code {
            KeyCode::Down => (current + 1) % order.len(),
            _ => current.checked_sub(1).unwrap_or(order.len() - 1),
        };
        let next_id = order[next].clone();
        match self.select_sidebar_chat(&next_id) {
            Ok(acts) => Some(acts),
            Err(e) => {
                self.set_toast(e, true);
                Some(Vec::new())
            }
        }
    }

    /// Localized status strings for the resolved UI locale.
    #[must_use]
    pub fn strings(&self) -> std::sync::Arc<crate::locale::UiStrings> {
        let config_dir = crate::config::config_dir_from_path(&self.paths.config_path);
        crate::locale::strings(&self.locale, Some(&config_dir))
    }

    /// Chats with a running turn (seeded from the single running turn today;
    /// future concurrent turns extend the returned set).
    #[must_use]
    pub fn busy_chats(&self) -> BTreeSet<String> {
        self.turn
            .chat_id()
            .map_or_else(BTreeSet::new, |c| BTreeSet::from([c.to_owned()]))
    }

    /// Maps a promise to a local chat: first stored chat whose `place_id`
    /// is among the promise's places. `None` = unmapped (global surface).
    fn promise_chat_id(&self, item: &monoharness_gateway::PromiseListItem) -> Option<String> {
        let by_place =
            |c: &crate::config::LocalChatEntry| item.places.iter().any(|p| p == &c.place_id);
        self.chats
            .chats
            .iter()
            .find(|c| {
                by_place(c)
                    && (self.selected_soul_id.is_none()
                        || c.soul_id.as_deref() == self.selected_soul_id.as_deref())
            })
            .or_else(|| {
                // Never map another soul's promise onto this soul's chat when
                // places collide across souls; unbound legacy chats match only
                // in legacy (no-selection) mode.
                if self.selected_soul_id.is_some() {
                    None
                } else {
                    self.chats.chats.iter().find(|c| by_place(c))
                }
            })
            .map(|c| c.id.clone())
    }

    /// Applies a `promises.list` snapshot; returns condition labels of
    /// promises that newly became overdue (never announced, not acked).
    pub fn apply_promises(
        &mut self,
        items: Vec<monoharness_gateway::PromiseListItem>,
    ) -> Vec<String> {
        let present: std::collections::BTreeSet<String> =
            items.iter().map(|i| self.promise_key(&i.id)).collect();
        self.promise_acks.retain(|id| present.contains(id));
        self.promise_seen_fired.retain(|id| present.contains(id));
        let mut newly = Vec::new();
        for item in &items {
            if item.overdue
                && !self
                    .promise_seen_fired
                    .contains(&self.promise_key(&item.id))
                && !self.promise_acks.contains(&self.promise_key(&item.id))
            {
                newly.push(item.condition.clone());
            }
        }
        for item in &items {
            if item.overdue {
                let key = self.promise_key(&item.id);
                self.promise_seen_fired.insert(key);
            }
        }
        self.promises = items;
        newly
    }

    /// Fired, unacknowledged promises per chat: `(count, latest due ms)`.
    #[must_use]
    pub fn fired_promises_by_chat(&self) -> std::collections::BTreeMap<String, (usize, u64)> {
        let mut out: std::collections::BTreeMap<String, (usize, u64)> =
            std::collections::BTreeMap::new();
        for item in &self.promises {
            if !item.overdue || self.promise_acks.contains(&self.promise_key(&item.id)) {
                continue;
            }
            if let Some(chat_id) = self.promise_chat_id(item) {
                let e = out.entry(chat_id).or_insert((0, 0));
                e.0 += 1;
                e.1 = e.1.max(item.due_ms);
            }
        }
        out
    }

    /// Earliest future (not overdue) promise per mapped chat.
    #[must_use]
    pub fn future_promise_by_chat(
        &self,
    ) -> std::collections::BTreeMap<String, monoharness_gateway::PromiseListItem> {
        let mut out: std::collections::BTreeMap<String, monoharness_gateway::PromiseListItem> =
            std::collections::BTreeMap::new();
        for item in &self.promises {
            if item.overdue {
                continue;
            }
            if let Some(chat_id) = self.promise_chat_id(item) {
                match out.get(&chat_id) {
                    Some(cur) if cur.due_ms <= item.due_ms => {}
                    _ => {
                        out.insert(chat_id, item.clone());
                    }
                }
            }
        }
        out
    }

    /// Fired, unacknowledged promises with no mapped chat (header badge).
    #[must_use]
    pub fn unmapped_fired_count(&self) -> usize {
        self.promises
            .iter()
            .filter(|i| {
                i.overdue
                    && !self.promise_acks.contains(&self.promise_key(&i.id))
                    && self.promise_chat_id(i).is_none()
            })
            .count()
    }

    /// Acknowledges fired promises mapped to `chat_id` (on chat open).
    pub fn ack_promises_for_chat(&mut self, chat_id: &str) {
        let ids: Vec<String> = self
            .promises
            .iter()
            .filter(|i| i.overdue && self.promise_chat_id(i).as_deref() == Some(chat_id))
            .map(|i| self.promise_key(&i.id))
            .collect();
        self.promise_acks.extend(ids);
    }

    /// Whether the greeting hero is currently showing (empty chat, no
    /// queued draft, no overlay, not dismissed by a chip activation).
    #[must_use]
    pub fn hero_showing(&self) -> bool {
        !self.greeting.is_empty()
            && !self.has_open_overlay()
            && self.turn.queued_len() == 0
            && self
                .timelines
                .get(&self.chats.active_chat_id)
                .is_none_or(|t| t.is_empty())
            && crate::greeting::hero_visible(
                &self.greeting,
                self.last_viewport.width,
                self.last_viewport.height,
            )
    }

    /// Placeholder text while a lull hint shows (replaces the default hint).
    #[must_use]
    pub fn lull_placeholder(&self) -> Option<String> {
        self.lull_hint
            .as_ref()
            .map(|h| format!("{} · Esc sembunyikan ✕", h.text))
    }

    /// Evaluates the idle lull hint (runtime tick edge; injected clock
    /// via `gov.now()`). Fires once per budget window, never while busy.
    pub fn evaluate_lull(&mut self) {
        let now_ms = self.gov.now();
        if self.last_activity_ms == 0 {
            self.last_activity_ms = now_ms;
            return;
        }
        let level = self.prefs.conv.concierge_level;
        let active_id = self.chats.active_chat_id.clone();
        let chat_non_empty = self
            .timelines
            .get(&active_id)
            .is_some_and(|t| !t.is_empty());
        if !level.shows_lulls()
            || self.is_busy()
            || self.has_open_overlay()
            || !chat_non_empty
            || self.hero_showing()
        {
            self.lull_hint = None;
            return;
        }
        if self.lull_hint.is_some()
            || now_ms.saturating_sub(self.last_activity_ms) < crate::concierge::LULL_IDLE_MS
        {
            return;
        }
        let kind = if self.future_promise_by_chat().contains_key(&active_id) {
            crate::concierge::LullKind::Promise
        } else {
            crate::concierge::LullKind::Generic
        };
        if self.concierge_budgets.can_show(
            &active_id,
            kind,
            now_ms,
            &self.prefs.conv.concierge_retired_until,
        ) {
            self.concierge_budgets
                .record_shown(&active_id, kind, now_ms);
            self.lull_hint = Some(crate::concierge::LullHint {
                chat_id: active_id,
                kind,
                text: crate::concierge::lull_text(kind, self.greeting_seed).to_owned(),
            });
        }
    }

    /// Concierge pre-handler: lull dismiss/ignore precedence and idle
    /// touch. `Some` = consumed.
    fn handle_concierge_key(&mut self, key: KeyEvent) -> Option<Vec<AppAction>> {
        let now_ms = self.gov.now();
        if let Some(hint) = self.lull_hint.take() {
            match key.code {
                KeyCode::Esc => {
                    self.concierge_budgets.dismiss(hint.kind);
                    self.last_activity_ms = now_ms;
                    return Some(Vec::new());
                }
                KeyCode::Char(_) => {
                    if self.concierge_budgets.ignore(
                        hint.kind,
                        &mut self.prefs.conv.concierge_retired_until,
                        now_ms,
                    ) {
                        self.persist_prefs();
                    }
                }
                _ => {
                    self.lull_hint = Some(hint);
                }
            }
        }
        self.last_activity_ms = now_ms;
        None
    }

    /// Displays a transient toast notification.
    pub fn set_toast(&mut self, text: impl Into<String>, is_error: bool) {
        self.toast = Some(ToastMessage {
            text: text.into(),
            is_error,
            ticks_remaining: 75,
        });
    }

    /// Appends a timeline item to the chat and persists user/assistant messages to `tui_chats.json`.
    pub fn push_timeline_item(&mut self, chat_id: &str, item: ChatTimelineItem) {
        let persist_msg = match &item {
            ChatTimelineItem::UserMessage {
                sender,
                text,
                timestamp_ms,
                ..
            } => Some(StoredChatMessagePreview {
                role: "user".to_owned(),
                sender: sender.clone(),
                text_preview: text.clone(),
                timestamp_ms: *timestamp_ms,
                duration_ms: None,
            }),
            ChatTimelineItem::AssistantMessage {
                text,
                duration_ms,
                timestamp_ms,
            } => Some(StoredChatMessagePreview {
                role: "assistant".to_owned(),
                sender: self.selected_soul_display(),
                text_preview: text.clone(),
                timestamp_ms: *timestamp_ms,
                duration_ms: *duration_ms,
            }),
            _ => None,
        };
        let is_reply = matches!(item, ChatTimelineItem::AssistantMessage { .. });
        let entry = self.timelines.entry(chat_id.to_owned()).or_default();
        entry.push(item);
        if is_reply {
            self.conv.last_reply = Some((chat_id.to_owned(), entry.len() - 1));
        }
        if let Some(msg) = persist_msg {
            self.chats.append_message(chat_id, msg);
            self.persist_chats();
        }
        if self.chats.active_chat_id == chat_id && self.auto_scroll {
            self.chat_scroll = usize::MAX;
        }
    }

    /// Active chat timeline items.
    #[must_use]
    pub fn active_timeline(&self) -> &[ChatTimelineItem] {
        self.timelines
            .get(&self.chats.active_chat_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Looks up a built-in plugin preset from the active `config_schema` (falling back to the
    /// compiled-in `monoharness_gateway::plugin_presets` registry).
    #[must_use]
    pub fn find_plugin_preset(&self, id: &str) -> Option<PluginPreset> {
        self.config_schema
            .plugin_presets
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .or_else(|| monoharness_gateway::find_plugin_preset(id))
    }

    /// Refreshes plugin entries from `gateway_cfg` while preserving live [`PluginUiState`].
    pub fn refresh_plugins_from_config(&mut self) {
        let prev_states: HashMap<String, PluginUiState> = self
            .plugins
            .iter()
            .map(|p| (p.id.clone(), p.state.clone()))
            .collect();
        let mut next = build_plugin_entries_with_presets(
            &self.gateway_cfg,
            &self.paths,
            &self.config_schema.plugin_presets,
        );
        for item in &mut next {
            if let Some(prev) = prev_states.get(&item.id) {
                item.state = prev.clone();
            }
        }
        self.plugins = next;
    }

    /// Sets live [`PluginUiState`] for `plugin_id`.
    pub fn set_plugin_state(&mut self, plugin_id: &str, state: PluginUiState) {
        if let Some(p) = self.plugins.iter_mut().find(|p| p.id == plugin_id) {
            p.state = state;
        }
    }

    /// Persists `TuiPreferences` to `<config_dir>/tui.toml`.
    pub fn persist_prefs(&self) {
        let path = TuiPreferences::path_for_config(&self.paths.config_path);
        let _ = self.prefs.save_to_path(&path);
    }

    /// Persists `LocalChatStore` to `<data_dir>/tui_chats.json`.
    pub fn persist_chats(&self) {
        let path = LocalChatStore::path_for_data_dir(&self.paths.data_dir);
        let _ = self.chats.save_to_path(&path);
    }

    /// Refreshes `SecretsUiSummary` keys from `secrets.toml` (without reading plaintext values).
    pub fn refresh_secrets_summary(&mut self) {
        if let Ok((top, env_keys)) = list_secret_keys(&self.paths.secrets_path) {
            self.secrets_summary.top_level_keys = top;
            self.secrets_summary.env_keys = env_keys;
        }
    }

    /// Builds the full list of slash commands for the current mode (`lab_mode` + Gateway commands).
    #[must_use]
    pub fn available_slash_commands(&self) -> Vec<SlashCommandItem> {
        let mut cmds = vec![
            SlashCommandItem {
                name: "chats".to_owned(),
                usage: "/chats".to_owned(),
                description: "Search and switch between local chats".to_owned(),
                current_value: Some(format!(
                    "{} chats",
                    self.chats
                        .chats
                        .iter()
                        .filter(|c| {
                            self.selected_soul_id.is_none()
                                || c.soul_id.as_deref() == self.selected_soul_id.as_deref()
                        })
                        .count()
                )),
                icon: "≡",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "souls".to_owned(),
                usage: "/souls".to_owned(),
                description: "Souls: list, switch, create, configure, delete, grants, delegations"
                    .to_owned(),
                current_value: self
                    .selected_soul_id
                    .as_ref()
                    .map(|_| self.selected_soul_display()),
                icon: "Ψ",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "marketplace".to_owned(),
                usage: "/marketplace".to_owned(),
                description: "Browse and install official & GitHub plugins online".to_owned(),
                current_value: None,
                icon: "⊕",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "reset".to_owned(),
                usage: "/reset".to_owned(),
                description: "Erase memory by scope — All, Your Data, or a person".to_owned(),
                current_value: Some("scoped, typed confirmation".to_owned()),
                icon: "⌫",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "effort".to_owned(),
                usage: "/effort [auto|low|medium|high|max]".to_owned(),
                description: "Set or cycle model reasoning effort".to_owned(),
                current_value: Some(
                    self.gateway_cfg
                        .model
                        .reasoning_effort
                        .map_or("auto", monoharness_reason::ReasoningEffort::as_str)
                        .to_owned(),
                ),
                icon: "⚡",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "setup".to_owned(),
                usage: "/setup".to_owned(),
                description: "Open provider & API key Setup Wizard".to_owned(),
                current_value: self.gateway_offline.then(|| "offline".to_owned()),
                icon: "⚙",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "new".to_owned(),
                usage: "/new [name]".to_owned(),
                description: "Create a new local chat (same persistent soul)".to_owned(),
                current_value: None,
                icon: "+",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "rename".to_owned(),
                usage: "/rename <title>".to_owned(),
                description: "Rename active chat and lock against auto-retitle".to_owned(),
                current_value: Some(self.chats.active_chat().title.clone()),
                icon: "✎",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "delete".to_owned(),
                usage: "/delete".to_owned(),
                description: "Delete active chat (or clear if it is the last chat)".to_owned(),
                current_value: None,
                icon: "✕",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "clear".to_owned(),
                usage: "/clear".to_owned(),
                description: "Clear active chat viewport".to_owned(),
                current_value: None,
                icon: "⌫",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "attach".to_owned(),
                usage: "/attach <path>".to_owned(),
                description: "Attach image/PDF card or import file via workspace".to_owned(),
                current_value: if self.composer.pending_attachments.is_empty() {
                    None
                } else {
                    Some(format!(
                        "{} attached",
                        self.composer.pending_attachments.len()
                    ))
                },
                icon: "⊕",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "detach".to_owned(),
                usage: "/detach [id]".to_owned(),
                description: "Remove attachment #id or clear all pending cards".to_owned(),
                current_value: None,
                icon: "✕",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "copy".to_owned(),
                usage: "/copy".to_owned(),
                description: "Copy latest assistant reply to clipboard".to_owned(),
                current_value: None,
                icon: "⎘",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "settings".to_owned(),
                usage: "/settings".to_owned(),
                description: "Open 8-tab Settings overlay".to_owned(),
                current_value: Some(format!("{} tabs", SettingsTab::ALL.len())),
                icon: "⚙",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "log".to_owned(),
                usage: "/log".to_owned(),
                description: "Open the runtime log (levels, sources, search)".to_owned(),
                current_value: Some(self.log_error_summary()),
                icon: "§",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "doctor".to_owned(),
                usage: "/doctor".to_owned(),
                description: "Check config, secrets, provider, plugins, embedder and data dir"
                    .to_owned(),
                current_value: None,
                icon: "+",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "retry".to_owned(),
                usage: "/retry".to_owned(),
                description: "Retry failed boot or re-run the last interrupted/failed turn"
                    .to_owned(),
                current_value: None,
                icon: "↻",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "reload".to_owned(),
                usage: "/reload".to_owned(),
                description: "Reload monoharness.toml, RBAC, plugins, and provider live".to_owned(),
                current_value: None,
                icon: "⟳",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "plugins".to_owned(),
                usage: "/plugins".to_owned(),
                description: "Open Plugins settings & TOML editor".to_owned(),
                current_value: Some(self.plugins_live_summary()),
                icon: "◈",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "model".to_owned(),
                usage: "/model".to_owned(),
                description: if self.gateway_offline {
                    "Configure provider and model (Gateway offline)".to_owned()
                } else {
                    format!("Pick provider and model (now {})", self.model_name)
                },
                current_value: Some(if self.gateway_offline {
                    "no-model".to_owned()
                } else {
                    self.model_name.clone()
                }),
                icon: "◆",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "valve".to_owned(),
                usage: "/valve".to_owned(),
                description: "Open Valve policy & toggles".to_owned(),
                current_value: Some(self.valve_mode.clone()),
                icon: "⛨",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "help".to_owned(),
                usage: "/help".to_owned(),
                description: "Show available commands".to_owned(),
                current_value: None,
                icon: "?",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "lab".to_owned(),
                usage: "/lab".to_owned(),
                description: if self.lab_mode {
                    "Lab simulation active (use /exit to leave)".to_owned()
                } else {
                    "Enter Lab multi-actor & brain trace mode".to_owned()
                },
                current_value: Some(if self.lab_mode { "on" } else { "off" }.to_owned()),
                icon: "⚗",
                lab_only: false,
                from_plugin: None,
            },
            SlashCommandItem {
                name: "exit".to_owned(),
                usage: "/exit".to_owned(),
                description: if self.lab_mode {
                    "Exit Lab mode back to normal chat".to_owned()
                } else {
                    "Quit MonoHarness TUI".to_owned()
                },
                current_value: None,
                icon: "⏻",
                lab_only: false,
                from_plugin: None,
            },
        ];

        if self.lab_mode {
            cmds.push(SlashCommandItem {
                name: "as".to_owned(),
                usage: "/as <actor>".to_owned(),
                description: "Switch simulated sender actor".to_owned(),
                current_value: Some(self.lab_session.current_actor.as_str().to_owned()),
                icon: "☺",
                lab_only: true,
                from_plugin: None,
            });
            cmds.push(SlashCommandItem {
                name: "group".to_owned(),
                usage: "/group <name> <members...>".to_owned(),
                description: "Enter simulated multi-actor group".to_owned(),
                current_value: if self.lab_session.is_group {
                    Some(self.lab_session.place.as_str().to_owned())
                } else {
                    None
                },
                icon: "◎",
                lab_only: true,
                from_plugin: None,
            });
            cmds.push(SlashCommandItem {
                name: "dm".to_owned(),
                usage: "/dm [actor]".to_owned(),
                description: "Return to 1:1 DM simulation".to_owned(),
                current_value: None,
                icon: "✉",
                lab_only: true,
                from_plugin: None,
            });
            cmds.push(SlashCommandItem {
                name: "brain".to_owned(),
                usage: "/brain".to_owned(),
                description: "Toggle brain telemetry lines in Lab mode".to_owned(),
                current_value: Some(
                    if self.prefs.show_brain_trace {
                        "on"
                    } else {
                        "off"
                    }
                    .to_owned(),
                ),
                icon: "⌘",
                lab_only: true,
                from_plugin: None,
            });
        }

        cmds.push(SlashCommandItem {
            name: "provider".to_owned(),
            usage: "/provider".to_owned(),
            description: "Log in to providers, add a custom provider, enable local ones".to_owned(),
            current_value: self
                .catalog
                .login_status(self.gateway_cfg.model.catalog_provider.as_deref()),
            icon: "⚿",
            lab_only: false,
            from_plugin: None,
        });
        cmds.push(SlashCommandItem {
            name: "usage".to_owned(),
            usage: "/usage".to_owned(),
            description: "Tokens per purpose today and budget left".to_owned(),
            current_value: Some(format!(
                "{}/{}",
                self.daily_tokens_used, self.daily_token_budget
            )),
            icon: "Σ",
            lab_only: false,
            from_plugin: None,
        });
        for (name, description, icon) in [
            (
                "approvals",
                "Pending approvals (grant or deny, including adapter holds)",
                "⚑",
            ),
            ("people", "Persons, accounts, roles and account links", "☺"),
            (
                "policy",
                "Read-only valve toggles, absolute lines, Cedar rules and RBAC",
                "§",
            ),
            (
                "activity",
                "Read-only feed of adapter messages and what the soul did",
                "≡",
            ),
            ("events", "Event log with filters, explain and traces", "▤"),
            ("promises", "Promises and reminders by due date", "◷"),
            (
                "status",
                "Gateway owner, data dir, model, plugins, queue and budget",
                "ℹ",
            ),
        ] {
            cmds.push(SlashCommandItem {
                name: name.to_owned(),
                usage: format!("/{name}"),
                description: description.to_owned(),
                current_value: None,
                icon,
                lab_only: false,
                from_plugin: None,
            });
        }

        for (name, usage, description, icon) in [
            (
                "why",
                "/why",
                "Explain the valve decision behind the latest reply",
                "?",
            ),
            (
                "export",
                "/export [path]",
                "Write this chat as Markdown (default <data_dir>/exports/)",
                "⇩",
            ),
            (
                "chat",
                "/chat pin | search <text>",
                "Pin the chat, or filter the chat list by title and text",
                "≡",
            ),
            (
                "notify",
                "/notify off|bell|desktop|both",
                "Notify when unfocused and a reply arrives",
                "♪",
            ),
            (
                "preview",
                "/preview on|off",
                "Show the reply draft while the model writes",
                "…",
            ),
        ] {
            cmds.push(SlashCommandItem {
                name: name.to_owned(),
                usage: usage.to_owned(),
                description: description.to_owned(),
                current_value: match name {
                    "notify" => Some(self.prefs.conv.notifications.label().to_owned()),
                    "preview" => Some(
                        if self.prefs.conv.live_draft_preview {
                            "on"
                        } else {
                            "off"
                        }
                        .to_owned(),
                    ),
                    _ => None,
                },
                icon,
                lab_only: false,
                from_plugin: None,
            });
        }

        for spec in &self.gateway_commands {
            if cmds.iter().any(|c| c.name == spec.name) {
                continue;
            }
            cmds.push(SlashCommandItem {
                name: spec.name.clone(),
                usage: spec
                    .usage
                    .clone()
                    .unwrap_or_else(|| format!("/{}", spec.name)),
                description: spec.summary.clone(),
                current_value: spec.owner_plugin.as_ref().map(|b| b.as_str().to_owned()),
                icon: "›",
                lab_only: false,
                from_plugin: spec.owner_plugin.as_ref().map(|b| b.as_str().to_owned()),
            });
        }

        cmds
    }

    /// Updates `self.autocomplete` based on current composer `/` prefix.
    pub fn filter_autocomplete(&mut self) {
        if !self.composer.is_slash_mode() {
            self.autocomplete.clear();
            self.autocomplete_idx = 0;
            return;
        }
        let query = self
            .composer
            .text
            .trim_start()
            .trim_start_matches('/')
            .to_ascii_lowercase();
        let mut matches: Vec<SlashCommandItem> = self
            .available_slash_commands()
            .into_iter()
            .filter(|cmd| {
                query.is_empty()
                    || cmd.name.to_ascii_lowercase().starts_with(&query)
                    || cmd.name.to_ascii_lowercase().contains(&query)
                    || cmd.description.to_ascii_lowercase().contains(&query)
            })
            .collect();
        if matches.len() <= self.autocomplete_idx {
            self.autocomplete_idx = 0;
        }
        self.autocomplete.clear();
        self.autocomplete.append(&mut matches);
        self.sync_autocomplete_window();
    }

    /// The `/` menu is open while the composer starts with `/`, has no space yet and some command
    /// matches (it closes on Esc, Enter, or when the text stops fitting).
    #[must_use]
    pub fn slash_menu_open(&self) -> bool {
        let t = self.composer.text.trim_start();
        self.composer.is_slash_mode()
            && !t.contains(char::is_whitespace)
            && !self.autocomplete.is_empty()
    }

    /// Rows the slash menu wants (at most 10, or `autocomplete_limit` when smaller).
    #[must_use]
    pub fn autocomplete_visible_rows(&self) -> usize {
        self.autocomplete
            .len()
            .min(self.prefs.autocomplete_limit.clamp(1, 10))
    }

    fn sync_autocomplete_window(&mut self) {
        let visible = self.autocomplete_visible_rows();
        self.autocomplete_off = crate::render::scroll_window(
            self.autocomplete_idx,
            self.autocomplete_off,
            visible,
            self.autocomplete.len(),
        );
    }

    /// Moves the slash selection by `delta` rows (wrapping), keeping it on screen.
    pub fn autocomplete_move(&mut self, delta: isize) {
        let n = self.autocomplete.len();
        if n == 0 {
            return;
        }
        let cur = self.autocomplete_idx as isize;
        self.autocomplete_idx = (cur + delta).rem_euclid(n as isize) as usize;
        self.sync_autocomplete_window();
    }

    /// Moves the slash selection by one page without wrapping.
    pub fn autocomplete_page(&mut self, down: bool) {
        let n = self.autocomplete.len();
        if n == 0 {
            return;
        }
        let page = self.autocomplete_visible_rows().max(1);
        self.autocomplete_idx = if down {
            (self.autocomplete_idx + page).min(n - 1)
        } else {
            self.autocomplete_idx.saturating_sub(page)
        };
        self.sync_autocomplete_window();
    }

    fn log_error_summary(&self) -> String {
        let errors = self
            .log
            .entries
            .snapshot()
            .iter()
            .filter(|e| e.level == RunLogLevel::Error)
            .count();
        match errors {
            1 => "1 error".to_owned(),
            n => format!("{n} errors"),
        }
    }

    fn plugins_live_summary(&self) -> String {
        let installed: Vec<_> = self.plugins.iter().filter(|p| p.installed).collect();
        let running = installed
            .iter()
            .filter(|p| p.state == crate::settings::PluginUiState::Running)
            .count();
        format!("{running}/{} running", installed.len())
    }

    /// Returns `true` when the `workspace` plugin is currently running.
    #[must_use]
    pub fn is_workspace_plugin_active(&self) -> bool {
        self.plugins
            .iter()
            .any(|p| p.id == "workspace" && matches!(p.state, PluginUiState::Running))
    }

    /// Returns `true` when the `pdf-reader` plugin is currently running.
    #[must_use]
    pub fn is_pdf_reader_plugin_active(&self) -> bool {
        self.plugins
            .iter()
            .any(|p| p.id == "pdf-reader" && matches!(p.state, PluginUiState::Running))
    }

    fn handle_supported_attachment(&mut self, att: PendingAttachment) {
        let is_pdf = matches!(
            &att.kind,
            PendingAttachmentKind::Document { mime, .. }
                if mime.eq_ignore_ascii_case("application/pdf")
        );
        if is_pdf {
            if self.is_pdf_reader_plugin_active() {
                let label = att.label.clone();
                let id = self.composer.add_attachment(att);
                self.set_toast(format!("Attached #{id}: {label}"), false);
            } else if self.is_workspace_plugin_active() {
                if let Some(src) = att.source_path {
                    self.handle_host_file_path_import(&src);
                }
            } else {
                self.set_toast(
                    "PDF requires 'workspace' plugin — start it from PLUGINS or /settings",
                    true,
                );
            }
            return;
        }
        let label = att.label.clone();
        let id = self.composer.add_attachment(att);
        self.set_toast(format!("Attached #{id}: {label}"), false);
    }

    #[must_use]
    fn current_actor_id_str(&self) -> &str {
        if self.lab_mode {
            self.lab_session.current_actor.as_str()
        } else {
            self.lab_session.owner_actor.as_str()
        }
    }

    fn handle_host_file_path_import(&mut self, path: &Path) {
        let fname = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("file")
            .to_owned();
        if !self.is_workspace_plugin_active() {
            self.set_toast(
                format!(
                    "Workspace plugin inactive — start 'workspace' plugin to import '{fname}' into Mono's workspace"
                ),
                true,
            );
            return;
        }
        match import_host_file_to_workspace(
            path,
            &self.paths.config_path,
            &self.paths.data_dir,
            self.current_actor_id_str(),
        ) {
            Ok(rel_path) => {
                let prefix_space = self
                    .composer
                    .text
                    .chars()
                    .last()
                    .is_some_and(|c| !c.is_whitespace());
                if prefix_space {
                    self.composer.insert_char(' ');
                }
                self.composer.insert_str(&rel_path);
                self.set_toast(format!("Imported to workspace: {rel_path}"), false);
            }
            Err(err) => {
                self.set_toast(err, true);
            }
        }
    }

    /// Returns `true` when any overlay or modal surface is currently open.
    #[must_use]
    pub fn has_open_overlay(&self) -> bool {
        !self.effective_overlay_stack().is_empty()
    }

    /// Reconciles `self.overlays` with active overlay fields and returns a snapshot stack.
    #[must_use]
    pub fn effective_overlay_stack(&self) -> OverlayStack {
        let mut stack = self.overlays.clone();
        reconcile_overlay_stack(self, &mut stack);
        stack
    }

    /// Synchronizes `self.overlays` in place with all active overlay fields.
    pub fn sync_overlay_stack(&mut self) {
        let mut stack = std::mem::take(&mut self.overlays);
        reconcile_overlay_stack(self, &mut stack);
        self.overlays = stack;
    }

    fn active_overlay_accepts_text_paste(&self) -> bool {
        let stack = self.effective_overlay_stack();
        match stack.top().map(|e| e.id) {
            None => true,
            Some(OverlayId::Help) => false,
            Some(OverlayId::Palette) => true,
            Some(OverlayId::Log) => self.log.searching,
            Some(OverlayId::Governance) => self.gov.prompt.is_some(),
            Some(OverlayId::Catalog) => matches!(
                self.catalog.screen,
                crate::catalog_ui::Screen::Picker
                    | crate::catalog_ui::Screen::LoginList
                    | crate::catalog_ui::Screen::KeyEntry
                    | crate::catalog_ui::Screen::CustomForm
            ),
            Some(OverlayId::Settings) => {
                self.settings.confirm.is_none() && self.settings.install.is_none()
            }
            Some(OverlayId::Wizard) => self.wizard.as_ref().is_some_and(|w| {
                matches!(
                    w.step,
                    WizardStep::Step1Provider
                        | WizardStep::StepEndpoint
                        | WizardStep::StepKey
                        | WizardStep::StepModel
                )
            }),
            Some(OverlayId::ConvModal) => {
                self.conv.history_search.is_some() || self.conv.chat_search_input
            }
            Some(OverlayId::ContextMenu) => {
                self.context_menu.as_ref().is_some_and(|m| m.is_editing())
            }
            Some(OverlayId::ResetModal) => {
                self.reset_modal.as_ref().is_some_and(|m| m.is_confirm())
            }
        }
    }

    /// Handles bracketed paste (`Event::Paste`) or clipboard text paste across the top active
    /// overlay (`OverlayStack`) or the main chat composer (smart media/PDF cards, workspace-gated
    /// host file imports, and `[Paste #N, +L lines]` long-text collapse).
    pub fn handle_paste(&mut self, raw: &str) -> Vec<AppAction> {
        self.selection = None;
        self.sync_overlay_stack();
        match self.effective_overlay_stack().top().map(|e| e.id) {
            Some(OverlayId::Help) => return Vec::new(),
            Some(OverlayId::Palette) => {
                if let Some(p) = &mut self.ux.palette {
                    let _ = p.paste_text(raw);
                }
                return Vec::new();
            }
            Some(OverlayId::Log) => {
                if self.log.searching {
                    let _ = self.log.paste_text(raw);
                }
                return Vec::new();
            }
            Some(OverlayId::Governance) => {
                if let Some(p) = &mut self.gov.prompt {
                    let mut ti = TextInput::new(false).with_value(std::mem::take(&mut p.text));
                    let _ = ti.paste_text(raw);
                    p.text = ti.value;
                    if p.purpose == crate::views::PromptFor::ActivitySearch {
                        self.gov.activity.search = p.text.clone();
                    }
                }
                return Vec::new();
            }
            Some(OverlayId::Catalog) => {
                let _ = self.catalog.paste_text(raw);
                return Vec::new();
            }
            Some(OverlayId::Settings) => {
                let _ = self.handle_settings_paste(raw);
                return Vec::new();
            }
            Some(OverlayId::Wizard) => {
                if let Some(w) = &mut self.wizard {
                    let _ = w.paste_text(raw);
                }
                return Vec::new();
            }
            Some(OverlayId::ConvModal) => {
                let _ = self.conv_paste(raw);
                return Vec::new();
            }
            Some(OverlayId::ResetModal) => {
                if let Some(m) = &mut self.reset_modal {
                    let _ = m.typed.paste_text(raw);
                }
                return Vec::new();
            }
            Some(OverlayId::ContextMenu) => {
                if let Some(m) = &mut self.context_menu
                    && let Some(editor) = &mut m.editor
                {
                    let _ = editor.paste_text(raw);
                }
                return Vec::new();
            }
            None => {}
        }

        if let Some(card) = &mut self.active_interaction
            && card.paste_text(raw)
        {
            return Vec::new();
        }

        let items = classify_paste_input(raw);
        let mut handled_paths_or_media = false;
        for item in items {
            match item {
                PasteItem::Attach(att)
                    if !matches!(att.kind, PendingAttachmentKind::LongText { .. }) =>
                {
                    handled_paths_or_media = true;
                    self.handle_supported_attachment(att);
                }
                PasteItem::PlainPath(path_str) => {
                    handled_paths_or_media = true;
                    self.handle_host_file_path_import(Path::new(&path_str));
                }
                PasteItem::Attach(_) | PasteItem::PlainText(_) => {}
            }
        }
        if !handled_paths_or_media {
            let sanitized = sanitize_paste(raw, true);
            let collapsed = self.composer.paste_collapse.collapse_if_large(&sanitized);
            self.composer.insert_str(&collapsed);
        }
        self.filter_autocomplete();
        Vec::new()
    }

    /// Routes one terminal event. Resize and focus-gain only force a redraw (focus-gain also
    /// clears, since another program may have painted over the screen); no state changes.
    pub fn handle_terminal_event(
        &mut self,
        ev: Event,
        hit: &HitRegions,
        viewport: Rect,
    ) -> EventOutcome {
        self.last_viewport = viewport;
        self.log.view_rows = viewport
            .height
            .saturating_sub(crate::log::LOG_CHROME_ROWS)
            .max(1) as usize;
        self.catalog.view_rows = viewport.height.saturating_sub(5).max(1) as usize;
        self.gov.view_rows = viewport
            .height
            .saturating_sub(crate::views::GOV_CHROME_ROWS)
            .max(1) as usize;
        if let Some(p) = &mut self.ux.palette {
            p.view_rows = (20u16.min(viewport.height)).saturating_sub(4).max(1) as usize;
        }
        self.sync_overlay_stack();
        match ev {
            Event::Key(k) => EventOutcome {
                actions: self.handle_key_event(k),
                redraw: true,
                clear: false,
            },
            Event::Mouse(m) => EventOutcome {
                actions: self.handle_mouse_event(m, hit, viewport),
                redraw: true,
                clear: false,
            },
            Event::Paste(text) => EventOutcome {
                actions: self.handle_paste(&text),
                redraw: true,
                clear: false,
            },
            Event::Resize(..) => {
                if viewport.width < crate::render::MIN_SIDEBAR_COLS {
                    self.sidebar_hover = false;
                    self.sidebar_anim.snap_hidden();
                }
                EventOutcome {
                    actions: Vec::new(),
                    redraw: true,
                    clear: false,
                }
            }
            Event::FocusGained => {
                self.conv_focus(true);
                EventOutcome {
                    actions: Vec::new(),
                    redraw: true,
                    clear: true,
                }
            }
            Event::FocusLost => {
                self.conv_focus(false);
                EventOutcome::default()
            }
        }
    }

    /// Handles a key event across the active [`OverlayStack`], Approval card, or Chat composer.
    pub fn handle_key_event(&mut self, key: KeyEvent) -> Vec<AppAction> {
        if !is_key_press(key) {
            return Vec::new();
        }
        self.sync_overlay_stack();
        let actions = self.handle_key_event_inner(key);
        self.sync_overlay_stack();
        actions
    }

    fn handle_key_event_inner(&mut self, key: KeyEvent) -> Vec<AppAction> {
        let mut actions = Vec::new();
        self.selection = None;

        if let Some(actions) = self.handle_context_menu_key(key) {
            return actions;
        }
        if let Some(actions) = self.handle_reset_key(key) {
            return actions;
        }
        if let Some(actions) = self.handle_concierge_key(key) {
            return actions;
        }
        if let Some(actions) = self.sidebar_chat_nav_key(key) {
            return actions;
        }

        // Route Ctrl+V before modal early returns so every active text input supports
        // clipboard paste (text-only inside overlays; image-or-text only on main composer).
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && key.code == KeyCode::Char('v')
            && !key.modifiers.contains(KeyModifiers::ALT)
        {
            if !self.has_open_overlay() || self.active_overlay_accepts_text_paste() {
                actions.push(AppAction::PasteFromClipboard);
            }
            return actions;
        }

        // The help overlay and the command palette own the keyboard while open (before any
        // conversation shortcut, so Esc closes them instead of interrupting a turn).
        if (self.ux.help.is_some() || self.ux.palette.is_some())
            && let Some(handled) = self.global_key(key)
        {
            return handled;
        }

        // Conversation keys (interrupt, history search, editor, retry, message actions). Not
        // active while a settings overlay, selector, wizard or log/catalog/governance panel is open.
        if let Some(handled) = self.conv_key(key) {
            return handled;
        }

        // Global Ctrl+C / Ctrl+Q exit
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q'))
        {
            self.should_quit = true;
            return actions;
        }

        // Help overlay, command palette and the rebindable global keys (suspend, display reset,
        // sidebar) come from the action table.
        if let Some(actions) = self.global_key(key) {
            return actions;
        }

        // Sidebar tree keyboard navigation (when focused or toggled via Tab/BackTab).
        if !self.has_open_overlay()
            && self.active_interaction.is_none()
            && self.pending_approval.is_none()
            && let Some(actions) = self.sidebar_focus_key(key)
        {
            return actions;
        }

        // The `/log` overlay owns the keyboard while open
        if self.log.open {
            return self.log.handle_key(key);
        }

        // The `/model`, `/provider` and `/usage` overlays own the keyboard while open
        if self.catalog.is_open() {
            return self.catalog.handle_key(key);
        }
        if self.gov.is_open() {
            self.gov.lab_mode = self.lab_mode;
            return self.gov.handle_key(key);
        }

        // First-run Setup Wizard intercepts input until completed or skipped
        if self.wizard.is_some() {
            return self.handle_wizard_key(key);
        }

        // Config-error state: Ctrl+R retries the gateway boot (history search is off in this state)
        if self.config_error.is_some()
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && key.code == KeyCode::Char('r')
            && !self.settings.open
        {
            return vec![AppAction::RetryBoot];
        }

        // Alt+Up pulls the last queued message back into the composer
        if key.modifiers.contains(KeyModifiers::ALT)
            && key.code == KeyCode::Up
            && !self.settings.open
        {
            self.unqueue_last();
            return actions;
        }

        // Settings overlay intercepts input while open
        if self.settings.open {
            return self.settings_key(key);
        }

        // Inline generic InteractionPrompt card (SecretInput, QrOrCode, OAuthLink, Form, LiveStatus)
        if let Some(card) = &mut self.active_interaction {
            let needs_text_focus = matches!(
                card.session.kind,
                monoharness_gateway::InteractionKind::SecretInput { .. }
                    | monoharness_gateway::InteractionKind::Form { .. }
            );
            if needs_text_focus || self.composer.text.is_empty() {
                match card.handle_key(key) {
                    crate::interaction_ui::InteractionKeyOutcome::Consumed => return actions,
                    crate::interaction_ui::InteractionKeyOutcome::Submit { id, payload } => {
                        self.active_interaction = None;
                        actions.push(AppAction::SubmitInteraction { id, payload });
                        return actions;
                    }
                    crate::interaction_ui::InteractionKeyOutcome::Cancel { id } => {
                        self.active_interaction = None;
                        actions.push(AppAction::CancelInteraction { id });
                        return actions;
                    }
                    crate::interaction_ui::InteractionKeyOutcome::Ignored => {
                        if needs_text_focus {
                            return actions;
                        }
                    }
                }
            }
        }

        // Pending Approval inline card shortcuts when composer is empty
        if self.composer.text.is_empty()
            && let Some(card) = &mut self.pending_approval
        {
            match key.code {
                KeyCode::Left if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    card.selected_approve = true;
                    return actions;
                }
                KeyCode::Right => {
                    card.selected_approve = false;
                    return actions;
                }
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    let c = self.pending_approval.take().expect("checked");
                    actions.push(AppAction::ResolveApproval {
                        action_id: c.action_id,
                        h_act: c.h_act,
                        state_epoch: c.state_epoch,
                        approved: true,
                    });
                    return actions;
                }
                KeyCode::Char('n') | KeyCode::Char('N') => {
                    let c = self.pending_approval.take().expect("checked");
                    actions.push(AppAction::ResolveApproval {
                        action_id: c.action_id,
                        h_act: c.h_act,
                        state_epoch: c.state_epoch,
                        approved: false,
                    });
                    return actions;
                }
                KeyCode::Enter => {
                    let c = self.pending_approval.take().expect("checked");
                    actions.push(AppAction::ResolveApproval {
                        action_id: c.action_id,
                        h_act: c.h_act,
                        state_epoch: c.state_epoch,
                        approved: c.selected_approve,
                    });
                    return actions;
                }
                _ => {}
            }
        }

        // Slash autocomplete navigation
        if self.slash_menu_open() {
            match key.code {
                KeyCode::Tab => {
                    if let Some(item) = self.autocomplete.get(self.autocomplete_idx) {
                        self.composer.text = format!("/{} ", item.name);
                        self.composer.cursor = self.composer.text.len();
                        self.filter_autocomplete();
                    }
                    return actions;
                }
                KeyCode::Up => {
                    self.autocomplete_move(-1);
                    return actions;
                }
                KeyCode::Down => {
                    self.autocomplete_move(1);
                    return actions;
                }
                KeyCode::PageUp => {
                    self.autocomplete_page(false);
                    return actions;
                }
                KeyCode::PageDown => {
                    self.autocomplete_page(true);
                    return actions;
                }
                KeyCode::Enter if !key.modifiers.contains(KeyModifiers::SHIFT) => {
                    // Enter runs the highlighted command (typed prefixes are completed first).
                    if let Some(item) = self.autocomplete.get(self.autocomplete_idx).cloned() {
                        let typed = self.composer.text.trim().trim_start_matches('/').to_owned();
                        if !self.autocomplete.iter().any(|c| c.name == typed) {
                            self.composer.text = format!("/{}", item.name);
                            self.composer.cursor = self.composer.text.len();
                        }
                    }
                }
                _ => {}
            }
        }

        match key.code {
            KeyCode::Enter if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.composer.insert_newline();
                self.filter_autocomplete();
            }
            KeyCode::Enter => {
                actions.extend(self.submit_composer());
            }
            KeyCode::Backspace => {
                self.composer.backspace();
                self.filter_autocomplete();
            }
            KeyCode::Left if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.composer.move_left()
            }
            KeyCode::Right => self.composer.move_right(),
            KeyCode::Up => self.composer.history_up(),
            KeyCode::Down => self.composer.history_down(),
            KeyCode::PageUp => {
                self.auto_scroll = false;
                self.chat_scroll = self.chat_scroll.saturating_sub(5);
            }
            KeyCode::PageDown => {
                self.chat_scroll = self.chat_scroll.saturating_add(5);
            }
            KeyCode::Esc => {
                if !self.composer.text.is_empty() || !self.composer.pending_attachments.is_empty() {
                    self.composer.text.clear();
                    self.composer.cursor = 0;
                    self.composer.paste_collapse.clear();
                    self.composer.clear_attachments();
                    self.filter_autocomplete();
                }
            }
            KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.composer.insert_char(ch);
                self.filter_autocomplete();
            }
            _ => {}
        }

        actions
    }

    /// Submits the current composer text (either slash command or chat message).
    pub fn submit_composer(&mut self) -> Vec<AppAction> {
        let raw = self.composer.take_submitted();
        self.filter_autocomplete();
        let trimmed = raw.trim();
        if trimmed.starts_with('/') {
            return self.execute_slash_command(trimmed);
        }

        let attachments = std::mem::take(&mut self.composer.pending_attachments);
        self.composer.next_attachment_id = 1;

        if trimmed.is_empty() && attachments.is_empty() {
            return Vec::new();
        }

        if self.config_error.is_some() {
            self.set_toast(
                "Chat is disabled: fix the configuration in /settings, then /retry",
                true,
            );
            return Vec::new();
        }
        if let Some(reason) = self.chat_disabled_reason.clone() {
            self.set_toast(format!("Chat is disabled: {reason}"), true);
            return Vec::new();
        }

        let mut display_text = trimmed.to_owned();
        for att in &attachments {
            let tok = att.inline_token();
            if !display_text.contains(&tok) {
                if !display_text.is_empty() {
                    display_text.push(' ');
                }
                display_text.push_str(&tok);
            }
        }

        if self.is_busy() {
            let active = self.chats.active_chat();
            let msg = QueuedMessage {
                chat_id: active.id.clone(),
                place_id: active.place_id.clone(),
                text: display_text,
                attachments,
            };
            self.turn.push_queued(msg);
            return Vec::new();
        }

        let active = self.chats.active_chat();
        let (chat_id, place_id) = (active.id.clone(), active.place_id.clone());
        vec![self.begin_user_turn(chat_id, place_id, display_text, attachments)]
    }

    /// Pushes the user bubble, marks the turn busy and returns the action that submits it.
    pub(crate) fn begin_user_turn(
        &mut self,
        chat_id: String,
        place_id: String,
        text: String,
        attachments: Vec<PendingAttachment>,
    ) -> AppAction {
        let sender = if self.lab_mode && self.lab_session.is_group {
            self.lab_session.current_actor.as_str().to_owned()
        } else {
            self.lab_session.owner_actor.as_str().to_owned()
        };
        let is_group = self.lab_mode && self.lab_session.is_group;
        self.push_timeline_item(
            &chat_id,
            ChatTimelineItem::UserMessage {
                sender,
                text: text.clone(),
                timestamp_ms: 0,
                is_group,
            },
        );
        self.thinking = true;
        self.thinking_phase = "Reasoning…".to_owned();
        self.thinking_elapsed_ms = 0;
        self.turn.begin(&chat_id);
        self.conv_on_turn_begin(&chat_id, &place_id, &text, &attachments);

        AppAction::SendUserMessage {
            chat_id,
            place_id,
            text,
            attachments,
        }
    }

    /// Routes an assistant reply. `turn` is the turn the reply belongs to when known: a reply of
    /// an earlier turn is shown in that turn's chat without touching the running turn's busy state.
    pub fn on_assistant_reply(
        &mut self,
        turn: Option<u64>,
        chat_id: Option<String>,
        text: String,
        duration_ms: u64,
    ) -> ReplyDisposition {
        let late = turn.is_some_and(|t| t != self.turn.seq());
        if late {
            let target = turn
                .and_then(|t| self.turn.chat_of(t).map(str::to_owned))
                .or(chat_id)
                .unwrap_or_else(|| self.chats.active_chat_id.clone());
            self.push_timeline_item(
                &target,
                ChatTimelineItem::AssistantMessage {
                    text,
                    duration_ms: (duration_ms > 0).then_some(duration_ms),
                    timestamp_ms: 0,
                },
            );
            return ReplyDisposition::LateReply;
        }
        let elapsed_ms = if duration_ms > 0 {
            duration_ms
        } else {
            self.turn.elapsed_ms()
        };
        let target = self
            .turn
            .chat_id()
            .map(str::to_owned)
            .or(chat_id)
            .unwrap_or_else(|| self.chats.active_chat_id.clone());
        self.finish_busy();
        self.thinking_elapsed_ms = elapsed_ms;
        self.push_timeline_item(
            &target,
            ChatTimelineItem::AssistantMessage {
                text,
                duration_ms: Some(elapsed_ms),
                timestamp_ms: 0,
            },
        );
        ReplyDisposition::CurrentTurn
    }

    /// Stores a runtime log entry; an error entry raises a toast pointing at `/log`.
    pub fn on_log_entry(&mut self, entry: monoharness_gateway::LogEntry) {
        if let Some(toast) = self.log.push(entry) {
            self.set_toast(toast, true);
        }
    }

    /// Enters the "config error" state: banner, chat disabled, `/settings` on the offending key.
    pub fn set_config_error(&mut self, message: String, key: Option<String>) {
        self.config_error = Some(ConfigErrorState { message, key });
    }

    /// Opens `/settings` on the tab and row of the offending key when it is known.
    pub fn open_settings_on_error_key(&mut self) {
        let key = self.config_error.as_ref().and_then(|e| e.key.clone());
        match key {
            Some(key) => {
                self.settings.open_tab(settings_tab_for_key(&key));
                let rows = self.current_settings_rows();
                if let Some(pos) = rows.iter().position(|r| r.id == key) {
                    self.settings.selected_index = pos;
                    self.settings.scroll_offset = pos;
                }
            }
            None => self.settings.open_tab(SettingsTab::Appearance),
        }
        self.sync_overlay_stack();
    }

    /// Ends the busy state (reply, error, silent turn, door block, ...).
    pub fn finish_busy(&mut self) {
        self.thinking = false;
        self.turn.end();
        self.conv_on_busy_end();
    }

    /// Records that the owner step of turn `seq` returned; a reply may still follow within the
    /// grace window.
    pub fn on_turn_finished(&mut self, seq: u64) {
        if self.thinking {
            self.turn.mark_finished(seq);
        }
    }

    /// Ends busy because turn `seq` failed; stale turn numbers are ignored. Returns the chat to
    /// show the error in.
    pub fn on_turn_error(&mut self, seq: u64) -> Option<String> {
        if !self.turn.is_current(seq) {
            return None;
        }
        let chat = self.turn.chat_id().map(str::to_owned);
        self.finish_busy();
        self.conv_mark_turn_error();
        chat
    }

    /// Refreshes the elapsed counter and ends a silent turn once the grace window passed.
    /// Returns `true` when the silent-turn notice was just pushed (caller logs `turn.no_reply`).
    pub fn tick_turn(&mut self) -> bool {
        if !self.thinking {
            return false;
        }
        self.thinking_elapsed_ms = self.turn.elapsed_ms();
        if self.turn.grace_expired() {
            let chat = self
                .turn
                .chat_id()
                .map_or_else(|| self.chats.active_chat_id.clone(), str::to_owned);
            self.finish_busy();
            self.push_timeline_item(
                &chat,
                ChatTimelineItem::SystemNotice {
                    text: NO_REPLY_NOTICE.to_owned(),
                    is_error: false,
                },
            );
            return true;
        }
        false
    }

    /// When idle, pops the oldest queued message and starts its turn.
    pub fn next_queued_action(&mut self) -> Option<AppAction> {
        if self.is_busy() {
            return None;
        }
        let msg = self.turn.pop_front_queued()?;
        Some(self.begin_user_turn(msg.chat_id, msg.place_id, msg.text, msg.attachments))
    }

    /// `Alt+Up`: moves the newest queued message back into the composer (ahead of any draft).
    pub fn unqueue_last(&mut self) {
        let Some(msg) = self.turn.pop_back_queued() else {
            return;
        };
        let draft = std::mem::take(&mut self.composer.text);
        self.composer.text = if draft.is_empty() {
            msg.text
        } else {
            format!("{}\n{draft}", msg.text)
        };
        self.composer.cursor = self.composer.text.len();
        // The text already carries the inline tokens, so restore attachments without re-inserting them.
        self.composer.pending_attachments.extend(msg.attachments);
        self.composer.next_attachment_id = self
            .composer
            .pending_attachments
            .iter()
            .map(|a| a.id)
            .max()
            .map_or(1, |m| m + 1);
        self.filter_autocomplete();
    }

    /// Opens a governance panel (with its initial requests).
    /// Jumps from the Promises tab to the chat linked to `promise_id`
    /// (first local chat whose place is among the promise's places).
    pub fn open_promise_chat(&mut self, promise_id: &str) {
        let places: Vec<String> = self
            .gov
            .promises
            .items
            .iter()
            .find(|i| i.id == promise_id)
            .map(|i| i.places.clone())
            .unwrap_or_default();
        let chat_id = self
            .chats
            .chats
            .iter()
            .find(|c| {
                places.iter().any(|p| p == &c.place_id)
                    && (self.selected_soul_id.is_none()
                        || c.soul_id.as_deref() == self.selected_soul_id.as_deref())
            })
            .map(|c| c.id.clone());
        match chat_id {
            Some(id) => {
                self.gov.close();
                self.chats.active_chat_id = id.clone();
                self.ack_promises_for_chat(&id);
                self.timelines.entry(id).or_default();
                self.auto_scroll = true;
                self.chat_scroll = usize::MAX;
                self.persist_chats();
                self.sync_overlay_stack();
            }
            None => {
                self.gov.detail = Some(crate::views::Detail {
                    title: self.strings().promises_title.clone(),
                    lines: vec![self.strings().promises_no_linked_chat.clone()],
                    offset: 0,
                });
            }
        }
    }

    pub fn open_gov(&mut self, panel: crate::views::Panel) -> Vec<AppAction> {
        self.gov.lab_mode = self.lab_mode;
        self.gov.selected_soul_id = self.selected_soul_id.clone();
        self.gov.soul_scoping_supported = self.soul_scoping_supported;
        self.gov.status.link = self.gateway_link.clone();
        self.gov.status.available_update = self.available_update.clone();
        self.gov.promises.strings = self.strings();
        self.gov.promises.utc_offset_minutes = self.utc_offset_minutes;
        self.gov.promises.owner_actor = self.lab_session.owner_actor.as_str().to_owned();
        let actions = self.gov.open(panel);
        self.sync_overlay_stack();
        actions
    }

    /// Executes a local TUI slash command or forwards a Gateway/plugin command.
    pub fn execute_slash_command(&mut self, raw: &str) -> Vec<AppAction> {
        let mut parts = raw.split_whitespace();
        let cmd = parts.next().unwrap_or("");
        let rest = parts.collect::<Vec<_>>().join(" ");
        let active_id = self.chats.active_chat_id.clone();

        if let Some(handled) = self.conv_slash(cmd, &rest) {
            return handled;
        }

        match cmd {
            "/exit" | "/quit" | "/q" => {
                if self.lab_mode {
                    self.lab_mode = false;
                    self.lab_session.is_group = false;
                    self.lab_session.current_actor = self.lab_session.owner_actor.clone();
                    self.set_toast("Exited Lab mode", false);
                    self.push_timeline_item(
                        &active_id,
                        ChatTimelineItem::SystemNotice {
                            text: "Exited Lab mode back to normal chat.".to_owned(),
                            is_error: false,
                        },
                    );
                } else {
                    self.should_quit = true;
                }
                self.filter_autocomplete();
                Vec::new()
            }
            "/lab" => {
                if rest.eq_ignore_ascii_case("exit") || rest.eq_ignore_ascii_case("off") {
                    self.lab_mode = false;
                    self.lab_session.is_group = false;
                    self.lab_session.current_actor = self.lab_session.owner_actor.clone();
                    self.set_toast("Exited Lab mode", false);
                } else {
                    self.lab_mode = true;
                    self.set_toast("Entered Lab mode (/exit returns to chat)", false);
                    self.push_timeline_item(
                        &active_id,
                        ChatTimelineItem::SystemNotice {
                            text: "Lab mode active: /as, /group, /dm, /brain unlocked. Use /exit to leave Lab mode."
                                .to_owned(),
                            is_error: false,
                        },
                    );
                }
                self.filter_autocomplete();
                Vec::new()
            }
            "/settings" => {
                if self.config_error.is_some() {
                    self.open_settings_on_error_key();
                    Vec::new()
                } else {
                    self.open_settings_at(SettingsTab::SoulBrain)
                }
            }
            "/log" => {
                self.log.open();
                Vec::new()
            }
            "/approvals" => self.open_gov(crate::views::Panel::Approvals),
            "/people" => self.open_gov(crate::views::Panel::People),
            "/policy" => self.open_gov(crate::views::Panel::Policy),
            "/activity" => self.open_gov(crate::views::Panel::Activity),
            "/events" => self.open_gov(crate::views::Panel::Events),
            "/status" => self.open_gov(crate::views::Panel::Status),
            "/promises" => self.open_gov(crate::views::Panel::Promises),
            "/souls" => self.open_gov(crate::views::Panel::Souls),
            "/marketplace" => self.open_gov(crate::views::Panel::Marketplace),
            "/doctor" => vec![AppAction::RunDoctor],
            "/reload" => vec![AppAction::ReloadConfig],
            "/retry" => {
                if self.config_error.is_some() {
                    vec![AppAction::RetryBoot]
                } else if self.conv.last_turn.is_some() {
                    let actions = self.conv_retry();
                    if actions.is_empty() && !self.is_busy() {
                        self.set_toast("Nothing to retry (use /reload to reload config)", false);
                    }
                    actions
                } else {
                    self.set_toast("Nothing to retry (use /reload to reload config)", false);
                    Vec::new()
                }
            }
            "/plugins" => self.open_settings_at(SettingsTab::Plugins),
            "/chats" | "/resume" => {
                self.open_chats_palette();
                Vec::new()
            }
            "/effort" => {
                let arg = rest.trim();
                if arg.is_empty() {
                    self.open_effort_palette();
                    Vec::new()
                } else {
                    self.apply_reasoning_effort_str(arg)
                }
            }
            "/setup" => {
                self.open_setup_wizard();
                Vec::new()
            }
            "/model" => {
                if self.gateway_offline {
                    self.open_setup_wizard();
                    return Vec::new();
                }
                let provider = self.gateway_cfg.model.catalog_provider.clone();
                self.catalog.open_picker(provider, self.model_name.clone())
            }
            "/provider" => {
                if self.gateway_offline {
                    self.open_setup_wizard();
                    return Vec::new();
                }
                let provider = self.gateway_cfg.model.catalog_provider.clone();
                self.catalog.open_login(provider, self.model_name.clone())
            }
            "/usage" => self.catalog.open_usage(),
            "/valve" => self.open_settings_at(SettingsTab::Valve),
            "/clear" => {
                self.timelines.entry(active_id.clone()).or_default().clear();
                self.chats.clear_messages(&active_id);
                self.persist_chats();
                self.chat_scroll = 0;
                self.auto_scroll = true;
                self.set_toast("Cleared active chat", false);
                Vec::new()
            }
            "/attach" => {
                let target = rest.trim();
                if target.is_empty() {
                    self.set_toast("Usage: /attach <path>", true);
                    return Vec::new();
                }
                match inspect_file_for_attachment(target) {
                    FileAttachmentOutcome::Supported(att) => {
                        self.handle_supported_attachment(att);
                        self.filter_autocomplete();
                    }
                    FileAttachmentOutcome::UnsupportedPath(p) => {
                        self.handle_host_file_path_import(Path::new(&p));
                        self.filter_autocomplete();
                    }
                    FileAttachmentOutcome::NotFound(p) => {
                        self.set_toast(format!("File not found: {p}"), true);
                    }
                }
                Vec::new()
            }
            "/detach" => {
                let arg = rest.trim();
                if arg.is_empty() {
                    let count = self.composer.pending_attachments.len();
                    self.composer.clear_attachments();
                    self.filter_autocomplete();
                    if count == 0 {
                        self.set_toast("No pending attachments", false);
                    } else {
                        self.set_toast(format!("Cleared {count} pending attachment(s)"), false);
                    }
                } else {
                    match arg.trim_start_matches('#').parse::<usize>() {
                        Ok(id) => {
                            if self.composer.remove_attachment(id).is_some() {
                                self.filter_autocomplete();
                                self.set_toast(format!("Detached #{id}"), false);
                            } else {
                                self.set_toast(format!("No pending attachment #{id}"), true);
                            }
                        }
                        Err(_) => {
                            self.set_toast("Usage: /detach [id]", true);
                        }
                    }
                }
                Vec::new()
            }
            "/copy" => {
                let latest = self.active_timeline().iter().rev().find_map(|item| {
                    if let ChatTimelineItem::AssistantMessage { text, .. } = item {
                        Some(text.clone())
                    } else {
                        None
                    }
                });
                if let Some(reply) = latest {
                    self.set_toast("Copied latest reply to clipboard", false);
                    vec![AppAction::CopyToClipboard(reply)]
                } else {
                    self.set_toast("No assistant reply to copy", true);
                    Vec::new()
                }
            }
            "/new" => {
                let arg = rest.trim();
                let name = (!arg.is_empty()).then_some(arg);
                let created_id = match self.selected_soul_id.clone() {
                    Some(sid) => self.chats.create_chat_for_soul(&sid, name),
                    None => self.chats.create_chat(name).id.clone(),
                };
                self.timelines.entry(created_id).or_default();
                self.auto_scroll = true;
                self.chat_scroll = 0;
                self.persist_chats();
                self.set_toast("Created new chat", false);
                Vec::new()
            }
            "/reset" => {
                self.open_reset_modal();
                if self.gateway_offline {
                    Vec::new()
                } else {
                    vec![AppAction::Reset(crate::reset_modal::ResetAction::Load)]
                }
            }
            "/rename" => {
                let arg = rest.trim();
                if arg.is_empty() {
                    self.set_toast("Usage: /rename <title>", true);
                } else if self.chats.rename_chat(&active_id, arg) {
                    self.persist_chats();
                    self.set_toast(format!("Renamed & locked chat: {arg}"), false);
                }
                Vec::new()
            }
            "/delete" => {
                if self.chats.delete_chat(&active_id) {
                    self.timelines.remove(&active_id);
                    let next_id = self.chats.active_chat_id.clone();
                    self.timelines.entry(next_id).or_default();
                    self.auto_scroll = true;
                    self.chat_scroll = usize::MAX;
                    self.persist_chats();
                    self.set_toast("Deleted chat", false);
                } else {
                    self.timelines.entry(active_id.clone()).or_default().clear();
                    self.chats.clear_messages(&active_id);
                    self.chat_scroll = 0;
                    self.auto_scroll = true;
                    self.persist_chats();
                    self.set_toast("Cleared last remaining chat", false);
                }
                Vec::new()
            }
            "/as" => {
                if !self.lab_mode {
                    self.push_timeline_item(
                        &active_id,
                        ChatTimelineItem::SystemNotice {
                            text: "/as is only available in Lab mode. Run /lab first.".to_owned(),
                            is_error: true,
                        },
                    );
                    return Vec::new();
                }
                let who = rest.trim();
                if who.is_empty() {
                    self.set_toast("Usage: /as <actor>", true);
                    return Vec::new();
                }
                let actor = if who.eq_ignore_ascii_case("owner") {
                    self.lab_session.owner_actor.clone()
                } else {
                    ActorId::new(who)
                };
                self.lab_session
                    .known_actors
                    .insert(actor.as_str().to_owned());
                if !self.lab_session.audience.members.contains(&actor) {
                    let mut members = self.lab_session.audience.members.clone();
                    members.insert(actor.clone());
                    self.lab_session.audience = Audience::new(members);
                }
                self.lab_session.current_actor = actor.clone();
                self.set_toast(format!("Speaking as {}", actor.as_str()), false);
                Vec::new()
            }
            "/group" => {
                if !self.lab_mode {
                    self.push_timeline_item(
                        &active_id,
                        ChatTimelineItem::SystemNotice {
                            text: "/group is only available in Lab mode. Run /lab first."
                                .to_owned(),
                            is_error: true,
                        },
                    );
                    return Vec::new();
                }
                let mut tokens = rest.split_whitespace();
                let Some(room) = tokens.next() else {
                    self.set_toast("Usage: /group <name> <members...>", true);
                    return Vec::new();
                };
                let members_raw = tokens.collect::<Vec<_>>().join(",");
                let mut members: Vec<ActorId> = members_raw
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|m| {
                        if m.eq_ignore_ascii_case("owner") {
                            self.lab_session.owner_actor.clone()
                        } else {
                            ActorId::new(m)
                        }
                    })
                    .collect();
                if members.is_empty() {
                    members.push(self.lab_session.owner_actor.clone());
                    members.push(ActorId::new("alice"));
                    members.push(ActorId::new("bob"));
                }
                for m in &members {
                    self.lab_session.known_actors.insert(m.as_str().to_owned());
                }
                if !members.contains(&self.lab_session.current_actor) {
                    members.push(self.lab_session.current_actor.clone());
                }
                members.push(ActorId::new(self.selected_soul_actor()));
                self.lab_session.place = PlaceId::new(room);
                self.lab_session.audience = Audience::new(members);
                self.lab_session.is_group = true;
                self.set_toast(format!("Joined Lab group '{room}'"), false);
                Vec::new()
            }
            "/dm" => {
                if !self.lab_mode {
                    self.push_timeline_item(
                        &active_id,
                        ChatTimelineItem::SystemNotice {
                            text: "/dm is only available in Lab mode. Run /lab first.".to_owned(),
                            is_error: true,
                        },
                    );
                    return Vec::new();
                }
                let target = rest.trim();
                self.lab_session.is_group = false;
                self.lab_session.place = PlaceId::new("cli:terminal");
                self.lab_session.current_actor =
                    if target.is_empty() || target.eq_ignore_ascii_case("owner") {
                        self.lab_session.owner_actor.clone()
                    } else {
                        let a = ActorId::new(target);
                        self.lab_session.known_actors.insert(a.as_str().to_owned());
                        a
                    };
                self.lab_session.audience = Audience::new([
                    self.lab_session.current_actor.clone(),
                    ActorId::new(self.selected_soul_actor()),
                ]);
                self.set_toast(
                    format!(
                        "Switched to 1:1 DM as {}",
                        self.lab_session.current_actor.as_str()
                    ),
                    false,
                );
                Vec::new()
            }
            "/brain" => {
                if !self.lab_mode {
                    self.push_timeline_item(
                        &active_id,
                        ChatTimelineItem::SystemNotice {
                            text: "/brain is only available in Lab mode. Run /lab first."
                                .to_owned(),
                            is_error: true,
                        },
                    );
                    return Vec::new();
                }
                self.prefs.show_brain_trace = !self.prefs.show_brain_trace;
                self.persist_prefs();
                self.set_toast(
                    format!(
                        "Brain telemetry {}",
                        if self.prefs.show_brain_trace {
                            "on"
                        } else {
                            "off"
                        }
                    ),
                    false,
                );
                Vec::new()
            }
            "/help" => {
                let listing = self
                    .available_slash_commands()
                    .into_iter()
                    .map(|c| format!("  {:<24} {}", c.usage, c.description))
                    .collect::<Vec<_>>()
                    .join("\n");
                self.push_timeline_item(
                    &active_id,
                    ChatTimelineItem::SystemNotice {
                        text: format!("Commands:\n{listing}"),
                        is_error: false,
                    },
                );
                Vec::new()
            }
            _ => vec![AppAction::SubmitGatewayCommand(raw.trim().to_owned())],
        }
    }

    /// Handles mouse wheel scrolling, row clicks, and scrollbar drags using [`HitRegions`] and
    /// [`HitMap`].
    pub fn handle_mouse_event(
        &mut self,
        mouse: MouseEvent,
        hit: &HitRegions,
        viewport: Rect,
    ) -> Vec<AppAction> {
        if is_horizontal_scroll(mouse.kind) {
            return Vec::new();
        }
        self.last_viewport = viewport;
        self.sync_overlay_stack();
        let mut actions = Vec::new();
        let x = mouse.column;
        if matches!(mouse.kind, MouseEventKind::Down(_)) {
            self.last_activity_ms = self.gov.now();
            if let Some(HitTarget::ConciergeLullDismiss) = hit.hitmap.hit_test(x, mouse.row) {
                if let Some(hint) = self.lull_hint.take() {
                    self.concierge_budgets.dismiss(hint.kind);
                }
                return Vec::new();
            }
            self.lull_hint = None;
        }
        let y = mouse.row;

        // Left-edge hover reveal (render-only; never touches keyboard focus).
        // Hysteresis: enter within the edge columns, leave past the sidebar.
        if matches!(mouse.kind, MouseEventKind::Moved) {
            if self.sidebar_visible(viewport.width)
                || viewport.width < crate::render::MIN_SIDEBAR_COLS
                || self.has_open_overlay()
            {
                self.sidebar_hover = false;
            } else if x < crate::sidebar_anim::HOVER_EDGE_COLS {
                self.sidebar_hover = true;
            } else if x >= crate::sidebar_anim::SIDEBAR_WIDTH + crate::sidebar_anim::HOVER_EDGE_COLS
            {
                self.sidebar_hover = false;
            }
        }
        // Chat context menu owns all pointer input while open.
        if self.context_menu.is_some()
            && let Some(actions) = self.handle_context_menu_mouse(mouse, viewport)
        {
            return actions;
        }
        // Reset modal owns all pointer input while open (outside clicks swallowed).
        if self.reset_modal.is_some()
            && let Some(actions) = self.handle_reset_mouse(mouse, viewport)
        {
            return actions;
        }
        // Right-click a sidebar chat row opens its context menu (only with
        // no overlay open, so modals keep sole pointer ownership).
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Right))
            && self.effective_overlay_stack().is_empty()
            && let Some((_, chat_id)) = hit
                .sidebar_chats
                .iter()
                .find(|(rect, _)| rect_contains(*rect, x, y))
        {
            let chat_id = chat_id.clone();
            self.open_chat_context_menu(&chat_id, x, y);
            return actions;
        }

        // Continue or finish an active scrollbar drag anywhere on screen.
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some((scroll_id, track, total, visible)) = self.active_scrollbar_drag {
                    let target = offset_from_scrollbar_y(track.y, track.height, y, total, visible);
                    self.apply_scrollbar_offset(scroll_id, target, total, visible);
                    return actions;
                }
            }
            MouseEventKind::Up(MouseButton::Left)
                if self.active_scrollbar_drag.take().is_some() || self.dragging_chat_scrollbar =>
            {
                self.dragging_chat_scrollbar = false;
                return actions;
            }
            _ => {}
        }

        // Start a scrollbar drag when clicking any visible scrollbar track recorded in HitMap.
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && let Some((scroll_id, track, total, visible)) = hit.hitmap.scrollbar_at(x, y)
        {
            self.selection = None;
            self.active_scrollbar_drag = Some((scroll_id, track, total, visible));
            if scroll_id == ScrollId::Chat {
                self.dragging_chat_scrollbar = true;
            }
            let target = offset_from_scrollbar_y(track.y, track.height, y, total, visible);
            self.apply_scrollbar_offset(scroll_id, target, total, visible);
            return actions;
        }

        let wheel_delta = match mouse.kind {
            MouseEventKind::ScrollUp => Some(-3isize),
            MouseEventKind::ScrollDown => Some(3isize),
            _ => None,
        };

        // Top-down overlay mouse isolation: no scroll or click leaks behind a blocking overlay.
        match self.effective_overlay_stack().top().map(|e| e.id) {
            Some(OverlayId::Help | OverlayId::Palette) => {
                self.selection = None;
                return self.ux_mouse(mouse, hit).unwrap_or_default();
            }
            Some(OverlayId::Settings) => {
                self.selection = None;
                return self.handle_settings_mouse(mouse, &hit.hitmap);
            }
            Some(OverlayId::Wizard) => {
                self.selection = None;
                if let Some(d) = wheel_delta {
                    self.wizard_wheel(d);
                    return actions;
                }
                if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
                    if let Some(HitTarget::ListRow(idx)) = hit.hitmap.hit_test(x, y) {
                        return self.activate_wizard_button(*idx);
                    }
                    for (rect, btn_idx) in &hit.wizard_buttons {
                        if rect_contains(*rect, x, y) {
                            return self.activate_wizard_button(*btn_idx);
                        }
                    }
                }
                return actions;
            }
            Some(OverlayId::Log) => {
                self.selection = None;
                if let Some(d) = wheel_delta {
                    self.log.scroll_by(d);
                    return actions;
                }
                if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
                    && let Some(HitTarget::ListRow(idx)) = hit.hitmap.hit_test(x, y)
                {
                    let total = self.log.filtered().len();
                    if total > 0 {
                        let vis = self.log.view_rows.max(1);
                        self.log.offset = self.log.effective_offset(total, vis);
                        self.log.follow = false;
                        self.log.selected = (*idx).min(total - 1);
                    }
                }
                return actions;
            }
            Some(OverlayId::Catalog) => {
                self.selection = None;
                return self.catalog.handle_mouse(mouse, &hit.hitmap);
            }
            Some(OverlayId::Governance) => {
                self.selection = None;
                if let Some(d) = wheel_delta {
                    self.gov.scroll_by(d);
                    return actions;
                }
                if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
                    && self.gov.detail.is_none()
                    && let Some(HitTarget::ListRow(idx)) = hit.hitmap.hit_test(x, y)
                {
                    let visible = self.gov.view_rows.max(1);
                    self.select_gov_row(*idx, visible);
                }
                return actions;
            }
            Some(OverlayId::ConvModal) if self.conv.why.is_some() => {
                self.selection = None;
                if let Some(d) = wheel_delta {
                    self.conv_why_wheel(d, viewport.height);
                }
                return actions;
            }
            _ => {}
        }

        // The slash menu takes the wheel while the pointer is over it.
        if self.slash_menu_open()
            && rect_contains(hit.autocomplete_area, x, y)
            && matches!(
                mouse.kind,
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
            )
        {
            let delta = if matches!(mouse.kind, MouseEventKind::ScrollUp) {
                -1
            } else {
                1
            };
            let n = self.autocomplete.len() as isize;
            // The wheel scrolls without wrapping.
            let idx = (self.autocomplete_idx as isize + delta).clamp(0, n - 1);
            self.autocomplete_idx = idx as usize;
            self.sync_autocomplete_window();
            return actions;
        }

        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.selection = None;
                if self.sidebar_effectively_visible(viewport.width)
                    && rect_contains(hit.sidebar_area, x, y)
                {
                    self.sidebar_scroll = self.sidebar_scroll.saturating_sub(2);
                } else if rect_contains(hit.chat_area, x, y)
                    || !rect_contains(hit.sidebar_area, x, y)
                {
                    self.auto_scroll = false;
                    self.chat_scroll = self.chat_scroll.saturating_sub(3);
                }
            }
            MouseEventKind::ScrollDown => {
                self.selection = None;
                if self.sidebar_effectively_visible(viewport.width)
                    && rect_contains(hit.sidebar_area, x, y)
                {
                    self.sidebar_scroll = (self.sidebar_scroll + 2).min(hit.sidebar_max_scroll);
                } else if rect_contains(hit.chat_area, x, y)
                    || !rect_contains(hit.sidebar_area, x, y)
                {
                    let max_scroll = hit.chat_total_lines.saturating_sub(hit.chat_visible_lines);
                    self.chat_scroll = self.chat_scroll.saturating_add(3).min(max_scroll);
                    if self.chat_scroll >= max_scroll {
                        self.auto_scroll = true;
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                // Inline Approval buttons
                if let Some(approve_rect) = hit.approval_approve
                    && rect_contains(approve_rect, x, y)
                    && let Some(card) = self.pending_approval.take()
                {
                    self.selection = None;
                    actions.push(AppAction::ResolveApproval {
                        action_id: card.action_id,
                        h_act: card.h_act,
                        state_epoch: card.state_epoch,
                        approved: true,
                    });
                    return actions;
                }
                if let Some(deny_rect) = hit.approval_deny
                    && rect_contains(deny_rect, x, y)
                    && let Some(card) = self.pending_approval.take()
                {
                    self.selection = None;
                    actions.push(AppAction::ResolveApproval {
                        action_id: card.action_id,
                        h_act: card.h_act,
                        state_epoch: card.state_epoch,
                        approved: false,
                    });
                    return actions;
                }

                // Slash autocomplete click
                for (rect, idx) in &hit.autocomplete_rows {
                    if rect_contains(*rect, x, y) {
                        self.selection = None;
                        if let Some(item) = self.autocomplete.get(*idx) {
                            self.composer.text = format!("/{} ", item.name);
                            self.composer.cursor = self.composer.text.len();
                            self.autocomplete_idx = *idx;
                            self.filter_autocomplete();
                        }
                        return actions;
                    }
                }

                // Attachment card click-to-detach
                for (rect, att_id) in &hit.attachment_cards {
                    if rect_contains(*rect, x, y) {
                        self.selection = None;
                        if self.composer.remove_attachment(*att_id).is_some() {
                            self.filter_autocomplete();
                            self.set_toast(format!("Detached #{att_id}"), false);
                        }
                        return actions;
                    }
                }

                // Sidebar soul tree, CHATS, + New Chat, + New Bot, PLUGINS, SPEAK AS clicks
                if self.sidebar_effectively_visible(viewport.width) {
                    for (rect, soul_id) in &hit.sidebar_souls {
                        if rect_contains(*rect, x, y) {
                            self.selection = None;
                            self.toggle_soul_collapsed(&soul_id.clone());
                            return actions;
                        }
                    }
                    for (rect, chat_id) in &hit.sidebar_chats {
                        if rect_contains(*rect, x, y) {
                            self.selection = None;
                            match self.select_sidebar_chat(&chat_id.clone()) {
                                Ok(acts) => actions.extend(acts),
                                Err(e) => self.set_toast(e, true),
                            }
                            return actions;
                        }
                    }
                    for (rect, soul_id) in &hit.sidebar_new_chats {
                        if rect_contains(*rect, x, y) {
                            self.selection = None;
                            match self.create_chat_for_sidebar_soul(&soul_id.clone()) {
                                Ok(acts) => actions.extend(acts),
                                Err(e) => self.set_toast(e, true),
                            }
                            return actions;
                        }
                    }
                    if let Some(new_bot_rect) = hit.sidebar_new_bot
                        && rect_contains(new_bot_rect, x, y)
                    {
                        self.selection = None;
                        return self.open_new_bot_flow();
                    }
                    for (rect, plugin_id) in &hit.sidebar_plugins {
                        if rect_contains(*rect, x, y) {
                            self.selection = None;
                            let pid = plugin_id.clone();
                            actions.extend(self.open_settings_at(SettingsTab::Plugins));
                            self.open_plugin_detail(&pid);
                            return actions;
                        }
                    }
                    for (rect, actor_id) in &hit.sidebar_actors {
                        if rect_contains(*rect, x, y) && self.lab_mode {
                            self.selection = None;
                            self.lab_session.current_actor = ActorId::new(actor_id.as_str());
                            self.set_toast(format!("Speaking as {actor_id}"), false);
                            return actions;
                        }
                    }
                }

                // Chat vertical scrollbar click/drag (fallback if HitMap was not populated)
                if let Some(sb_rect) = hit.chat_scrollbar
                    && rect_contains(sb_rect, x, y)
                {
                    self.selection = None;
                    self.dragging_chat_scrollbar = true;
                    self.scroll_chat_from_scrollbar_y(hit, y);
                    return actions;
                }

                // Clicking the composer must NEVER begin chat text drag-selection.
                if matches!(hit.hitmap.hit_test(x, y), Some(HitTarget::Composer)) {
                    self.selection = None;
                    return actions;
                }

                // Chat viewport drag-select start
                if rect_contains(hit.chat_area, x, y) {
                    self.selection = Some(ChatSelection {
                        anchor: (x, y),
                        current: (x, y),
                        dragging: true,
                    });
                } else {
                    self.selection = None;
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if self.dragging_chat_scrollbar {
                    self.scroll_chat_from_scrollbar_y(hit, y);
                    return actions;
                }
                if let Some(sel) = &mut self.selection
                    && sel.dragging
                    && hit.chat_area.width > 0
                    && hit.chat_area.height > 0
                {
                    let clamped_x = x.clamp(
                        hit.chat_area.x,
                        hit.chat_area
                            .x
                            .saturating_add(hit.chat_area.width.saturating_sub(1)),
                    );
                    let clamped_y = y.clamp(
                        hit.chat_area.y,
                        hit.chat_area
                            .y
                            .saturating_add(hit.chat_area.height.saturating_sub(1)),
                    );
                    sel.current = (clamped_x, clamped_y);
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if self.dragging_chat_scrollbar {
                    self.dragging_chat_scrollbar = false;
                    return actions;
                }
                if let Some(mut sel) = self.selection.take()
                    && sel.dragging
                {
                    sel.dragging = false;
                    if sel.anchor == sel.current {
                        // A click without a drag selects the message under the pointer.
                        self.conv_click_message(hit, sel.current.0, sel.current.1);
                    }
                    if sel.anchor != sel.current {
                        let selected = extract_selected_text(hit, sel.anchor, sel.current);
                        if !selected.is_empty() {
                            if self.prefs.copy_on_select {
                                self.set_toast("Copied to clipboard", false);
                                actions.push(AppAction::CopyToClipboard(selected));
                            } else {
                                self.selection = Some(sel);
                            }
                        }
                    }
                }
            }
            _ => {}
        }

        actions
    }

    fn select_gov_row(&mut self, row_idx: usize, visible: usize) {
        match self.gov.panel {
            Some(crate::views::Panel::Approvals) => self.gov.approvals.select_row(row_idx, visible),
            Some(crate::views::Panel::People) => self.gov.people.select_row(row_idx, visible),
            Some(crate::views::Panel::Policy) => self.gov.policy.select_row(row_idx, visible),
            Some(crate::views::Panel::Activity) => self.gov.activity.select_row(row_idx, visible),
            Some(crate::views::Panel::Events) => self.gov.events.select_row(row_idx, visible),
            Some(crate::views::Panel::Status) => self.gov.status.select_row(row_idx, visible),
            Some(crate::views::Panel::Promises) => {
                self.gov
                    .promises
                    .select_row(row_idx, visible, self.gov.now());
            }
            Some(crate::views::Panel::Souls) => {
                self.gov.souls_panel.select_row(row_idx);
            }
            Some(crate::views::Panel::Marketplace) => {
                self.gov.marketplace.select_row(row_idx, visible);
            }
            None => {}
        }
    }

    fn apply_scrollbar_offset(
        &mut self,
        scroll_id: ScrollId,
        target_offset: usize,
        total: usize,
        visible: usize,
    ) {
        let max_off = total.saturating_sub(visible);
        let off = target_offset.min(max_off);
        match scroll_id {
            ScrollId::Chat => {
                self.chat_scroll = off;
                self.auto_scroll = off >= max_off;
            }
            ScrollId::Sidebar => {
                self.sidebar_scroll = off;
            }
            ScrollId::Help => {
                if let Some(h) = &mut self.ux.help {
                    h.off = off;
                    let end = (off + visible.saturating_sub(1)).min(total.saturating_sub(1));
                    h.sel = h.sel.clamp(off, end);
                }
            }
            ScrollId::Palette => {
                if let Some(p) = &mut self.ux.palette {
                    p.off = off;
                    let end = (off + visible.saturating_sub(1)).min(total.saturating_sub(1));
                    p.sel = p.sel.clamp(off, end);
                }
            }
            ScrollId::Log => {
                self.log.follow = false;
                self.log.offset = off;
                let end = (off + visible.saturating_sub(1)).min(total.saturating_sub(1));
                self.log.selected = self.log.selected.clamp(off, end);
            }
            ScrollId::CatalogList => match self.catalog.screen {
                crate::catalog_ui::Screen::Picker => {
                    self.catalog.picker.model_off = off;
                    let end = (off + visible.saturating_sub(1)).min(total.saturating_sub(1));
                    self.catalog.picker.model_sel = self.catalog.picker.model_sel.clamp(off, end);
                }
                crate::catalog_ui::Screen::LoginList => {
                    self.catalog.login.off = off;
                    let end = (off + visible.saturating_sub(1)).min(total.saturating_sub(1));
                    self.catalog.login.sel = self.catalog.login.sel.clamp(off, end);
                }
                crate::catalog_ui::Screen::Usage => {
                    self.catalog.usage.offset = off;
                }
                _ => {}
            },
            ScrollId::GovernanceList => {
                if let Some(d) = &mut self.gov.detail {
                    d.offset = off;
                } else {
                    let end = (off + visible.saturating_sub(1)).min(total.saturating_sub(1));
                    match self.gov.panel {
                        Some(crate::views::Panel::Approvals) => {
                            self.gov.approvals.nav.offset = off;
                            self.gov.approvals.nav.selected = self
                                .gov
                                .approvals
                                .nav
                                .selected
                                .clamp(0, self.gov.approvals.items.len().saturating_sub(1));
                        }
                        Some(crate::views::Panel::People) => {
                            self.gov.people.nav.offset = off;
                            self.gov.people.nav.selected =
                                self.gov.people.nav.selected.clamp(off, end);
                        }
                        Some(crate::views::Panel::Policy) => {
                            self.gov.policy.nav.offset = off;
                            self.gov.policy.nav.selected =
                                self.gov.policy.nav.selected.clamp(off, end);
                        }
                        Some(crate::views::Panel::Activity) => {
                            self.gov.activity.nav.offset = off;
                            self.gov.activity.nav.selected =
                                self.gov.activity.nav.selected.clamp(off, end);
                        }
                        Some(crate::views::Panel::Events) => {
                            self.gov.events.nav.offset = off;
                            self.gov.events.nav.selected =
                                self.gov.events.nav.selected.clamp(off, end);
                        }
                        Some(crate::views::Panel::Status) => {
                            self.gov.status.nav.offset = off;
                            self.gov.status.nav.selected =
                                self.gov.status.nav.selected.clamp(off, end);
                        }
                        Some(crate::views::Panel::Promises) => {
                            self.gov.promises.nav.offset = off;
                            self.gov.promises.nav.selected =
                                self.gov.promises.nav.selected.clamp(off, end);
                        }
                        Some(crate::views::Panel::Souls) => match self.gov.souls_panel.focus {
                            crate::views::souls::SoulsFocus::Souls => {
                                self.gov.souls_panel.nav_soul.offset = off;
                                self.gov.souls_panel.nav_soul.selected =
                                    self.gov.souls_panel.nav_soul.selected.clamp(off, end);
                            }
                            crate::views::souls::SoulsFocus::Tasks => {
                                self.gov.souls_panel.nav_task.offset = off;
                                self.gov.souls_panel.nav_task.selected =
                                    self.gov.souls_panel.nav_task.selected.clamp(off, end);
                            }
                            crate::views::souls::SoulsFocus::Grants => {
                                self.gov.souls_panel.nav_grant.offset = off;
                                self.gov.souls_panel.nav_grant.selected =
                                    self.gov.souls_panel.nav_grant.selected.clamp(off, end);
                            }
                        },
                        Some(crate::views::Panel::Marketplace) => {
                            self.gov.marketplace.nav.offset = off;
                            self.gov.marketplace.nav.selected =
                                self.gov.marketplace.nav.selected.clamp(off, end);
                        }
                        None => {}
                    }
                }
            }
            ScrollId::Wizard => {
                if let Some(w) = &mut self.wizard {
                    let end = (off + visible.saturating_sub(1)).min(total.saturating_sub(1));
                    match w.step {
                        WizardStep::Step1Provider => {
                            w.off = off;
                            w.sel = w.sel.clamp(off, end);
                        }
                        WizardStep::StepModel => {
                            w.model_off = off;
                            w.model_sel = w.model_sel.clamp(off, end);
                        }
                        _ => {}
                    }
                }
            }
            ScrollId::ConvModal => {
                if let Some(why) = &mut self.conv.why {
                    why.scroll = off;
                }
            }
            ScrollId::SettingsRail
            | ScrollId::SettingsList
            | ScrollId::RbacRail
            | ScrollId::RbacList => {
                // Settings & RBAC scrollbars are also synced smoothly when dragged via HitMap.
                if self.settings.open {
                    self.settings.scroll_offset = off;
                    let end = (off + visible.saturating_sub(1)).min(total.saturating_sub(1));
                    self.settings.selected_index = self.settings.selected_index.clamp(off, end);
                }
            }
        }
    }

    fn scroll_chat_from_scrollbar_y(&mut self, hit: &HitRegions, y: u16) {
        let Some(sb) = hit.chat_scrollbar else {
            return;
        };
        let new_scroll = offset_from_scrollbar_y(
            sb.y,
            sb.height,
            y,
            hit.chat_total_lines,
            hit.chat_visible_lines,
        );
        let max_scroll = hit.chat_total_lines.saturating_sub(hit.chat_visible_lines);
        self.chat_scroll = new_scroll.min(max_scroll);
        self.auto_scroll = self.chat_scroll >= max_scroll;
    }

    pub(crate) fn jump_to_section(&mut self, sec_idx: usize) {
        let sections = self.visible_settings_sections();
        let Some(target_sec) = sections.get(sec_idx) else {
            return;
        };
        let rows = self.current_settings_rows();
        if let Some(pos) = rows.iter().position(|r| r.section == *target_sec) {
            self.settings.selected_index = pos;
            self.settings.scroll_offset = pos;
        }
    }

    pub(crate) fn toggle_plugin_running(&mut self, pid: &str) -> Vec<AppAction> {
        let Some(p) = self.plugins.iter_mut().find(|p| p.id == pid) else {
            return Vec::new();
        };
        if !p.installed {
            self.begin_install(pid);
            return Vec::new();
        }
        if self.gateway_offline {
            self.set_toast(
                "Connect or boot the gateway to start/stop plugins".to_owned(),
                false,
            );
            return Vec::new();
        }
        let state = self
            .plugins
            .iter()
            .find(|p| p.id == pid)
            .map(|p| p.state.clone());
        match state {
            Some(PluginUiState::Running | PluginUiState::Starting) => {
                self.set_plugin_state(pid, PluginUiState::Stopping);
                vec![AppAction::StopPlugin {
                    soul_id: self.selected_soul_id.clone(),
                    id: pid.to_owned(),
                }]
            }
            Some(_) => {
                self.set_plugin_state(pid, PluginUiState::Starting);
                vec![AppAction::StartPlugin {
                    soul_id: self.selected_soul_id.clone(),
                    id: pid.to_owned(),
                }]
            }
            None => Vec::new(),
        }
    }
}

/// Builds the merged list of configured plugins and built-in catalog presets.
#[must_use]
pub fn build_plugin_entries(cfg: &GatewayConfig, paths: &ResolvedPaths) -> Vec<PluginUiEntry> {
    let presets = monoharness_gateway::all_plugin_presets();
    build_plugin_entries_with_presets(cfg, paths, &presets)
}

/// Builds the merged list of configured plugins and catalog presets from `presets`.
#[must_use]
pub fn build_plugin_entries_with_presets(
    cfg: &GatewayConfig,
    paths: &ResolvedPaths,
    presets: &[PluginPreset],
) -> Vec<PluginUiEntry> {
    let cfg_dir = config_dir_from_path(&paths.config_path);
    let configured: Vec<PluginConfig> = cfg.effective_plugins();
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();

    for p in configured {
        seen.insert(p.id.clone());
        let tier = presets
            .iter()
            .find(|pr| pr.id == p.id)
            .map_or(PluginTier::Production, |pr| pr.tier);
        let (command, socket_path) = match &p.transport {
            monoharness_gateway::BodyTransportConfig::Stdio { command, .. } => {
                (Some(command.clone()), None)
            }
            monoharness_gateway::BodyTransportConfig::UnixSocket { path } => {
                (None, Some(path.display().to_string()))
            }
        };
        out.push(PluginUiEntry {
            id: p.id.clone(),
            kind: p.kind,
            tier,
            enabled: p.enabled,
            installed: true,
            state: PluginUiState::Stopped,
            command,
            socket_path,
            config_path: cfg_dir.join("plugins").join(format!("{}.toml", p.id)),
            state_dir: paths.data_dir.join("plugins").join(&p.id),
            dependencies: p.dependencies,
            optional_dependencies: p.optional_dependencies,
        });
    }

    for preset in presets {
        if seen.contains(&preset.id) {
            continue;
        }
        let discovered = discover_builtin_binary(preset).map(|p| p.display().to_string());
        out.push(PluginUiEntry {
            id: preset.id.clone(),
            kind: preset.kind,
            tier: preset.tier,
            enabled: false,
            installed: false,
            state: PluginUiState::Stopped,
            command: discovered,
            socket_path: None,
            config_path: cfg_dir.join("plugins").join(format!("{}.toml", preset.id)),
            state_dir: paths.data_dir.join("plugins").join(&preset.id),
            dependencies: preset.dependencies.clone(),
            optional_dependencies: preset.optional_dependencies.clone(),
        });
    }

    out
}

fn reconcile_overlay_stack(state: &TuiAppState, stack: &mut OverlayStack) {
    let wizard_sub = state.wizard.as_ref().is_some_and(|w| {
        matches!(
            w.step,
            WizardStep::Step1Provider
                | WizardStep::StepEndpoint
                | WizardStep::StepKey
                | WizardStep::StepModel
        )
    });
    let catalog_sub = matches!(
        state.catalog.screen,
        crate::catalog_ui::Screen::Picker
            | crate::catalog_ui::Screen::LoginList
            | crate::catalog_ui::Screen::KeyEntry
            | crate::catalog_ui::Screen::CustomForm
    );
    let conv_blocks = state.conv.why.is_some() || state.conv.delete_confirm.is_some();
    let conv_dim = state.conv.why.is_some();
    let conv_sub = state.conv.history_search.is_some() || state.conv.chat_search_input;

    let specs = [
        (
            OverlayId::ConvModal,
            state.conv.modal(),
            conv_blocks,
            conv_dim,
            conv_sub,
        ),
        (
            OverlayId::Wizard,
            state.wizard.is_some(),
            true,
            true,
            wizard_sub,
        ),
        (
            OverlayId::Settings,
            state.settings.open,
            true,
            true,
            state.settings.has_subview(),
        ),
        (
            OverlayId::Catalog,
            state.catalog.is_open(),
            true,
            true,
            catalog_sub,
        ),
        (
            OverlayId::Governance,
            state.gov.is_open(),
            true,
            true,
            state.gov.prompt.is_some(),
        ),
        (
            OverlayId::Log,
            state.log.open,
            true,
            true,
            state.log.searching,
        ),
        (
            OverlayId::Palette,
            state.ux.palette.is_some(),
            true,
            true,
            true,
        ),
        (OverlayId::Help, state.ux.help.is_some(), true, true, false),
        (
            OverlayId::ContextMenu,
            state.context_menu.is_some(),
            true,
            false,
            state.context_menu.as_ref().is_some_and(|m| m.is_editing()),
        ),
        (
            OverlayId::ResetModal,
            state.reset_modal.is_some(),
            true,
            true,
            state.reset_modal.as_ref().is_some_and(|m| m.is_confirm()),
        ),
    ];

    for (id, active, blocks_chat, dim_backdrop, sub_input_active) in specs {
        if !active {
            stack.remove(id);
            continue;
        }
        if stack.contains(id) {
            stack.set_sub_input_active(id, sub_input_active);
        } else {
            stack.push(OverlayEntry {
                id,
                blocks_chat,
                dim_backdrop,
                sub_input_active,
            });
        }
    }
}

impl TuiAppState {
    /// Returns `true` while a turn, model call, or capability action is in flight.
    #[must_use]
    pub const fn is_busy(&self) -> bool {
        self.thinking
    }

    /// Formats an elapsed [`std::time::Duration`] concisely (`0s`, `3s`, `45s`, `1m 05s`, `2m 12s`).
    #[must_use]
    pub fn format_elapsed(elapsed: std::time::Duration) -> String {
        let total_secs = elapsed.as_secs();
        if total_secs < 60 {
            format!("{total_secs}s")
        } else {
            let mins = total_secs / 60;
            let secs = total_secs % 60;
            format!("{mins}m {secs:02}s")
        }
    }
}

/// Builds a [`ThemePreset`] check helper used by appearance preview.
#[must_use]
pub const fn all_theme_presets() -> &'static [ThemePreset] {
    &ThemePreset::ALL
}

/// Normalizes `(anchor, current)` selection coordinates into `(start, end)` in `(row, col)` order.
#[must_use]
pub const fn normalize_selection(a: (u16, u16), b: (u16, u16)) -> ((u16, u16), (u16, u16)) {
    if a.1 < b.1 || (a.1 == b.1 && a.0 <= b.0) {
        (a, b)
    } else {
        (b, a)
    }
}

/// Extracts exact selected text across `hit.chat_viewport_lines` for screen coordinates `(anchor, current)`.
#[must_use]
pub fn extract_selected_text(hit: &HitRegions, anchor: (u16, u16), current: (u16, u16)) -> String {
    let area = hit.chat_area;
    if area.width == 0 || area.height == 0 || hit.chat_viewport_lines.is_empty() {
        return String::new();
    }
    let (start, end) = normalize_selection(anchor, current);
    let start_row = start.1.saturating_sub(area.y) as usize;
    let end_row = end
        .1
        .saturating_sub(area.y)
        .min(area.height.saturating_sub(1)) as usize;
    let start_col = start.0.saturating_sub(area.x) as usize;
    let end_col = end.0.saturating_sub(area.x) as usize;

    let mut out_lines = Vec::new();
    for row in start_row..=end_row {
        let Some(line) = hit.chat_viewport_lines.get(row) else {
            continue;
        };
        let c_from = if row == start_row { start_col } else { 0 };
        let c_to = if row == end_row { end_col } else { usize::MAX };
        let mut col = 0usize;
        let mut slice = String::new();
        for ch in line.chars() {
            let cw = ch.width().unwrap_or(0);
            let ch_end = if cw == 0 { col } else { col + cw - 1 };
            if (col >= c_from && col <= c_to) || (cw > 1 && ch_end >= c_from && col <= c_to) {
                slice.push(ch);
            }
            col += cw;
            if col > c_to {
                break;
            }
        }
        out_lines.push(slice.trim_end().to_owned());
    }

    while out_lines.last().is_some_and(String::is_empty) {
        out_lines.pop();
    }
    while out_lines.first().is_some_and(String::is_empty) {
        out_lines.remove(0);
    }
    out_lines.join("\n")
}
