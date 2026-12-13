//! Multi-soul contract tests: registry page application, chat-soul binding,
//! selection restore/fallback, fail-closed sends, switch no-bleed, souls panel
//! forms (create idempotency, delegation, grant) and delete-selected fallback.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use monoharness_gateway::{GatewayConfig, ResolvedPaths};
use monoharness_protocol::ActorId;
use monoharness_tui::client::{SoulListPage, SoulSummary, SoulView, SoulsEvent};
use monoharness_tui::views::Panel;
use monoharness_tui::{AppAction, LocalChatStore, SecretsUiSummary, TuiAppState, TuiPreferences};
use tempfile::TempDir;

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

fn soul(id: &str, name: &str, is_default: bool, state: &str, epoch: u64) -> SoulSummary {
    SoulSummary {
        soul_id: id.to_owned(),
        display_name: name.to_owned(),
        is_default,
        state: state.to_owned(),
        epoch,
        created_by: "per_owner".to_owned(),
    }
}

fn page() -> SoulListPage {
    SoulListPage {
        default_soul_id: "soul".to_owned(),
        tenant_id: "tenant-local".to_owned(),
        souls: vec![
            soul("soul", "Mono", true, "active", 1),
            soul("bot-1", "Helper", false, "active", 2),
            soul("bot-2", "Worker", false, "quarantined", 1),
        ],
    }
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn type_text(state: &mut TuiAppState, text: &str) {
    for c in text.chars() {
        let _ = state.gov.handle_key(key(KeyCode::Char(c)));
    }
}

#[test]
fn souls_page_binds_legacy_chats_and_restores_selection() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("dir");
    let mut state = make_app_state(&dir);
    state.prefs.selected_soul_id = Some("bot-1".to_owned());
    state.apply_souls_page(page());
    assert_eq!(state.selected_soul_id.as_deref(), Some("bot-1"));
    assert_eq!(
        state.chats.chats[0].soul_id.as_deref(),
        Some("soul"),
        "legacy chats bind to the registry default, never a hardcoded id"
    );
    assert_eq!(
        state.chats.active_chat().soul_id.as_deref(),
        Some("bot-1"),
        "selection activates a chat owned by the selected soul"
    );
    assert!(state.soul_notice.is_none());
}

#[test]
fn souls_page_falls_back_to_default_with_notice() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("dir");
    let mut state = make_app_state(&dir);
    state.prefs.selected_soul_id = Some("ghost-9".to_owned());
    state.apply_souls_page(page());
    assert_eq!(state.selected_soul_id.as_deref(), Some("soul"));
    let notice = state.soul_notice.clone().expect("fallback notice");
    assert!(notice.contains("ghost-9"), "{notice}");
    assert!(notice.contains("Mono"), "{notice}");
    assert_eq!(state.prefs.selected_soul_id.as_deref(), Some("soul"));
}

#[test]
fn non_default_soul_send_fails_closed_without_scoping() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("dir");
    let mut state = make_app_state(&dir);
    state.apply_souls_page(page());
    state
        .try_switch_soul("bot-1")
        .expect("switch to active soul");
    let block = state
        .soul_send_block()
        .expect("non-default without scoping proof blocks");
    assert!(block.contains("Nothing was sent"), "{block}");
    state.soul_scoping_supported = true;
    assert!(
        state.soul_send_block().is_none(),
        "supported + active routes"
    );
    state
        .try_switch_soul("bot-2")
        .expect_err("quarantined cannot be selected");
}

#[test]
fn switch_clears_transient_surfaces_and_busy_blocks() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("dir");
    let mut state = make_app_state(&dir);
    state.apply_souls_page(page());
    state
        .gov
        .approvals
        .items
        .push(monoharness_tui::views::approvals::ApprovalItem {
            action_id: "act-1".to_owned(),
            capability: "soul.manage".to_owned(),
            places: Vec::new(),
            requester: "soul".to_owned(),
            origin: "tui".to_owned(),
            timestamp_ms: 0,
            expires_at_ms: 0,
            taint: "trusted".to_owned(),
            reason: "PendingApproval".to_owned(),
            h_act: "00".to_owned(),
            state_epoch: 1,
            soul_id: "soul".to_owned(),
            operation: "create".to_owned(),
            target_soul_id: String::new(),
            tenant_id: "tenant-local".to_owned(),
            diff_hash: String::new(),
            diff_summary: String::new(),
            grant_id: String::new(),
        });
    state.gov.pending_count = 1;
    let chat_id = state.chats.active_chat_id.clone();
    state.turn.begin(&chat_id);
    state.thinking = true;
    assert!(
        state.try_switch_soul("bot-1").is_err(),
        "busy switch refused"
    );
    state.finish_busy();
    state.try_switch_soul("bot-1").expect("switch when idle");
    assert!(
        state.gov.approvals.items.is_empty(),
        "approvals do not bleed"
    );
    assert_eq!(state.gov.pending_count, 0);
    assert!(state.pending_approval.is_none());
}

#[test]
fn deleted_selected_soul_falls_back_to_default() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("dir");
    let mut state = make_app_state(&dir);
    state.apply_souls_page(page());
    state.try_switch_soul("bot-1").expect("switch");
    state.on_souls_event(SoulsEvent::SoulDeleted(SoulView {
        soul_id: "bot-1".to_owned(),
        display_name: "Helper".to_owned(),
        is_default: false,
        state: "tombstoned".to_owned(),
        epoch: 3,
        created_by: "per_owner".to_owned(),
        created_at_ms: 0,
        grant_id: None,
        config: serde_json::Value::Null,
    }));
    assert_eq!(state.selected_soul_id.as_deref(), Some("soul"));
    let row = state
        .souls
        .iter()
        .find(|s| s.soul_id == "bot-1")
        .expect("row kept");
    assert_eq!(row.state, "tombstoned");
}

#[test]
fn souls_panel_lists_rows_and_protects_default_delete() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("dir");
    let mut state = make_app_state(&dir);
    state.apply_souls_page(page());
    let _ = state.open_gov(Panel::Souls);
    state
        .gov
        .souls_panel
        .refresh_souls(state.souls.clone(), state.default_soul_id.clone());
    let vm = state.gov.view_model(0);
    let text: Vec<String> = vm.rows.iter().map(|r| r.text.clone()).collect();
    assert!(text.iter().any(|t| t.contains("Mono default")), "{text:?}");
    assert!(text.iter().any(|t| t.contains("quarantined")), "{text:?}");
    // Cursor starts on the first soul (the default): delete is refused locally.
    let _ = state.gov.handle_key(key(KeyCode::Char('d')));
    let detail = state.gov.detail.clone().expect("protection detail");
    assert!(detail.lines[0].contains("cannot be deleted"), "{detail:?}");
}

#[test]
fn souls_panel_create_form_reuses_idempotency_key_on_retry() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("dir");
    let mut state = make_app_state(&dir);
    state.apply_souls_page(page());
    let _ = state.open_gov(Panel::Souls);
    state
        .gov
        .souls_panel
        .refresh_souls(state.souls.clone(), state.default_soul_id.clone());
    let _ = state.gov.handle_key(key(KeyCode::Char('n')));
    assert!(state.gov.prompt.is_some());
    type_text(&mut state, "Newbot");
    let _ = state.gov.handle_key(key(KeyCode::Enter));
    type_text(&mut state, "meta/muse-ember-1.1:free");
    let acts = state.gov.handle_key(key(KeyCode::Enter));
    let params = acts
        .iter()
        .find_map(|a| match a {
            AppAction::CreateSoul(p) => Some(p.clone()),
            _ => None,
        })
        .expect("create action");
    assert_eq!(params.display_name, "Newbot");
    assert!(!params.idempotency_key.is_empty());
    // Retry (R) replays the identical action: same key, so the gateway dedupes.
    let retry = state.gov.handle_key(key(KeyCode::Char('R')));
    let retry_params = retry
        .iter()
        .find_map(|a| match a {
            AppAction::CreateSoul(p) => Some(p.clone()),
            _ => None,
        })
        .expect("retry action");
    assert_eq!(retry_params.idempotency_key, params.idempotency_key);
    assert_eq!(retry_params, params);
}

#[test]
fn souls_panel_delegation_and_grant_forms() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("dir");
    let mut state = make_app_state(&dir);
    state.apply_souls_page(page());
    state.try_switch_soul("bot-1").expect("switch");
    let _ = state.open_gov(Panel::Souls);
    state
        .gov
        .souls_panel
        .refresh_souls(state.souls.clone(), state.default_soul_id.clone());
    // Highlight bot-1 is index 1; move down once from index 0 lands on bot-1.
    let _ = state.gov.handle_key(key(KeyCode::Down));
    // Delegate from selected bot-1 to highlighted bot-1 is useless: first move to soul.
    let _ = state.gov.handle_key(key(KeyCode::Up));
    let _ = state.gov.handle_key(key(KeyCode::Char('t')));
    // Target prompt is prefilled with the highlighted soul ("soul").
    let _ = state.gov.handle_key(key(KeyCode::Enter));
    type_text(&mut state, "summarize the report");
    let acts = state.gov.handle_key(key(KeyCode::Enter));
    let sub = acts
        .iter()
        .find_map(|a| match a {
            AppAction::SubmitDelegation(p) => Some(p.clone()),
            _ => None,
        })
        .expect("delegation action");
    assert_eq!(sub.sender_soul_id, "bot-1");
    assert_eq!(sub.target_soul_id, "soul");
    assert_eq!(sub.text, "summarize the report");
    assert!(!sub.idempotency_key.is_empty());
    // Grant form on the highlighted default soul row.
    let _ = state.gov.handle_key(key(KeyCode::Char('g')));
    let _ = state.gov.handle_key(key(KeyCode::Enter));
    let acts = state.gov.handle_key(key(KeyCode::Enter));
    let grant = acts
        .iter()
        .find_map(|a| match a {
            AppAction::IssueGrant(p) => Some(p.clone()),
            _ => None,
        })
        .expect("grant action");
    assert_eq!(grant.bot_soul_id, "soul");
    assert_eq!(
        grant.operations,
        vec!["create".to_owned(), "configure".to_owned()]
    );
    assert!(grant.expires_at_ms > 0);
}

#[test]
fn settings_ctx_fails_closed_for_non_default_without_scoping() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("dir");
    let mut state = make_app_state(&dir);
    state.apply_souls_page(page());
    assert!(
        state.settings_soul_ctx().is_some(),
        "default soul keeps legacy settings paths"
    );
    state.try_switch_soul("bot-1").expect("switch");
    assert!(
        state.settings_soul_ctx().is_none(),
        "non-default settings must not fall through to the default config"
    );
    state.soul_scoping_supported = true;
    let (soul_id, epoch) = state.settings_soul_ctx().expect("supported ctx");
    assert_eq!(soul_id.as_deref(), Some("bot-1"));
    assert_eq!(epoch, Some(2));
}

#[test]
fn soul_switch_preserves_settings_snapshot_and_rows() {
    // Switching souls must not wipe the settings snapshot/rows (which carry the
    // Workspace plugin per-actor limit keys among the plugin settings rows);
    // per-soul values arrive via the scoped config snapshot after a switch.
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("dir");
    let mut state = make_app_state(&dir);
    state.apply_souls_page(page());
    std::fs::write(
        state.paths.config_path.clone(),
        "[soul]\nname = \"Mono\"\n[plugins.workspace]\nper_actor_max_bytes = 1048576\n",
    )
    .expect("write config");
    state.reload_config_from_disk();
    let _ = state.open_settings_at(monoharness_tui::settings::SettingsTab::SoulBrain);
    let before = state.visible_settings_rows();
    assert!(
        before.iter().any(|r| r.id == "soul.name"),
        "soul settings rows present before switch"
    );
    state.try_switch_soul("bot-1").expect("switch");
    assert!(
        state.config_snapshot_toml.is_some(),
        "switch does not clear the config snapshot"
    );
    let after = state.visible_settings_rows();
    assert!(
        after.iter().any(|r| r.id == "soul.name"),
        "soul settings rows still present after switch"
    );
}

#[test]
fn status_souls_without_routing_flag_stays_fail_closed() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("dir");
    let mut state = make_app_state(&dir);
    state.apply_souls_page(page());
    // Registry shape landed (status.souls present) but no explicit routing flag:
    // mere presence must NOT unlock non-default routing.
    let status_no_flag = serde_json::json!({
        "souls": { "default_soul_id": "soul", "souls": [
            { "soul_id": "soul", "state": "active", "epoch": 1 },
            { "soul_id": "bot-1", "state": "active", "epoch": 2 }
        ] },
        "queue_depth": 0,
        "model_calls_in_flight": 0,
        "budget": { "used": 0, "limit": 100 }
    });
    state.apply_status_soul_hint(&status_no_flag);
    assert!(
        !state.soul_scoping_supported,
        "souls presence alone must not unlock routing"
    );
    state.try_switch_soul("bot-1").expect("selection allowed");
    assert!(
        state.soul_send_block().is_some(),
        "non-default send blocked without the explicit flag"
    );
    let mut status_false = status_no_flag.clone();
    status_false["per_soul_turn_routing"] = serde_json::json!(false);
    state.apply_status_soul_hint(&status_false);
    assert!(!state.soul_scoping_supported);
    assert!(state.soul_send_block().is_some());
    let mut status_true = status_no_flag.clone();
    status_true["per_soul_turn_routing"] = serde_json::json!(true);
    state.apply_status_soul_hint(&status_true);
    assert!(state.soul_scoping_supported, "explicit true unlocks");
    assert!(state.soul_send_block().is_none());
    // Flag nested inside the souls object also counts.
    let mut status_nested = status_no_flag.clone();
    status_nested["souls"]["per_soul_turn_routing"] = serde_json::json!(true);
    state.apply_status_soul_hint(&status_nested);
    assert!(state.soul_scoping_supported, "nested flag unlocks");
    // Legacy default soul remains usable without the flag.
    state.try_switch_soul("soul").expect("back to default");
    state.apply_status_soul_hint(&status_no_flag);
    assert!(!state.soul_scoping_supported);
    assert!(
        state.soul_send_block().is_none(),
        "default soul stays usable without the flag"
    );
}

#[test]
fn unscoped_gov_response_never_lands_on_non_default_soul() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("dir");
    let mut state = make_app_state(&dir);
    state.apply_souls_page(page());
    state.gov.selected_soul_id = Some("bot-1".to_owned());
    state.gov.soul_scoping_supported = false;
    // An unstamped (default-soul) approvals payload must be dropped, not shown
    // as the selected non-default soul's approvals.
    let _ = state.gov.apply(monoharness_tui::views::GovResponse {
        tag: monoharness_tui::views::GovTag::Approvals,
        soul_id: None,
        result: Ok(serde_json::json!({ "approvals": [{
            "action_id": "act-default", "capability_id": "chat.speak",
            "places": ["cli:terminal"], "requester": "per_owner", "origin": "tui",
            "timestamp_ms": 0, "expires_at_ms": 0, "taint": "trusted",
            "h_act": "00", "state_epoch": 1
        }] })),
    });
    assert!(state.gov.approvals.items.is_empty());
    assert_eq!(state.gov.pending_count, 0);
}

#[test]
fn soul_config_snapshot_overlays_tui_settings_and_marketplace_renders() {
    let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).expect("dir");
    let mut state = make_app_state(&dir);
    state.apply_souls_page(page());
    state.try_switch_soul("bot-1").expect("switch");

    state.apply_live_config_snapshot(&serde_json::json!({
        "soul_id": "bot-1",
        "epoch": 2,
        "soul_config": {
            "soul": { "name": "Research Bot", "language": "id", "timezone": "Asia/Jakarta" },
            "model": { "model": "pinned-soul-model", "daily_token_budget": 42000 },
            "valve": { "mode": "partial" }
        }
    }));
    assert_eq!(state.model_name, "pinned-soul-model");
    assert_eq!(state.valve_mode, "partial");
    assert_eq!(state.daily_token_budget, 42000);
    assert_eq!(state.gateway_cfg.soul.language, "id");
    assert_eq!(state.gateway_cfg.soul.timezone, "Asia/Jakarta");

    // /marketplace command opens Panel::Marketplace and parses online_plugins including web-search/mcp-bridge/workspace.
    let acts = state.open_gov(monoharness_tui::views::Panel::Marketplace);
    assert!(!acts.is_empty());
    let _ = state.gov.apply(monoharness_tui::views::GovResponse {
        tag: monoharness_tui::views::GovTag::MarketplaceCatalog,
        soul_id: Some("bot-1".to_owned()),
        result: Ok(serde_json::json!({
            "online_plugins": [
                {
                    "id": "web-search",
                    "display_name": "Web Search",
                    "description": "Search the web",
                    "kind": "capability",
                    "tier": "production",
                    "binary": "body-web-search",
                    "release_repo": "AMQStudio/mono-web-search",
                    "secrets": ["BRAVE_SEARCH_API_KEY"],
                    "pairing_required": false,
                    "installed": false,
                    "configured": false,
                    "enabled": false
                },
                {
                    "id": "mcp-bridge",
                    "display_name": "MCP Bridge",
                    "description": "Connect MCP servers",
                    "kind": "capability",
                    "tier": "production",
                    "binary": "body-mcp-bridge",
                    "release_repo": "AMQStudio/mono-mcp-bridge",
                    "secrets": [],
                    "pairing_required": false,
                    "installed": true,
                    "configured": true,
                    "enabled": true
                }
            ]
        })),
    });
    let vm = state.gov.view_model(0);
    assert_eq!(vm.title, "Plugin Marketplace");
    assert_eq!(vm.rows.len(), 2);
    assert!(vm.rows[0].text.contains("web-search"));
    assert!(vm.rows[1].text.contains("mcp-bridge"));
}
