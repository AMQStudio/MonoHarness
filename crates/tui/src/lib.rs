//! Interactive Ratatui + Crossterm + TachyonFX terminal UI for MonoHarness.

#![forbid(unsafe_code)]

pub mod attachments;
pub mod catalog_ui;
pub mod chat_search;
pub mod client;
pub mod clipboard;
pub mod composer_history;
pub mod concierge;
pub mod config;
pub mod context_menu;
pub mod conv;
pub mod core;
pub mod doctor;
pub mod draft_preview;
pub mod effects;
pub mod greeting;
pub mod interaction_ui;
pub mod keybindings;
pub mod list_editor;
pub mod locale;
pub mod log;
pub mod login;
pub mod markdown;
pub mod message_actions;
pub mod model_picker;
pub mod notify;
pub mod pairing;
pub mod palette;
pub mod people_editor;
pub mod plugin_detail;
pub mod render;
pub mod reset_modal;
pub mod runtime;
pub mod selector;
pub mod settings;
pub mod settings_fields;
pub mod settings_runtime;
pub mod settings_ui;
pub mod sidebar_anim;
pub mod state;
pub mod terminal_theme;
pub mod theme;
pub mod titler;
pub mod turn;
pub mod ui_global;
pub mod ui_util;
pub mod usage;
pub mod views;
pub mod widgets;
pub mod width;
pub mod wizard;

pub use attachments::{
    FileAttachmentOutcome, MAX_INLINE_DOCUMENT_BYTES, MAX_TUI_PERCEPT_INLINE_BYTES, PasteItem,
    PendingAttachment, PendingAttachmentKind, build_percept_payload_and_attachments,
    classify_native_media_extension, classify_paste_input, format_byte_size,
    import_host_file_to_workspace, inspect_file_for_attachment, parse_image_dimensions,
    resolve_workspace_root, sanitize_actor_key,
};
pub use catalog_ui::{CatalogAction, CatalogEvent, CatalogUi};
pub use client::{
    ClientKind, CreateSoulParams, DelegationTaskView, DeleteSoulParams, GatewayClient,
    GrantSoulParams, GrantView, InProcessClient, RuntimeEvent, SocketClient, SoulListPage,
    SoulSummary, SoulView, SoulsEvent, SubmitDelegationParams, UpdateSoulParams,
};
pub use clipboard::{
    ClipboardContent, copy_to_clipboard, encode_base64, osc52_sequence, osc52_sequence_with_tmux,
    read_clipboard_image_or_text,
};
pub use config::{
    DynamicTomlDoc, DynamicTomlEntry, DynamicTomlValue, IconMode, LocalChatEntry, LocalChatStore,
    MessageLayout, MotionMode, PluginPreset, PluginTier, ShimmerMode, SidebarMode,
    StoredChatMessagePreview, TuiPreferences, tui_settings_schema,
};
pub use effects::TuiEffects;
pub use interaction_ui::{ActiveInteractionCard, InteractionKeyOutcome};
pub use log::LogView;
pub use render::{render_app, render_scrollbar, render_to_buffer, scroll_window};
pub use runtime::{TerminalGuard, TuiLaunchOptions, run_tui, run_tui_with_provider};
pub use settings::{
    InlineEditState, InlineEditTarget, PluginDetailState, PluginUiEntry, PluginUiState,
    SecretsUiSummary, SettingRow, SettingValueKind, SettingsModalState, SettingsScope, SettingsTab,
    SetupWizardState, WizardStep, build_settings_rows,
};
pub use state::{
    AppAction, ChatSelection, ChatTimelineItem, ComposerState, EventOutcome, HitRegions,
    LabSimulationState, PendingApprovalCard, SlashCommandItem, ToastMessage, TuiAppState,
};
pub use theme::{ThemePalette, ThemePreset, no_color_active};
pub use titler::{
    TitleTrigger, clean_generated_title, cosine_similarity, extract_topic_ngrams,
    generate_chat_title, ngram_jaccard, should_request_title, should_request_title_with_embeddings,
};
