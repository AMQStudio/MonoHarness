//! 8-tab 2-pane `/settings` overlay model driven by [`monoharness_gateway::ConfigSchema`] and
//! [`crate::config::tui_settings_schema`], plugin drill-down state, and first-run Setup Wizard.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;

use monoharness_gateway::{
    ApplyMode, ConfigSchema, GatewayConfig, PluginKind, PluginTier, ResolvedPaths,
    SettingDescriptor, SettingKind, SettingTier, config_schema,
};
use serde_json::Value as JsonValue;

use crate::config::{DynamicTomlDoc, DynamicTomlEntry, TuiPreferences, tui_settings_schema};
use crate::core::hitmap::HitMap;
use crate::core::input::{PasteTarget, TextInput};
use crate::core::labels::{
    friendly_plugin, friendly_setting, friendly_setting_descriptor, matches_friendly_query,
};
use crate::core::overlay::WidgetOutcome;
use crate::list_editor::ItemEditor;
use crate::pairing::PairingState;
use crate::selector::Selector;
use crate::settings_fields::toml_value_at_key;
use crate::views::rbac::RbacViewState;

/// Scope selector for `/settings`: Gateway-wide Global vs Per-Bot (`Bot: <name>`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SettingsScope {
    #[default]
    Global,
    Bot {
        soul_id: String,
        display_name: String,
        is_default: bool,
    },
}

impl SettingsScope {
    /// Full display label in the `/settings` scope bar.
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Global => "Global (Gateway)".to_owned(),
            Self::Bot { display_name, .. } => format!("Bot: {display_name}"),
        }
    }

    /// Compact label for narrow viewports.
    #[must_use]
    pub fn short_label(&self) -> String {
        match self {
            Self::Global => "Global".to_owned(),
            Self::Bot { display_name, .. } => format!("Bot:{display_name}"),
        }
    }

    /// `true` for the gateway-wide Global scope.
    #[must_use]
    pub const fn is_global(&self) -> bool {
        matches!(self, Self::Global)
    }

    /// `true` when scoped to the default soul (`Mono`).
    #[must_use]
    pub const fn is_default_bot(&self) -> bool {
        matches!(
            self,
            Self::Bot {
                is_default: true,
                ..
            }
        )
    }

    /// Returns the targeted `soul_id` when scoped to any bot.
    #[must_use]
    pub fn soul_id(&self) -> Option<&str> {
        match self {
            Self::Global => None,
            Self::Bot { soul_id, .. } => Some(soul_id.as_str()),
        }
    }

    /// Returns the `soul_id` only when scoped to an extra (non-default) bot.
    #[must_use]
    pub fn extra_soul_id(&self) -> Option<&str> {
        match self {
            Self::Bot {
                soul_id,
                is_default: false,
                ..
            } => Some(soul_id.as_str()),
            _ => None,
        }
    }
}

/// All 8 tabs in the `/settings` modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Appearance,
    SoulBrain,
    Model,
    Valve,
    Rbac,
    Providers,
    Plugins,
    Runtime,
}

impl SettingsTab {
    /// Ordered tabs matching the `/settings` tab strip.
    pub const ALL: [Self; 8] = [
        Self::Appearance,
        Self::SoulBrain,
        Self::Model,
        Self::Valve,
        Self::Rbac,
        Self::Providers,
        Self::Plugins,
        Self::Runtime,
    ];

    /// Human-readable tab label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::SoulBrain => "Soul & Brain",
            Self::Model => "Model",
            Self::Valve => "Valve",
            Self::Rbac => "RBAC",
            Self::Providers => "Providers",
            Self::Plugins => "Plugins",
            Self::Runtime => "Runtime",
        }
    }

    /// Maps a [`SettingDescriptor::section`] ID to its owning `/settings` tab.
    #[must_use]
    pub fn for_schema_section(section: &str) -> Self {
        match section {
            "appearance" => Self::Appearance,
            "soul" | "embeddings" => Self::SoulBrain,
            "model" => Self::Model,
            "valve" => Self::Valve,
            "rbac" | "people" => Self::Rbac,
            "providers" | "secrets" => Self::Providers,
            "plugins" => Self::Plugins,
            "runtime" | "identity" => Self::Runtime,
            _ => Self::Runtime,
        }
    }

    /// Tabs visible for `scope` (Global vs Per-Bot).
    #[must_use]
    pub const fn tabs_for_scope(scope: &SettingsScope) -> &'static [Self] {
        match scope {
            SettingsScope::Global => &[
                Self::Appearance,
                Self::Model,
                Self::Providers,
                Self::Plugins,
                Self::Runtime,
            ],
            SettingsScope::Bot { .. } => &[
                Self::SoulBrain,
                Self::Model,
                Self::Valve,
                Self::Rbac,
                Self::Plugins,
            ],
        }
    }

    /// Default tab when entering `scope`.
    #[must_use]
    pub const fn default_for_scope(scope: &SettingsScope) -> Self {
        match scope {
            SettingsScope::Global => Self::Appearance,
            SettingsScope::Bot { .. } => Self::SoulBrain,
        }
    }

    /// Next tab within `scope` (wraps around).
    #[must_use]
    pub fn next_in_scope(self, scope: &SettingsScope) -> Self {
        let tabs = Self::tabs_for_scope(scope);
        let idx = tabs.iter().position(|t| *t == self).unwrap_or(0);
        tabs[(idx + 1) % tabs.len()]
    }

    /// Previous tab within `scope` (wraps around).
    #[must_use]
    pub fn prev_in_scope(self, scope: &SettingsScope) -> Self {
        let tabs = Self::tabs_for_scope(scope);
        let idx = tabs.iter().position(|t| *t == self).unwrap_or(0);
        tabs[(idx + tabs.len() - 1) % tabs.len()]
    }

    /// Next tab (wraps around).
    #[must_use]
    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|t| *t == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    /// Previous tab (wraps around).
    #[must_use]
    pub fn prev(self) -> Self {
        let idx = Self::ALL.iter().position(|t| *t == self).unwrap_or(0);
        Self::ALL[(idx + Self::ALL.len() - 1) % Self::ALL.len()]
    }

    /// Left-pane section anchors for this tab.
    #[must_use]
    pub const fn sections(self) -> &'static [&'static str] {
        match self {
            Self::Appearance => &[
                "Theme & Layout",
                "Motion & Shimmer",
                "Chat & Status Line",
                "Keybindings",
            ],
            Self::SoulBrain => &["Soul Identity", "Embeddings"],
            Self::Model => &[
                "Provider & Model",
                "Output Limits",
                "Budget & Headers",
                "Usage Paths & Prices",
                "Per-purpose Models",
            ],
            Self::Valve => &["Enforcement", "Rule Toggles"],
            Self::Rbac => &["Fallback & Roles", "Actors", "Places & Bases"],
            Self::Providers => &["Providers", "Embeddings Key", "Plugin [env] Secrets"],
            Self::Plugins => &["Configured & Catalog"],
            Self::Runtime => &[
                "Timeouts & Cues",
                "Identity Linking",
                "Storage",
                "Resolved Paths",
            ],
        }
    }
}

/// Live traffic-light plugin lifecycle state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginUiState {
    Running,
    Starting,
    Stopping,
    Stopped,
    Failed(String),
    /// Another MonoHarness process holds the plugin lock; nothing is spawned here.
    RunningElsewhere,
    /// The adapter cannot start yet; the text is what it needs (`needs pairing`,
    /// `needs TELEGRAM_BOT_TOKEN`).
    NeedsSetup(String),
}

impl PluginUiState {
    /// Human-readable label for status columns.
    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            Self::Running => "running",
            Self::Starting => "starting",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
            Self::Failed(_) => "failed",
            Self::RunningElsewhere => "running in another MonoHarness",
            Self::NeedsSetup(what) => what,
        }
    }

    /// The action that fixes a `NeedsSetup` state.
    #[must_use]
    pub fn fix_hint(&self) -> Option<&'static str> {
        match self {
            Self::NeedsSetup(what) if what.contains("pairing") => Some("use [ Pair device ] below"),
            Self::NeedsSetup(_) => Some("set the missing secret below"),
            _ => None,
        }
    }

    /// Dot glyph (`●` for steady states, `◐` for transitions).
    #[must_use]
    pub const fn dot_glyph(&self) -> &'static str {
        match self {
            Self::Starting | Self::Stopping => "◐",
            Self::Running | Self::Stopped | Self::Failed(_) => "●",
            Self::RunningElsewhere => "◉",
            Self::NeedsSetup(_) => "◌",
        }
    }
}

/// UI metadata for a configured or built-in catalog plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginUiEntry {
    pub id: String,
    pub kind: PluginKind,
    pub tier: PluginTier,
    pub enabled: bool,
    pub installed: bool,
    pub state: PluginUiState,
    pub command: Option<String>,
    pub socket_path: Option<String>,
    pub config_path: PathBuf,
    pub state_dir: PathBuf,
    pub dependencies: Vec<String>,
    pub optional_dependencies: Vec<String>,
}

/// Non-secret summary of `secrets.toml` (never retains plaintext secret values).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecretsUiSummary {
    pub model_api_key_set: bool,
    pub model_endpoint: Option<String>,
    pub top_level_keys: Vec<String>,
    pub env_keys: Vec<String>,
}

/// Value presentation kind for a `/settings` option row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingValueKind {
    Bool(bool),
    /// Enum: Enter opens the selector; the string is the current label.
    Select(String),
    Text(String),
    Number(String),
    /// Filesystem path (validated on save).
    Path(String),
    MaskedSecret {
        is_set: bool,
    },
    List(Vec<String>),
    Map(Vec<(String, String)>),
    Action(String),
    ReadOnly(String),
}

/// Single option row inside the `/settings` right-hand pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingRow {
    pub id: String,
    pub section: String,
    pub label: String,
    pub description: String,
    pub value: SettingValueKind,
    pub tier: SettingTier,
    pub apply_mode: Option<ApplyMode>,
}

/// Target of an active inline text/secret prompt inside `/settings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineEditTarget {
    SettingField { id: String },
    NewEnvKeyName,
    NewEnvSecretValue { env_key: String },
    PluginTomlValue { plugin_id: String, key_path: String },
    PluginTomlNewKeyName { plugin_id: String },
    PluginTomlNewKeyValue { plugin_id: String, key_path: String },
}

/// Active inline editing state inside `/settings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineEditState {
    pub target: InlineEditTarget,
    pub prompt: String,
    pub buffer: String,
    pub masked: bool,
    pub input: TextInput,
}

impl InlineEditState {
    /// Creates an inline edit state backed by a single-line [`TextInput`].
    #[must_use]
    pub fn new(
        target: InlineEditTarget,
        prompt: impl Into<String>,
        initial: impl Into<String>,
        masked: bool,
    ) -> Self {
        let initial = initial.into();
        let input = TextInput::new(false)
            .with_value(initial.clone())
            .with_masked(masked);
        Self {
            target,
            prompt: prompt.into(),
            buffer: initial,
            masked,
            input,
        }
    }

    /// Forwards a key event to [`Self::input`] and keeps [`Self::buffer`] synchronized.
    pub fn handle_key(&mut self, key: crossterm::event::KeyEvent) -> WidgetOutcome {
        self.sync_input_from_buffer();
        let outcome = self.input.handle_key(key);
        self.sync_buffer();
        outcome
    }

    /// Sanitizes and inserts pasted text into [`Self::input`], keeping [`Self::buffer`] synchronized.
    pub fn paste_text(&mut self, raw: &str) -> bool {
        self.sync_input_from_buffer();
        let changed = self.input.paste_text(raw);
        self.sync_buffer();
        changed
    }

    /// Toggles secret masking on both `masked` and `input.masked`.
    pub fn toggle_masked(&mut self) {
        self.masked = !self.masked;
        self.input.masked = self.masked;
    }

    /// Synchronizes `buffer` from `input.value`.
    pub fn sync_buffer(&mut self) {
        self.buffer = self.input.value.clone();
    }

    fn sync_input_from_buffer(&mut self) {
        if self.input.as_str() != self.buffer {
            self.input.set_value(self.buffer.clone());
        }
        self.input.masked = self.masked;
    }
}

/// Level 2 plugin detail drill-down (`Plugins › <id>`).
#[derive(Debug, Clone)]
pub struct PluginDetailState {
    pub plugin_id: String,
    pub selected_row: usize,
    pub scroll_offset: usize,
    pub toml_path: PathBuf,
    pub toml_doc: Option<DynamicTomlDoc>,
    pub toml_entries: Vec<DynamicTomlEntry>,
    pub show_env_manager: bool,
}

impl PluginDetailState {
    /// Fixed action rows at the top of `Plugins › <id>`.
    pub const ACTION_COUNT: usize = 5;

    /// Total selectable rows across action items, dynamic TOML entries, and `[ + Add TOML Key ]`.
    #[must_use]
    pub fn total_rows(&self) -> usize {
        Self::ACTION_COUNT + self.toml_entries.len() + 1
    }

    /// Reloads `<config_dir>/plugins/<id>.toml` from disk.
    pub fn reload_toml(&mut self) {
        if let Ok(doc) = DynamicTomlDoc::load_or_init(&self.toml_path) {
            self.toml_entries = doc.entries();
            self.toml_doc = Some(doc);
        } else {
            self.toml_entries.clear();
            self.toml_doc = None;
        }
    }
}

/// A yes/no question shown over `/settings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmState {
    pub prompt: String,
    pub action: ConfirmAction,
}

/// What a confirmed question does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmAction {
    RemovePlugin(String),
}

/// Guided install of a catalog plugin (command path, kind, enable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallFlow {
    pub plugin_id: String,
    pub kind: PluginKind,
    /// Binary found on disk or on `PATH`.
    pub command: Option<String>,
    /// Name of the binary that was looked for (shown with the build hint).
    pub binary: String,
    pub enable: bool,
    pub hint: String,
}

/// Known ids for the RBAC pickers, refreshed from the gateway.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RbacHints {
    /// Capability ids of connected bodies (`capabilities.list`).
    pub capabilities: Vec<String>,
    /// Actors seen in the event log (`events.query`).
    pub actors: Vec<String>,
}

/// Complete state of the `/settings` 8-tab 2-pane modal.
#[derive(Debug, Clone)]
pub struct SettingsModalState {
    pub open: bool,
    pub scope: SettingsScope,
    pub tab: SettingsTab,
    pub section_index: usize,
    pub selected_index: usize,
    pub scroll_offset: usize,
    /// Cached Gateway-global configuration (used when viewing Global scope and as fallback baseline for Bots).
    pub global_cfg: Option<GatewayConfig>,
    /// Cached effective configuration for the currently inspected Bot scope.
    pub scoped_soul_cfg: Option<GatewayConfig>,
    /// Raw `soul_config` override object for `scoped_soul_id` (to distinguish Inherited vs Override).
    pub scoped_soul_raw: Option<JsonValue>,
    /// Soul id that `scoped_soul_cfg` / `scoped_soul_raw` belong to.
    pub scoped_soul_id: Option<String>,
    /// Two-tier UX toggle: when `false` (default), hides `SettingTier::Advanced` settings and
    /// `PluginTier::Experimental` presets unless matched by `/` search or `Ctrl+K` jump.
    pub show_advanced: bool,
    /// Whether the `/` instant search bar is actively capturing keystrokes.
    pub search_focused: bool,
    pub search_query: String,
    pub search_input: TextInput,
    pub editing: Option<InlineEditState>,
    pub plugin_detail: Option<PluginDetailState>,
    /// Enum selector over the list.
    pub selector: Option<Selector>,
    /// List / map editor over the list.
    pub items: Option<ItemEditor>,
    /// Entries of the map being edited as last saved (to null out removed keys).
    pub items_base: Vec<(String, String)>,
    /// 2-pane RBAC toggle matrix state (`crate::views::rbac`).
    pub rbac: RbacViewState,
    /// Full `capabilities.list` payload (`groups` + `capabilities`) from the gateway.
    pub capabilities_json: Option<serde_json::Value>,
    pub pairing: Option<PairingState>,
    pub confirm: Option<ConfirmState>,
    pub install: Option<InstallFlow>,
    pub hints: RbacHints,
    /// Rows the list showed in the last frame (written by the renderer).
    pub list_rows: Cell<usize>,
    /// Bounding rect of the outer `/settings` top tab bar (used to disambiguate inner sub-tabs).
    pub outer_tab_bar: Cell<Option<ratatui::layout::Rect>>,
    /// Last rendered `HitMap` for Settings (updated by `render_settings_overlay`).
    pub hitmap: RefCell<HitMap>,
}

impl Default for SettingsModalState {
    fn default() -> Self {
        Self {
            open: false,
            scope: SettingsScope::Global,
            tab: SettingsTab::default(),
            section_index: 0,
            selected_index: 0,
            scroll_offset: 0,
            global_cfg: None,
            scoped_soul_cfg: None,
            scoped_soul_raw: None,
            scoped_soul_id: None,
            show_advanced: false,
            search_focused: false,
            search_query: String::new(),
            search_input: TextInput::new(false).with_placeholder("press / to search settings…"),
            editing: None,
            plugin_detail: None,
            selector: None,
            items: None,
            items_base: Vec::new(),
            rbac: RbacViewState::default(),
            capabilities_json: None,
            pairing: None,
            confirm: None,
            install: None,
            hints: RbacHints::default(),
            list_rows: Cell::new(0),
            outer_tab_bar: Cell::new(None),
            hitmap: RefCell::new(HitMap::default()),
        }
    }
}

impl SettingsModalState {
    /// Opens the modal on `tab`.
    pub fn open_tab(&mut self, tab: SettingsTab) {
        self.open = true;
        self.tab = tab;
        self.section_index = 0;
        self.selected_index = 0;
        self.scroll_offset = 0;
        self.clear_search();
        self.close_subviews();
    }

    /// Clears `search_input`, `search_query`, and exits search focus.
    pub fn clear_search(&mut self) {
        self.search_input.clear();
        self.search_query.clear();
        self.search_focused = false;
    }

    /// Copies `search_input.value` into `search_query`.
    pub fn sync_search_from_input(&mut self) {
        self.search_query = self.search_input.value.clone();
    }

    /// Synchronizes `search_input` from `search_query` if `search_query` was mutated directly.
    pub fn sync_input_from_search(&mut self) {
        if self.search_input.as_str() != self.search_query {
            self.search_input.set_value(self.search_query.clone());
        }
    }

    /// Closes every editor, sub-page and dialog opened over the list.
    pub fn close_subviews(&mut self) {
        self.editing = None;
        self.plugin_detail = None;
        self.selector = None;
        self.items = None;
        self.pairing = None;
        self.confirm = None;
        self.install = None;
    }

    /// Closes the modal and clears transient edit buffers.
    pub fn close(&mut self) {
        self.open = false;
        self.clear_search();
        self.close_subviews();
    }

    /// Whether an editor, dialog or sub-page is open over the list.
    #[must_use]
    pub fn has_subview(&self) -> bool {
        self.editing.is_some()
            || self.plugin_detail.is_some()
            || self.selector.is_some()
            || self.items.is_some()
            || self.pairing.is_some()
            || self.confirm.is_some()
            || self.install.is_some()
    }

    /// Whether a blocking sub-modal is stacked above the main Settings pane.
    #[must_use]
    pub fn has_blocking_modal(&self) -> bool {
        self.selector.is_some()
            || self.items.is_some()
            || self.pairing.is_some()
            || self.confirm.is_some()
            || self.install.is_some()
    }
}

/// First-run Setup Wizard steps: provider, (custom only) endpoint, key + test, model, plugins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WizardStep {
    /// Provider list from the catalog (search, scrollbar).
    Step1Provider,
    /// Raw endpoint: only for the `custom` provider.
    StepEndpoint,
    /// API key (masked) and connection test.
    StepKey,
    /// Model picker over the discovered list.
    StepModel,
    Step2Plugins,
}

/// One catalog provider in the wizard list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WizardProvider {
    pub id: String,
    pub label: String,
    pub keyless: bool,
}

/// State of the connection test.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum WizardKeyPhase {
    #[default]
    Editing,
    Testing,
    Failed(String),
    Ok {
        models: usize,
        latency_ms: u64,
    },
}

/// Centered first-run Setup Wizard state.
#[derive(Debug, Clone)]
pub struct SetupWizardState {
    pub step: WizardStep,
    /// Raw endpoint (`custom` provider) or the legacy endpoint.
    pub endpoint: String,
    /// Optional slug/name for `[providers.custom.<name>]` (auto-derived from URL host if blank).
    pub custom_name: String,
    /// Wire dialect for custom provider (`openai_chat`, `messages_api`, `generate_content_api`).
    pub custom_dialect: monoharness_reason::model::catalog::Dialect,
    /// Active input field inside `WizardStep::StepEndpoint` (`0` = URL, `1` = provider name).
    pub endpoint_field: usize,
    pub api_key: String,
    pub model: String,
    pub selected_field: usize,
    pub editing: bool,
    pub plugin_ids: Vec<String>,
    pub plugin_enabled: Vec<bool>,
    pub plugin_cursor: usize,
    pub error: Option<String>,
    pub providers: Vec<WizardProvider>,
    pub provider: Option<String>,
    pub search: String,
    pub sel: usize,
    pub off: usize,
    pub key_phase: WizardKeyPhase,
    /// Models to choose from (discovered, or the catalog seed list when the test failed).
    pub models: Vec<String>,
    pub model_search: String,
    pub model_sel: usize,
    pub model_off: usize,
    /// `[model.provider_options] base_url` already in the config (a proxy, for example); used
    /// by the connection test of catalog providers. Never asked for.
    pub base_override: Option<String>,
}

impl SetupWizardState {
    /// Builds a wizard pre-populated with current config defaults and discovered plugins.
    #[must_use]
    pub fn new(cfg: &GatewayConfig, endpoint: Option<&str>, plugin_ids: Vec<String>) -> Self {
        let len = plugin_ids.len();
        let mut providers: Vec<WizardProvider> = monoharness_reason::model::catalog::entries()
            .iter()
            .map(|e| WizardProvider {
                id: e.id.clone(),
                label: e.label.clone(),
                keyless: e.keyless,
            })
            .collect();
        for cp in &cfg.custom_providers {
            if !providers.iter().any(|p| p.id == cp.id) {
                providers.push(WizardProvider {
                    id: cp.id.clone(),
                    label: cp.label.clone(),
                    keyless: cp.keyless,
                });
            }
        }
        providers.push(WizardProvider {
            id: "custom".to_owned(),
            label: "+ Custom Provider (OpenAI-compatible / Self-hosted)".to_owned(),
            keyless: true,
        });
        Self {
            step: WizardStep::Step1Provider,
            endpoint: endpoint
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .unwrap_or_default(),
            custom_name: String::new(),
            custom_dialect: monoharness_reason::model::catalog::Dialect::OpenAiChat,
            endpoint_field: 0,
            api_key: String::new(),
            model: cfg.model.model.clone(),
            selected_field: 1,
            editing: false,
            plugin_ids,
            plugin_enabled: vec![false; len],
            plugin_cursor: 0,
            error: None,
            providers,
            provider: None,
            search: String::new(),
            sel: 0,
            off: 0,
            key_phase: WizardKeyPhase::Editing,
            models: Vec::new(),
            model_search: String::new(),
            model_sel: 0,
            model_off: 0,
            base_override: cfg.model.provider_base_url.clone(),
        }
    }

    /// Returns masked API key display (`●●●●...`) without ever revealing the secret.
    #[must_use]
    pub fn masked_api_key(&self) -> String {
        if self.api_key.is_empty() {
            if self.provider.as_deref() == Some("custom") {
                "(optional — press Enter if server needs no key)".to_owned()
            } else {
                "(not set — type or paste API key)".to_owned()
            }
        } else {
            let dots = "●".repeat(self.api_key.chars().count().min(12));
            format!("{dots} ({} chars)", self.api_key.chars().count())
        }
    }

    /// Providers matching the search text. Always includes `+ Custom Provider` when no built-in
    /// provider matches, so any unlisted provider can be configured in one keypress.
    #[must_use]
    pub fn filtered_providers(&self) -> Vec<&WizardProvider> {
        let q = self.search.trim().to_lowercase();
        let mut matched: Vec<&WizardProvider> = self
            .providers
            .iter()
            .filter(|p| {
                q.is_empty()
                    || p.id.to_lowercase().contains(&q)
                    || p.label.to_lowercase().contains(&q)
            })
            .collect();
        if matched.is_empty()
            && let Some(custom) = self.providers.iter().find(|p| p.id == "custom")
        {
            matched.push(custom);
        }
        matched
    }

    /// Models matching the search text.
    #[must_use]
    pub fn filtered_models(&self) -> Vec<&String> {
        let q = self.model_search.trim().to_lowercase();
        self.models
            .iter()
            .filter(|m| q.is_empty() || m.to_lowercase().contains(&q))
            .collect()
    }
}

/// Catalog provider as the Providers tab shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSummary {
    pub id: String,
    pub label: String,
    pub keyless: bool,
    pub key_set: bool,
    pub logged_in: bool,
    pub key_source: Option<String>,
}

/// Inputs of [`build_settings_rows_with`].
pub struct RowsCtx<'a> {
    pub prefs: &'a TuiPreferences,
    pub cfg: &'a GatewayConfig,
    pub global_cfg: &'a GatewayConfig,
    pub scope: &'a SettingsScope,
    pub soul_raw: Option<&'a JsonValue>,
    pub available_update: Option<&'a crate::client::UpdateNotice>,
    pub paths: &'a ResolvedPaths,
    pub secrets: &'a SecretsUiSummary,
    pub plugins: &'a [PluginUiEntry],
    pub providers: &'a [ProviderSummary],
    pub bindings: &'a [(String, String)],
    pub model_name: &'a str,
    pub schema: &'a ConfigSchema,
    pub show_advanced: bool,
    pub config_raw: Option<&'a toml::Value>,
}

fn make_row(
    id: impl Into<String>,
    section: impl Into<String>,
    label: impl Into<String>,
    description: impl Into<String>,
    value: SettingValueKind,
    tier: SettingTier,
    apply_mode: Option<ApplyMode>,
) -> SettingRow {
    SettingRow {
        id: id.into(),
        section: section.into(),
        label: label.into(),
        description: description.into(),
        value,
        tier,
        apply_mode,
    }
}

fn key_status(p: &ProviderSummary) -> String {
    if p.keyless && !p.key_set {
        if p.logged_in {
            "enabled".to_owned()
        } else {
            "not enabled".to_owned()
        }
    } else if p.key_set {
        match &p.key_source {
            Some(src) if src != "secrets" => format!("key set ({src})"),
            _ => "key set".to_owned(),
        }
    } else {
        "key missing".to_owned()
    }
}

fn enum_display_label(desc: &SettingDescriptor, raw: &str) -> String {
    if let SettingKind::Enum { options } = &desc.kind
        && let Some(opt) = options.iter().find(|o| o.value == raw)
    {
        return opt.label.clone();
    }
    raw.to_owned()
}

fn fallback_value_from_toml_or_default(
    desc: &SettingDescriptor,
    config_raw: Option<&toml::Value>,
) -> SettingValueKind {
    use SettingValueKind as V;
    let raw_toml = config_raw.and_then(|root| toml_value_at_key(root, &desc.key));
    let default = desc.default_value.as_ref();

    match &desc.kind {
        SettingKind::Bool => {
            let b = raw_toml
                .and_then(toml::Value::as_bool)
                .or_else(|| default.and_then(JsonValue::as_bool))
                .unwrap_or(false);
            V::Bool(b)
        }
        SettingKind::Enum { .. } => {
            let s = raw_toml
                .and_then(toml::Value::as_str)
                .map(str::to_owned)
                .or_else(|| default.and_then(JsonValue::as_str).map(str::to_owned))
                .unwrap_or_default();
            V::Select(enum_display_label(desc, &s))
        }
        SettingKind::Number { is_float, .. } => {
            let s = if let Some(v) = raw_toml {
                match v {
                    toml::Value::Integer(i) => i.to_string(),
                    toml::Value::Float(f) => format!("{f:.2}"),
                    other => other.to_string(),
                }
            } else if let Some(v) = default {
                if *is_float {
                    v.as_f64()
                        .map_or_else(|| "(unset)".to_owned(), |f| format!("{f:.2}"))
                } else {
                    v.as_i64()
                        .or_else(|| v.as_u64().map(|u| u as i64))
                        .map_or_else(|| "(unset)".to_owned(), |i| i.to_string())
                }
            } else {
                "(unset)".to_owned()
            };
            V::Number(s)
        }
        SettingKind::Text => {
            let s = raw_toml
                .and_then(toml::Value::as_str)
                .map(str::to_owned)
                .or_else(|| default.and_then(JsonValue::as_str).map(str::to_owned))
                .unwrap_or_else(|| "(unset)".to_owned());
            V::Text(s)
        }
        SettingKind::Path { .. } => {
            let s = raw_toml
                .and_then(toml::Value::as_str)
                .map(str::to_owned)
                .or_else(|| default.and_then(JsonValue::as_str).map(str::to_owned))
                .unwrap_or_else(|| "(unset)".to_owned());
            V::Path(s)
        }
        SettingKind::List => {
            let items = raw_toml
                .and_then(toml::Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(toml::Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .or_else(|| {
                    default.and_then(JsonValue::as_array).map(|arr| {
                        arr.iter()
                            .filter_map(JsonValue::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                })
                .unwrap_or_default();
            V::List(items)
        }
        SettingKind::Map => {
            let entries = raw_toml
                .and_then(toml::Value::as_table)
                .map(|tbl| {
                    tbl.iter()
                        .map(|(k, v)| {
                            (
                                k.clone(),
                                v.as_str().map_or_else(|| v.to_string(), str::to_owned),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            V::Map(entries)
        }
        SettingKind::Secret { .. } => V::MaskedSecret { is_set: false },
    }
}

fn value_from_json(
    desc: &SettingDescriptor,
    val: &JsonValue,
    unset: &str,
    use_enum_label: bool,
) -> SettingValueKind {
    use SettingValueKind as V;
    match &desc.kind {
        SettingKind::Bool => V::Bool(val.as_bool().unwrap_or(false)),
        SettingKind::Enum { .. } => {
            let s = val.as_str().unwrap_or(unset);
            V::Select(if use_enum_label && !val.is_null() {
                enum_display_label(desc, s)
            } else {
                s.to_owned()
            })
        }
        SettingKind::Number { is_float, .. } => {
            if val.is_null() {
                V::Number(unset.to_owned())
            } else if *is_float {
                V::Number(
                    val.as_f64()
                        .map_or_else(|| val.to_string(), |f| format!("{f:.2}")),
                )
            } else {
                V::Number(val.to_string())
            }
        }
        SettingKind::Text => V::Text(val.as_str().unwrap_or(unset).to_owned()),
        SettingKind::Path { .. } => V::Path(val.as_str().unwrap_or(unset).to_owned()),
        SettingKind::List => V::List(
            val.as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(JsonValue::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        ),
        SettingKind::Map => V::Map(
            val.as_object()
                .map(|obj| {
                    obj.iter()
                        .map(|(k, v)| {
                            (
                                k.clone(),
                                v.as_str().map_or_else(|| v.to_string(), str::to_owned),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default(),
        ),
        SettingKind::Secret { .. } => V::MaskedSecret { is_set: false },
    }
}

fn read_tui_setting_value(desc: &SettingDescriptor, prefs: &TuiPreferences) -> SettingValueKind {
    if let Some(sub) = desc.key.strip_prefix("tui.")
        && let Ok(tree) = serde_json::to_value(prefs)
        && let Some(val) = monoharness_gateway::json_value_at_key(&tree, sub)
    {
        return value_from_json(desc, val, "(unset)", true);
    }
    fallback_value_from_toml_or_default(desc, None)
}

fn is_soul_override(soul_raw: Option<&JsonValue>, key: &str) -> bool {
    let Some(raw) = soul_raw else {
        return false;
    };
    if let Some(val) = monoharness_gateway::json_value_at_key(raw, key)
        && !val.is_null()
    {
        return true;
    }
    match key {
        "model.provider" => raw.get("provider").is_some_and(|v| !v.is_null()),
        "model.model" => raw.get("model").is_some_and(|v| !v.is_null()),
        "soul.name" => raw.get("display_name").is_some_and(|v| !v.is_null()),
        "soul.language" => raw.get("language").is_some_and(|v| !v.is_null()),
        "soul.timezone" => raw.get("timezone").is_some_and(|v| !v.is_null()),
        "soul.seed" => raw.get("seed").is_some_and(|v| !v.is_null()),
        _ => false,
    }
}

fn read_gateway_setting_value(
    desc: &SettingDescriptor,
    cfg_tree: &JsonValue,
    ctx: &RowsCtx<'_>,
) -> SettingValueKind {
    use SettingValueKind as V;
    let is_extra_bot = ctx.scope.extra_soul_id().is_some();
    match desc.key.as_str() {
        "model.provider" => {
            let m = &ctx.cfg.model;
            let cur = m
                .catalog_provider
                .clone()
                .unwrap_or_else(|| m.provider.as_str().to_owned());
            if is_extra_bot {
                if is_soul_override(ctx.soul_raw, "model.provider") {
                    return V::Action(format!("Override: {cur}"));
                }
                let global_prov = ctx
                    .global_cfg
                    .model
                    .catalog_provider
                    .clone()
                    .unwrap_or_else(|| ctx.global_cfg.model.provider.as_str().to_owned());
                return V::Action(format!("Inherited from Global ({global_prov})"));
            }
            return V::Action(cur);
        }
        "model.model" => {
            if is_extra_bot {
                if is_soul_override(ctx.soul_raw, "model.model") {
                    return V::Action(format!("Override: {}", ctx.model_name));
                }
                return V::Action(format!(
                    "Inherited from Global ({})",
                    ctx.global_cfg.model.model
                ));
            }
            return V::Action(ctx.model_name.to_owned());
        }
        "data_dir" => {
            return V::Path(ctx.cfg.data_dir.as_ref().map_or_else(
                || ctx.paths.data_dir.display().to_string(),
                |p| p.display().to_string(),
            ));
        }
        _ => {}
    }
    if let SettingKind::Secret { section, .. } = &desc.kind {
        let is_set = if section == "env" {
            ctx.secrets.env_keys.iter().any(|k| k == &desc.key)
        } else {
            ctx.secrets.top_level_keys.iter().any(|k| k == &desc.key)
        };
        return V::MaskedSecret { is_set };
    }
    if desc.key.starts_with("model.purposes.") && desc.key.ends_with(".provider") {
        let cur = monoharness_gateway::json_value_at_key(cfg_tree, &desc.key)
            .and_then(JsonValue::as_str)
            .unwrap_or("(main provider)");
        return V::Select(cur.to_owned());
    }
    let unset = match desc.key.as_str() {
        "soul.core_config" => "(default)",
        "embed.model_path" => "(auto / unset)",
        "model.provider_options.base_url" => "(provider default)",
        "model.temperature" => "default",
        "model.reasoning_effort" => "auto",
        "model.max_output_tokens" => "(none)",
        "model.usage_paths.cost" => "",
        k if k.starts_with("model.purposes.") && k.ends_with(".model") => "(main model)",
        _ => "(unset)",
    };
    if let Some(val) = monoharness_gateway::json_value_at_key(cfg_tree, &desc.key) {
        return value_from_json(desc, val, unset, false);
    }
    fallback_value_from_toml_or_default(desc, ctx.config_raw)
}

fn row_from_descriptor(
    desc: &SettingDescriptor,
    value: SettingValueKind,
    ctx: &RowsCtx<'_>,
) -> SettingRow {
    let description = if ctx.scope.extra_soul_id().is_some()
        && matches!(desc.section.as_str(), "soul" | "model" | "valve")
        && desc.key != "model.provider"
        && desc.key != "model.model"
    {
        let tag = if is_soul_override(ctx.soul_raw, &desc.key) {
            "[Override]"
        } else {
            "[Inherited from Global]"
        };
        format!("{tag} {}", desc.description)
    } else {
        desc.description.clone()
    };
    SettingRow {
        id: desc.key.clone(),
        section: desc.subsection.clone(),
        label: friendly_setting_descriptor(desc).format_inline(),
        description,
        value,
        tier: desc.tier,
        apply_mode: Some(desc.apply_mode),
    }
}

fn schema_rows_for_tab(tab: SettingsTab, ctx: &RowsCtx<'_>) -> Vec<SettingRow> {
    use SettingValueKind as V;
    let cfg_tree = ctx.cfg.to_json_tree();
    let mut rows = Vec::new();
    let mut emitted_extra_headers = false;
    let mut emitted_prices = false;
    let is_extra_bot = ctx.scope.extra_soul_id().is_some();

    for desc in &ctx.schema.settings {
        let owns_tab = match (ctx.scope, desc.section.as_str()) {
            (SettingsScope::Global, "embeddings") => tab == SettingsTab::Model,
            (SettingsScope::Bot { .. }, "embeddings") => false,
            _ => SettingsTab::for_schema_section(&desc.section) == tab,
        };
        if !owns_tab {
            continue;
        }
        if is_extra_bot && desc.key == "soul.core_config" {
            continue;
        }
        match desc.managed_by_view.as_deref() {
            None => {
                let val = read_gateway_setting_value(desc, &cfg_tree, ctx);
                rows.push(row_from_descriptor(desc, val, ctx));
            }
            Some("model.extra_headers") if !emitted_extra_headers => {
                emitted_extra_headers = true;
                rows.push(make_row(
                    "model.extra_headers",
                    desc.subsection.clone(),
                    friendly_setting("model.extra_headers", &desc.label).format_inline(),
                    desc.description.clone(),
                    V::Map(ctx.cfg.model.extra_headers.clone()),
                    desc.tier,
                    Some(desc.apply_mode),
                ));
            }
            Some("model.prices") if !emitted_prices => {
                emitted_prices = true;
                rows.push(make_row(
                    "model.prices",
                    desc.subsection.clone(),
                    friendly_setting("model.prices", "Token Prices").format_inline(),
                    "USD per million tokens as 'input,output' per provider/model (drives cost estimates)",
                    V::Map(
                        ctx.cfg
                            .model
                            .prices
                            .iter()
                            .map(|(k, p)| {
                                (
                                    k.clone(),
                                    format!("{},{}", p.input_per_mtok, p.output_per_mtok),
                                )
                            })
                            .collect(),
                    ),
                    desc.tier,
                    Some(desc.apply_mode),
                ));
            }
            _ => {}
        }
    }
    rows
}

fn build_tab_rows_unfiltered(tab: SettingsTab, ctx: &RowsCtx<'_>) -> Vec<SettingRow> {
    use SettingValueKind as V;
    match tab {
        SettingsTab::Appearance => {
            let mut rows: Vec<SettingRow> = tui_settings_schema()
                .iter()
                .map(|desc| row_from_descriptor(desc, read_tui_setting_value(desc, ctx.prefs), ctx))
                .collect();
            rows.push(make_row(
                "keys.edit",
                "Keybindings",
                friendly_setting("keys.edit", "Key Bindings").format_inline(),
                "Rebind actions; stored in keybindings.toml next to tui.toml (? shows the current keys)",
                V::Map(ctx.bindings.to_vec()),
                SettingTier::Advanced,
                Some(ApplyMode::Live),
            ));
            rows
        }
        SettingsTab::SoulBrain => {
            let mut rows = schema_rows_for_tab(tab, ctx);
            if ctx.scope.extra_soul_id().is_some() {
                let write = ctx
                    .soul_raw
                    .and_then(|r| r.pointer("/user_memory/write"))
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false);
                let read_cats: Vec<String> = ctx
                    .soul_raw
                    .and_then(|r| r.pointer("/user_memory/read"))
                    .and_then(JsonValue::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(JsonValue::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_else(|| vec!["profile".to_owned(), "preference".to_owned()]);
                let places: Vec<String> = ctx
                    .soul_raw
                    .and_then(|r| r.get("places"))
                    .and_then(JsonValue::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(JsonValue::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                rows.push(make_row(
                    "user_memory.write",
                    "Delegation & Memory",
                    "Shared User Memory Write (user_memory.write)",
                    "Allow this bot to promote structured facts into shared UserMemory",
                    V::Bool(write),
                    SettingTier::Primary,
                    Some(ApplyMode::Live),
                ));
                rows.push(make_row(
                    "user_memory.read",
                    "Delegation & Memory",
                    "Shared User Memory Read (user_memory.read)",
                    "Categories readable by this bot (profile, preference, fact, context)",
                    V::List(read_cats),
                    SettingTier::Primary,
                    Some(ApplyMode::Live),
                ));
                rows.push(make_row(
                    "places",
                    "Delegation & Memory",
                    "Bound Places (places)",
                    "Place IDs scoped to this bot (empty = inherit / unrestricted)",
                    V::List(places),
                    SettingTier::Advanced,
                    Some(ApplyMode::Live),
                ));
            }
            rows.push(make_row(
                "soul.open_souls",
                "Delegation & Memory",
                "Manage Souls, Grants & Delegations (/souls)",
                "Open the Souls panel for bot creation, owner grants, and inter-bot delegations",
                V::Action("Open /souls".to_owned()),
                SettingTier::Primary,
                None,
            ));
            rows
        }
        SettingsTab::Model => {
            let mut rows = schema_rows_for_tab(tab, ctx);
            if ctx.scope.extra_soul_id().is_some() {
                let has_any_override = is_soul_override(ctx.soul_raw, "model.provider")
                    || is_soul_override(ctx.soul_raw, "model.model")
                    || is_soul_override(ctx.soul_raw, "model.reasoning_effort")
                    || is_soul_override(ctx.soul_raw, "model.temperature")
                    || is_soul_override(ctx.soul_raw, "model.daily_token_budget")
                    || is_soul_override(ctx.soul_raw, "model.max_output_tokens");
                rows.push(make_row(
                    "model.reset_inherit",
                    "Provider & Model",
                    "Reset Model Pin to Inherit Global",
                    format!(
                        "Clear per-bot model/provider overrides and inherit Global ({})",
                        ctx.global_cfg.model.model
                    ),
                    V::Action(if has_any_override {
                        "Reset to Inherit".to_owned()
                    } else {
                        "Already Inherited".to_owned()
                    }),
                    SettingTier::Primary,
                    Some(ApplyMode::Live),
                ));
            }
            rows
        }
        SettingsTab::Valve => schema_rows_for_tab(tab, ctx),
        SettingsTab::Rbac => {
            let mut out = Vec::new();
            let rbac = ctx.cfg.rbac.as_ref();
            out.push(make_row(
                "rbac.fallback",
                "Fallback & Roles",
                friendly_setting("roles.fallback", "Fallback Role").format_inline(),
                "Role of actors without an assignment (roles.fallback)",
                V::Select(
                    rbac.and_then(|r| r.fallback_role.as_deref())
                        .unwrap_or("(none)")
                        .to_owned(),
                ),
                SettingTier::Primary,
                Some(ApplyMode::Live),
            ));
            if let Some(r) = rbac {
                for (name, role) in &r.roles {
                    out.push(make_row(
                        format!("rbac.role.{name}"),
                        "Fallback & Roles",
                        format!("role {name}"),
                        format!(
                            "allow=[{}] deny=[{}]",
                            role.allow.join(","),
                            role.deny.join(",")
                        ),
                        V::Action(format!(
                            "base={} approval={} allow={} deny={}",
                            role.base.as_str(),
                            role.approval.map_or("inherit", |a| a.as_str()),
                            role.allow.len(),
                            role.deny.len()
                        )),
                        SettingTier::Primary,
                        Some(ApplyMode::Live),
                    ));
                }
            }
            out.push(make_row(
                "rbac.new_role",
                "Fallback & Roles",
                "[ + New role ]",
                "Create a role; [roles.<name>] is written on first edit",
                V::Action("Create".to_owned()),
                SettingTier::Primary,
                Some(ApplyMode::Live),
            ));
            for person in &ctx.cfg.persons {
                out.push(make_row(
                    format!("rbac.actor.{}", person.actor_id.as_str()),
                    "Actors",
                    format!("actor {}", person.actor_id.as_str()),
                    "Roles assigned to this actor",
                    V::Action(format!(
                        "{}{}",
                        if person.roles.is_empty() {
                            "(no roles)".to_owned()
                        } else {
                            person.roles.join(", ")
                        },
                        if person.is_owner { " (owner)" } else { "" }
                    )),
                    SettingTier::Primary,
                    Some(ApplyMode::Live),
                ));
            }
            out.push(make_row(
                "rbac.new_actor",
                "Actors",
                "[ + Assign roles to an actor ]",
                "Pick an actor seen in the event log or type an id",
                V::Action("Add".to_owned()),
                SettingTier::Primary,
                Some(ApplyMode::Live),
            ));
            if let Some(r) = rbac {
                for (place, rule) in &r.places {
                    out.push(make_row(
                        format!("rbac.place.{}", place.as_str()),
                        "Places & Bases",
                        format!("place {}", place.as_str()),
                        "Per-place narrowing: allow / deny capability patterns",
                        V::Action(format!(
                            "allow={} deny={}",
                            rule.allow.len(),
                            rule.deny.len()
                        )),
                        SettingTier::Advanced,
                        Some(ApplyMode::Live),
                    ));
                }
            }
            out.push(make_row(
                "rbac.new_place",
                "Places & Bases",
                "[ + Add place rule ]",
                "Narrow what is allowed in one place id",
                V::Action("Add".to_owned()),
                SettingTier::Advanced,
                Some(ApplyMode::Live),
            ));
            if let Some(r) = rbac {
                for (cap, tier) in &r.permission_bases {
                    out.push(make_row(
                        format!("rbac.base.{cap}"),
                        "Places & Bases",
                        format!("base {cap}"),
                        "Minimum tier required for this capability",
                        V::Action(
                            tier.map_or_else(|| "owner-only".to_owned(), |t| t.as_str().to_owned()),
                        ),
                        SettingTier::Advanced,
                        Some(ApplyMode::Live),
                    ));
                }
            }
            out.push(make_row(
                "rbac.new_base",
                "Places & Bases",
                "[ + Set permission base ]",
                "Require a minimum tier (or owner-only) for a capability id",
                V::Action("Add".to_owned()),
                SettingTier::Advanced,
                Some(ApplyMode::Live),
            ));
            out
        }
        SettingsTab::Providers => {
            let mut out = Vec::new();
            if ctx.providers.is_empty() {
                out.push(make_row(
                    "provider.setup_wizard",
                    "Providers",
                    "Configure Provider (Setup Wizard)",
                    "Choose a provider, model, and API key in the Setup Wizard",
                    V::Action("Open Setup".to_owned()),
                    SettingTier::Primary,
                    None,
                ));
            }
            let (configured, available): (Vec<_>, Vec<_>) =
                ctx.providers.iter().partition(|p| p.logged_in);
            for (group, list) in [("Configured", configured), ("Available", available)] {
                for p in list {
                    out.push(make_row(
                        format!("provider.{}", p.id),
                        "Providers",
                        p.label.clone(),
                        format!("{group}: Enter opens the key / test / use page ({})", p.id),
                        V::Action(key_status(p)),
                        SettingTier::Primary,
                        Some(ApplyMode::Live),
                    ));
                }
            }
            // Schema-driven non-hub provider/secret settings (e.g. embed_api_key).
            out.extend(schema_rows_for_tab(SettingsTab::Providers, ctx));
            out.push(make_row(
                "secrets.add_env",
                "Plugin [env] Secrets",
                "[ + Add / Update [env] Secret ]",
                "Write masked secret into secrets.toml [env] (0600)",
                V::Action("Add Key".to_owned()),
                SettingTier::Primary,
                Some(ApplyMode::Live),
            ));
            for env_key in &ctx.secrets.env_keys {
                out.push(make_row(
                    format!("secrets.env.{env_key}"),
                    "Plugin [env] Secrets",
                    format!("[env] {env_key}"),
                    "Press Enter to rotate, d to unset",
                    V::MaskedSecret { is_set: true },
                    SettingTier::Primary,
                    Some(ApplyMode::Live),
                ));
            }
            out
        }
        SettingsTab::Plugins => {
            if ctx.scope.extra_soul_id().is_some() {
                let mut rows: Vec<SettingRow> = Vec::new();
                let explicit_arr: Option<Vec<String>> = ctx
                    .soul_raw
                    .and_then(|r| r.get("plugins"))
                    .and_then(JsonValue::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(JsonValue::as_str)
                            .map(str::to_owned)
                            .collect()
                    });
                for p in ctx.plugins.iter().filter(|p| p.installed) {
                    let kind_badge = match p.kind {
                        PluginKind::Adapter => "[Adapter]",
                        PluginKind::Capability => "[Capabilities]",
                    };
                    let enabled_for_soul = if let Some(arr) = &explicit_arr {
                        arr.iter().any(|id| id == &p.id)
                    } else {
                        p.enabled
                    };
                    rows.push(make_row(
                        format!("soul_plugin.{}", p.id),
                        "Soul Channels & Plugins",
                        format!("{} {}", friendly_plugin(&p.id).format_inline(), kind_badge),
                        format!(
                            "Toggle whether '{}' runs for this bot (status: {})",
                            p.id,
                            p.state.label()
                        ),
                        V::Bool(enabled_for_soul),
                        SettingTier::Primary,
                        Some(ApplyMode::Live),
                    ));
                }
                if rows.is_empty() {
                    rows.push(make_row(
                        "soul_plugin.open_global",
                        "Soul Channels & Plugins",
                        "No plugins installed globally yet",
                        "Switch to Global (Gateway) -> Plugins or press m for Marketplace to install plugins",
                        V::Action("Open Marketplace".to_owned()),
                        SettingTier::Primary,
                        None,
                    ));
                }
                rows.push(make_row(
                    "secrets.add_env",
                    "Plugin [env] Secrets",
                    "[ + Add / Update Per-Bot [env] Secret ]",
                    "Write masked per-bot plugin secret via secrets.set (0600)",
                    V::Action("Add Key".to_owned()),
                    SettingTier::Primary,
                    Some(ApplyMode::Live),
                ));
                for env_key in &ctx.secrets.env_keys {
                    rows.push(make_row(
                        format!("secrets.env.{env_key}"),
                        "Plugin [env] Secrets",
                        format!("[env] {env_key}"),
                        "Press Enter to set/rotate per-bot secret, d to unset",
                        V::MaskedSecret { is_set: true },
                        SettingTier::Primary,
                        Some(ApplyMode::Live),
                    ));
                }
                rows
            } else {
                ctx.plugins
                    .iter()
                    .map(|p| {
                        let kind_badge = match p.kind {
                            PluginKind::Adapter => "[Adapter]",
                            PluginKind::Capability => "[Capabilities]",
                        };
                        let exp_badge = if p.tier == PluginTier::Experimental {
                            " [Experimental]"
                        } else {
                            ""
                        };
                        let status_label = if !p.installed {
                            "available (press i to install)".to_owned()
                        } else {
                            format!(
                                "{} {} (enabled={})",
                                p.state.dot_glyph(),
                                p.state.label(),
                                p.enabled
                            )
                        };
                        let preset_desc = ctx
                            .schema
                            .plugin_presets
                            .iter()
                            .find(|pr| pr.id == p.id)
                            .map(|pr| pr.description.as_str());
                        let desc = match preset_desc {
                            Some(d) => {
                                format!("{d} · Space: Start/Stop · Enter: Details & TOML · i: Install · d: Remove")
                            }
                            None => {
                                "Space: Start/Stop · Enter: Details & TOML · i: Install · d: Remove"
                                    .to_owned()
                            }
                        };
                        // Configured plugins are always Primary; uninstalled Experimental presets are Advanced.
                        let tier = if p.installed || p.tier == PluginTier::Production {
                            SettingTier::Primary
                        } else {
                            SettingTier::Advanced
                        };
                        make_row(
                            format!("plugin.{}", p.id),
                            "Configured & Catalog",
                            format!("{}{} {}", friendly_plugin(&p.id).format_inline(), exp_badge, kind_badge),
                            desc,
                            V::Action(status_label),
                            tier,
                            Some(ApplyMode::Live),
                        )
                    })
                    .collect()
            }
        }
        SettingsTab::Runtime => {
            let mut rows = schema_rows_for_tab(SettingsTab::Runtime, ctx);
            let update_val = match ctx.available_update {
                Some(u) => format!("{} available (run 'mono update')", u.version),
                None => format!("Up to date (v{})", env!("CARGO_PKG_VERSION")),
            };
            rows.extend([
                make_row(
                    "app.update",
                    "Resolved Paths",
                    "MonoHarness Version & Update",
                    "Current TUI/CLI release check (run `mono update` in terminal to upgrade)",
                    V::ReadOnly(update_val),
                    SettingTier::Primary,
                    None,
                ),
                make_row(
                    "paths.config",
                    "Resolved Paths",
                    friendly_setting("monoharness.toml", "Config File Path").format_inline(),
                    "Active config path",
                    V::ReadOnly(ctx.paths.config_path.display().to_string()),
                    SettingTier::Primary,
                    None,
                ),
                make_row(
                    "paths.secrets",
                    "Resolved Paths",
                    friendly_setting("secrets.toml", "Secrets File Path").format_inline(),
                    "Active secrets path (0600)",
                    V::ReadOnly(ctx.paths.secrets_path.display().to_string()),
                    SettingTier::Primary,
                    None,
                ),
                make_row(
                    "paths.data",
                    "Resolved Paths",
                    friendly_setting("data_dir", "Resolved Data Directory").format_inline(),
                    "SegmentedStore & tui_chats.json directory",
                    V::ReadOnly(ctx.paths.data_dir.display().to_string()),
                    SettingTier::Primary,
                    None,
                ),
            ]);
            rows
        }
    }
}

/// Builds the filtered option rows for the active `/settings` tab (compatibility wrapper).
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn build_settings_rows(
    tab: SettingsTab,
    search_query: &str,
    prefs: &TuiPreferences,
    cfg: &GatewayConfig,
    paths: &ResolvedPaths,
    secrets: &SecretsUiSummary,
    plugins: &[PluginUiEntry],
) -> Vec<SettingRow> {
    let schema = config_schema();
    build_settings_rows_with(
        tab,
        search_query,
        &RowsCtx {
            prefs,
            cfg,
            global_cfg: cfg,
            scope: &SettingsScope::Global,
            soul_raw: None,
            available_update: None,
            paths,
            secrets,
            plugins,
            providers: &[],
            bindings: &[],
            model_name: &cfg.model.model,
            schema: &schema,
            show_advanced: false,
            config_raw: None,
        },
    )
}

/// All rows of every tab (both `Primary` and `Advanced`), unfiltered (used by coverage tests and `Ctrl+K` palette).
#[must_use]
pub fn all_settings_rows(ctx: &RowsCtx<'_>) -> Vec<(SettingsTab, SettingRow)> {
    SettingsTab::ALL
        .iter()
        .flat_map(|t| {
            build_tab_rows_unfiltered(*t, ctx)
                .into_iter()
                .map(move |r| (*t, r))
        })
        .collect()
}

/// Builds the visible option rows for `/settings`:
/// - When `search_query` is empty: returns `tab`'s rows, hiding `SettingTier::Advanced` rows when
///   `!ctx.show_advanced`.
/// - When `search_query` is non-empty: searches across BOTH `Primary` and `Advanced` descriptors
///   across all tabs (current tab first) so `/` auto-reveals matching `Advanced` settings.
#[must_use]
pub fn build_settings_rows_with(
    tab: SettingsTab,
    search_query: &str,
    ctx: &RowsCtx<'_>,
) -> Vec<SettingRow> {
    let q_trimmed = search_query.trim();
    if q_trimmed.is_empty() {
        let mut rows = build_tab_rows_unfiltered(tab, ctx);
        if !ctx.show_advanced {
            rows.retain(|r| r.tier == SettingTier::Primary);
        }
        return rows;
    }

    let q = q_trimmed.to_ascii_lowercase();
    let scope_tabs = SettingsTab::tabs_for_scope(ctx.scope);
    let mut tabs = Vec::with_capacity(scope_tabs.len());
    tabs.push(tab);
    for &t in scope_tabs {
        if t != tab {
            tabs.push(t);
        }
    }

    let mut rows = Vec::new();
    for t in tabs {
        for r in build_tab_rows_unfiltered(t, ctx) {
            if matches_friendly_query(q_trimmed, &r.label, &r.id)
                || r.description.to_ascii_lowercase().contains(&q)
                || r.section.to_ascii_lowercase().contains(&q)
            {
                rows.push(r);
            }
        }
    }
    rows
}
