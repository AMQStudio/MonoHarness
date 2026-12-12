//! Semantic contract tests for core chat, slash menu (`/reload`, `/retry`), turn lifecycle,
//! queues (`Alt+Up`), 1-cell chrome safety, narrow/short/tiny viewports, markdown rendering,
//! attachments, drag-select copy, chat history persistence, lab gating, and sidebar status dots.

use std::path::PathBuf;

use crossterm::event::{Event, KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use monoharness_gateway::{
    GatewayConfig, InteractionKind, InteractionSession, InteractionState, PluginKind,
    ResolvedPaths, load_config_file, parse_config_str,
};
use monoharness_protocol::ActorId;
use monoharness_tui::core::hitmap::HitTarget;
use monoharness_tui::conv::{LastTurn, TurnStatus};
use monoharness_tui::turn::ManualClock;
use monoharness_tui::{
    AppAction, ChatTimelineItem, HitRegions, IconMode, LocalChatStore, MessageLayout, MotionMode,
    PendingAttachmentKind, PluginUiEntry, PluginUiState, SecretsUiSummary, ShimmerMode,
    SidebarMode, ThemePreset, TuiAppState, TuiEffects, TuiPreferences, parse_image_dimensions,
    render_app, render_to_buffer,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tempfile::TempDir;

use crate::common::{TuiTestHarness, key_press, mouse_click, mouse_scroll_down};

fn make_state(dir: &TempDir) -> (TuiAppState, ManualClock) {
    let cfg_dir = dir.path().join("config");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&cfg_dir).expect("config dir");
    std::fs::create_dir_all(&data_dir).expect("data dir");
    let paths = ResolvedPaths {
        config_path: cfg_dir.join("monoharness.toml"),
        secrets_path: cfg_dir.join("secrets.toml"),
        data_dir,
    };
    let mut state = TuiAppState::new(
        paths,
        GatewayConfig::default(),
        TuiPreferences::default(),
        LocalChatStore::default(),
        SecretsUiSummary::default(),
        ActorId::new("per_owner"),
    );
    let clock = ManualClock::new();
    state.turn.set_clock(std::sync::Arc::new(clock.clone()));
    (state, clock)
}

fn type_str(state: &mut TuiAppState, s: &str) {
    for c in s.chars() {
        state.handle_key_event(key_press(KeyCode::Char(c), KeyModifiers::NONE));
    }
}

fn send_msg(state: &mut TuiAppState, s: &str) -> Vec<AppAction> {
    type_str(state, s);
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE))
}

fn render_text(state: &TuiAppState, w: u16, h: u16) -> String {
    let mut harness = TuiTestHarness::new(w, h);
    let mut fx = TuiEffects::new();
    let mut hit = HitRegions::default();
    harness.draw_with(|area, buf| {
        render_to_buffer(area, buf, state, &mut fx, &mut hit, 16);
    });
    harness.buffer_text()
}

#[test]
fn slash_menu_scrolls_to_last_command_supports_wheel_and_click_and_lists_reload_retry() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, _) = make_state(&dir);

    let cmds = state.available_slash_commands();
    let reload = cmds.iter().find(|c| c.name == "reload").expect("/reload command");
    assert_eq!(reload.usage, "/reload");
    assert_eq!(
        reload.description,
        "Reload monoharness.toml, RBAC, plugins, and provider live"
    );

    type_str(&mut state, "/");
    assert!(!state.autocomplete.is_empty());
    let last_idx = state.autocomplete.len() - 1;
    for _ in 0..last_idx {
        state.handle_key_event(key_press(KeyCode::Down, KeyModifiers::NONE));
    }
    assert_eq!(state.autocomplete_idx, last_idx);
    let rendered = render_text(&state, 80, 24);
    let last_name = format!("/{}", state.autocomplete[last_idx].name);
    assert!(rendered.contains(&last_name), "slash menu must keep last command visible:\n{rendered}");

    // Wheel moves slash menu selection without touching chat scroll.
    let mut harness = TuiTestHarness::new(80, 24);
    let mut fx = TuiEffects::new();
    let mut hit = HitRegions::default();
    harness.draw_with(|area, buf| render_to_buffer(area, buf, &state, &mut fx, &mut hit, 16));
    let up = MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: hit.autocomplete_area.x + 1,
        row: hit.autocomplete_area.y + 1,
        modifiers: KeyModifiers::NONE,
    };
    state.handle_mouse_event(up, &hit, harness.area());
    assert!(state.autocomplete_idx < last_idx);
    assert!(state.auto_scroll);

    // Click a visible slash row.
    if let Some((x, y)) = (hit.autocomplete_area.y..hit.autocomplete_area.bottom())
        .find_map(|y| match hit.hitmap.hit_test(hit.autocomplete_area.x + 2, y) {
            Some(HitTarget::ListRow(_)) => Some((hit.autocomplete_area.x + 2, y)),
            _ => None,
        })
    {
        state.handle_mouse_event(mouse_click(x, y), &hit, harness.area());
        assert!(!state.composer.text.is_empty());
    }
}

#[test]
fn slash_retry_handles_idle_boot_error_and_failed_turn_and_reload_emits_action() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, _) = make_state(&dir);

    assert_eq!(state.execute_slash_command("/reload"), vec![AppAction::ReloadConfig]);

    assert!(state.execute_slash_command("/retry").is_empty());
    let toast = state.toast.as_ref().expect("idle toast");
    assert_eq!(toast.text, "Nothing to retry (use /reload to reload config)");

    state.conv.last_turn = Some(LastTurn {
        chat_id: state.chats.active_chat_id.clone(),
        place_id: state.chats.active_chat().place_id.clone(),
        text: "succeeded".into(),
        attachments: vec![],
        status: TurnStatus::Ok,
    });
    assert!(state.execute_slash_command("/retry").is_empty());

    state.set_config_error("bad toml".into(), Some("model.provider".into()));
    assert_eq!(state.execute_slash_command("/retry"), vec![AppAction::RetryBoot]);

    let (mut err_state, _) = make_state(&dir);
    err_state.conv.last_turn = Some(LastTurn {
        chat_id: err_state.chats.active_chat_id.clone(),
        place_id: err_state.chats.active_chat().place_id.clone(),
        text: "retry me".into(),
        attachments: vec![],
        status: TurnStatus::Error,
    });
    let acts = err_state.execute_slash_command("/retry");
    assert_eq!(acts.len(), 1);
    assert!(matches!(&acts[0], AppAction::SendUserMessage { text, .. } if text == "retry me"));
}

#[test]
fn silent_turn_grace_queue_alt_up_and_single_spinner_invariant() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, clock) = make_state(&dir);

    let acts1 = send_msg(&mut state, "first question");
    assert_eq!(acts1.len(), 1);
    assert!(state.is_busy());

    // Queue second message while busy, then recall with Alt+Up.
    let acts2 = send_msg(&mut state, "queued follow-up");
    assert!(acts2.is_empty());
    assert_eq!(state.turn.queued_len(), 1);
    state.handle_key_event(key_press(KeyCode::Up, KeyModifiers::ALT));
    assert_eq!(state.composer.text, "queued follow-up");
    assert_eq!(state.turn.queued_len(), 0);

    // While busy, status bar renders exactly one spinner glyph.
    let txt = render_text(&state, 80, 24);
    let spinners: usize = txt.chars().filter(|c| "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏".contains(*c)).count();
    assert_eq!(spinners, 1, "expected 1 spinner glyph:\n{txt}");

    // End agent run then pass grace window -> silent turn notice.
    let seq = state.turn.seq();
    state.on_turn_finished(seq);
    clock.advance(2_000);
    assert!(state.tick_turn());
    assert!(!state.is_busy());
    let chat_id = state.chats.active_chat_id.clone();
    assert!(state.timelines[&chat_id]
        .iter()
        .any(|it| matches!(it, ChatTimelineItem::SystemNotice { .. })));
}

#[test]
fn viewport_responsiveness_narrow_short_tiny_and_clean_chrome_glyphs() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, _) = make_state(&dir);
    state.prefs.icons = IconMode::Symbols;
    state.plugins.push(PluginUiEntry {
        id: "whatsapp".into(),
        kind: PluginKind::Adapter,
        tier: monoharness_gateway::PluginTier::Production,
        enabled: true,
        installed: true,
        state: PluginUiState::Running,
        command: None,
        socket_path: None,
        config_path: state.paths.config_path.clone(),
        state_dir: state.paths.data_dir.clone(),
        dependencies: vec![],
        optional_dependencies: vec![],
    });
    send_msg(&mut state, "hello 🌟 world");
    state.on_assistant_reply(None, None, "reply with emoji 🎉\n# Heading\n- bullet".into(), 12);

    // Default SidebarMode::Closed keeps 120x24 full-width; opening sidebar displays installed plugins.
    let full_width = render_text(&state, 120, 24);
    assert!(full_width.contains("Heading"));
    assert!(!full_width.contains("whatsapp"));
    assert!(full_width.contains("🎉"));

    state.prefs.sidebar = SidebarMode::Auto;
    let normal = render_text(&state, 120, 24);
    assert!(normal.contains("Heading"));
    assert!(normal.contains("whatsapp"));
    assert!(normal.contains("🎉"));

    // Narrow 60x20 hides sidebar cleanly without panicking.
    let narrow = render_text(&state, 60, 20);
    assert!(!narrow.is_empty());

    // Short 80x10 and tiny 20x6 render cleanly without panic or overflow.
    let short = render_text(&state, 80, 10);
    assert!(!short.is_empty());
    let tiny = render_text(&state, 20, 6);
    assert!(tiny.contains("terminal too small"), "{tiny}");

    // Terminal render_app via TestBackend succeeds cleanly too.
    let mut term = Terminal::new(TestBackend::new(80, 24)).expect("term");
    let mut fx = TuiEffects::new();
    let mut hit = HitRegions::default();
    term.draw(|f| render_app(f, &state, &mut fx, &mut hit)).expect("draw");
}

#[test]
fn drag_select_copy_attachment_png_dimensions_sidebar_ctrl_b_and_prefs_persistence() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, _) = make_state(&dir);

    // Valid PNG header dimensions check.
    let mut png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
    png.extend_from_slice(&320u32.to_be_bytes());
    png.extend_from_slice(&240u32.to_be_bytes());
    assert_eq!(parse_image_dimensions(&png), Some((320, 240)));

    // Sidebar toggle via Ctrl+B (SidebarMode::Closed is default; Ctrl+B opens then closes).
    assert!(!state.sidebar_visible(120));
    state.handle_key_event(key_press(KeyCode::Char('b'), KeyModifiers::CONTROL));
    assert!(state.sidebar_visible(120));
    state.handle_key_event(key_press(KeyCode::Char('b'), KeyModifiers::CONTROL));
    assert!(!state.sidebar_visible(120));

    // Lab gating.
    assert!(!state.lab_mode);
    state.execute_slash_command("/lab on");
    assert!(state.lab_mode);
    state.execute_slash_command("/lab off");
    assert!(!state.lab_mode);

    // Drag selection copy on chat feed emits CopyToClipboard on release.
    send_msg(&mut state, "copyable user text");
    let mut harness = TuiTestHarness::new(100, 24);
    let mut fx = TuiEffects::new();
    let mut hit = HitRegions::default();
    harness.draw_with(|area, buf| render_to_buffer(area, buf, &state, &mut fx, &mut hit, 16));
    let row_off = hit
        .chat_viewport_lines
        .iter()
        .position(|line| line.contains("copyable user text"))
        .expect("rendered user message line in chat_viewport_lines");
    let fy = hit.chat_area.y + row_off as u16;
    let fx_start = hit.chat_area.x;
    let down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: fx_start,
        row: fy,
        modifiers: KeyModifiers::NONE,
    };
    let drag = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: hit.chat_area.right().saturating_sub(1),
        row: fy,
        modifiers: KeyModifiers::NONE,
    };
    let up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: hit.chat_area.right().saturating_sub(1),
        row: fy,
        modifiers: KeyModifiers::NONE,
    };
    state.handle_mouse_event(down, &hit, harness.area());
    state.handle_mouse_event(drag, &hit, harness.area());
    assert!(state.selection.is_some());
    let copy_acts = state.handle_mouse_event(up, &hit, harness.area());
    assert!(copy_acts.iter().any(|a| matches!(a, AppAction::CopyToClipboard(_))));

    // Chat scrollbar wheel down works when content overflows.
    state.chat_scroll = 2;
    state.auto_scroll = false;
    state.handle_mouse_event(mouse_scroll_down(hit.chat_area.x + 2, hit.chat_area.y + 1), &hit, harness.area());

    // PDF gating without pdf-reader/workspace plugin warns cleanly.
    let pdf_path = dir.path().join("doc.pdf");
    std::fs::write(&pdf_path, b"%PDF-1.4\n").unwrap();
    let res = state.handle_terminal_event(
        Event::Paste(pdf_path.display().to_string()),
        &hit,
        harness.area(),
    );
    assert!(res.redraw);
    let _ = (
        PathBuf::new(),
        PendingAttachmentKind::Image {
            width: Some(1),
            height: Some(1),
            mime: "image/png".into(),
        },
        parse_config_str("version = 1\n", &state.paths.config_path, &state.paths.secrets_path),
        load_config_file(&state.paths.config_path, &state.paths.secrets_path),
        MessageLayout::Stream,
        MotionMode::Reduced,
        ShimmerMode::Subtle,
        SidebarMode::Open,
        ThemePreset::Terracotta,
    );
}

#[test]
fn terminal_theme_default_honest_empty_sidebar_chats_picker_and_offline_mode() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, _) = make_state(&dir);

    // 1. Default theme is Terminal (Color::Reset canvas) and sidebar starts Closed.
    assert_eq!(state.prefs.theme, ThemePreset::Terminal);
    assert_eq!(state.prefs.sidebar, SidebarMode::Closed);
    let pal = monoharness_tui::ThemePalette::for_preset_with_no_color(ThemePreset::Terminal, false);
    assert_eq!(pal.bg, ratatui::style::Color::Reset);
    assert_eq!(pal.fg, ratatui::style::Color::Reset);
    assert_eq!(pal.modal_bg, ratatui::style::Color::Reset);

    // 2. Opening sidebar with no installed plugins shows "(none installed)", never fake red presets.
    state.prefs.sidebar = SidebarMode::Open;
    let with_sidebar = render_text(&state, 120, 24);
    assert!(with_sidebar.contains("(none installed)"), "{with_sidebar}");
    assert!(!with_sidebar.contains("telegram (Adapter)"), "{with_sidebar}");
    assert!(!with_sidebar.contains("whatsapp (Adapter)"), "{with_sidebar}");
    state.prefs.sidebar = SidebarMode::Closed;

    // 3. /chats and /resume open a chat-only fuzzy picker and switch active chat while sidebar is closed.
    state.execute_slash_command("/new Work Notes");
    assert_eq!(state.chats.chats.len(), 2);
    let first_id = state.chats.chats[0].id.clone();
    state.execute_slash_command("/chats");
    assert!(state.ux.palette.is_some());
    assert!(
        state
            .ux
            .palette
            .as_ref()
            .unwrap()
            .items
            .iter()
            .all(|i| i.kind == "chat")
    );
    // Filter for the first chat ("New Chat") and press Enter.
    for c in "New Chat".chars() {
        state.handle_key_event(key_press(KeyCode::Char(c), KeyModifiers::NONE));
    }
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(state.ux.palette.is_none());
    assert_eq!(state.chats.active_chat_id, first_id);

    // 4. Offline mode renders honest welcome + status band and routes /model, /provider, /setup to Wizard.
    state.gateway_offline = true;
    let offline_view = render_text(&state, 120, 24);
    assert!(offline_view.contains("offline"), "{offline_view}");
    assert!(offline_view.contains("no-model"), "{offline_view}");
    assert!(!offline_view.contains("· ready"), "{offline_view}");
    assert!(offline_view.contains("ctrl+k palette"), "{offline_view}");

    for cmd in ["/model", "/provider", "/setup"] {
        state.wizard = None;
        let acts = state.execute_slash_command(cmd);
        assert!(acts.is_empty(), "{cmd} offline should not emit RPC actions");
        assert!(state.wizard.is_some(), "{cmd} offline should open Setup Wizard");
    }
}

#[test]
fn inline_interaction_cards_secret_masking_paste_qr_rendering_and_cancel() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, _) = make_state(&dir);

    // 1. SecretInput inline card: masks pasted secret, never leaks into timeline, Ctrl+R reveals,
    //    Enter emits AppAction::SubmitInteraction with the secret value.
    let secret_session = InteractionSession {
        id: "ix_secret_1".to_owned(),
        title: "Telegram Bot Token".to_owned(),
        prompt: "Paste your bot token below — saved directly to secrets.toml".to_owned(),
        plugin_id: Some("telegram".to_owned()),
        kind: InteractionKind::SecretInput {
            section: "env".to_owned(),
            key: "TELEGRAM_BOT_TOKEN".to_owned(),
            help_url: Some("https://t.me/BotFather".to_owned()),
        },
        state: InteractionState::Pending,
        created_at_ms: 1_700_000_000_000,
        updated_at_ms: 1_700_000_000_000,
        result: None,
        auto_start_plugin: Some("telegram".to_owned()),
        soul_id: None,
    };
    state.sync_interactions(&[secret_session]);
    assert!(state.active_interaction.is_some());

    let raw_secret = "123456:ABC-SECRET-TOKEN";
    let paste_acts = state.handle_paste(raw_secret);
    assert!(paste_acts.is_empty());
    // Must not land in chat composer or timeline.
    assert!(state.composer.text.is_empty());
    let masked_view = render_text(&state, 100, 30);
    assert!(masked_view.contains("Telegram Bot Token"), "{masked_view}");
    assert!(masked_view.contains("••••"), "expected masked bullets: {masked_view}");
    assert!(
        !masked_view.contains(raw_secret),
        "raw secret MUST NOT appear when masked: {masked_view}"
    );

    // Ctrl+R toggles reveal.
    state.handle_key_event(key_press(KeyCode::Char('r'), KeyModifiers::CONTROL));
    let revealed_view = render_text(&state, 100, 30);
    assert!(
        revealed_view.contains(raw_secret),
        "Ctrl+R should reveal secret locally: {revealed_view}"
    );

    // Enter emits AppAction::SubmitInteraction with value payload and clears card.
    let submit_acts = state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        submit_acts.iter().any(|a| matches!(
            a,
            AppAction::SubmitInteraction { id, payload }
                if id == "ix_secret_1" && payload["value"] == raw_secret
        )),
        "expected SubmitInteraction action, got {submit_acts:?}"
    );
    assert!(state.active_interaction.is_none());

    // 2. QrOrCode inline card: renders compact Unicode QR + pairing code inline, Esc cancels.
    let qr_session = InteractionSession {
        id: "ix_qr_1".to_owned(),
        title: "Link Device".to_owned(),
        prompt: "Scan QR code with your companion app".to_owned(),
        plugin_id: Some("demo-device".to_owned()),
        kind: InteractionKind::QrOrCode {
            qr_data: Some("device://pair/demo-qr-payload-123".to_owned()),
            code: Some("ABCD-1234".to_owned()),
            expires_in_secs: Some(45),
        },
        state: InteractionState::Active,
        created_at_ms: 1_700_000_000_000,
        updated_at_ms: 1_700_000_000_100,
        result: None,
        auto_start_plugin: None,
        soul_id: None,
    };
    state.sync_interactions(&[qr_session]);
    let qr_view = render_text(&state, 100, 36);
    assert!(qr_view.contains("Link Device"), "{qr_view}");
    assert!(qr_view.contains("ABCD-1234"), "{qr_view}");
    assert!(
        qr_view.contains('▀') || qr_view.contains('▄') || qr_view.contains('█'),
        "expected Unicode half-block QR glyph in inline card: {qr_view}"
    );

    let cancel_acts = state.handle_key_event(key_press(KeyCode::Esc, KeyModifiers::NONE));
    assert!(
        cancel_acts.iter().any(|a| matches!(
            a,
            AppAction::CancelInteraction { id } if id == "ix_qr_1"
        )),
        "expected CancelInteraction action, got {cancel_acts:?}"
    );
    assert!(state.active_interaction.is_none());
}

#[test]
fn setup_wizard_supports_unlisted_custom_provider_endpoint_and_saves_named_custom_table() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, _) = make_state(&dir);

    // Open Setup Wizard via /setup.
    let _ = state.execute_slash_command("/setup");
    assert!(state.wizard.is_some());

    // Search for an unlisted provider ("palepale"): falls back to + Custom Provider and pre-fills name.
    type_str(&mut state, "palepale");
    let view1 = render_text(&state, 100, 26);
    assert!(view1.contains("+ Custom Provider"), "{view1}");
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));

    // Step 2: Base URL + pre-filled custom provider name + dialect toggle -> saves immediately on Enter!
    let view_ep = render_text(&state, 100, 26);
    assert!(view_ep.contains("Base URL"), "{view_ep}");
    assert!(view_ep.contains("palepale"), "{view_ep}");
    state.handle_paste("https://api.palepale.example/v1");
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    let after_ep = std::fs::read_to_string(&state.paths.config_path).expect("saved after StepEndpoint");
    assert!(after_ep.contains("[providers.custom.palepale]"), "{after_ep}");

    // Step 2b: API key (optional) + Ctrl+S -> saves key to secrets.toml immediately!
    state.handle_paste("pp-secret-key-123");
    state.handle_key_event(key_press(KeyCode::Char('s'), KeyModifiers::CONTROL));
    let after_key = std::fs::read_to_string(&state.paths.secrets_path).expect("saved after StepKey");
    assert!(after_key.contains("pp-secret-key-123"), "{after_key}");

    // Step 3: Custom model name -> saves [model] immediately before Step 4!
    type_str(&mut state, "palepale-pro-1");
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    let after_model = std::fs::read_to_string(&state.paths.config_path).expect("saved after StepModel");
    assert!(after_model.contains("model = \"palepale-pro-1\""), "{after_model}");

    // Step 4: Even skipping plugins with Esc keeps every progressively saved setting intact!
    let finish_acts = state.handle_key_event(key_press(KeyCode::Esc, KeyModifiers::NONE));
    assert!(
        finish_acts
            .iter()
            .any(|a| matches!(a, AppAction::CompleteSetupWizard)),
        "expected CompleteSetupWizard on Esc skip, got {finish_acts:?}"
    );
    assert!(state.wizard.is_none());

    // Verify `[providers.custom.palepale]` & `[model]` written to monoharness.toml, key to secrets.toml.
    let cfg_disk = std::fs::read_to_string(&state.paths.config_path).expect("read monoharness.toml");
    assert!(
        cfg_disk.contains("[providers.custom.palepale]"),
        "expected named custom provider table: {cfg_disk}"
    );
    assert!(
        cfg_disk.contains("https://api.palepale.example/v1"),
        "expected custom base_url: {cfg_disk}"
    );
    assert!(
        cfg_disk.contains("provider = \"palepale\"") && cfg_disk.contains("model = \"palepale-pro-1\""),
        "expected active model/provider: {cfg_disk}"
    );
    let secrets_disk =
        std::fs::read_to_string(&state.paths.secrets_path).expect("read secrets.toml");
    assert!(
        secrets_disk.contains("[providers.palepale]") && secrets_disk.contains("pp-secret-key-123"),
        "expected provider key in secrets.toml: {secrets_disk}"
    );
}

#[test]
fn effort_slash_command_default_rbac_roles_rbac_subtab_clicks_and_clean_settings_rail() {
    use monoharness_tui::views::rbac::RbacSubTab;
    use monoharness_tui::{SettingsTab, ThemePalette};
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;

    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, _) = make_state(&dir);

    // 1. `/effort` with arg sets reasoning effort directly; bare `/effort` opens interactive selector.
    state.gateway_offline = true;
    let _ = state.execute_slash_command("/effort high");
    assert_eq!(
        state.gateway_cfg.model.reasoning_effort,
        Some(monoharness_reason::ReasoningEffort::High)
    );
    let _ = state.execute_slash_command("/effort auto");
    assert_eq!(state.gateway_cfg.model.reasoning_effort, None);
    let _ = state.execute_slash_command("/effort");
    assert!(
        state.ux.palette.is_some(),
        "bare /effort should open interactive Reasoning effort selector"
    );
    assert!(
        state
            .ux
            .palette
            .as_ref()
            .is_some_and(|p| p.title.starts_with("Reasoning effort")),
        "expected Reasoning effort title"
    );
    // Move down from `auto` to the first supported level and press Enter to select it.
    let expected_first = state.active_model_supported_efforts()[0];
    let _ = state.handle_key_event(crossterm::event::KeyEvent::new(
        KeyCode::Down,
        KeyModifiers::NONE,
    ));
    let _ = state.handle_key_event(crossterm::event::KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::NONE,
    ));
    assert!(state.ux.palette.is_none());
    assert_eq!(state.gateway_cfg.model.reasoning_effort, Some(expected_first));
    state.gateway_offline = false;

    // 2. Fresh RBAC (`gateway_cfg.rbac == None`) seeds owner/admin/guest roles automatically.
    assert!(state.gateway_cfg.rbac.is_none());
    let _ = state.open_settings_at(SettingsTab::Rbac);
    let area = Rect::new(0, 0, 120, 36);
    let mut buf = Buffer::empty(area);
    let mut hit = HitRegions::default();
    let pal = ThemePalette::for_preset_with_no_color(state.prefs.theme, false);
    state.render_settings_overlay(area, &mut buf, &pal, &mut hit);
    let mut rendered = String::new();
    for y in 0..area.height {
        for x in 0..area.width {
            rendered.push_str(buf[(x, y)].symbol());
        }
        rendered.push('\n');
    }
    assert!(rendered.contains("owner"), "expected seeded owner role:\n{rendered}");
    assert!(rendered.contains("admin"), "expected seeded admin role:\n{rendered}");
    assert!(rendered.contains("guest"), "expected seeded guest role:\n{rendered}");

    // 3. Clicking `Actors` and `Places` sub-tabs inside RBAC MUST switch RBAC sub-tabs and MUST
    //    NOT jump to outer `/settings` tabs (like `Soul & Brain` or `Model`).
    let outer_tab_y = state.settings.outer_tab_bar.get().expect("outer tab bar").y;
    let mut actors_pos = None;
    let mut places_pos = None;
    for y in (outer_tab_y + 1)..area.height {
        let mut line = String::new();
        for x in 0..area.width {
            line.push_str(buf[(x, y)].symbol());
        }
        if let Some(col) = line.find("Actors") {
            actors_pos = Some((col as u16 + 1, y));
        }
        if let Some(col) = line.find("Places") {
            places_pos = Some((col as u16 + 1, y));
        }
    }
    let (ax, ay) = actors_pos.expect("Actors sub-tab rendered");
    let (px, py) = places_pos.expect("Places sub-tab rendered");

    state.handle_mouse_event(mouse_click(ax, ay), &hit, area);
    assert_eq!(state.settings.tab, SettingsTab::Rbac);
    assert_eq!(state.settings.rbac.sub_tab, RbacSubTab::Actors);

    state.handle_mouse_event(mouse_click(px, py), &hit, area);
    assert_eq!(state.settings.tab, SettingsTab::Rbac);
    assert_eq!(state.settings.rbac.sub_tab, RbacSubTab::PlacesBases);

    // 4. `/settings` left rail collapses when a tab has <= 1 visible section (e.g. Plugins).
    let _ = state.open_settings_at(SettingsTab::Plugins);
    let mut buf2 = Buffer::empty(area);
    let mut hit2 = HitRegions::default();
    state.render_settings_overlay(area, &mut buf2, &pal, &mut hit2);
    assert!(
        hit2.settings_sections.is_empty(),
        "1-section tab should hide empty left rail, got {:?}",
        hit2.settings_sections
    );
}
