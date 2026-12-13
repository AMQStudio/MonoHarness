//! Contract tests for `HitMap` z-order & exact cell bounds, widget hit recording
//! (`Tab`, `ListRow`, `FooterChip`, `Scrollbar`, `Backdrop`), horizontal scroll drift
//! filtering, and deterministic scrollbar click/drag offset projection.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use monoharness_gateway::{GatewayConfig, LogEntry, ResolvedPaths, RunLogLevel};
use monoharness_protocol::ActorId;
use monoharness_tui::catalog_ui::{ModelRow, ModelsEntry, ProviderRow, Screen};
use monoharness_tui::core::hitmap::{HitMap, HitTarget, ScrollId};
use monoharness_tui::core::overlay::OverlayId;
use monoharness_tui::core::theme::{ChromeGlyphs, ThemePalette, ThemePreset};
use monoharness_tui::core::viewport::{
    clamp_scroll_offset, is_horizontal_scroll, max_scroll_offset, offset_from_scrollbar_y,
    scroll_offset_for_row, scrollbar_thumb_range,
};
use monoharness_tui::widgets::hub_frame::{
    FooterChip, FooterMode, HubFrameConfig, compute_hub_areas, render_hub_frame,
};
use monoharness_tui::widgets::menu_list::{
    MenuItem, MenuRenderConfig, MenuSelection, render_menu_list,
};
use monoharness_tui::widgets::scrollbar::render_vertical_scrollbar;
use monoharness_tui::widgets::tab_bar::{TabBar, TabItem};
use monoharness_tui::{
    ChatTimelineItem, HitRegions, IconMode, LocalChatStore, MotionMode, SecretsUiSummary,
    SidebarMode, TuiAppState, TuiEffects, TuiPreferences, render_to_buffer,
};
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use tempfile::TempDir;
use unicode_width::UnicodeWidthStr;

use crate::common::{
    TuiTestHarness, key_press, mouse_click, mouse_drag, mouse_scroll_down, mouse_scroll_left,
    mouse_scroll_up,
};

#[test]
fn hitmap_z_order_empty_rects_and_exact_cell_bounds() {
    let mut hitmap = HitMap::default();
    hitmap.record(Rect::new(0, 0, 10, 5), HitTarget::Backdrop(OverlayId::Help));
    hitmap.record(Rect::new(2, 1, 4, 2), HitTarget::Tab(1));

    // Empty-width and empty-height rects must never shadow recorded geometry.
    hitmap.record(Rect::new(3, 1, 0, 2), HitTarget::Tab(9));
    hitmap.record(Rect::new(3, 1, 2, 0), HitTarget::Tab(9));

    // Last recorded non-empty rect wins inside exact half-open bounds [x..x+w, y..y+h).
    assert_eq!(hitmap.hit_test(2, 1), Some(&HitTarget::Tab(1)));
    assert_eq!(hitmap.hit_test(5, 2), Some(&HitTarget::Tab(1)));

    // One cell past right/bottom edges falls back to the underlying Backdrop.
    assert_eq!(
        hitmap.hit_test(6, 2),
        Some(&HitTarget::Backdrop(OverlayId::Help))
    );
    assert_eq!(
        hitmap.hit_test(5, 3),
        Some(&HitTarget::Backdrop(OverlayId::Help))
    );

    // Outside all recorded rects returns None.
    assert_eq!(hitmap.hit_test(10, 0), None);
    assert_eq!(hitmap.hit_test(0, 5), None);
}

#[test]
fn rendered_hub_frame_tab_bar_menu_list_and_scrollbar_record_accurate_hit_rects() {
    let palette = ThemePalette::for_preset_with_no_color(ThemePreset::Titanium, true);
    let glyphs = ChromeGlyphs::for_mode(IconMode::Symbols);
    assert_eq!(UnicodeWidthStr::width(glyphs.pointer), 1);

    let mut harness = TuiTestHarness::new(80, 24);
    let mut hitmap = HitMap::default();

    let tabs = vec![
        TabItem {
            label: "Roles".to_owned(),
            short_label: "Roles".to_owned(),
            enabled: true,
            badge: None,
        },
        TabItem {
            label: "Actors".to_owned(),
            short_label: "Actors".to_owned(),
            enabled: true,
            badge: None,
        },
    ];
    let tab_bar = TabBar::new(tabs);
    let chips = vec![
        FooterChip {
            label: "Toggle".to_owned(),
            active: true,
            danger: false,
            enabled: true,
        },
        FooterChip {
            label: "Close".to_owned(),
            active: false,
            danger: false,
            enabled: true,
        },
    ];
    let config = HubFrameConfig {
        overlay_id: OverlayId::Settings,
        title: "Access Control".to_owned(),
        max_width: 72,
        max_height: 20,
        width_pct: 90,
        height_pct: 85,
        tab_bar: Some(&tab_bar),
        rail_width: 24,
        inspector_height: 0,
    };
    let items: Vec<MenuItem<String>> = (0..20)
        .map(|i| MenuItem {
            key: format!("role_{i}"),
            label: format!("Role {i}"),
            secondary: None,
            selectable: true,
            data: format!("role_{i}"),
        })
        .collect();
    let mut selection = MenuSelection::new(items);
    let list_cfg = MenuRenderConfig {
        scroll_id: ScrollId::RbacRail,
        show_pointer: true,
        secondary_right_aligned: false,
    };

    let areas = compute_hub_areas(harness.area(), &config);
    let rail_area = areas.rail.expect("rail present at 80x24");
    let tab_area = areas.tab_bar.expect("tab bar present at 80x24");

    harness.draw_with(|screen, buf| {
        hitmap.clear();
        let frame_areas = render_hub_frame(
            screen,
            buf,
            &config,
            FooterMode::Chips(&chips),
            &palette,
            &mut hitmap,
        );
        let frame_rail = frame_areas.rail.expect("rail area");
        render_menu_list(
            frame_rail,
            buf,
            &mut selection,
            &palette,
            &mut hitmap,
            list_cfg,
        );
    });

    // Backdrop outside the modal hits Backdrop.
    assert_eq!(
        hitmap.hit_test(0, 0),
        Some(&HitTarget::Backdrop(OverlayId::Settings))
    );

    // At least Tab(0) and Tab(1) exist on the tab row, and the rendered text contains "Roles"/"Actors".
    let mut found_tab0 = false;
    let mut found_tab1 = false;
    for col in tab_area.x..tab_area.right() {
        match hitmap.hit_test(col, tab_area.y) {
            Some(HitTarget::Tab(0)) => found_tab0 = true,
            Some(HitTarget::Tab(1)) => found_tab1 = true,
            _ => {}
        }
    }
    assert!(
        found_tab0 && found_tab1,
        "expected Tab(0) and Tab(1) hits in {tab_area:?}"
    );
    harness.assert_text_in_rect(tab_area, "Roles");
    harness.assert_text_in_rect(tab_area, "Actors");

    // FooterChip hits exist on the footer row matching rendered chip labels.
    let mut found_chip0 = false;
    let mut found_chip1 = false;
    for col in areas.footer.x..areas.footer.right() {
        match hitmap.hit_test(col, areas.footer.y) {
            Some(HitTarget::FooterChip(0)) => found_chip0 = true,
            Some(HitTarget::FooterChip(1)) => found_chip1 = true,
            _ => {}
        }
    }
    assert!(
        found_chip0 && found_chip1,
        "expected FooterChip(0) and FooterChip(1) hits in {:?}",
        areas.footer
    );
    harness.assert_text_in_rect(areas.footer, "Toggle");
    harness.assert_text_in_rect(areas.footer, "Close");

    // MenuList rows and vertical scrollbar hit rects match rendered buffer coordinates.
    let mut found_row0 = false;
    let mut found_scrollbar = false;
    for row in rail_area.y..rail_area.bottom() {
        for col in rail_area.x..rail_area.right() {
            match hitmap.hit_test(col, row) {
                Some(HitTarget::ListRow(0)) => found_row0 = true,
                Some(HitTarget::Scrollbar {
                    id: ScrollId::RbacRail,
                    ..
                }) => found_scrollbar = true,
                _ => {}
            }
        }
    }
    assert!(found_row0, "expected ListRow(0) hit in {rail_area:?}");
    assert!(found_scrollbar, "expected Scrollbar hit in {rail_area:?}");
    harness.assert_text_in_rect(rail_area, "Role 0");
}

#[test]
fn horizontal_scroll_drift_is_filtered_from_vertical_scroll() {
    assert!(is_horizontal_scroll(MouseEventKind::ScrollLeft));
    assert!(is_horizontal_scroll(MouseEventKind::ScrollRight));
    assert!(!is_horizontal_scroll(MouseEventKind::ScrollUp));
    assert!(!is_horizontal_scroll(MouseEventKind::ScrollDown));

    let left_ev = mouse_scroll_left(10, 5);
    let up_ev = mouse_scroll_up(10, 5);
    let down_ev = mouse_scroll_down(10, 5);

    let mut scroll_offset = 12usize;
    let max_offset = max_scroll_offset(40, 10);
    for ev in [left_ev, up_ev, down_ev] {
        if is_horizontal_scroll(ev.kind) {
            continue;
        }
        match ev.kind {
            MouseEventKind::ScrollUp => {
                scroll_offset = clamp_scroll_offset(scroll_offset.saturating_sub(1), 40, 10);
            }
            MouseEventKind::ScrollDown => {
                scroll_offset = clamp_scroll_offset(scroll_offset + 1, 40, 10);
            }
            _ => {}
        }
    }
    // Left scroll was ignored; Up (-1) then Down (+1) leaves offset unchanged and bounded.
    assert_eq!(scroll_offset, 12);
    assert!(scroll_offset <= max_offset);
}

#[test]
fn scrollbar_click_and_drag_project_deterministically_across_scroll_range() {
    let total = 50usize;
    let visible = 10usize;
    let track_y = 2u16;
    let track_height = 10u16;
    let max_offset = max_scroll_offset(total, visible);
    assert_eq!(max_offset, 40);

    // Top click maps to 0; bottom click maps to max_offset.
    let top_click = mouse_click(20, track_y);
    let bottom_click = mouse_click(20, track_y + track_height - 1);
    assert_eq!(
        offset_from_scrollbar_y(track_y, track_height, top_click.row, total, visible),
        0
    );
    assert_eq!(
        offset_from_scrollbar_y(track_y, track_height, bottom_click.row, total, visible),
        max_offset
    );

    // Middle click lands strictly inside (0, max_offset).
    let mid_click = mouse_click(20, track_y + track_height / 2);
    let mid_offset = offset_from_scrollbar_y(track_y, track_height, mid_click.row, total, visible);
    assert!(
        mid_offset > 0 && mid_offset < max_offset,
        "mid_offset={mid_offset}"
    );

    // Drag across every row in the track produces a monotonically non-decreasing projection.
    let mut prev = 0usize;
    for y in track_y..track_y + track_height {
        let drag_ev = mouse_drag(20, y);
        let projected = offset_from_scrollbar_y(track_y, track_height, drag_ev.row, total, visible);
        assert!(projected >= prev && projected <= max_offset);
        prev = projected;
    }
    assert_eq!(prev, max_offset);

    // Thumb range and row-scroll helpers stay within track/scroll bounds, and widget renders cleanly.
    let (thumb_start, thumb_len) =
        scrollbar_thumb_range(total, visible, mid_offset, track_height).expect("thumb range");
    assert!(thumb_len >= 1 && thumb_start + thumb_len <= track_height);
    assert_eq!(scroll_offset_for_row(49, 0, visible, total), max_offset);

    let palette = ThemePalette::for_preset_with_no_color(ThemePreset::Titanium, true);
    let mut harness = TuiTestHarness::new(10, 14);
    let mut hitmap = HitMap::default();
    let track_rect = Rect::new(9, track_y, 1, track_height);
    harness.draw_with(|_area, buf| {
        hitmap.clear();
        render_vertical_scrollbar(
            buf,
            track_rect,
            ScrollId::Palette,
            total,
            visible,
            mid_offset,
            &mut hitmap,
            Style::default().fg(palette.separator).bg(palette.modal_bg),
            Style::default().fg(palette.accent).bg(palette.modal_bg),
        );
    });
    assert_eq!(
        hitmap.hit_test(9, track_y + 1),
        Some(&HitTarget::Scrollbar {
            id: ScrollId::Palette,
            track: track_rect,
            total_rows: total,
            viewport_rows: visible,
        })
    );
}

fn make_app_state(dir: &TempDir) -> TuiAppState {
    let cfg_dir = dir.path().join("config");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&cfg_dir).expect("cfg dir");
    std::fs::create_dir_all(&data_dir).expect("data dir");
    let paths = ResolvedPaths {
        config_path: cfg_dir.join("monoharness.toml"),
        secrets_path: cfg_dir.join("secrets.toml"),
        data_dir,
    };
    TuiAppState::new(
        paths,
        GatewayConfig::default(),
        TuiPreferences::default(),
        LocalChatStore::default(),
        SecretsUiSummary::default(),
        ActorId::new("per_owner"),
    )
}

fn find_scrollbar(hit: &HitRegions, target_id: ScrollId, area: Rect) -> (Rect, usize, usize) {
    for row in area.y..area.bottom() {
        for col in area.x..area.right() {
            if let Some((id, track, total, visible)) = hit.hitmap.scrollbar_at(col, row)
                && id == target_id
            {
                return (track, total, visible);
            }
        }
    }
    panic!("expected scrollbar {target_id:?} in {area:?}");
}

fn find_first_target(hit: &HitRegions, target: HitTarget, area: Rect) -> (u16, u16) {
    for row in area.y..area.bottom() {
        for col in area.x..area.right() {
            if hit.hitmap.hit_test(col, row) == Some(&target) {
                return (col, row);
            }
        }
    }
    panic!("expected {target:?} in {area:?}");
}

#[test]
fn help_overlay_wheel_clamps_selection_and_updates_offset() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let mut state = make_app_state(&dir);
    state.open_help();

    // Small height so Help entries exceed the visible viewport and require scrolling `off`.
    let viewport = Rect::new(0, 0, 80, 14);
    let mut harness = TuiTestHarness::new(80, 14);
    let mut effects = TuiEffects::new();
    let mut hit = HitRegions::default();
    harness.draw_with(|area, buf| {
        render_to_buffer(area, buf, &state, &mut effects, &mut hit, 16);
    });

    for _ in 0..8 {
        state.handle_mouse_event(mouse_scroll_down(40, 6), &hit, viewport);
    }
    let h = state.ux.help.as_ref().expect("help open");
    assert!(h.sel > 0);
    assert!(
        h.off > 0,
        "help scroll offset must advance on wheel down: {h:?}"
    );
    let max_sel = h.sel;
    // Further wheel down clamps instead of overflowing past entries length.
    for _ in 0..20 {
        state.handle_mouse_event(mouse_scroll_down(40, 6), &hit, viewport);
    }
    assert_eq!(state.ux.help.as_ref().expect("help").sel, max_sel);
}

#[test]
fn clicking_composer_never_starts_chat_drag_selection() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let mut state = make_app_state(&dir);
    let active_id = state.chats.active_chat_id.clone();
    state.push_timeline_item(
        &active_id,
        ChatTimelineItem::UserMessage {
            sender: "me".to_owned(),
            text: "Hello chat feed".to_owned(),
            timestamp_ms: 1,
            is_group: false,
        },
    );

    let viewport = Rect::new(0, 0, 80, 24);
    let mut harness = TuiTestHarness::new(80, 24);
    let mut effects = TuiEffects::new();
    let mut hit = HitRegions::default();
    harness.draw_with(|area, buf| {
        render_to_buffer(area, buf, &state, &mut effects, &mut hit, 16);
    });

    let (comp_x, comp_y) = find_first_target(&hit, HitTarget::Composer, viewport);
    assert!(comp_y >= hit.chat_area.bottom());

    state.handle_mouse_event(mouse_click(comp_x, comp_y), &hit, viewport);
    assert!(
        state.selection.is_none(),
        "clicking composer must never start chat selection"
    );
    state.handle_mouse_event(mouse_drag(comp_x + 4, comp_y), &hit, viewport);
    assert!(state.selection.is_none());
}

#[test]
fn model_picker_and_log_support_row_click_wheel_and_scrollbar_drag() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let mut state = make_app_state(&dir);
    let viewport = Rect::new(0, 0, 80, 20);
    let mut harness = TuiTestHarness::new(80, 20);
    let mut effects = TuiEffects::new();
    let mut hit = HitRegions::default();

    // 1. /model picker row click + wheel + scrollbar drag
    state.catalog.providers = vec![ProviderRow {
        id: "openai".to_owned(),
        label: "OpenAI".to_owned(),
        keyless: false,
        key_set: true,
        key_source: Some("secrets".to_owned()),
        discovery: true,
        logged_in: true,
        custom: false,
        base_url: None,
        enabled: true,
    }];
    state.catalog.providers_loaded = true;
    state.catalog.models.insert(
        "openai".to_owned(),
        ModelsEntry {
            models: (0..40)
                .map(|i| ModelRow {
                    id: format!("gpt-model-{i:02}"),
                    display_name: None,
                    context_length: Some(128_000),
                    price_in_per_mtok: None,
                    price_out_per_mtok: None,
                    supported_efforts: None,
                    supports_reasoning: None,
                })
                .collect(),
            ..ModelsEntry::default()
        },
    );
    let _ = state
        .catalog
        .open_picker(Some("openai".to_owned()), "gpt-model-00".to_owned());
    harness.draw_with(|area, buf| {
        render_to_buffer(area, buf, &state, &mut effects, &mut hit, 16);
    });

    // Click row 2 in model list
    let (rx, ry) = find_first_target(&hit, HitTarget::ListRow(2), viewport);
    state.handle_mouse_event(mouse_click(rx, ry), &hit, viewport);
    assert_eq!(state.catalog.picker.model_sel, 2);

    // Wheel down moves selection
    state.handle_mouse_event(mouse_scroll_down(rx, ry), &hit, viewport);
    assert_eq!(state.catalog.picker.model_sel, 5);

    // Scrollbar drag jumps to bottom
    let (sb_track, _, _) = find_scrollbar(&hit, ScrollId::CatalogList, viewport);
    state.handle_mouse_event(mouse_click(sb_track.x, sb_track.y), &hit, viewport);
    state.handle_mouse_event(
        mouse_drag(sb_track.x, sb_track.bottom() - 1),
        &hit,
        viewport,
    );
    assert!(state.catalog.picker.model_off > 10);
    state.catalog.screen = Screen::Closed;

    // 2. /log row click + wheel + scrollbar drag
    for i in 0..40 {
        state.log.push(LogEntry {
            ts_ms: 1_000 + i,
            level: RunLogLevel::Info,
            source: "gateway".to_owned(),
            message: format!("event line {i:02}"),
        });
    }
    state.log.open();
    harness.draw_with(|area, buf| {
        render_to_buffer(area, buf, &state, &mut effects, &mut hit, 16);
    });

    // Click a visible log row -> pauses follow and selects that row
    let first_row = state.log.effective_offset(40, hit.log_visible) + 1;
    let (lx, ly) = find_first_target(&hit, HitTarget::ListRow(first_row), viewport);
    state.handle_mouse_event(mouse_click(lx, ly), &hit, viewport);
    assert!(!state.log.follow);
    assert_eq!(state.log.selected, first_row);

    // Wheel up scrolls back
    let before_off = state.log.offset;
    state.handle_mouse_event(mouse_scroll_up(lx, ly), &hit, viewport);
    assert!(state.log.offset < before_off);

    // Scrollbar click + drag to top (0)
    let (log_sb, _, _) = find_scrollbar(&hit, ScrollId::Log, viewport);
    state.handle_mouse_event(mouse_click(log_sb.x, log_sb.bottom() - 1), &hit, viewport);
    state.handle_mouse_event(mouse_drag(log_sb.x, log_sb.y), &hit, viewport);
    assert_eq!(state.log.offset, 0);
}

#[test]
fn horizontal_scroll_is_ignored_by_tui_app_state() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let mut state = make_app_state(&dir);
    state.chat_scroll = 9;
    state.auto_scroll = false;

    let viewport = Rect::new(0, 0, 80, 24);
    let hit = HitRegions::default();
    let acts = state.handle_mouse_event(mouse_scroll_left(30, 10), &hit, viewport);
    assert!(acts.is_empty());
    assert_eq!(state.chat_scroll, 9);
    assert!(!state.auto_scroll);
}

fn mouse_moved(col: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Moved,
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn render_sidebar_probe(state: &TuiAppState) -> (String, HitRegions) {
    let mut harness = TuiTestHarness::new(120, 24);
    let mut effects = TuiEffects::new();
    let mut hit = HitRegions::default();
    harness.draw_with(|area, buf| {
        render_to_buffer(area, buf, state, &mut effects, &mut hit, 16);
    });
    (harness.buffer_text(), hit)
}

#[test]
fn ctrl_left_toggles_sidebar_and_preserves_composer() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let mut state = make_app_state(&dir);
    state.prefs.motion = MotionMode::Off;
    for ch in "draft text".chars() {
        state.handle_key_event(key_press(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    let cursor_before = state.composer.cursor;
    assert!(!state.sidebar_visible(120));

    state.handle_key_event(KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL));
    assert!(
        state.sidebar_visible(120),
        "Ctrl+Left opens the pinned sidebar"
    );
    assert_eq!(state.composer.text, "draft text");
    assert_eq!(state.composer.cursor, cursor_before);
    let (shown, _) = render_sidebar_probe(&state);
    assert!(shown.contains("(none installed)"), "{shown}");

    state.handle_key_event(KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL));
    assert!(!state.sidebar_visible(120), "Ctrl+Left again hides it");
    let (hidden, _) = render_sidebar_probe(&state);
    assert!(!hidden.contains("(none installed)"), "{hidden}");

    // Plain Left still moves the composer cursor.
    state.handle_key_event(key_press(KeyCode::Left, KeyModifiers::NONE));
    assert_eq!(state.composer.cursor, cursor_before - 1);
}

#[test]
fn edge_hover_reveals_overlay_then_hides_without_stealing_focus() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let mut state = make_app_state(&dir);
    state.prefs.motion = MotionMode::Off;
    for ch in "keep me".chars() {
        state.handle_key_event(key_press(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    let viewport = Rect::new(0, 0, 120, 24);
    let (before, hit) = render_sidebar_probe(&state);
    assert!(!before.contains("(none installed)"), "{before}");

    state.handle_mouse_event(mouse_moved(1, 5), &hit, viewport);
    assert!(state.sidebar_hover, "edge pointer reveals hover sidebar");
    let (during, hit_during) = render_sidebar_probe(&state);
    assert!(during.contains("(none installed)"), "{during}");
    assert!(
        !during.contains("(none installed)offline"),
        "hover sidebar must clear underlying glyphs, not bleed through: {during}"
    );
    assert!(
        during.contains("drop a file"),
        "main pane stays visible beside overlay: {during}"
    );
    assert_eq!(
        hit_during.chat_area.width, 90,
        "hover pushes like the pinned toggle (120 - 30 sidebar)"
    );
    assert_eq!(state.composer.text, "keep me");

    state.handle_mouse_event(mouse_moved(80, 5), &hit_during, viewport);
    assert!(!state.sidebar_hover, "moving away hides hover sidebar");
    let (after, _) = render_sidebar_probe(&state);
    assert!(!after.contains("(none installed)"), "{after}");
    assert_eq!(state.composer.text, "keep me");
    state.handle_key_event(key_press(KeyCode::Char('!'), KeyModifiers::NONE));
    assert_eq!(state.composer.text, "keep me!");
}

#[test]
fn edge_hover_is_suppressed_under_modal_overlay() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let mut state = make_app_state(&dir);
    state.prefs.motion = MotionMode::Off;
    state.open_help();
    let viewport = Rect::new(0, 0, 120, 24);
    let (_, hit) = render_sidebar_probe(&state);
    state.handle_mouse_event(mouse_moved(0, 5), &hit, viewport);
    assert!(!state.sidebar_hover);
    let layout = monoharness_tui::sidebar_anim::compute_layout(&state, 120);
    assert_eq!(layout, monoharness_tui::sidebar_anim::SidebarLayout::Hidden);
}

#[test]
fn terminal_colors_override_only_terminal_preset() {
    use monoharness_tui::terminal_theme::TerminalColors;
    let queried = TerminalColors {
        foreground: Some(Color::Rgb(10, 20, 30)),
        background: Some(Color::Rgb(250, 249, 246)),
    };
    let palette = monoharness_tui::theme::ThemePalette::for_preset_with_terminal_and_no_color(
        monoharness_tui::theme::ThemePreset::Terminal,
        Some(queried),
        false,
    );
    assert_eq!(palette.bg, Color::Rgb(250, 249, 246));
    assert_eq!(palette.fg, Color::Rgb(10, 20, 30));
    assert_eq!(
        palette.dim,
        Color::DarkGray,
        "light terminal bg keeps dim readable"
    );
    assert_eq!(palette.accent, Color::White, "non fg/bg tokens stay ANSI");

    let dark = monoharness_tui::theme::ThemePalette::for_preset_with_terminal_and_no_color(
        monoharness_tui::theme::ThemePreset::MonoDark,
        Some(queried),
        false,
    );
    assert_ne!(
        dark.bg,
        Color::Rgb(250, 249, 246),
        "named presets ignore queried colors"
    );
}

fn mouse_down_right(col: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Right),
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn two_chat_state(dir: &TempDir) -> (TuiAppState, String, String) {
    let mut state = make_app_state(dir);
    state.prefs.motion = MotionMode::Off;
    state.prefs.sidebar = SidebarMode::Open;
    let first_id = state.chats.active_chat_id.clone();
    let second_id = state.chats.create_chat(Some("Second chat")).id.clone();
    state.chats.active_chat_id = first_id.clone();
    (state, first_id, second_id)
}

fn sidebar_row(hit: &HitRegions, chat_id: &str) -> Rect {
    hit.sidebar_chats
        .iter()
        .find(|(_, id)| id == chat_id)
        .map(|(rect, _)| *rect)
        .expect("chat row recorded in hit regions")
}

#[test]
fn right_click_chat_row_opens_clamped_menu() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, _first_id, second_id) = two_chat_state(&dir);
    let viewport = Rect::new(0, 0, 120, 24);
    let (_, hit) = render_sidebar_probe(&state);
    let row = sidebar_row(&hit, &second_id);

    state.handle_mouse_event(mouse_down_right(row.x + 2, row.y), &hit, viewport);
    let menu = state
        .context_menu
        .as_ref()
        .expect("menu opens on right-click");
    assert_eq!(menu.chat_id, second_id);
    assert_eq!(menu.selected, 0);
    let rect = monoharness_tui::context_menu::menu_rect(menu, viewport);
    assert!(rect.right() <= viewport.right() && rect.bottom() <= viewport.bottom());
    let (text, _) = render_sidebar_probe(&state);
    assert!(
        text.contains("Export Conversation")
            && text.contains("Fork")
            && text.contains("Rename")
            && text.contains("Copy Conversation")
            && text.contains("Delete chat"),
        "{text}"
    );
    assert!(
        text.contains("Second chat") && text.contains("Enter select"),
        "boxed title + footer hint: {text}"
    );

    // Pure geometry: anchor in the extreme bottom-right corner still clamps fully inside.
    let corner = monoharness_tui::context_menu::ChatContextMenu::new(
        second_id.clone(),
        "A very long chat title for width".to_owned(),
        119,
        23,
    );
    let corner_rect = monoharness_tui::context_menu::menu_rect(&corner, viewport);
    assert_eq!(corner_rect.right(), 120);
    assert_eq!(corner_rect.bottom(), 24);
    assert!(
        corner_rect.x < 119 && corner_rect.y < 23,
        "flipped inside: {corner_rect:?}"
    );
}

#[test]
fn context_menu_outside_click_and_esc_dismiss_without_side_effects() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, first_id, second_id) = two_chat_state(&dir);
    let viewport = Rect::new(0, 0, 120, 24);
    let (_, hit) = render_sidebar_probe(&state);
    let row = sidebar_row(&hit, &second_id);
    let chat_count = state.chats.chats.len();

    state.handle_mouse_event(mouse_down_right(row.x + 2, row.y), &hit, viewport);
    assert!(state.context_menu.is_some());
    state.handle_mouse_event(mouse_click(110, 5), &hit, viewport);
    assert!(state.context_menu.is_none(), "outside click dismisses");
    assert_eq!(state.chats.chats.len(), chat_count);
    assert_eq!(state.chats.active_chat_id, first_id);

    state.handle_mouse_event(mouse_down_right(row.x + 2, row.y), &hit, viewport);
    assert!(state.context_menu.is_some());
    state.handle_key_event(key_press(KeyCode::Esc, KeyModifiers::NONE));
    assert!(state.context_menu.is_none(), "Esc dismisses");
    assert_eq!(state.chats.chats.len(), chat_count);
}

#[test]
fn context_menu_delete_cancel_deletes_nothing() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, _first_id, second_id) = two_chat_state(&dir);
    let viewport = Rect::new(0, 0, 120, 24);
    let (_, hit) = render_sidebar_probe(&state);
    let row = sidebar_row(&hit, &second_id);

    state.handle_mouse_event(mouse_down_right(row.x + 2, row.y), &hit, viewport);
    for _ in 0..4 {
        state.handle_key_event(key_press(KeyCode::Down, KeyModifiers::NONE));
    }
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    let menu = state.context_menu.as_ref().expect("confirm step opens");
    assert_eq!(
        menu.mode,
        monoharness_tui::context_menu::ContextMenuMode::ConfirmDelete
    );
    assert_eq!(
        menu.selected, 1,
        "Cancel is preselected so stray Enter cannot delete"
    );
    let (text, _) = render_sidebar_probe(&state);
    assert!(text.contains("Delete \"Second chat\"?"), "{text}");

    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(state.context_menu.is_none());
    assert!(
        state.chats.chats.iter().any(|c| c.id == second_id),
        "cancel leaves chat intact"
    );
}

#[test]
fn context_menu_confirm_delete_removes_chat_via_existing_flow() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, first_id, second_id) = two_chat_state(&dir);
    let viewport = Rect::new(0, 0, 120, 24);
    let (_, hit) = render_sidebar_probe(&state);
    let row = sidebar_row(&hit, &second_id);
    let chat_count = state.chats.chats.len();

    state.handle_mouse_event(mouse_down_right(row.x + 2, row.y), &hit, viewport);
    for _ in 0..4 {
        state.handle_key_event(key_press(KeyCode::Down, KeyModifiers::NONE));
    }
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    state.handle_key_event(key_press(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(state.context_menu.as_ref().expect("menu").selected, 0);
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));

    assert!(state.context_menu.is_none());
    assert_eq!(state.chats.chats.len(), chat_count - 1);
    assert!(
        !state.chats.chats.iter().any(|c| c.id == second_id),
        "deleted via conv_delete_chat"
    );
    assert_eq!(state.chats.active_chat_id, first_id);
}

#[test]
fn context_menu_rename_inline_edit_commit_and_esc_backout() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, first_id, second_id) = two_chat_state(&dir);
    state.prefs.sidebar = SidebarMode::Open;
    for ch in "draft".chars() {
        state.handle_key_event(key_press(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    let viewport = Rect::new(0, 0, 120, 24);
    let (_, hit) = render_sidebar_probe(&state);
    let row = sidebar_row(&hit, &second_id);

    state.handle_mouse_event(mouse_down_right(row.x + 2, row.y), &hit, viewport);
    for _ in 0..2 {
        state.handle_key_event(key_press(KeyCode::Down, KeyModifiers::NONE));
    }
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    let menu = state.context_menu.as_ref().expect("rename editor opens");
    assert_eq!(
        menu.mode,
        monoharness_tui::context_menu::ContextMenuMode::EditTitle
    );
    assert_eq!(menu.editor.as_ref().expect("editor").value, "Second chat");

    // Esc backs out to the item list without renaming.
    state.handle_key_event(key_press(KeyCode::Esc, KeyModifiers::NONE));
    let menu = state
        .context_menu
        .as_ref()
        .expect("menu stays after edit Esc");
    assert_eq!(
        menu.mode,
        monoharness_tui::context_menu::ContextMenuMode::Items
    );

    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    for ch in " II".chars() {
        state.handle_key_event(key_press(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(state.context_menu.is_none());
    let renamed = state
        .chats
        .chats
        .iter()
        .find(|c| c.id == second_id)
        .expect("chat exists");
    assert_eq!(renamed.title, "Second chat II");
    assert!(renamed.title_locked);
    assert_eq!(
        state.composer.text, "draft",
        "composer draft untouched by menu flows"
    );
    assert_eq!(state.chats.active_chat_id, first_id);
}

#[test]
fn context_menu_suppresses_hover_and_right_click_gating() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, _first_id, second_id) = two_chat_state(&dir);
    state.prefs.sidebar = SidebarMode::Closed;
    state.sidebar_hover = true;
    let viewport = Rect::new(0, 0, 120, 24);
    let (_, hit) = render_sidebar_probe(&state);

    // Right-click on the main pane is a no-op.
    state.handle_mouse_event(mouse_down_right(100, 5), &hit, viewport);
    assert!(state.context_menu.is_none());

    // While the menu is open, hover reveal is suppressed (overlay registered).
    state.open_chat_context_menu(&second_id, 5, 5);
    assert_eq!(
        monoharness_tui::sidebar_anim::compute_layout(&state, 120),
        monoharness_tui::sidebar_anim::SidebarLayout::Hidden,
        "menu open suppresses hover sidebar"
    );
    state.close_chat_context_menu();
    assert_eq!(
        monoharness_tui::sidebar_anim::compute_layout(&state, 120),
        monoharness_tui::sidebar_anim::SidebarLayout::Pinned(30),
        "hover push applies again after menu closes"
    );

    // Under a modal, right-click on a sidebar row position opens nothing.
    state.prefs.sidebar = SidebarMode::Open;
    let (_, hit) = render_sidebar_probe(&state);
    let row = sidebar_row(&hit, &second_id);
    state.open_help();
    state.handle_mouse_event(mouse_down_right(row.x + 2, row.y), &hit, viewport);
    assert!(
        state.context_menu.is_none(),
        "modal keeps sole pointer ownership"
    );
}

#[test]
fn shift_arrows_cycle_chats_with_wrap_and_keep_draft() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, first_id, second_id) = two_chat_state(&dir);
    for ch in "draft".chars() {
        state.handle_key_event(key_press(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    let shift = KeyModifiers::SHIFT;
    state.handle_key_event(KeyEvent::new(KeyCode::Down, shift));
    assert_eq!(
        state.chats.active_chat_id, second_id,
        "Shift+Down next chat"
    );
    state.handle_key_event(KeyEvent::new(KeyCode::Down, shift));
    assert_eq!(
        state.chats.active_chat_id, first_id,
        "Shift+Down wraps to first"
    );
    state.handle_key_event(KeyEvent::new(KeyCode::Up, shift));
    assert_eq!(
        state.chats.active_chat_id, second_id,
        "Shift+Up wraps to last"
    );
    state.handle_key_event(KeyEvent::new(KeyCode::Up, shift));
    assert_eq!(state.chats.active_chat_id, first_id);
    assert_eq!(
        state.composer.text, "draft",
        "composer draft preserved across switches"
    );
}

#[test]
fn shift_delete_arms_delete_confirm_only_with_sidebar_open() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, first_id, second_id) = two_chat_state(&dir);
    let shift = KeyModifiers::SHIFT;

    // Plain Delete never arms chat deletion.
    state.handle_key_event(key_press(KeyCode::Delete, KeyModifiers::NONE));
    assert!(state.conv.delete_confirm.is_none());

    // Shift+Delete with sidebar open arms the existing confirm for the active chat.
    state.handle_key_event(KeyEvent::new(KeyCode::Delete, shift));
    assert_eq!(
        state.conv.delete_confirm.as_deref(),
        Some(first_id.as_str())
    );
    state.handle_key_event(key_press(KeyCode::Char('n'), KeyModifiers::NONE));
    assert!(state.conv.delete_confirm.is_none());
    assert!(
        state.chats.chats.iter().any(|c| c.id == first_id),
        "n keeps the chat"
    );

    // Confirm with y deletes through the existing flow.
    state.handle_key_event(KeyEvent::new(KeyCode::Delete, shift));
    state.handle_key_event(key_press(KeyCode::Char('y'), KeyModifiers::NONE));
    assert!(
        !state.chats.chats.iter().any(|c| c.id == first_id),
        "y deletes the active chat"
    );
    assert!(state.chats.chats.iter().any(|c| c.id == second_id));
    assert_eq!(
        state.chats.active_chat_id, second_id,
        "existing fallback applies"
    );
}

#[test]
fn sidebar_nav_keys_are_inert_when_closed_or_modal_open() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, first_id, _second_id) = two_chat_state(&dir);
    let shift = KeyModifiers::SHIFT;

    state.prefs.sidebar = SidebarMode::Closed;
    state.sidebar_hover = false;
    state.handle_key_event(KeyEvent::new(KeyCode::Down, shift));
    assert_eq!(
        state.chats.active_chat_id, first_id,
        "closed sidebar: no chat switching"
    );
    state.handle_key_event(KeyEvent::new(KeyCode::Delete, shift));
    assert!(
        state.conv.delete_confirm.is_none(),
        "closed sidebar: Shift+Delete is a no-op"
    );

    state.prefs.sidebar = SidebarMode::Open;
    state.open_help();
    state.handle_key_event(KeyEvent::new(KeyCode::Down, shift));
    assert_eq!(
        state.chats.active_chat_id, first_id,
        "modal open: keys belong to the modal"
    );
    state.handle_key_event(KeyEvent::new(KeyCode::Delete, shift));
    assert!(
        state.conv.delete_confirm.is_none(),
        "modal open: no delete arming"
    );
}

#[test]
fn capability_cards_render_cleanly_without_stray_bracket_lines() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let mut state = make_app_state(&dir);
    let active_id = state.chats.active_chat_id.clone();
    for (status, detail) in [
        ("running", ""),
        ("done", "registered preset workspace"),
        ("held", "waiting for approval"),
        (
            "refused",
            "UNKNOWN_PLUGIN: plugin 'nope' is not registered yet",
        ),
    ] {
        state.push_timeline_item(
            &active_id,
            ChatTimelineItem::CapabilityStep {
                capability: "system.plugin_manage".to_owned(),
                status: status.to_owned(),
                detail: detail.to_owned(),
            },
        );
    }
    for width in [40u16, 60, 80, 120] {
        let mut harness = TuiTestHarness::new(width, 24);
        let mut effects = TuiEffects::new();
        let mut hit = HitRegions::default();
        harness.draw_with(|area, buf| {
            render_to_buffer(area, buf, &state, &mut effects, &mut hit, 16);
        });
        let text = harness.buffer_text();
        for line in text.lines() {
            let trimmed = line.trim();
            assert!(
                !matches!(trimmed, "[" | "┌" | "┌─" | "└" | "└─"),
                "width {width}: stray bracket-only line {line:?}\n{text}"
            );
            assert!(
                !trimmed.starts_with("[ "),
                "width {width}: bracket-prefixed card line {line:?}\n{text}"
            );
        }
        assert!(
            text.contains("UNKNOWN_PLUGIN"),
            "refusal detail surfaced on card at width {width}\n{text}"
        );
        for status in ["(running)", "(done)", "(held)", "(refused)"] {
            assert!(
                text.contains(status),
                "width {width}: missing {status}\n{text}"
            );
        }
        assert!(
            text.contains("system.plugin_manage"),
            "width {width}\n{text}"
        );
    }
}

#[test]
fn chat_scrollbar_only_drawn_when_content_overflows() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let mut state = make_app_state(&dir);
    let active_id = state.chats.active_chat_id.clone();
    state.push_timeline_item(
        &active_id,
        ChatTimelineItem::UserMessage {
            sender: "me".to_owned(),
            text: "short".to_owned(),
            timestamp_ms: 1,
            is_group: false,
        },
    );
    let mut harness = TuiTestHarness::new(80, 24);
    let mut effects = TuiEffects::new();
    let mut hit = HitRegions::default();
    harness.draw_with(|area, buf| {
        render_to_buffer(area, buf, &state, &mut effects, &mut hit, 16);
    });
    assert!(
        hit.chat_total_lines <= hit.chat_visible_lines,
        "fixture fits viewport"
    );
    assert!(
        hit.chat_scrollbar.is_none(),
        "no scrollbar hit region when nothing to scroll"
    );
    assert!(
        !harness.buffer_text().contains('█'),
        "no thumb drawn when content fits"
    );
    assert!(
        hit.hitmap.scrollbar_at(79, 5).is_none(),
        "no invisible scrollbar hit target at the right edge"
    );

    // Overflow: track + thumb drawn, thumb tracks the scroll offset.
    for i in 0..60 {
        state.push_timeline_item(
            &active_id,
            ChatTimelineItem::UserMessage {
                sender: "me".to_owned(),
                text: format!("overflow line {i}"),
                timestamp_ms: 2 + i,
                is_group: false,
            },
        );
    }
    let thumb_row = |state: &TuiAppState| -> usize {
        let mut harness = TuiTestHarness::new(80, 24);
        let mut effects = TuiEffects::new();
        let mut hit = HitRegions::default();
        harness.draw_with(|area, buf| {
            render_to_buffer(area, buf, state, &mut effects, &mut hit, 16);
        });
        assert!(
            hit.chat_scrollbar.is_some(),
            "scrollbar present on overflow"
        );
        harness
            .buffer_text()
            .lines()
            .position(|l| l.contains('█'))
            .expect("thumb drawn on overflow")
    };
    state.auto_scroll = false;
    state.chat_scroll = 0;
    let top = thumb_row(&state);
    state.chat_scroll = 30;
    let mid = thumb_row(&state);
    assert!(
        mid > top,
        "thumb moves down with scroll offset (top={top} mid={mid})"
    );
}

#[test]
fn context_menu_items_order_and_delete_danger_style() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (_state, _first_id, second_id) = two_chat_state(&dir);
    let menu = monoharness_tui::context_menu::ChatContextMenu::new(
        second_id.clone(),
        "Second chat".to_owned(),
        4,
        4,
    );
    assert_eq!(
        menu.item_labels(),
        [
            "Export Conversation",
            "Fork",
            "Rename",
            "Copy Conversation",
            "Delete chat"
        ]
    );
    let viewport = Rect::new(0, 0, 120, 24);
    let palette = monoharness_tui::theme::ThemePalette::for_preset_with_no_color(
        monoharness_tui::theme::ThemePreset::Terminal,
        false,
    );
    let rects = monoharness_tui::context_menu::menu_item_rects(&menu, viewport);
    assert_eq!(rects.len(), 5);
    let mut harness = TuiTestHarness::new(120, 24);
    let mut hit = HitRegions::default();
    harness.draw_with(|area, buf| {
        monoharness_tui::context_menu::render_context_menu(area, buf, &menu, &palette, &mut hit);
    });
    let delete_cell = harness
        .buffer()
        .cell((rects[4].x + 2, rects[4].y))
        .expect("delete row cell");
    assert_eq!(
        delete_cell.fg, palette.status_red,
        "Delete row is danger-styled"
    );
    let export_cell = harness
        .buffer()
        .cell((rects[0].x + 2, rects[0].y))
        .expect("export row cell");
    assert_ne!(
        export_cell.fg, palette.status_red,
        "Export row is not danger-styled"
    );
}

#[test]
fn context_menu_export_writes_markdown_file() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, _first_id, second_id) = two_chat_state(&dir);
    state.push_timeline_item(
        &second_id,
        ChatTimelineItem::UserMessage {
            sender: "me".to_owned(),
            text: "exportable hello".to_owned(),
            timestamp_ms: 7,
            is_group: false,
        },
    );
    let viewport = Rect::new(0, 0, 120, 24);
    let (_, hit) = render_sidebar_probe(&state);
    let row = sidebar_row(&hit, &second_id);
    state.handle_mouse_event(mouse_down_right(row.x + 2, row.y), &hit, viewport);
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(state.context_menu.is_none(), "menu closes after export");

    let exports_dir = state.paths.data_dir.join("exports");
    let files: Vec<_> = std::fs::read_dir(&exports_dir)
        .expect("exports dir created")
        .filter_map(|e| e.ok())
        .collect();
    assert_eq!(files.len(), 1, "exactly one deterministic export file");
    let path = files[0].path();
    let name = path.file_name().unwrap().to_string_lossy();
    assert!(
        name.ends_with(".md") && name.contains("second"),
        "deterministic slug name: {name}"
    );
    let content = std::fs::read_to_string(&path).expect("export readable");
    assert!(content.contains("# Second chat"), "{content}");
    assert!(content.contains("exportable hello"), "{content}");
    let expected = monoharness_tui::chat_search::export_markdown(
        "Second chat",
        &state.gateway_cfg.soul.name,
        state
            .timelines
            .get(&second_id)
            .map_or(&[][..], Vec::as_slice),
    );
    assert_eq!(content, expected);
}

#[test]
fn context_menu_fork_is_independent_copy() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, first_id, second_id) = two_chat_state(&dir);
    state.push_timeline_item(
        &second_id,
        ChatTimelineItem::UserMessage {
            sender: "me".to_owned(),
            text: "seed message".to_owned(),
            timestamp_ms: 3,
            is_group: false,
        },
    );
    let source_timeline_len = state.timelines.get(&second_id).map_or(0, Vec::len);
    let viewport = Rect::new(0, 0, 120, 24);
    let (_, hit) = render_sidebar_probe(&state);
    let row = sidebar_row(&hit, &second_id);
    state.handle_mouse_event(mouse_down_right(row.x + 2, row.y), &hit, viewport);
    state.handle_key_event(key_press(KeyCode::Down, KeyModifiers::NONE));
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(state.context_menu.is_none());
    assert_eq!(
        state.chats.active_chat_id, first_id,
        "source active chat stays active"
    );

    let fork = state
        .chats
        .chats
        .iter()
        .find(|c| c.title == "Second chat (fork)")
        .expect("fork chat created")
        .clone();
    assert_eq!(
        state.timelines.get(&fork.id).map_or(0, Vec::len),
        source_timeline_len
    );

    let fork_id = fork.id.clone();
    state.chats.rename_chat(&fork_id, "Mutated fork");
    state.push_timeline_item(
        &fork_id.clone(),
        ChatTimelineItem::UserMessage {
            sender: "me".to_owned(),
            text: "fork only".to_owned(),
            timestamp_ms: 9,
            is_group: false,
        },
    );
    assert!(state.chats.delete_chat(&fork_id));
    let source = state
        .chats
        .chats
        .iter()
        .find(|c| c.id == second_id)
        .expect("source intact");
    assert_eq!(source.title, "Second chat");
    assert_eq!(
        state.timelines.get(&second_id).map_or(0, Vec::len),
        source_timeline_len
    );
}

#[test]
fn context_menu_copy_returns_export_text_action() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, _first_id, second_id) = two_chat_state(&dir);
    state.push_timeline_item(
        &second_id,
        ChatTimelineItem::UserMessage {
            sender: "me".to_owned(),
            text: "copyable body".to_owned(),
            timestamp_ms: 5,
            is_group: false,
        },
    );
    let expected = monoharness_tui::chat_search::export_markdown(
        "Second chat",
        &state.gateway_cfg.soul.name,
        state
            .timelines
            .get(&second_id)
            .map_or(&[][..], Vec::as_slice),
    );
    let viewport = Rect::new(0, 0, 120, 24);
    let (_, hit) = render_sidebar_probe(&state);
    let row = sidebar_row(&hit, &second_id);
    state.handle_mouse_event(mouse_down_right(row.x + 2, row.y), &hit, viewport);
    for _ in 0..3 {
        state.handle_key_event(key_press(KeyCode::Down, KeyModifiers::NONE));
    }
    let actions = state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(state.context_menu.is_none());
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, monoharness_tui::AppAction::CopyToClipboard(t) if *t == expected)),
        "copy action carries the export text: {actions:?}"
    );
}

fn open_reset_with_data(state: &mut TuiAppState) {
    state.open_reset_modal();
    state.apply_reset_loaded(monoharness_tui::reset_modal::ResetLoadData {
        all_events: Some(42),
        yours_events: Some(7),
        persons: vec![
            monoharness_tui::reset_modal::ResetPersonRow {
                actor_id: "per_owner".to_owned(),
                name: "Owner".to_owned(),
                is_owner: true,
            },
            monoharness_tui::reset_modal::ResetPersonRow {
                actor_id: "per_alice".to_owned(),
                name: "Alice".to_owned(),
                is_owner: false,
            },
        ],
        error: None,
    });
}

fn type_chars(state: &mut TuiAppState, text: &str) {
    for ch in text.chars() {
        state.handle_key_event(key_press(KeyCode::Char(ch), KeyModifiers::NONE));
    }
}

#[test]
fn reset_modal_typed_confirmation_gating_and_cancel_preserves_draft() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let mut state = make_app_state(&dir);
    type_chars(&mut state, "keep draft");
    let chats_before = state.chats.chats.len();

    open_reset_with_data(&mut state);
    // Default scope is Your Data; Enter opens its confirm stage.
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    let modal = state.reset_modal.as_ref().expect("modal open");
    assert_eq!(
        modal.stage,
        monoharness_tui::reset_modal::ResetStage::Confirm
    );
    assert_eq!(modal.required_confirmation().as_deref(), Some("YOUR DATA"));
    assert!(!modal.can_submit(), "empty typed text cannot submit");

    type_chars(&mut state, "YOUR DAT");
    assert!(!state.reset_modal.as_ref().unwrap().can_submit());
    // Wrong full text stays inert on Enter.
    type_chars(&mut state, "X");
    let actions = state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        state.reset_modal.is_some(),
        "modal stays open on inert submit"
    );
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, monoharness_tui::AppAction::Reset(_)))
    );

    // Fix the text (backspace the X, type A) and submit emits exactly one Forget.
    state.handle_key_event(key_press(KeyCode::Backspace, KeyModifiers::NONE));
    type_chars(&mut state, "A");
    assert!(state.reset_modal.as_ref().unwrap().can_submit());
    let actions = state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        actions.iter().any(|a| matches!(
            a,
            monoharness_tui::AppAction::Reset(monoharness_tui::reset_modal::ResetAction::Forget { scope, confirmation, .. })
                if scope == "yours" && confirmation == "YOUR DATA"
        )),
        "{actions:?}"
    );

    // Esc cancels with zero changes: draft and chats intact.
    state.reset_modal.as_mut().unwrap().busy = false;
    state.handle_key_event(key_press(KeyCode::Esc, KeyModifiers::NONE));
    assert!(state.reset_modal.is_none());
    assert_eq!(state.composer.text, "keep draft");
    assert_eq!(state.chats.chats.len(), chats_before);
}

#[test]
fn reset_modal_person_flow_and_forged_success_local_chat_rules() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let (mut state, _first_id, _second_id) = two_chat_state(&dir);
    let chats_before = state.chats.chats.len();
    open_reset_with_data(&mut state);

    // Your Data default -> Down to person scope -> Persons list.
    state.handle_key_event(key_press(KeyCode::Down, KeyModifiers::NONE));
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        state.reset_modal.as_ref().unwrap().stage,
        monoharness_tui::reset_modal::ResetStage::Persons
    );
    state.handle_key_event(key_press(KeyCode::Down, KeyModifiers::NONE));
    let actions = state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        actions.iter().any(|a| matches!(
            a,
            monoharness_tui::AppAction::Reset(monoharness_tui::reset_modal::ResetAction::LoadPerson(id))
                if id == "per_alice"
        )),
        "{actions:?}"
    );
    state.apply_reset_person_inventory("per_alice", 5, 2);
    let modal = state.reset_modal.as_ref().unwrap();
    assert_eq!(modal.required_confirmation().as_deref(), Some("Alice"));
    assert_eq!(modal.person_events, Some(5));

    // Successful per-person wipe: local chats untouched.
    state.apply_reset_forged(
        "person",
        Ok(monoharness_tui::reset_modal::ResetForgetReport {
            erased_events: 5,
            epoch: 1,
        }),
    );
    assert!(state.reset_modal.is_none());
    assert_eq!(
        state.chats.chats.len(),
        chats_before,
        "per-person wipe leaves local chats"
    );

    // Successful Your Data wipe: local chats cleared to one fresh chat.
    open_reset_with_data(&mut state);
    state.apply_reset_forged(
        "yours",
        Ok(monoharness_tui::reset_modal::ResetForgetReport {
            erased_events: 9,
            epoch: 2,
        }),
    );
    assert_eq!(state.chats.chats.len(), 1, "yours wipe clears local chats");
    assert!(state.timelines.is_empty() || state.timelines.values().all(|t| t.is_empty()));
}

#[test]
fn reset_modal_paste_routes_to_typed_input_not_composer() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let mut state = make_app_state(&dir);
    type_chars(&mut state, "composer");
    open_reset_with_data(&mut state);
    state.handle_key_event(key_press(KeyCode::Enter, KeyModifiers::NONE));
    state.handle_paste("YOUR DATA");
    assert_eq!(
        state.composer.text, "composer",
        "paste must not leak into composer"
    );
    assert_eq!(state.reset_modal.as_ref().unwrap().typed.value, "YOUR DATA");
    assert!(state.reset_modal.as_ref().unwrap().can_submit());
}

#[test]
fn greeting_hero_renders_only_on_empty_timeline() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let mut state = make_app_state(&dir);
    state.refresh_greeting_at(9, 2026, 12, 12);
    let expected = state.greeting.clone();
    assert!(!expected.is_empty());
    assert!(monoharness_tui::greeting::hero_visible(&expected, 80, 24));
    assert!(
        !monoharness_tui::greeting::hero_visible(&expected, 20, 24),
        "below width threshold"
    );
    assert!(
        !monoharness_tui::greeting::hero_visible(&expected, 80, 8),
        "below height threshold"
    );
    assert!(
        !monoharness_tui::greeting::hero_visible("", 80, 24),
        "no greeting injected"
    );

    let spaced: String = expected
        .chars()
        .map(|c| c.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let (with_hero, _) = render_sidebar_probe(&state);
    assert!(
        with_hero.contains(&expected) || with_hero.contains(&spaced),
        "greeting rendered on empty chat (plain or letter-spaced):\n{with_hero}"
    );
    assert!(
        with_hero.contains('⣿'),
        "symbol glyphs rendered:\n{with_hero}"
    );

    let active_id = state.chats.active_chat_id.clone();
    state.push_timeline_item(
        &active_id,
        ChatTimelineItem::UserMessage {
            sender: "me".to_owned(),
            text: "first message".to_owned(),
            timestamp_ms: 1,
            is_group: false,
        },
    );
    let (after, _) = render_sidebar_probe(&state);
    assert!(
        !after.contains(&expected),
        "hero gone after first message:\n{after}"
    );
    assert!(
        !after.contains('⣿'),
        "symbol gone after first message:\n{after}"
    );
}

#[test]
fn sidebar_promise_badges_spinner_and_ack() {
    use monoharness_gateway::PromiseListItem;
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let mut state = make_app_state(&dir);
    state.chats.create_chat(Some("Beta"));
    state.chats.chats[0].title = "Alpha".to_owned();
    state.chats.chats[1].title = "Beta".to_owned();
    let place_beta = state.chats.chats[1].place_id.clone();
    let place_alpha = state.chats.chats[0].place_id.clone();
    const NOW: u64 = 1_800_000_000_000;
    state.gov.now_ms = NOW;
    let mk = |id: &str, due_ms: u64, overdue: bool, places: Vec<String>| PromiseListItem {
        id: id.to_owned(),
        due_ms,
        expiry_ms: due_ms + 999_000,
        overdue,
        due_woken: overdue,
        places,
        people: vec!["owner".to_owned()],
        condition: "kirim laporan".to_owned(),
    };
    state.promises = vec![
        mk("p-fired", NOW - 1_000, true, vec![place_beta]),
        mk("p-future", NOW + 3 * 86_400_000, false, vec![place_alpha]),
        mk(
            "p-unmapped",
            NOW - 500,
            true,
            vec!["nowhere-room".to_owned()],
        ),
    ];

    state.prefs.sidebar = SidebarMode::Open;
    state.turn.begin(&state.chats.chats[1].id.clone());
    let (text, _) = render_sidebar_probe(&state);
    assert!(
        text.contains("Needs attention"),
        "fired group header:\n{text}"
    );
    assert!(text.contains('●'), "fired badges rendered:\n{text}");
    assert!(text.contains('◷'), "future due glyph rendered:\n{text}");
    assert!(text.contains('⠋'), "busy chat spinner glyph:\n{text}");
    let beta_line = text.find("Beta").expect("beta row");
    let alpha_line = text.find("Alpha").expect("alpha row");
    assert!(
        beta_line < alpha_line,
        "fired chat pinned above others:\n{text}"
    );

    let beta_id = state.chats.chats[1].id.clone();
    state.ack_promises_for_chat(&beta_id);
    let (after, _) = render_sidebar_probe(&state);
    assert!(
        !after.contains("Perlu perhatian"),
        "ack clears fired group (unmapped stays on header):\n{after}"
    );
    assert!(
        after.contains('◷'),
        "future link persists after ack:\n{after}"
    );
}

#[test]
fn hero_shows_no_arrival_chips() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let mut state = make_app_state(&dir);
    state.refresh_greeting_at(9, 2026, 12, 12);
    state.gateway_offline = true;
    for level in [
        monoharness_tui::concierge::ConciergeLevel::Arrival,
        monoharness_tui::concierge::ConciergeLevel::Lulls,
    ] {
        state.prefs.conv.concierge_level = level;
        let (text, _) = render_sidebar_probe(&state);
        assert!(
            text.contains(state.greeting.as_str()),
            "hero greeting remains:\n{text}"
        );
        assert!(
            !text.contains("Lanjutkan setup") && !text.contains("Aktifkan plugin"),
            "no proactive chips on the hero:\n{text}"
        );
    }
}

#[test]
fn concierge_off_suppresses_lull_hint() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let mut state = make_app_state(&dir);
    state.prefs.conv.concierge_level = monoharness_tui::concierge::ConciergeLevel::Off;
    let active_id = state.chats.active_chat_id.clone();
    state.push_timeline_item(
        &active_id,
        ChatTimelineItem::UserMessage {
            sender: "me".to_owned(),
            text: "halo".to_owned(),
            timestamp_ms: 1,
            is_group: false,
        },
    );
    const T0: u64 = 1_800_000_000_000;
    state.gov.now_ms = T0;
    state.last_activity_ms = T0;
    state.gov.now_ms = T0 + monoharness_tui::concierge::LULL_IDLE_MS + 1;
    state.evaluate_lull();
    assert!(
        state.lull_hint.is_none(),
        "level off never shows lull hints"
    );
}

#[test]
fn lull_hint_fires_after_idle_and_esc_dismisses_type() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let mut state = make_app_state(&dir);
    state.prefs.conv.concierge_level = monoharness_tui::concierge::ConciergeLevel::Lulls;
    let active_id = state.chats.active_chat_id.clone();
    state.push_timeline_item(
        &active_id,
        ChatTimelineItem::UserMessage {
            sender: "me".to_owned(),
            text: "halo".to_owned(),
            timestamp_ms: 1,
            is_group: false,
        },
    );
    const T0: u64 = 1_800_000_000_000;
    state.gov.now_ms = T0;
    state.last_activity_ms = T0;
    state.gov.now_ms = T0 + monoharness_tui::concierge::LULL_IDLE_MS - 1;
    state.evaluate_lull();
    assert!(state.lull_hint.is_none(), "not before threshold");
    state.gov.now_ms = T0 + monoharness_tui::concierge::LULL_IDLE_MS;
    state.evaluate_lull();
    assert!(state.lull_hint.is_some(), "fires at threshold");
    assert!(state.lull_placeholder().is_some());

    let kind = state.lull_hint.as_ref().expect("hint").kind;
    state.handle_key_event(key_press(KeyCode::Esc, KeyModifiers::NONE));
    assert!(state.lull_hint.is_none(), "Esc dismisses the hint");
    assert!(
        state.concierge_budgets.is_retired(
            kind,
            state.gov.now(),
            &state.prefs.conv.concierge_retired_until
        ),
        "dismiss retires the type for the session"
    );
}

#[test]
fn prefs_language_id_resolves_indonesian_strings() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let cfg_dir = dir.path().join("config");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&cfg_dir).expect("cfg dir");
    std::fs::create_dir_all(&data_dir).expect("data dir");
    let paths = ResolvedPaths {
        config_path: cfg_dir.join("monoharness.toml"),
        secrets_path: cfg_dir.join("secrets.toml"),
        data_dir,
    };
    let prefs = TuiPreferences {
        language: monoharness_tui::locale::LanguageSetting::Id,
        ..TuiPreferences::default()
    };
    let state = TuiAppState::new(
        paths,
        GatewayConfig::default(),
        prefs,
        LocalChatStore::default(),
        SecretsUiSummary::default(),
        ActorId::new("per_owner"),
    );
    assert_eq!(state.locale, monoharness_tui::locale::UiLocale::id());
    assert_eq!(state.strings().mono_not_running, "Mono tidak berjalan");
    assert_eq!(state.strings().connection_lost, "koneksi ke Mono terputus");
}

#[test]
fn promises_tab_groups_and_enter_jumps_or_toasts() {
    use monoharness_tui::views::Panel;
    use monoharness_tui::views::promises::PromiseItem;
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let mut state = make_app_state(&dir);
    let first_place = state.chats.chats[0].place_id.clone();
    let first_chat = state.chats.chats[0].id.clone();
    let mk = |id: &str, places: Vec<String>| PromiseItem {
        id: id.to_owned(),
        condition: format!("janji {id}"),
        counterpart: "per_bob".to_owned(),
        due_ms: 1_800_000_000_000,
        overdue: true,
        resolved: String::new(),
        places,
    };
    state.gov.promises.items = vec![
        mk("p-mapped", vec![first_place]),
        mk("p-free", vec!["nowhere-room".to_owned()]),
    ];
    state.open_gov(Panel::Promises);
    let (text, _) = render_sidebar_probe(&state);
    assert!(text.contains("Promises"), "tab title:\n{text}");
    assert!(text.contains("janji p-mapped"), "grouped row:\n{text}");

    state.open_promise_chat("p-mapped");
    assert!(state.gov.panel.is_none(), "mapped jump closes the tab");
    assert_eq!(
        state.chats.active_chat_id, first_chat,
        "jumped to linked chat"
    );

    state.open_gov(Panel::Promises);
    state.open_promise_chat("p-free");
    assert_eq!(
        state.gov.panel,
        Some(Panel::Promises),
        "unmapped stays in tab"
    );
    let detail = state.gov.detail.as_ref().expect("no-linked detail");
    assert!(
        detail.lines.iter().any(|l| l.contains("No chat is linked")),
        "localized no-linked toast: {:?}",
        detail.lines
    );
}
