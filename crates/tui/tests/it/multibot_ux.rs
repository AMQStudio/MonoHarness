//! Multi-bot TUI ergonomics contract tests:
//! - Soul-grouped left sidebar tree, expand/collapse, cross-soul chat click/nav auto-switch,
//!   active soul indicators in chat header / composer / plugins heading, `+ New Chat`, `+ New Bot`
//! - Scoped `/settings`: Global (Gateway) vs Per-Bot (`Bot: <name>`), Scope Bar switching,
//!   inherited vs override display + reset-to-inherit, write target `settings_soul_ctx`
//! - RBAC domain rail excludes uninstalled presets
//! - Offline plugin install parity (`Settings -> Plugins` unlocked & `i` opens install modal)
//! - Non-blocking update notice helpers & subtle rendering in header, Settings Runtime, `/status`

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use monoharness_gateway::{GatewayConfig, ResolvedPaths};
use monoharness_protocol::ActorId;
use monoharness_tui::client::{SoulListPage, SoulSummary, UpdateNotice};
use monoharness_tui::config::SidebarMode;
use monoharness_tui::core::hitmap::{HitMap, HitTarget};
use monoharness_tui::runtime::{is_newer_version, parse_latest_release_json};
use monoharness_tui::settings::{SettingsScope, SettingsTab};
use monoharness_tui::state::{AppAction, HitRegions, TuiAppState};
use monoharness_tui::theme::{ThemePalette, ThemePreset};
use monoharness_tui::views::rbac::CapabilityCatalog;
use monoharness_tui::views::{Panel, PromptFor};
use monoharness_tui::{LocalChatStore, SecretsUiSummary, TuiPreferences};
use serde_json::json;
use tempfile::TempDir;

use crate::common::TuiTestHarness;

fn make_state(dir: &TempDir) -> TuiAppState {
    let cfg_dir = dir.path().join("config");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&cfg_dir).expect("cfg dir");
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
    state.soul_scoping_supported = true;
    state.prefs.sidebar = SidebarMode::Open;
    state
}

fn two_soul_page() -> SoulListPage {
    SoulListPage {
        default_soul_id: "soul".to_owned(),
        tenant_id: "tenant-local".to_owned(),
        souls: vec![
            SoulSummary {
                soul_id: "soul".to_owned(),
                display_name: "Mono".to_owned(),
                is_default: true,
                state: "active".to_owned(),
                epoch: 1,
                created_by: "per_owner".to_owned(),
            },
            SoulSummary {
                soul_id: "sushi".to_owned(),
                display_name: "Sushi".to_owned(),
                is_default: false,
                state: "active".to_owned(),
                epoch: 3,
                created_by: "per_owner".to_owned(),
            },
        ],
    }
}

fn key_press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent {
        code,
        modifiers,
        kind: KeyEventKind::Press,
        state: crossterm::event::KeyEventState::NONE,
    }
}

fn mouse_click(column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

#[test]
fn sidebar_groups_chats_by_soul_collapses_and_auto_switches_on_chat_click() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("temp dir");
    let mut state = make_state(&dir);
    state.apply_souls_page(two_soul_page());

    let mono_chat_id = state.chats.chats[0].id.clone();
    state.chats.chats[0].title = "Mono Planning".to_owned();
    let sushi_chat_id = state
        .chats
        .create_chat_for_soul("sushi", Some("Sushi Notes"));
    let _ = state.select_sidebar_chat(&mono_chat_id);
    assert_eq!(state.selected_soul_id.as_deref(), Some("soul"));

    let mut harness = TuiTestHarness::new(110, 32);
    let mut effects = monoharness_tui::effects::TuiEffects::new();
    let mut hit = HitRegions::default();
    harness.draw_with(|area, buf| {
        hit.clear();
        monoharness_tui::render::render_to_buffer(area, buf, &state, &mut effects, &mut hit, 16);
    });

    let full = harness.buffer_text();
    assert!(full.contains("▾ Mono"), "expected Mono soul group:\n{full}");
    assert!(
        full.contains("Mono Planning"),
        "expected Mono chat under Mono:\n{full}"
    );
    assert!(
        full.contains("▾ Sushi"),
        "expected Sushi soul group:\n{full}"
    );
    assert!(
        full.contains("Sushi Notes"),
        "expected Sushi chat under Sushi:\n{full}"
    );
    assert!(
        full.contains("+ New Chat"),
        "expected New Chat entry:\n{full}"
    );
    assert!(
        full.contains("+ New Bot"),
        "expected New Bot entry:\n{full}"
    );
    assert!(
        full.contains("PLUGINS (Mono)"),
        "expected active soul plugin header PLUGINS (Mono):\n{full}"
    );
    assert!(
        full.contains("Message Mono or type /"),
        "expected composer placeholder naming active soul:\n{full}"
    );

    // Clicking the Sushi chat directly switches active soul to Sushi and updates chrome.
    let &(sushi_chat_rect, _) = hit
        .sidebar_chats
        .iter()
        .find(|(_, id)| id == &sushi_chat_id)
        .expect("Sushi chat hit rect");
    let acts = state.handle_mouse_event(
        mouse_click(sushi_chat_rect.x + 2, sushi_chat_rect.y),
        &hit,
        harness.area(),
    );
    assert_eq!(state.selected_soul_id.as_deref(), Some("sushi"));
    assert_eq!(state.chats.active_chat_id, sushi_chat_id);
    assert!(acts.contains(&AppAction::RefreshSoulScoped));

    harness.draw_with(|area, buf| {
        hit.clear();
        monoharness_tui::render::render_to_buffer(area, buf, &state, &mut effects, &mut hit, 16);
    });
    let after = harness.buffer_text();
    assert!(
        after.contains("PLUGINS (Sushi)"),
        "expected updated PLUGINS (Sushi) header:\n{after}"
    );
    assert!(
        after.contains("Sushi  ·  Sushi Notes") || after.contains("Sushi · Sushi Notes"),
        "expected chat header showing active soul + chat:\n{after}"
    );
    assert!(
        after.contains("Message Sushi or type /"),
        "expected composer placeholder updated to Sushi:\n{after}"
    );

    // Collapsing Mono hides Mono's chats while keeping Sushi visible.
    let &(mono_hdr_rect, _) = hit
        .sidebar_souls
        .iter()
        .find(|(_, id)| id == "soul")
        .expect("Mono soul header hit rect");
    let _ = state.handle_mouse_event(
        mouse_click(mono_hdr_rect.x + 1, mono_hdr_rect.y),
        &hit,
        harness.area(),
    );
    assert!(state.collapsed_souls.contains("soul"));
    harness.draw_with(|area, buf| {
        hit.clear();
        monoharness_tui::render::render_to_buffer(area, buf, &state, &mut effects, &mut hit, 16);
    });
    let collapsed = harness.buffer_text();
    assert!(
        collapsed.contains("▸ Mono"),
        "expected collapsed Mono glyph:\n{collapsed}"
    );
    assert!(
        !collapsed.contains("Mono Planning"),
        "collapsed soul chats must be hidden:\n{collapsed}"
    );
    assert!(
        collapsed.contains("Sushi Notes"),
        "other soul chats remain visible:\n{collapsed}"
    );

    // Clicking `+ New Bot` opens the create-soul flow.
    let nb_rect = hit.sidebar_new_bot.expect("New Bot hit rect");
    let _ = state.handle_mouse_event(mouse_click(nb_rect.x + 1, nb_rect.y), &hit, harness.area());
    assert_eq!(state.gov.panel, Some(Panel::Souls));
    assert_eq!(
        state.gov.prompt.as_ref().map(|p| &p.purpose),
        Some(&PromptFor::SoulCreateName)
    );
}

#[test]
fn scoped_settings_separates_global_and_bot_tabs_and_tracks_inheritance() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("temp dir");
    let mut state = make_state(&dir);
    state.apply_souls_page(two_soul_page());
    let _ = state.try_switch_soul("sushi");

    // Opening /settings while chatting with Sushi selects Bot: Sushi.
    let _ = state.open_settings_at(SettingsTab::Model);
    assert_eq!(
        state.settings.scope,
        SettingsScope::Bot {
            soul_id: "sushi".to_owned(),
            display_name: "Sushi".to_owned(),
            is_default: false,
        }
    );
    assert_eq!(
        state.current_scope_tabs(),
        &[
            SettingsTab::SoulBrain,
            SettingsTab::Model,
            SettingsTab::Valve,
            SettingsTab::Rbac,
            SettingsTab::Plugins,
        ]
    );
    assert_eq!(
        state.settings_soul_ctx(),
        Some((Some("sushi".to_owned()), Some(3)))
    );

    // Without soul model override, Bot: Sushi shows Inherited from Global and omits reset row.
    state.settings.show_advanced = true;
    state.settings.global_cfg = Some(state.gateway_cfg.clone());
    state.settings.scoped_soul_id = Some("sushi".to_owned());
    state.settings.scoped_soul_cfg = Some(state.gateway_cfg.clone());
    state.settings.scoped_soul_raw = Some(json!({}));
    let inherited_rows = state.visible_settings_rows();
    let model_row = inherited_rows
        .iter()
        .find(|r| r.id == "model.model")
        .expect("model.model row");
    assert!(
        matches!(
            &model_row.value,
            monoharness_tui::settings::SettingValueKind::Action(v)
                if v.contains("Inherited from Global")
        ),
        "expected inherited indicator in value: {:?}",
        model_row.value
    );
    let reset_inh = inherited_rows
        .iter()
        .find(|r| r.id == "model.reset_inherit")
        .expect("reset row present for extra bot");
    assert!(matches!(
        &reset_inh.value,
        monoharness_tui::settings::SettingValueKind::Action(v) if v == "Already Inherited"
    ));

    // With soul model override, Bot: Sushi shows Override and model.reset_inherit is actionable.
    state.settings.scoped_soul_raw = Some(json!({
        "model": {
            "provider": "openai_compatible",
            "model": "gpt-4.1-mini"
        }
    }));
    let overridden_rows = state.visible_settings_rows();
    let model_row_ov = overridden_rows
        .iter()
        .find(|r| r.id == "model.model")
        .expect("model.model row");
    assert!(
        matches!(
            &model_row_ov.value,
            monoharness_tui::settings::SettingValueKind::Action(v) if v.contains("Override:")
        ),
        "expected override indicator in value: {:?}",
        model_row_ov.value
    );
    let reset_ov = overridden_rows
        .iter()
        .find(|r| r.id == "model.reset_inherit")
        .expect("reset row when model is overridden");
    assert!(matches!(
        &reset_ov.value,
        monoharness_tui::settings::SettingValueKind::Action(v) if v == "Reset to Inherit"
    ));

    // Render Scope Bar and click Global (Gateway) scope tab -> switches scope & tab set.
    let palette = ThemePalette::for_preset_with_no_color(ThemePreset::Titanium, true);
    let mut harness = TuiTestHarness::new(108, 32);
    let mut hit = HitRegions::default();
    let mut hitmap = HitMap::default();
    harness.draw_with(|area, buf| {
        hit.clear();
        hitmap.clear();
        state.render_settings_overlay_with_hitmap(area, buf, &palette, &mut hit, &mut hitmap);
    });
    harness.assert_text_in_rect(hit.settings_area, "Global (Gateway)");
    harness.assert_text_in_rect(hit.settings_area, "Bot: Mono");
    harness.assert_text_in_rect(hit.settings_area, "Bot: Sushi");

    let mut global_coord = None;
    for y in hit.settings_area.y..hit.settings_area.bottom() {
        for x in hit.settings_area.x..hit.settings_area.right() {
            if matches!(hitmap.hit_test(x, y), Some(HitTarget::ScopeTab(0))) {
                global_coord = Some((x, y));
                break;
            }
        }
        if global_coord.is_some() {
            break;
        }
    }
    let (gx, gy) = global_coord.expect("Global ScopeTab hit target");
    let _ = state.handle_settings_mouse(mouse_click(gx, gy), &hitmap);
    assert!(state.settings.scope.is_global());
    assert_eq!(state.settings_soul_ctx(), Some((None, None)));
    assert_eq!(
        state.current_scope_tabs(),
        &[
            SettingsTab::Appearance,
            SettingsTab::Model,
            SettingsTab::Providers,
            SettingsTab::Plugins,
            SettingsTab::Runtime,
        ]
    );

    // '[' / ']' cycles scope cleanly.
    let _ = state.handle_key_event(key_press(KeyCode::Char(']'), KeyModifiers::NONE));
    assert_eq!(state.settings.scope.soul_id(), Some("soul"));
    let _ = state.handle_key_event(key_press(KeyCode::Char(']'), KeyModifiers::NONE));
    assert_eq!(state.settings.scope.soul_id(), Some("sushi"));
    let _ = state.handle_key_event(key_press(KeyCode::Char('['), KeyModifiers::NONE));
    assert_eq!(state.settings.scope.soul_id(), Some("soul"));
}

#[test]
fn rbac_catalog_excludes_uninstalled_presets() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("temp dir");
    let mut state = make_state(&dir);
    state
        .plugins
        .iter_mut()
        .find(|p| p.id == "telegram")
        .expect("telegram preset")
        .installed = true;

    let fb = CapabilityCatalog::fallback(&state.plugins);
    let ids_fb: Vec<&str> = fb.groups.iter().map(|g| g.id.as_str()).collect();
    assert!(ids_fb.contains(&"core"));
    assert!(ids_fb.contains(&"telegram"));
    for hidden in [
        "ros2-bridge",
        "sim-actuator",
        "voice",
        "a2a-bridge",
        "whatsapp",
    ] {
        assert!(
            !ids_fb.contains(&hidden),
            "uninstalled plugin {hidden} must not clutter RBAC domains rail: {ids_fb:?}"
        );
    }

    let live = CapabilityCatalog::from_json_and_plugins(None, &state.plugins);
    let ids_live: Vec<&str> = live.groups.iter().map(|g| g.id.as_str()).collect();
    assert!(ids_live.contains(&"core"));
    assert!(ids_live.contains(&"telegram"));
    assert!(!ids_live.contains(&"ros2-bridge"));
}

#[test]
fn offline_plugins_tab_allows_install_flow() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("temp dir");
    let mut state = make_state(&dir);
    state.gateway_offline = true;
    state.gateway_link.clear();

    assert!(!state.is_tab_locked_offline(SettingsTab::Plugins));
    let _ = state.open_settings_at(SettingsTab::Plugins);
    assert!(
        state
            .visible_settings_rows()
            .iter()
            .all(|r| !state.is_row_locked_offline(&r.id))
    );

    // Move to first uninstalled plugin catalog row and press 'i'.
    let idx = state
        .visible_settings_rows()
        .iter()
        .position(|r| r.id.starts_with("plugin."))
        .expect("plugin catalog row");
    state.settings.selected_index = idx;
    let _ = state.handle_key_event(key_press(KeyCode::Char('i'), KeyModifiers::NONE));
    assert!(
        state.settings.install.is_some(),
        "pressing 'i' offline in Settings -> Plugins must open InstallFlow"
    );
    state.settings.install = None;

    // 'b' on an official plugin row emits a build-from-source marketplace install (offline-capable).
    if let Some(tg_idx) = state
        .visible_settings_rows()
        .iter()
        .position(|r| r.id == "plugin.telegram")
    {
        state.settings.selected_index = tg_idx;
        let acts = state.handle_key_event(key_press(KeyCode::Char('b'), KeyModifiers::NONE));
        assert!(
            acts.iter().any(|a| matches!(
                a,
                AppAction::Gov(req)
                    if req.tag == monoharness_tui::views::GovTag::MarketplaceInstall
                        && req.params_value()["from_source"] == json!(true)
            )),
            "'b' must request a source build: {acts:?}"
        );
    }

    // 'g' hands off to /marketplace with the GitHub owner/repo prompt.
    let _ = state.handle_key_event(key_press(KeyCode::Char('g'), KeyModifiers::NONE));
    assert_eq!(state.gov.panel, Some(Panel::Marketplace));
    assert_eq!(
        state.gov.prompt.as_ref().map(|p| &p.purpose),
        Some(&PromptFor::MarketplaceRepo)
    );
}

#[test]
fn background_update_semver_and_ui_notices() {
    assert!(is_newer_version("v9.9.9", "0.1.0"));
    assert!(!is_newer_version("v0.1.0", "0.1.0"));
    assert!(!is_newer_version("v0.0.9", "0.1.0"));
    let parsed = parse_latest_release_json(
        r#"{"tag_name":"v1.2.3","html_url":"https://github.com/AMQStudio/MonoHarness/releases/tag/v1.2.3"}"#,
    )
    .expect("parse release json");
    assert_eq!(parsed.0, "v1.2.3");

    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("temp dir");
    let mut state = make_state(&dir);
    state.available_update = Some(UpdateNotice {
        version: "v9.9.9".to_owned(),
        url: "https://example.invalid/release".to_owned(),
    });

    // Chat header renders update pill when available_update is Some.
    let mut harness = TuiTestHarness::new(110, 32);
    let mut effects = monoharness_tui::effects::TuiEffects::new();
    let mut hit = HitRegions::default();
    harness.draw_with(|area, buf| {
        hit.clear();
        monoharness_tui::render::render_to_buffer(area, buf, &state, &mut effects, &mut hit, 16);
    });
    assert!(harness.buffer_text().contains("v9.9.9"));

    // Settings -> Runtime exposes app.update row.
    let _ = state.open_settings_at(SettingsTab::Runtime);
    assert!(state.visible_settings_rows().iter().any(|r| {
        r.id == "app.update"
            && matches!(
                &r.value,
                monoharness_tui::settings::SettingValueKind::ReadOnly(v) if v.contains("v9.9.9")
            )
    }));

    // /status includes update row when available_update is populated.
    let _ = state.open_gov(Panel::Status);
    state.gov.status.set(&json!({
        "owner": { "pid": 1, "mode": "in_process" },
        "data_dir": "/tmp/mono",
        "lock_path": "/tmp/mono/lock",
        "provider": "openai",
        "model": "gpt-4o",
        "embedder": "local",
        "queue_depth": 0,
        "budget": { "used": 0, "limit": 100 },
        "plugins": []
    }));
    let status_rows: Vec<String> = state
        .gov
        .status
        .view()
        .rows
        .into_iter()
        .map(|r| r.text)
        .collect();
    assert!(
        status_rows.iter().any(|t| t.contains("v9.9.9")),
        "expected /status update row: {status_rows:?}"
    );
}
