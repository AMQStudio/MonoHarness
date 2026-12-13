//! Contract tests for Wave 2 Settings friendly labels (`Friendly Label (tech.id)`),
//! dual label+ID search, `TextInput`/RBAC paste & key isolation, mouse/wheel/horizontal-drift
//! routing, live gateway snapshot sync, and `40x12`/`80x24` footer & backdrop integrity.

use crossterm::event::{KeyCode, KeyModifiers};
use monoharness_gateway::{ResolvedPaths, load_config_file};
use monoharness_protocol::ActorId;
use monoharness_tui::core::hitmap::HitMap;
use monoharness_tui::core::theme::{ThemePalette, ThemePreset};
use monoharness_tui::settings_runtime::SettingsEvent;
use monoharness_tui::{
    HitRegions, LocalChatStore, SecretsUiSummary, SettingsTab, TuiAppState, TuiPreferences,
};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use serde_json::json;
use tempfile::TempDir;

use crate::common::{TuiTestHarness, key_press, mouse_click, mouse_scroll_down, mouse_scroll_left};

fn make_state_with(dir: &TempDir, config: &str) -> TuiAppState {
    let cfg_dir = dir.path().join("config");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&cfg_dir).expect("create config dir");
    std::fs::create_dir_all(&data_dir).expect("create data dir");
    let paths = ResolvedPaths {
        config_path: cfg_dir.join("monoharness.toml"),
        secrets_path: cfg_dir.join("secrets.toml"),
        data_dir,
    };
    std::fs::write(&paths.config_path, config).expect("write monoharness.toml");
    let cfg = load_config_file(&paths.config_path, &paths.secrets_path).expect("load config");
    TuiAppState::new(
        paths,
        cfg,
        TuiPreferences::default(),
        LocalChatStore::default(),
        SecretsUiSummary::default(),
        ActorId::new("per_owner"),
    )
}

fn make_state(dir: &TempDir) -> TuiAppState {
    make_state_with(dir, "version = 1\n")
}

fn fill_background(area: Rect, buf: &mut Buffer, marker: &str) {
    for y in area.y..area.bottom() {
        let mut x = area.x;
        while x < area.right() {
            let rem = usize::from(area.right() - x);
            let slice: String = marker.chars().take(rem).collect();
            let w = u16::try_from(slice.len()).unwrap_or(area.right() - x);
            if w == 0 {
                break;
            }
            buf.set_string(x, y, &slice, Style::default());
            x = x.saturating_add(w);
        }
    }
}

#[test]
fn all_valve_toggles_show_friendly_label_with_canonical_id() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("temp dir");
    let mut state = make_state(&dir);
    state.open_settings_at(SettingsTab::Valve);

    let rows = state.visible_settings_rows();
    let labels: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
    let expected = [
        "Allow Guests (valve.guest_access)",
        "Cedar Access Rules (valve.cedar_abac)",
        "Privacy Boundary (valve.line2_scope)",
        "Untrusted Input Shield (valve.taint_blocking)",
        "Require Approval for Risky Actions (valve.pending_approval)",
        "Daily Token Budget Guard (valve.budget_guard)",
        "Auto-Wake Chain Brake (valve.chain_brake)",
        "Quiet Hours (valve.quiet_hours)",
        "Daily Proactive Cap (valve.proactive_cap)",
    ];
    for needle in expected {
        assert!(
            labels.contains(&needle),
            "expected Valve row {needle:?} in {labels:?}"
        );
    }

    // Verify rendered buffer at 100x30 displays the Friendly Label (tech.id) copy verbatim.
    let palette = ThemePalette::for_preset_with_no_color(ThemePreset::Titanium, true);
    let mut harness = TuiTestHarness::new(100, 30);
    let mut hit = HitRegions::default();
    harness.draw_with(|area, buf| {
        hit.clear();
        state.render_settings_overlay(area, buf, &palette, &mut hit);
    });
    harness.assert_text_in_rect(hit.settings_area, "Allow Guests (valve.guest_access)");
    harness.assert_text_in_rect(hit.settings_area, "Cedar Access Rules (valve.cedar_abac)");
    harness.assert_text_in_rect(hit.settings_area, "Privacy Boundary (valve.line2_scope)");
}

#[test]
fn search_matches_both_friendly_label_and_canonical_id() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("temp dir");
    let mut state = make_state(&dir);
    state.open_settings_at(SettingsTab::Valve);

    // Search by friendly label fragment.
    assert!(state.handle_settings_paste("Allow Guests"));
    let by_label = state.visible_settings_rows();
    assert_eq!(by_label.len(), 1);
    assert_eq!(by_label[0].id, "valve.guest_access");
    assert_eq!(by_label[0].label, "Allow Guests (valve.guest_access)");

    // Clear and search by canonical ID fragment.
    state.handle_key_event(key_press(KeyCode::Esc, KeyModifiers::NONE));
    assert!(state.settings.search_query.is_empty());
    assert!(state.settings.search_input.is_empty());

    assert!(state.handle_settings_paste("valve.guest_access"));
    let by_id = state.visible_settings_rows();
    assert_eq!(by_id.len(), 1);
    assert_eq!(by_id[0].id, "valve.guest_access");
    assert_eq!(by_id[0].label, "Allow Guests (valve.guest_access)");
}

#[test]
fn typing_and_pasting_in_inline_editor_selector_or_rbac_never_leaks_to_search() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("temp dir");
    let mut state = make_state(&dir);

    // 1. Inline editor isolation (typing, Backspace, and paste with newlines/CSI debris).
    state.open_settings_row(SettingsTab::Valve, "valve.max_chain_wakes");
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(state.settings.editing.is_some());

    state.handle_key_event(key_press(KeyCode::Backspace, KeyModifiers::NONE));
    state.handle_key_event(key_press(KeyCode::Char('9'), KeyModifiers::NONE));
    assert!(state.handle_settings_paste("\x1b[200~8\r\n"));
    assert!(state.settings.search_query.is_empty());
    assert!(state.settings.search_input.is_empty());
    let edit = state.settings.editing.as_ref().expect("inline editor open");
    assert!(
        edit.buffer.ends_with("98"),
        "unexpected edit buffer: {:?}",
        edit.buffer
    );

    state.handle_key_event(key_press(KeyCode::Esc, KeyModifiers::NONE));
    assert!(state.settings.editing.is_none());

    // 2. Selector isolation (typing, Backspace, and paste go to selector search only).
    state.open_settings_row(SettingsTab::Model, "model.output_limit_param");
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(state.settings.selector.is_some());
    assert!(state.handle_settings_paste("max_completion\n"));
    state.handle_key_event(key_press(KeyCode::Backspace, KeyModifiers::NONE));
    assert!(state.settings.search_query.is_empty());
    assert!(state.settings.search_input.is_empty());
    let sel = state.settings.selector.as_ref().expect("selector open");
    assert_eq!(sel.search, "max_completio");
    state.handle_key_event(key_press(KeyCode::Esc, KeyModifiers::NONE));

    // 3. RBAC tab isolation (Char, Backspace, and paste never leak into search_query).
    state.open_settings_at(SettingsTab::Rbac);
    for ch in ['a', 'l', 'l', 'o', 'w'] {
        state.handle_key_event(key_press(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    state.handle_key_event(key_press(KeyCode::Backspace, KeyModifiers::NONE));
    let _ = state.handle_settings_paste("chat.speak");
    assert!(
        state.settings.search_query.is_empty(),
        "RBAC typing/paste leaked into search_query: {:?}",
        state.settings.search_query
    );
    assert!(
        state.settings.search_input.is_empty(),
        "RBAC typing/paste leaked into search_input"
    );
}

#[test]
fn settings_overlay_renders_intact_footer_and_zero_bleed_at_40x12_and_80x24() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("temp dir");
    let mut state = make_state(&dir);
    state.open_settings_at(SettingsTab::Valve);
    let palette = ThemePalette::for_preset_with_no_color(ThemePreset::Titanium, true);

    // Narrow 40x12 viewport: full-screen modal, zero background bleed, pinned footer inside border.
    let mut narrow = TuiTestHarness::new(40, 12);
    let mut hit_narrow = HitRegions::default();
    narrow.draw_with(|area, buf| {
        fill_background(area, buf, "BleedMarker40x12 ");
        hit_narrow.clear();
        state.render_settings_overlay(area, buf, &palette, &mut hit_narrow);
    });
    narrow.assert_text_absent_in_rect(narrow.area(), "BleedMarker40x12");
    narrow.assert_text_in_rect(narrow.area(), "Settings");
    narrow.assert_footer_intact(narrow.area(), 10, &["←/→", "tab"]);

    // Standard 80x24 viewport: centered modal, zero background bleed inside modal, intact footer.
    let mut standard = TuiTestHarness::new(80, 24);
    let mut hit_std = HitRegions::default();
    standard.draw_with(|area, buf| {
        fill_background(area, buf, "BleedMarker80x24 ");
        hit_std.clear();
        state.render_settings_overlay(area, buf, &palette, &mut hit_std);
    });
    let modal = hit_std.settings_area;
    assert!(modal.width > 0 && modal.height > 0);
    standard.assert_text_absent_in_rect(modal, "BleedMarker80x24");
    standard.assert_no_bleed_outside(modal, "Allow Guests");
    standard.assert_footer_intact(modal, modal.bottom() - 2, &["←/→", "Esc"]);
}

#[test]
fn live_config_snapshot_and_mouse_scroll_and_tab_clicks_work_cleanly() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("temp dir");
    let mut state = make_state(&dir);
    state.gateway_link = "attached".to_owned();
    state.open_settings_at(SettingsTab::Valve);

    // Live ConfigLoaded snapshot updates Valve & RBAC without touching local disk.
    state.on_settings_event(SettingsEvent::ConfigLoaded {
        soul_id: None,
        value: json!({
            "path": "/remote/monoharness.toml",
            "toml": "version = 1\n[valve]\nguest_access = true\nquiet_hours = true\n"
        }),
    });
    assert!(state.gateway_cfg.valve.guest_access);
    assert!(state.gateway_cfg.valve.quiet_hours);

    // Render to populate HitMap, verify horizontal scroll drift is ignored, wheel scrolls,
    // and clicking a Tab switches tabs.
    let palette = ThemePalette::for_preset_with_no_color(ThemePreset::Titanium, true);
    let mut harness = TuiTestHarness::new(90, 28);
    let mut hit = HitRegions::default();
    let mut hitmap = HitMap::default();
    harness.draw_with(|area, buf| {
        hit.clear();
        hitmap.clear();
        state.render_settings_overlay_with_hitmap(area, buf, &palette, &mut hit, &mut hitmap);
    });

    assert_eq!(state.settings.selected_index, 0);
    state.handle_settings_mouse(mouse_scroll_left(40, 10), &hitmap);
    assert_eq!(
        state.settings.selected_index, 0,
        "horizontal scroll drift must be ignored"
    );

    state.handle_settings_mouse(mouse_scroll_down(40, 10), &hitmap);
    assert_eq!(
        state.settings.selected_index, 1,
        "vertical wheel must advance selection"
    );

    // Click the Global scope tab (row + 2), then locate Runtime in the Global tab row (row + 3).
    let scope_row = hit.settings_area.y + 2;
    let global_col = (hit.settings_area.x..hit.settings_area.right())
        .find(|&x| {
            matches!(
                hitmap.hit_test(x, scope_row),
                Some(monoharness_tui::core::hitmap::HitTarget::ScopeTab(0))
            )
        })
        .expect("Global scope tab hit rect");
    let _ = state.handle_settings_mouse(mouse_click(global_col, scope_row), &hitmap);
    assert!(state.settings.scope.is_global());

    harness.draw_with(|area, buf| {
        hit.clear();
        hitmap.clear();
        state.render_settings_overlay_with_hitmap(area, buf, &palette, &mut hit, &mut hitmap);
    });
    let runtime_idx = state
        .current_scope_tabs()
        .iter()
        .position(|&t| t == SettingsTab::Runtime)
        .expect("Runtime in Global tabs");
    let tab_row = hit.settings_area.y + 3;
    let runtime_col = (hit.settings_area.x..hit.settings_area.right())
        .find(|&x| {
            matches!(
                hitmap.hit_test(x, tab_row),
                Some(monoharness_tui::core::hitmap::HitTarget::Tab(idx)) if *idx == runtime_idx
            )
        })
        .expect("Runtime tab hit rect");
    let _ = state.handle_settings_mouse(mouse_click(runtime_col, tab_row), &hitmap);
    assert_eq!(state.settings.tab, SettingsTab::Runtime);
}

#[test]
fn every_config_key_has_a_settings_row_editor_or_documented_exclusion() {
    use monoharness_tui::settings::{RowsCtx, all_settings_rows};
    use monoharness_tui::settings_fields::{schema_exclusions, tui_keys};
    let dir = TempDir::new().expect("temp dir");
    let state = make_state(&dir);
    let providers: Vec<monoharness_tui::settings::ProviderSummary> = Vec::new();
    let bindings = Vec::new();
    let ctx = RowsCtx {
        prefs: &state.prefs,
        cfg: &state.gateway_cfg,
        global_cfg: &state.gateway_cfg,
        soul_raw: None,
        scope: &state.settings.scope,
        paths: &state.paths,
        secrets: &state.secrets_summary,
        plugins: &state.plugins,
        providers: &providers,
        bindings: &bindings,
        model_name: &state.model_name,
        schema: &state.config_schema,
        show_advanced: true,
        config_raw: state.config_snapshot_toml.as_ref(),
        available_update: None,
    };
    let row_ids: Vec<String> = all_settings_rows(&ctx)
        .into_iter()
        .map(|(_, r)| r.id)
        .collect();
    let exclusions = schema_exclusions(&state.config_schema);
    let mut keys: Vec<String> = monoharness_gateway::config_keys::CONFIG_KEYS
        .iter()
        .map(|k| (*k).to_owned())
        .collect();
    keys.extend(
        monoharness_gateway::config_keys::SECRET_KEYS
            .iter()
            .map(|k| (*k).to_owned()),
    );
    keys.extend(tui_keys());

    let mut missing = Vec::new();
    for key in &keys {
        let expanded: Vec<String> = if key.contains("<purpose>") {
            ["reason", "classify", "consolidate"]
                .iter()
                .map(|p| key.replace("<purpose>", p))
                .collect()
        } else {
            vec![key.clone()]
        };
        let managed_by_hub = state
            .config_schema
            .settings
            .iter()
            .any(|d| d.key == *key && d.managed_by_view.is_some());
        let covered = expanded.iter().all(|k| {
            row_ids
                .iter()
                .any(|id| id == k || id == &k.replace("secrets.", ""))
                || row_ids.iter().any(|id| id == &format!("secrets.{k}"))
        }) || managed_by_hub
            || exclusions
                .iter()
                .any(|e| e.key == *key && !e.reason.trim().is_empty())
            || row_ids.iter().any(|id| key.starts_with(&format!("{id}.")));
        if !covered {
            missing.push(key.clone());
        }
    }
    assert!(
        missing.is_empty(),
        "config keys lacking row/editor/exclusion: {missing:?}"
    );
}

#[test]
fn patch_to_file_preserves_comments_writes_bak_and_keybindings_help_and_conv_prefs_work() {
    let dir = TempDir::new().expect("temp dir");
    let mut state = make_state_with(&dir, "# user comment\nversion = 1\n");

    monoharness_gateway::apply_config_patch_to_file(
        &state.paths.config_path,
        &state.paths.secrets_path,
        &json!({ "valve": { "quiet_hours": true } }),
    )
    .expect("patch applied");
    let raw = std::fs::read_to_string(&state.paths.config_path).unwrap();
    assert!(
        raw.contains("# user comment") && raw.contains("quiet_hours = true"),
        "{raw}"
    );
    assert!(state.paths.config_path.with_extension("toml.bak").exists());

    // Invalid range is rejected cleanly without corrupting file.
    assert!(
        monoharness_gateway::apply_config_patch_to_file(
            &state.paths.config_path,
            &state.paths.secrets_path,
            &json!({ "runtime": { "hook_timeout_ms": 999_999 } }),
        )
        .is_err()
    );

    // Conv preference toggle persists to tui.toml `[conv]`.
    state.open_settings_at(SettingsTab::Appearance);
    let conv_idx = state
        .visible_settings_rows()
        .iter()
        .position(|r| r.id == "tui.conv.live_draft_preview")
        .expect("conv row");
    state.settings.selected_index = conv_idx;
    state.handle_key_event(key_press(KeyCode::Char(' '), KeyModifiers::NONE));
    assert!(!state.prefs.conv.live_draft_preview);

    // Ctrl+K command palette jumps to a setting.
    state.settings.close();
    state.handle_key_event(key_press(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert!(state.ux.palette.is_some());
    for c in "Theme".chars() {
        state.handle_key_event(key_press(KeyCode::Char(c), KeyModifiers::NONE));
    }
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(state.settings.open);

    // Restart-required keys returned by config.apply surface an explicit restart toast.
    state.on_settings_event(SettingsEvent::Done {
        soul_id: None,
        ok: "Saved runtime.action_timeout_ms".to_owned(),
        restart_required: vec!["runtime.action_timeout_ms".to_owned()],
        result: Ok(()),
    });
    let toast = state.toast.as_ref().expect("restart toast shown");
    assert!(
        toast.text.contains("restart required") && toast.text.contains("runtime.action_timeout_ms"),
        "expected restart-required toast, got: {}",
        toast.text
    );
}

#[test]
fn two_tier_primary_advanced_toggle_and_plugin_tiers_work_via_keyboard_and_mouse() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("temp dir");
    let mut state = make_state(&dir);
    assert!(
        !state.settings.show_advanced,
        "show_advanced must default to false"
    );

    // 1. Default Soul & Brain tab shows Primary soul basics and hides Advanced knobs.
    state.open_settings_at(SettingsTab::SoulBrain);
    let soul_primary: Vec<String> = state
        .visible_settings_rows()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert!(soul_primary.contains(&"soul.name".to_owned()));
    assert!(soul_primary.contains(&"soul.language".to_owned()));
    assert!(soul_primary.contains(&"soul.timezone".to_owned()));
    assert!(!soul_primary.contains(&"soul.seed".to_owned()));
    assert!(!soul_primary.contains(&"embed.dim_d".to_owned()));

    // 2. Default Model tab hides output_limit_param and usage_paths.
    state.open_settings_at(SettingsTab::Model);
    let model_primary: Vec<String> = state
        .visible_settings_rows()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert!(model_primary.contains(&"model.provider".to_owned()));
    assert!(model_primary.contains(&"model.model".to_owned()));
    assert!(model_primary.contains(&"model.daily_token_budget".to_owned()));
    assert!(!model_primary.contains(&"model.output_limit_param".to_owned()));
    assert!(!model_primary.contains(&"model.usage_paths.input_tokens".to_owned()));

    // 3. Default Runtime tab hides runtime.action_timeout_ms.
    state.open_settings_at(SettingsTab::Runtime);
    let rt_primary: Vec<String> = state
        .visible_settings_rows()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert!(!rt_primary.contains(&"runtime.action_timeout_ms".to_owned()));

    // 4. Default Plugins tab shows Production presets and hides Experimental presets.
    state.open_settings_at(SettingsTab::Plugins);
    let plg_primary: Vec<String> = state
        .visible_settings_rows()
        .into_iter()
        .map(|r| r.id)
        .collect();
    for prod in [
        "plugin.telegram",
        "plugin.whatsapp",
        "plugin.web-search",
        "plugin.workspace",
        "plugin.mcp-bridge",
    ] {
        assert!(
            plg_primary.contains(&prod.to_owned()),
            "expected Production preset {prod}"
        );
    }
    // pdf-reader merged into the workspace preset (gateway plugin_presets):
    // it must not appear as its own Production preset row any more.
    assert!(
        !plg_primary.contains(&"plugin.pdf-reader".to_owned()),
        "merged pdf-reader must not appear as its own preset"
    );
    assert!(
        !plg_primary.contains(&"plugin.cli".to_owned()),
        "merged cli must not appear as its own preset"
    );
    for exp in [
        "plugin.a2a-bridge",
        "plugin.ros2-bridge",
        "plugin.voice",
        "plugin.sim-actuator",
    ] {
        assert!(
            !plg_primary.contains(&exp.to_owned()),
            "Experimental preset {exp} must be hidden by default"
        );
    }

    // 5. Pressing 'a' toggles Show Advanced ON and reveals Experimental plugins & Advanced settings.
    state.handle_key_event(key_press(KeyCode::Char('a'), KeyModifiers::NONE));
    assert!(state.settings.show_advanced);
    let plg_adv: Vec<String> = state
        .visible_settings_rows()
        .into_iter()
        .map(|r| r.id)
        .collect();
    for exp in [
        "plugin.a2a-bridge",
        "plugin.ros2-bridge",
        "plugin.voice",
        "plugin.sim-actuator",
    ] {
        assert!(
            plg_adv.contains(&exp.to_owned()),
            "Experimental preset {exp} must appear when Show Advanced is ON"
        );
    }

    let _ = state.open_settings_at(SettingsTab::Model);
    let _ = state.switch_settings_scope(monoharness_tui::settings::SettingsScope::Global);
    let model_adv: Vec<String> = state
        .visible_settings_rows()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert!(model_adv.contains(&"embed.dim_d".to_owned()));

    state.open_settings_at(SettingsTab::SoulBrain);
    let soul_adv: Vec<String> = state
        .visible_settings_rows()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert!(soul_adv.contains(&"soul.seed".to_owned()));

    // 6. Clicking the rendered "[Show Advanced: ON (a)]" button toggles it back OFF.
    let palette = ThemePalette::for_preset_with_no_color(ThemePreset::Titanium, true);
    let mut harness = TuiTestHarness::new(104, 30);
    let mut hit = HitRegions::default();
    let mut hitmap = HitMap::default();
    harness.draw_with(|area, buf| {
        hit.clear();
        hitmap.clear();
        state.render_settings_overlay_with_hitmap(area, buf, &palette, &mut hit, &mut hitmap);
    });
    harness.assert_text_in_rect(hit.settings_area, "Show Advanced: ON");
    let mut btn_coord = None;
    for y in hit.settings_area.y..hit.settings_area.bottom() {
        for x in hit.settings_area.x..hit.settings_area.right() {
            if matches!(
                hitmap.hit_test(x, y),
                Some(monoharness_tui::core::hitmap::HitTarget::Button(id)) if id == "settings.toggle_advanced"
            ) {
                btn_coord = Some((x, y));
                break;
            }
        }
        if btn_coord.is_some() {
            break;
        }
    }
    let (bx, by) = btn_coord.expect("Show Advanced toggle button hit rect");
    let _ = state.handle_settings_mouse(mouse_click(bx, by), &hitmap);
    assert!(!state.settings.show_advanced);
    let soul_primary_again: Vec<String> = state
        .visible_settings_rows()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert!(!soul_primary_again.contains(&"soul.seed".to_owned()));
}

#[test]
fn slash_search_and_ctrl_k_palette_auto_reveal_advanced_settings_and_render_apply_badges() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("temp dir");
    let mut state = make_state(&dir);
    let palette = ThemePalette::for_preset_with_no_color(ThemePreset::Titanium, true);

    // 1. Live rows stay clean (no [Live] spam); RestartRequired rows show [Restart] + [Restart required].
    state.open_settings_row(SettingsTab::SoulBrain, "soul.language");
    let mut harness = TuiTestHarness::new(110, 32);
    let mut hit = HitRegions::default();
    harness.draw_with(|area, buf| {
        hit.clear();
        state.render_settings_overlay(area, buf, &palette, &mut hit);
    });
    assert!(!harness.rect_text(hit.settings_area).contains("[Live]"));

    state.open_settings_row(SettingsTab::Runtime, "runtime.action_timeout_ms");
    harness.draw_with(|area, buf| {
        hit.clear();
        state.render_settings_overlay(area, buf, &palette, &mut hit);
    });
    harness.assert_text_in_rect(hit.settings_area, "[Restart]");
    harness.assert_text_in_rect(hit.settings_area, "[Restart required]");
    harness.assert_text_in_rect(hit.settings_area, "[Advanced]");

    // 2. With Show Advanced OFF, pressing '/' and typing 'seed' reveals soul.seed tagged [Advanced],
    //    and Esc restores clean Primary view.
    state.settings.show_advanced = false;
    state.open_settings_at(SettingsTab::Valve);
    state.handle_key_event(key_press(KeyCode::Char('/'), KeyModifiers::NONE));
    for c in "seed".chars() {
        state.handle_key_event(key_press(KeyCode::Char(c), KeyModifiers::NONE));
    }
    let hits = state.visible_settings_rows();
    assert!(
        hits.iter().any(|r| r.id == "soul.seed"),
        "expected soul.seed in / search hits: {hits:?}"
    );
    harness.draw_with(|area, buf| {
        hit.clear();
        state.render_settings_overlay(area, buf, &palette, &mut hit);
    });
    harness.assert_text_in_rect(hit.settings_area, "soul.seed");
    harness.assert_text_in_rect(hit.settings_area, "[Advanced]");

    // Esc clears search and restores clean Primary view with show_advanced still false.
    state.handle_key_event(key_press(KeyCode::Esc, KeyModifiers::NONE));
    assert!(state.settings.open);
    assert!(state.settings.search_query.is_empty());
    assert!(!state.settings.show_advanced);
    assert!(
        !state
            .visible_settings_rows()
            .iter()
            .any(|r| r.id == "soul.seed")
    );

    // 3. With Show Advanced OFF, Ctrl+K typing 'usage_paths' and pressing Enter opens /settings
    //    directly on that Advanced row with show_advanced auto-revealed.
    state.settings.close();
    state.settings.show_advanced = false;
    state.handle_key_event(key_press(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert!(state.ux.palette.is_some());
    for c in "usage_paths".chars() {
        state.handle_key_event(key_press(KeyCode::Char(c), KeyModifiers::NONE));
    }
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(state.settings.open);
    assert!(
        state.settings.show_advanced,
        "Ctrl+K jump to Advanced setting must auto-reveal Advanced"
    );
    assert_eq!(state.settings.tab, SettingsTab::Model);
    let sel_row = &state.visible_settings_rows()[state.settings.selected_index];
    assert!(
        sel_row.id.starts_with("model.usage_paths."),
        "unexpected selected row: {}",
        sel_row.id
    );
}

#[test]
fn typed_editors_and_dynamic_schema_descriptor_work_without_hand_coded_rows() {
    use monoharness_gateway::{ApplyMode, SettingDescriptor, SettingKind, SettingTier};
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("temp dir");
    let mut state = make_state(&dir);

    // 1. Dynamically registered schema descriptor auto-appears in /settings with its typed editor.
    state.config_schema.settings.push(SettingDescriptor {
        key: "soul.dynamic_flag".to_owned(),
        label: "Dynamic Flag".to_owned(),
        description: "Auto-discovered flag from config.schema.".to_owned(),
        section: "soul".to_owned(),
        subsection: "Soul Identity".to_owned(),
        kind: SettingKind::Bool,
        tier: SettingTier::Primary,
        apply_mode: ApplyMode::Live,
        default_value: Some(json!(true)),
        optional: false,
        managed_by_view: None,
        security_sensitive: false,
    });
    state.open_settings_at(SettingsTab::SoulBrain);
    let dyn_row = state
        .visible_settings_rows()
        .into_iter()
        .find(|r| r.id == "soul.dynamic_flag")
        .expect("dynamic schema descriptor must auto-appear");
    assert_eq!(dyn_row.label, "Dynamic Flag (soul.dynamic_flag)");
    assert_eq!(
        dyn_row.description,
        "Auto-discovered flag from config.schema."
    );
    assert_eq!(dyn_row.apply_mode, Some(ApplyMode::Live));

    // 2. Masked Secret with Ctrl+R reveal toggles mask state on schema-backed Secret descriptor.
    state.open_settings_row(SettingsTab::Providers, "embed_api_key");
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        state
            .settings
            .editing
            .as_ref()
            .expect("secret editor")
            .masked
    );
    state.handle_key_event(key_press(KeyCode::Char('r'), KeyModifiers::CONTROL));
    assert!(
        !state
            .settings
            .editing
            .as_ref()
            .expect("secret editor")
            .masked
    );
    state.handle_key_event(key_press(KeyCode::Esc, KeyModifiers::NONE));

    // 3. Number range check rejects out-of-range value cleanly.
    state.open_settings_row(SettingsTab::Runtime, "runtime.hook_timeout_ms");
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    let edit = state.settings.editing.as_mut().expect("number editor");
    edit.buffer = "999999".to_owned();
    edit.input.set_value("999999");
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|t| t.is_error && t.text.contains("1..=60000")),
        "expected range error toast, got: {:?}",
        state.toast
    );

    // 4. List reorder works via ItemEditor on schema-backed List setting (embed.args).
    state.open_settings_row(SettingsTab::SoulBrain, "embed.args");
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        state.settings.items.is_some(),
        "expected list ItemEditor for embed.args"
    );
    state.handle_key_event(key_press(KeyCode::Esc, KeyModifiers::NONE));

    // 5. Guided plugin install uses unified Gateway build_hint when binary is missing.
    state
        .config_schema
        .plugin_presets
        .push(monoharness_gateway::PluginPreset {
            id: "missing-test-plugin".to_owned(),
            display_name: "Missing Test".to_owned(),
            description: "Test preset".to_owned(),
            kind: monoharness_gateway::PluginKind::Capability,
            tier: monoharness_gateway::PluginTier::Production,
            binary: "definitely-nonexistent-monoharness-bin".to_owned(),
            default_args: Vec::new(),
            dependencies: Vec::new(),
            optional_dependencies: Vec::new(),
            secret_hints: Vec::new(),
            needs_pairing: false,
            build_hint: "cargo build -p missing-test-plugin".to_owned(),
        });
    state.refresh_plugins_from_config();
    state.open_settings_row(SettingsTab::Plugins, "plugin.missing-test-plugin");
    state.handle_key_event(key_press(KeyCode::Char('i'), KeyModifiers::NONE));
    let flow = state
        .settings
        .install
        .as_ref()
        .expect("install flow opened");
    assert!(flow.command.is_none());
    assert!(flow.hint.contains("cargo build -p missing-test-plugin"));
    state.handle_key_event(key_press(KeyCode::Esc, KeyModifiers::NONE));

    // Confirmed remove asks before removing.
    state.handle_key_event(key_press(KeyCode::Char('d'), KeyModifiers::NONE));
    assert!(
        state.settings.confirm.is_some(),
        "remove must ask confirmation first"
    );
    state.handle_key_event(key_press(KeyCode::Char('n'), KeyModifiers::NONE));
    assert!(state.settings.confirm.is_none());
}

#[test]
fn offline_gateway_locks_runtime_tabs_and_keeps_appearance_and_providers_editable() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("temp dir");
    let mut state = make_state(&dir);
    state.gateway_offline = true;
    let palette = ThemePalette::for_preset_with_no_color(ThemePreset::Terminal, true);
    let mut harness = TuiTestHarness::new(110, 32);
    let mut hit = HitRegions::default();

    // 1. Appearance tab remains editable offline (no offline lock banner).
    state.open_settings_row(SettingsTab::Appearance, "tui.mouse_support");
    harness.draw_with(|area, buf| {
        hit.clear();
        state.render_settings_overlay(area, buf, &palette, &mut hit);
    });
    assert!(
        !harness
            .rect_text(hit.settings_area)
            .contains("Gateway offline (read-only)")
    );
    let before_mouse = state.prefs.mouse_support;
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert_ne!(state.prefs.mouse_support, before_mouse);

    // 2. Providers tab remains editable offline and opens Setup Wizard cleanly.
    state.open_settings_row(SettingsTab::Providers, "provider.setup_wizard");
    harness.draw_with(|area, buf| {
        hit.clear();
        state.render_settings_overlay(area, buf, &palette, &mut hit);
    });
    assert!(
        !harness
            .rect_text(hit.settings_area)
            .contains("Gateway offline (read-only)")
    );
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        state.wizard.is_some(),
        "Setup Wizard must open from offline Providers tab"
    );
    state.wizard = None;

    // 3. Gateway-runtime tabs render the offline banner and block edits with a calm non-error toast.
    for (tab, row_id) in [
        (SettingsTab::SoulBrain, "soul.language"),
        (SettingsTab::Model, "model.model"),
        (SettingsTab::Valve, "valve.mode"),
    ] {
        state.toast = None;
        state.open_settings_row(tab, row_id);
        harness.draw_with(|area, buf| {
            hit.clear();
            state.render_settings_overlay(area, buf, &palette, &mut hit);
        });
        harness.assert_text_in_rect(hit.settings_area, "Gateway offline (read-only)");
        state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
        assert!(
            state.settings.editing.is_none(),
            "{row_id} must stay locked offline"
        );
        assert!(
            state.settings.selector.is_none(),
            "{row_id} selector must stay locked offline"
        );
        let toast = state.toast.as_ref().expect("calm offline notice toast");
        assert!(
            !toast.is_error,
            "offline lock toast must not be an error: {toast:?}"
        );
        assert!(toast.text.contains("Gateway offline"), "{toast:?}");
    }

    // 4. Config error unlocks runtime tabs so malformed monoharness.toml can still be repaired.
    state.set_config_error("bad value".to_owned(), Some("soul.language".to_owned()));
    assert!(!state.is_runtime_settings_locked());
    state.open_settings_row(SettingsTab::SoulBrain, "soul.language");
    harness.draw_with(|area, buf| {
        hit.clear();
        state.render_settings_overlay(area, buf, &palette, &mut hit);
    });
    assert!(
        !harness
            .rect_text(hit.settings_area)
            .contains("Gateway offline (read-only)")
    );
}
