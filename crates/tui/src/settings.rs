//! 8-tab 2-pane `/settings` overlay model driven by [`monoagens_gateway::ConfigSchema`] and
//! [`crate::config::tui_settings_schema`], plugin drill-down state, and first-run Setup Wizard.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;

use monoagens_gateway::{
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
            Self::SoulBrain => &["Soul Identity", "Neural Core", "Embeddings"],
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
    /// Another MonoAgens process holds the plugin lock; nothing is spawned here.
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
            Self::RunningElsewhere => "running in another MonoAgens",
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
    pub tab: SettingsTab,
    pub section_index: usize,
    pub selected_index: usize,
    pub scroll_offset: usize,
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
    /// Last rendered `HitMap` for Settings (updated by `render_settings_overlay`).
    pub hitmap: RefCell<HitMap>,
}

impl Default for SettingsModalState {
    fn default() -> Self {
        Self {
            open: false,
            tab: SettingsTab::default(),
            section_index: 0,
            selected_index: 0,
            scroll_offset: 0,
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
        let providers: Vec<WizardProvider> = monoagens_reason::model::catalog::entries()
            .iter()
            .map(|e| WizardProvider {
                id: e.id.clone(),
                label: e.label.clone(),
                keyless: e.keyless,
            })
            .collect();
        Self {
            step: WizardStep::Step1Provider,
            endpoint: endpoint
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(monoagens_gateway::DEFAULT_OPENAI_ENDPOINT)
                .to_owned(),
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
            "(not set — press Enter to type)".to_owned()
        } else {
            let dots = "●".repeat(self.api_key.chars().count().min(12));
            format!("{dots} ({} chars)", self.api_key.chars().count())
        }
    }

    /// Providers matching the search text.
    #[must_use]
    pub fn filtered_providers(&self) -> Vec<&WizardProvider> {
        let q = self.search.trim().to_lowercase();
        self.providers
            .iter()
            .filter(|p| {
                q.is_empty()
                    || p.id.to_lowercase().contains(&q)
                    || p.label.to_lowercase().contains(&q)
            })
            .collect()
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

fn opt_path(p: Option<&PathBuf>, none: &str) -> String {
    p.map_or_else(|| none.to_owned(), |p| p.display().to_string())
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

fn read_tui_setting_value(desc: &SettingDescriptor, prefs: &TuiPreferences) -> SettingValueKind {
    use SettingValueKind as V;
    match desc.key.as_str() {
        "tui.theme" => V::Select(prefs.theme.label().to_owned()),
        "tui.message_layout" => V::Select(prefs.message_layout.label().to_owned()),
        "tui.sidebar" => V::Select(prefs.sidebar.label().to_owned()),
        "tui.motion" => V::Select(prefs.motion.label().to_owned()),
        "tui.shimmer" => V::Select(prefs.shimmer.label().to_owned()),
        "tui.icons" => V::Select(prefs.icons.label().to_owned()),
        "tui.mouse_support" => V::Bool(prefs.mouse_support),
        "tui.copy_on_select" => V::Bool(prefs.copy_on_select),
        "tui.auto_chat_title" => V::Bool(prefs.auto_chat_title),
        "tui.show_capability_steps" => V::Bool(prefs.show_capability_steps),
        "tui.show_turn_duration" => V::Bool(prefs.show_turn_duration),
        "tui.show_brain_trace" => V::Bool(prefs.show_brain_trace),
        "tui.show_token_budget" => V::Bool(prefs.show_token_budget),
        "tui.show_cost_estimate" => V::Bool(prefs.show_cost_estimate),
        "tui.show_valve_badge" => V::Bool(prefs.show_valve_badge),
        "tui.conv.notifications" => V::Select(prefs.conv.notifications.label().to_owned()),
        "tui.conv.live_draft_preview" => V::Bool(prefs.conv.live_draft_preview),
        "tui.conv.image_preview" => V::Bool(prefs.conv.image_preview),
        "tui.autocomplete_limit" => V::Number(prefs.autocomplete_limit.to_string()),
        _ => fallback_value_from_toml_or_default(desc, None),
    }
}

fn read_gateway_setting_value(desc: &SettingDescriptor, ctx: &RowsCtx<'_>) -> SettingValueKind {
    use SettingValueKind as V;
    let cfg = ctx.cfg;
    let m = &cfg.model;
    let up = &m.usage_paths;
    let rt = &cfg.runtime;

    match desc.key.as_str() {
        // Soul
        "soul.name" => V::Text(cfg.soul.name.clone()),
        "soul.language" => V::Select(cfg.soul.language.clone()),
        "soul.timezone" => V::Text(cfg.soul.timezone.clone()),
        "soul.seed" => V::Number(cfg.soul.seed.to_string()),
        "soul.core_config" => V::Path(opt_path(cfg.soul.core_config.as_ref(), "(default)")),
        "soul.model_path" => V::Path(opt_path(
            cfg.soul.model_path.as_ref(),
            "(neutral fallback)",
        )),
        "soul.expected_blake3" => V::Text(
            cfg.soul
                .expected_blake3
                .clone()
                .unwrap_or_else(|| "(unset)".to_owned()),
        ),
        "soul.online_adaptation" => V::Bool(cfg.soul.online_adaptation.unwrap_or(false)),

        // Embeddings
        "embed.backend" => V::Select(cfg.embed.backend.as_str().to_owned()),
        "embed.model_ver" => V::Text(cfg.embed.model_ver.clone()),
        "embed.dim_d" => V::Number(cfg.embed.dim_d.to_string()),
        "embed.timeout_ms" => V::Number(cfg.embed.timeout_ms.to_string()),
        "embed.model_path" => V::Path(opt_path(cfg.embed.model_path.as_ref(), "(auto / unset)")),
        "embed.endpoint_url" => V::Text(
            cfg.embed
                .endpoint_url
                .clone()
                .unwrap_or_else(|| "(unset)".to_owned()),
        ),
        "embed.program" => V::Text(
            cfg.embed
                .program
                .clone()
                .unwrap_or_else(|| "(unset)".to_owned()),
        ),
        "embed.args" => V::List(cfg.embed.args.clone()),
        "embed.remote_model" => V::Text(
            cfg.embed
                .remote_model
                .clone()
                .unwrap_or_else(|| "(unset)".to_owned()),
        ),

        // Model
        "model.provider" => V::Action(
            m.catalog_provider
                .clone()
                .unwrap_or_else(|| m.provider.as_str().to_owned()),
        ),
        "model.model" => V::Action(ctx.model_name.to_owned()),
        "model.provider_options.base_url" => V::Text(
            m.provider_base_url
                .clone()
                .unwrap_or_else(|| "(provider default)".to_owned()),
        ),
        "model.temperature" => V::Number(
            m.temperature
                .map_or_else(|| "default".to_owned(), |t| format!("{t:.2}")),
        ),
        "model.max_output_tokens" => V::Number(
            m.max_output_tokens
                .map_or_else(|| "(none)".to_owned(), |n| n.to_string()),
        ),
        "model.output_limits.classify" => V::Number(m.output_limits.classify.to_string()),
        "model.output_limits.reason" => V::Number(m.output_limits.reason.to_string()),
        "model.output_limits.consolidate" => V::Number(m.output_limits.consolidate.to_string()),
        "model.daily_token_budget" => V::Number(m.daily_token_budget.to_string()),
        "model.output_limit_param" => V::Select(m.output_limit_param.clone()),
        "model.usage_paths.input_tokens" => V::Text(up.input_tokens.clone()),
        "model.usage_paths.output_tokens" => V::Text(up.output_tokens.clone()),
        "model.usage_paths.cached_tokens" => V::Text(up.cached_tokens.clone()),
        "model.usage_paths.reasoning_tokens" => V::Text(up.reasoning_tokens.clone()),
        "model.usage_paths.total_tokens" => V::Text(up.total_tokens.clone()),
        "model.usage_paths.cost" => V::Text(up.cost.clone().unwrap_or_default()),

        // Valve
        "valve.mode" => V::Select(cfg.valve.mode.clone()),
        "valve.max_chain_wakes" => V::Number(cfg.valve.max_chain_wakes.to_string()),
        "valve.guest_access" => V::Bool(cfg.valve.guest_access),
        "valve.cedar_abac" => V::Bool(cfg.valve.cedar_abac),
        "valve.line2_scope" => V::Bool(cfg.valve.line2_scope),
        "valve.taint_blocking" => V::Bool(cfg.valve.taint_blocking),
        "valve.pending_approval" => V::Bool(cfg.valve.pending_approval),
        "valve.budget_guard" => V::Bool(cfg.valve.budget_guard),
        "valve.chain_brake" => V::Bool(cfg.valve.chain_brake),
        "valve.quiet_hours" => V::Bool(cfg.valve.quiet_hours),
        "valve.proactive_cap" => V::Bool(cfg.valve.proactive_cap),

        // Secrets
        "embed_api_key" => V::MaskedSecret {
            is_set: ctx
                .secrets
                .top_level_keys
                .iter()
                .any(|k| k == "embed_api_key"),
        },

        // Runtime & Identity
        "data_dir" => V::Path(cfg.data_dir.as_ref().map_or_else(
            || ctx.paths.data_dir.display().to_string(),
            |p| p.display().to_string(),
        )),
        "runtime.hook_timeout_ms" => V::Number(rt.hook_timeout_ms.to_string()),
        "runtime.action_timeout_ms" => V::Number(rt.action_timeout_ms.to_string()),
        "runtime.model_timeout_ms" => V::Number(rt.model_timeout_ms.to_string()),
        "runtime.model_max_retries" => V::Number(rt.model_max_retries.to_string()),
        "runtime.working_cue_ms" => V::Number(rt.working_cue_ms.to_string()),
        "runtime.progress_note_ms" => V::Number(rt.progress_note_ms.to_string()),
        "runtime.body_shutdown_grace_ms" => V::Number(rt.body_shutdown_grace_ms.to_string()),
        "runtime.burst_debounce_ms" => V::Number(rt.burst_debounce_ms.to_string()),
        "runtime.burst_max_wait_ms" => V::Number(rt.burst_max_wait_ms.to_string()),
        "identity.link_challenge_ttl_s" => {
            V::Number(cfg.identity.link_challenge_ttl_s.to_string())
        }
        "identity.link_max_attempts" => V::Number(cfg.identity.link_max_attempts.to_string()),

        // Per-purpose model & provider overrides + any dynamically added schema descriptors
        key => {
            if let Some(rest) = key.strip_prefix("model.purposes.") {
                if let Some(purpose) = rest.strip_suffix(".model") {
                    let pm = m.purposes.get(purpose);
                    return V::Text(
                        pm.map_or_else(|| "(main model)".to_owned(), |p| p.model.clone()),
                    );
                }
                if let Some(purpose) = rest.strip_suffix(".provider") {
                    let pm = m.purposes.get(purpose);
                    return V::Select(
                        pm.and_then(|p| p.catalog_provider.as_deref())
                            .unwrap_or("(main provider)")
                            .to_owned(),
                    );
                }
            }
            if let SettingKind::Secret { section, .. } = &desc.kind {
                let is_set = if section == "env" {
                    ctx.secrets.env_keys.iter().any(|k| k == key)
                } else {
                    ctx.secrets.top_level_keys.iter().any(|k| k == key)
                };
                return V::MaskedSecret { is_set };
            }
            fallback_value_from_toml_or_default(desc, ctx.config_raw)
        }
    }
}

fn row_from_descriptor(desc: &SettingDescriptor, value: SettingValueKind) -> SettingRow {
    SettingRow {
        id: desc.key.clone(),
        section: desc.subsection.clone(),
        label: friendly_setting_descriptor(desc).format_inline(),
        description: desc.description.clone(),
        value,
        tier: desc.tier,
        apply_mode: Some(desc.apply_mode),
    }
}

fn schema_rows_for_tab(tab: SettingsTab, ctx: &RowsCtx<'_>) -> Vec<SettingRow> {
    use SettingValueKind as V;
    let mut rows = Vec::new();
    let mut emitted_extra_headers = false;
    let mut emitted_prices = false;

    for desc in &ctx.schema.settings {
        if SettingsTab::for_schema_section(&desc.section) != tab {
            continue;
        }
        match desc.managed_by_view.as_deref() {
            None => {
                let val = read_gateway_setting_value(desc, ctx);
                rows.push(row_from_descriptor(desc, val));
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
                .map(|desc| row_from_descriptor(desc, read_tui_setting_value(desc, ctx.prefs)))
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
        SettingsTab::SoulBrain | SettingsTab::Model | SettingsTab::Valve => {
            schema_rows_for_tab(tab, ctx)
        }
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
                        format!("allow=[{}] deny=[{}]", role.allow.join(","), role.deny.join(",")),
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
                        V::Action(format!("allow={} deny={}", rule.allow.len(), rule.deny.len())),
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
        SettingsTab::Plugins => ctx
            .plugins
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
                    format!("{} {} (enabled={})", p.state.dot_glyph(), p.state.label(), p.enabled)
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
            .collect(),
        SettingsTab::Runtime => {
            let mut rows = schema_rows_for_tab(SettingsTab::Runtime, ctx);
            rows.extend([
                make_row(
                    "paths.config",
                    "Resolved Paths",
                    friendly_setting("monoagens.toml", "Config File Path").format_inline(),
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
    let mut tabs = Vec::with_capacity(SettingsTab::ALL.len());
    tabs.push(tab);
    for &t in &SettingsTab::ALL {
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
