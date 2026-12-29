//! REST + SSE API handlers backing `/api/*`, plus the auth middleware.
//! Every handler talks to `Arc<GatewayOwner>` directly; no secret material
//! from `secrets.toml` is ever echoed (provider endpoints are write-only).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Router, extract::Request};
use futures_util::StreamExt;
use monoharness_gateway::interactions::{InteractionKind, InteractionSession, InteractionState};
use monoharness_gateway::{
    AdminError, AssistantScope, ConnectError, ConnectRequest, GatewayOwner,
    MAX_UPLOAD_ATTACHMENT_BYTES, PreviewEvent, SoulMemoryStats, sha256_hex,
    upload_modality_slot_for_mime,
};
use monoharness_protocol::{
    BlobPutParams, MAX_INLINE_ATTACHMENT_BYTES, ModalitySlot, OpaquePayload, Waist2Headers,
};
use serde_json::{Map, Value, json};

use crate::AppState;
use crate::artifacts::derive_session_title;
use crate::auth::{AuthError, CSRF_HEADER, ct_eq, is_loopback_host, is_own_origin};
use crate::chat_log::{self, ChatState};
use crate::sse::{
    decode_payload_value, detail_field, event_caused_by, event_id_value, event_kind, event_place,
    sse_event, value_text,
};
use crate::turn_fold::{
    ActionText, Activity, ActivityKind, ApprovalRequest, ContextText, CostSource, InlineInfo,
    JobState, NoticeLevel, Part, PartBody, PartStatus, QuestionState, SpeechRole, ToolState,
    TurnEnvelope, TurnErrorInfo, TurnEv, TurnStatus,
};
use crate::turn_registry::{ActiveTurnRegistry, ModelCallSample, TurnEvent};
use crate::working_context::{QuestionOption, TurnQuestionItem, WorkingTask, WorkingTaskStatus};
mod approvals;
mod attachments;
mod auth;
mod board;
mod chat;
pub(crate) use self::chat::ChannelWakeQueue;
mod config;
mod events;
mod messages;
mod operator;
mod plugin_contexts;
mod plugins;
mod promises;
mod questions;
pub(crate) mod sessions;
mod skills;
mod soul_photo;
mod souls;
mod status;
mod takeover;
mod tasks;
mod turn_driver;
mod turn_effects;
mod turn_error;
pub use self::{
    approvals::*, attachments::*, auth::*, board::*, chat::*, config::*, events::*, messages::*,
    operator::*, plugin_contexts::*, plugins::*, promises::*, questions::*, sessions::*, skills::*,
    soul_photo::*, souls::*, status::*, takeover::*, tasks::*,
};
use self::{turn_driver::*, turn_effects::*, turn_error::*};

const DEFAULT_SOUL_ID: &str = "soul";

/// Gateway concierge place (`builtin-concierge` owns `system:gateway`): the
/// soul-less system assistant users configure MonoHarness through by chat.
pub(crate) const CONCIERGE_PLACE: &str = "system:gateway";

// ---------------------------------------------------------------- helpers

pub fn err_json(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

pub fn err_code_json(status: StatusCode, code: &str, msg: &str) -> Response {
    (status, Json(json!({ "code": code, "error": msg }))).into_response()
}

pub fn admin_err(e: &AdminError) -> Response {
    use monoharness_gateway::souls::{
        ERR_DEFAULT_UNDELETABLE, ERR_SOUL_BOUND, ERR_SOUL_FORBIDDEN, ERR_SOUL_NOT_FOUND,
        ERR_TASK_NOT_FOUND, ERR_TENANT_MISMATCH,
    };
    let (status, error_code) = match e.code {
        -32602 => (StatusCode::BAD_REQUEST, None),
        -32601 | ERR_SOUL_NOT_FOUND | ERR_TASK_NOT_FOUND => (StatusCode::NOT_FOUND, None),
        ERR_SOUL_FORBIDDEN | ERR_TENANT_MISMATCH => (StatusCode::FORBIDDEN, None),
        ERR_DEFAULT_UNDELETABLE => (StatusCode::BAD_REQUEST, Some("DEFAULT_UNDELETABLE")),
        ERR_SOUL_BOUND => {
            let lower = e.message.to_ascii_lowercase();
            if lower.contains("rate limit") || lower.contains("rate bound") {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    Some("SOUL_CREATE_RATE_LIMITED"),
                )
            } else if lower.contains("maximum of") || lower.contains("max souls") {
                (StatusCode::CONFLICT, Some("MAX_SOULS_REACHED"))
            } else {
                (StatusCode::CONFLICT, Some("SOUL_BOUND"))
            }
        }
        _ => (StatusCode::INTERNAL_SERVER_ERROR, None),
    };
    let body = match error_code {
        Some(code) => json!({ "error": e.message, "code": code, "rpc_code": e.code }),
        None => json!({ "error": e.message, "code": e.code }),
    };
    (status, Json(body)).into_response()
}

pub fn ok_json(v: Value) -> Response {
    (StatusCode::OK, Json(v)).into_response()
}

fn now_ms(owner: &GatewayOwner) -> u64 {
    owner.handle().clock().now().as_millis()
}

fn default_soul_id(owner: &GatewayOwner) -> String {
    owner
        .souls_list()
        .ok()
        .and_then(|v| {
            v.get("default_soul_id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| DEFAULT_SOUL_ID.to_owned())
}

/// Setup-readiness from a `providers.list` payload (single source of truth for `/api/status`,
/// `/api/setup/status`, chat gating, and `/api/doctor`): only a selected model that can
/// answer counts.
#[must_use]
pub fn needs_setup_from_providers_list(list: &Value) -> bool {
    list.pointer("/current/ready").and_then(Value::as_bool) != Some(true)
}

/// Setup is needed while no selected model can answer.
pub fn needs_setup(owner: &GatewayOwner) -> bool {
    owner
        .providers_list()
        .ok()
        .is_none_or(|list| needs_setup_from_providers_list(&list))
}

/// Continues the turns that the previous process left unfinished and shows them in their chats.
/// Waits for the virtual web body first: without it a resumed turn could not reply.
pub async fn resume_interrupted_turns(state: AppState) {
    let owner = Arc::clone(&state.owner);
    tokio::spawn(async move { owner.tell_about_lost_apps().await });
    let web_body = monoharness_protocol::BodyId::new(crate::web_body::WEB_BODY_ID);
    for _ in 0..50 {
        if state.owner.handle().router().is_body_connected(&web_body) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Model calls stream only while someone listens, so listen before the first one starts.
    let hub = state.owner.handle().preview();
    let _listening = hub.subscribe();
    for turn in state.owner.resume_turns().await {
        let preview = hub.subscribe_for_soul_place(&turn.soul_id, &turn.place);
        tokio::spawn(follow_restarted_turn(state.clone(), turn, preview));
    }
}

pub(crate) fn event_timestamp_ms(ev: &Value) -> u64 {
    ev.get("timestamp_ms")
        .or_else(|| ev.get("ts_ms"))
        .or_else(|| ev.get("at_ms"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

pub(crate) fn is_internal_place(place: &str) -> bool {
    place == CONCIERGE_PLACE
        || place.starts_with("saas:")
        || place.starts_with("gateway:")
        || place.starts_with("system:")
        || place.starts_with("core:")
        || place.starts_with("plugin:")
        || place.starts_with("body:")
        || place.starts_with("cap:")
        || place.starts_with("task:")
        || place.starts_with("builtin-")
        // Where an app itself is spoken to, such as `wa:system`.
        || place.ends_with(":system")
}

/// Whether the owner can read `place` but not write there: what two assistants say to each other,
/// and a chat of a connected app, whose people are answered in that app.
fn is_only_read(place: &str) -> bool {
    monoharness_gateway::is_pair_place(place)
        || monoharness_gateway::concierge::chats::is_connected_app(place)
}

fn soul_from_place(place: &str) -> String {
    if let Some(rest) = place.strip_prefix("web:") {
        let soul = rest.split(':').next().unwrap_or("");
        if !soul.is_empty() {
            return soul.to_owned();
        }
    }
    DEFAULT_SOUL_ID.to_owned()
}

fn resolve_soul_for_place(owner: &GatewayOwner, place: &str) -> Option<String> {
    if place == CONCIERGE_PLACE {
        return Some(default_soul_id(owner));
    }
    if monoharness_gateway::is_group_place(place) {
        return owner.channel_by_place(place).map(|ch| ch.main);
    }
    let candidate = soul_from_place(place);
    if owner.soul_routable_known(&candidate) {
        return Some(candidate);
    }
    if candidate == "mono" && (place == "web:mono" || place.starts_with("web:mono:")) {
        return Some(default_soul_id(owner));
    }
    None
}

/// Finds the assistant whose log has `place`. A chat of a connected app and a task do not name it;
/// the one that wrote there last counts, because an app can move to another assistant.
async fn resolve_soul_for_task_place(owner: &GatewayOwner, place: &str) -> Option<String> {
    if place.starts_with("web:") || place == CONCIERGE_PLACE {
        return resolve_soul_for_place(owner, place);
    }
    // In the order of the list of chats, so that both choose the same one of two that are alike.
    let mut souls = std::collections::BTreeSet::from([default_soul_id(owner)]);
    let listed = owner.souls_list().unwrap_or_default();
    let rows = listed["souls"].as_array().into_iter().flatten();
    souls.extend(rows.filter_map(|row| row["soul_id"].as_str().map(str::to_owned)));
    let router = owner.handle().router();
    let id = monoharness_protocol::PlaceId::new(place);
    let mut last: Option<((bool, Option<monoharness_protocol::Time>), String)> = None;
    for soul in souls {
        // The one that has the app now comes before one that had it.
        let has_app = owner.has_app_of(Some(&soul), &id);
        let at = chat_log::last_at(owner, &soul, place).await;
        let old = || {
            let end = monoharness_gateway::app_archive::Before::END;
            let last = router.archive()?.before(&soul, place, end, 1).pop()?;
            Some(monoharness_protocol::Time::from_millis(last.at_ms))
        };
        let at = at.max(old());
        if !has_app && at.is_none() {
            continue;
        }
        let rank = (has_app, at);
        if last.as_ref().is_none_or(|(best, _)| rank > *best) {
            last = Some((rank, soul));
        }
    }
    // Nobody may have written there since the app was connected: then the old messages say whose it is.
    let in_archive = || {
        let archive = owner.handle().router().archive()?;
        let holder = archive.holder(place)?;
        Some(if holder.is_empty() {
            default_soul_id(owner)
        } else {
            holder
        })
    };
    last.map(|(_, soul)| soul)
        .or_else(in_archive)
        .or_else(|| resolve_soul_for_place(owner, place))
}

// ---------------------------------------------------------------- router

/// Builds the authenticated `/api/*` router; `state` seeds the auth layer.
pub fn api_router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/status", get(status_handler))
        .route("/conversations", get(conversations_handler))
        .route("/board", get(board_list_handler).post(board_create_handler))
        .route(
            "/board/{id}",
            patch(board_update_handler).delete(board_delete_handler),
        )
        .route("/chats/file", get(crate::plugin_ui::chat_file_handler))
        .route("/search", get(search_handler))
        .route("/channels", post(channels_create_handler))
        .route(
            "/channels/from-message",
            post(channels_from_message_handler),
        )
        .route(
            "/channels/{id}",
            patch(channels_patch_handler).delete(channels_delete_handler),
        )
        .route("/setup/status", get(setup_status_handler))
        .route("/setup/detect", get(setup_detect_handler))
        .route("/setup/connect", post(setup_connect_handler))
        .route("/souls", get(souls_list_handler).post(souls_create_handler))
        .route(
            "/souls/{id}",
            patch(souls_update_handler).delete(souls_delete_handler),
        )
        .route(
            "/souls/{id}/photo",
            get(soul_photo_get_handler)
                .post(soul_photo_upload_handler)
                .delete(soul_photo_delete_handler)
                .layer(DefaultBodyLimit::max(MAX_AVATAR_BYTES + 64 * 1024)),
        )
        .route(
            "/souls/{id}/sessions",
            get(sessions_list_handler).post(sessions_create_handler),
        )
        .route("/sessions/import", post(session_import_handler))
        .route(
            "/sessions/{place}",
            get(session_get_handler)
                .patch(session_patch_handler)
                .delete(session_delete_handler),
        )
        .route("/sessions/{place}/fork", post(session_fork_handler))
        .route("/sessions/{place}/messages", get(messages_handler))
        .route("/sessions/{place}/welcome", post(session_welcome_handler))
        .route("/messages/{id}/route", post(message_route_handler))
        .route("/messages/{id}/kept", delete(message_kept_delete_handler))
        .route("/proposals/{id}", post(proposal_action_handler))
        .route("/places/{place}/quiet", get(place_quiet_handler))
        .route("/sessions/{place}/chat", post(chat_handler))
        .route(
            "/sessions/{place}/takeover",
            get(takeover_get_handler).post(takeover_start_handler),
        )
        .route("/sessions/{place}/return", post(takeover_return_handler))
        .route("/sessions/{place}/owner-reply", post(owner_reply_handler))
        .route("/sessions/{place}/cancel", post(cancel_handler))
        .route("/sessions/{place}/regenerate", post(regenerate_handler))
        .route("/turns/feedback", post(feedback_handler))
        .route("/turns/active", get(active_turns_handler))
        .route("/turns/metrics", get(turn_metrics_export_handler))
        .route("/turns/{turn_id}/stream", get(turn_stream_handler))
        .route("/tasks/{id}/changes", get(task_changes_handler))
        .route("/tasks/{id}/restore", post(task_restore_handler))
        .route("/tasks/{id}/reapply", post(task_reapply_handler))
        .route(
            "/attachments",
            post(attachment_post_handler).layer(DefaultBodyLimit::max(
                MAX_UPLOAD_ATTACHMENT_BYTES + 1024 * 1024,
            )),
        )
        .route("/attachments/{handle}", get(attachment_get_handler))
        .route("/config/schema", get(config_schema_handler))
        .route(
            "/config",
            get(config_get_handler).patch(config_patch_handler),
        )
        .route("/providers/presets", get(providers_presets_handler))
        .route("/mcp-servers", get(mcp_servers_list_handler))
        .route(
            "/providers",
            get(providers_list_handler).post(providers_add_handler),
        )
        .route("/providers/{id}", patch(provider_enabled_handler))
        .route(
            "/providers/{id}/models",
            get(provider_models_list_handler).patch(provider_model_enabled_handler),
        )
        .route("/providers/{id}/secret", post(provider_secret_handler))
        .route("/models", get(models_list_handler))
        .route("/plugins", get(plugins_list_handler))
        .route("/marketplace", get(marketplace_handler))
        .route("/plugins/install", post(plugins_install_handler))
        .route("/plugins/{id}", delete(plugin_remove_handler))
        .route("/plugins/{id}/remove", post(plugin_remove_handler))
        .route("/plugins/{id}/uninstall", post(plugin_remove_handler))
        .route("/plugins/{id}/start", post(plugin_start_handler))
        .route("/plugins/{id}/stop", post(plugin_stop_handler))
        .route("/plugins/{id}/restart", post(plugin_restart_handler))
        .route("/plugins/{id}/enable", post(plugin_enable_true_handler))
        .route("/plugins/{id}/disable", post(plugin_enable_false_handler))
        .route(
            "/plugins/{id}/config",
            get(plugin_config_get_handler).put(plugin_config_put_handler),
        )
        .route("/plugins/{id}/pair", post(plugin_pair_handler))
        .route(
            "/plugins/{id}/context",
            get(plugin_context_get_handler).put(plugin_context_put_handler),
        )
        .route("/sessions/{place}/contexts", get(session_contexts_handler))
        .route("/approvals", get(approvals_list_handler))
        .route("/approvals/{id}/resolve", post(approval_resolve_handler))
        .route("/delegations", get(delegations_handler))
        .route("/events/stream", get(events_stream_handler))
        .route(
            "/plugins/contributions",
            get(crate::plugin_ui::contributions_handler),
        )
        .route(
            "/plugins/{id}/icon",
            get(crate::plugin_ui::plugin_icon_handler),
        )
        .route(
            "/plugins/{id}/ui/{*path}",
            get(crate::plugin_ui::ui_asset_handler),
        )
        .route(
            "/plugins/{id}/ui/invoke",
            post(crate::plugin_ui::ui_invoke_handler),
        )
        .route(
            "/plugins/{id}/blob/{handle}",
            get(crate::plugin_ui::plugin_blob_handler),
        )
        .route("/usage", get(usage_handler))
        .route("/people", get(people_handler))
        .route(
            "/people/{actor}/abilities",
            get(person_abilities_handler).patch(person_ability_set_handler),
        )
        .route("/people/links", post(people_link_create_handler))
        .route(
            "/people/links/{id}",
            axum::routing::delete(people_link_delete_handler),
        )
        .route("/promises", get(promises_handler))
        .route("/jobs", get(jobs_handler))
        .route("/schedules", get(schedules_handler))
        .route(
            "/schedules/{id}",
            axum::routing::patch(schedule_change_handler).delete(schedule_delete_handler),
        )
        .route(
            "/plugins/ui-visibility",
            get(crate::plugin_ui::ui_visibility_get_handler)
                .put(crate::plugin_ui::ui_visibility_put_handler),
        )
        .route("/activity", get(activity_handler))
        .route("/changes", get(changes_handler))
        .route("/events/query", get(events_query_handler))
        .route("/events/{id}/explain", get(event_explain_handler))
        .route("/policy", get(policy_handler))
        .route("/doctor", get(doctor_handler))
        .route("/rbac", get(rbac_get_handler).patch(rbac_patch_handler))
        .route("/souls/{id}/reset", post(soul_reset_handler))
        .route("/sessions", get(all_sessions_list_handler))
        .route("/questions", get(questions_list_handler))
        .route("/questions/{id}/reply", post(question_reply_handler))
        .route("/questions/{id}/dismiss", post(question_dismiss_handler))
        .route("/interactions", get(interactions_list_handler))
        .route(
            "/interactions/{id}/submit",
            post(interactions_submit_handler),
        )
        .route("/interactions/{id}/again", post(interactions_again_handler))
        .route(
            "/interactions/{id}/cancel",
            post(interactions_cancel_handler),
        )
        .route(
            "/skills",
            get(skills_list_handler).post(skills_create_handler),
        )
        .route(
            "/skills/{slug}",
            get(skills_get_handler)
                .put(skills_update_handler)
                .delete(skills_delete_handler),
        )
        .route("/skills/learned/{id}/promote", post(skills_promote_handler))
        .route(
            "/turns/spills/{turn_id}/{file}",
            get(turn_spill_get_handler),
        )
        .route("/update/check", get(update_check_handler))
        .layer(middleware::from_fn_with_state(state, require_api_auth))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_places_are_hidden_from_sidebar_sessions() {
        assert!(is_internal_place("saas:workspace"));
        assert!(is_internal_place("gateway:model"));
        assert!(is_internal_place("system:gateway"));
        assert!(is_internal_place("core:body_state"));
        assert!(is_internal_place("task:act-1"));
        assert!(is_internal_place("wa:system"));
        assert!(!is_internal_place("web:soul"));
        assert!(!is_internal_place("web:soul:abc123"));
    }

    #[test]
    fn every_question_of_a_form_reaches_the_card() {
        let sess = InteractionSession {
            id: "ix-1".to_owned(),
            title: "Pertanyaan klarifikasi".to_owned(),
            prompt: "Pilih salah satu".to_owned(),
            plugin_id: None,
            kind: InteractionKind::Form {
                fields: vec![
                    monoharness_gateway::interactions::InteractionField {
                        key: "pilihan".to_owned(),
                        label: "Mau dibuatkan apa?".to_owned(),
                        description: String::new(),
                        options: vec![
                            "laporan".to_owned(),
                            "ringkasan".to_owned(),
                            "ide lain".to_owned(),
                        ],
                        default_value: None,
                    },
                    monoharness_gateway::interactions::InteractionField {
                        key: "ide_lain".to_owned(),
                        label: "Tulis idemu".to_owned(),
                        description: String::new(),
                        options: Vec::new(),
                        default_value: None,
                    },
                ],
            },
            state: InteractionState::Pending,
            created_at_ms: 1,
            updated_at_ms: 1,
            result: None,
            asks: None,
            soul_id: None,
            auto_start_plugin: None,
        };
        let q = interaction_to_turn_question(&sess).expect("question");
        let labels: Vec<&str> = q.fields.iter().map(|f| f.label.as_str()).collect();
        assert_eq!(labels, vec!["Mau dibuatkan apa?", "Tulis idemu"]);
        assert!(q.options.is_empty() && !q.custom);

        // One question with a few answers is a plain question.
        let mut one = sess;
        let InteractionKind::Form { fields } = &mut one.kind else {
            unreachable!()
        };
        fields.truncate(1);
        let q = interaction_to_turn_question(&one).expect("question");
        let labels: Vec<&str> = q.options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(labels, vec!["laporan", "ringkasan", "ide lain"]);
        assert!(q.fields.is_empty() && q.custom);
    }

    #[test]
    fn safe_detail_projects_skill_read_args_and_nested_skill() {
        let args = project_safe_detail(
            Some(json!({ "slug": "frontend-interactive" })),
            str::to_owned,
        )
        .expect("args projected");
        assert_eq!(args["slug"], "frontend-interactive");

        let result = project_safe_detail(
            Some(json!({
                "ok": true,
                "skill": {
                    "slug": "frontend-interactive",
                    "name": "Interactive Frontend & Web Apps",
                    "description": "desc",
                    "content": "# SOP",
                    "source": "plugin",
                    "scope": "global",
                    "enabled": true
                }
            })),
            str::to_owned,
        )
        .expect("result projected");
        assert_eq!(result["slug"], "frontend-interactive");
        assert_eq!(result["name"], "Interactive Frontend & Web Apps");
        assert_eq!(result["content"], "# SOP");
        assert_eq!(result["enabled"], true);
    }

    #[test]
    fn plugin_status_requires_evidence_for_running() {
        assert_eq!(plugin_status("running", Some(42), false), "running");
        assert_eq!(plugin_status("running", None, true), "running");
        assert_eq!(plugin_status("running", None, false), "error");
        assert_eq!(plugin_status("failed", Some(42), true), "error");
        assert_eq!(plugin_status("needs_setup", None, false), "error");
        assert_eq!(plugin_status("stopped", None, false), "stopped");
        assert_eq!(plugin_status("starting", None, false), "stopped");
        assert_eq!(plugin_status("anything_else", None, false), "stopped");
    }

    #[test]
    fn upstream_status_parses_plausible_codes_only() {
        use monoharness_gateway::http_status_in;
        assert_eq!(http_status_in("HTTP 429: quota"), Some(429));
        assert_eq!(http_status_in("status_code=503"), Some(503));
        assert_eq!(http_status_in("model call failed in 123ms"), None);
        assert_eq!(http_status_in("no codes here"), None);
    }

    #[test]
    fn classify_maps_known_failure_shapes() {
        let err = classify_turn_error("model call failed (rate_limit, model 'x'): HTTP 429 quota");
        assert_eq!(err.code, "rate_limited");
        assert_eq!(err.upstream_status, Some(429));
        assert!(err.detail.contains("429"));

        let err = classify_turn_error("authentication failed: invalid api key");
        assert_eq!(err.code, "provider_auth_failed");
        assert_eq!(err.upstream_status, Some(401));

        let err = classify_turn_error("model 'gpt-x' not found (404)");
        assert_eq!(err.code, "model_not_found");

        let err = classify_turn_error("no connected body owns target place");
        assert_eq!(err.code, "place_not_routed");

        // The reference of the error ends in 401. The key has nothing to do with it.
        let err = classify_turn_error(
            r#"model: model call failed (server, model 'x', latency 3943ms): {"code":"unavailable","message":"This service is temporarily unavailable.","reference":"b7f50bba-a620-5ca66f95b401"}"#,
        );
        assert_eq!(err.code, "upstream_error");

        let err = classify_turn_error("something odd happened");
        assert_eq!(err.code, "turn_failed");
        assert_eq!(err.detail, "something odd happened");

        let err = classify_turn_error("no_progress: repeated workspace_list_dir 11 times");
        assert_eq!(err.code, "no_progress");
        assert!(err.detail.contains("no_progress"));
    }

    #[test]
    fn iso_from_ms_known_values() {
        assert_eq!(iso_from_ms(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_from_ms(1_700_000_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(iso_from_ms(86_400_000), "1970-01-02T00:00:00Z");
    }

    #[test]
    fn extract_turn_error_reads_receipt_reason_code() {
        let events = vec![
            json!({"id": 1, "place": "web:soul", "kind": "percept"}),
            json!({"id": 2, "place": "web:soul", "kind": "receipt",
                   "detail": {"detail_kind": "receipt", "outcome": "refused",
                              "reason_code": "ERR_UNKNOWN_PLACE",
                              "detail": "no connected body owns target place"}}),
        ];
        let err = extract_turn_error(&events, "web:soul").expect("receipt error");
        assert_eq!(err.code, "place_not_routed");
        assert!(err.detail.contains("ERR_UNKNOWN_PLACE"));
    }

    #[test]
    fn only_a_selected_model_that_can_answer_ends_setup() {
        let list = |ready: bool| {
            json!({
                "current": { "provider": Value::Null, "model": "", "ready": ready },
                "providers": [{ "id": "openai", "keyless": false, "key_set": true }]
            })
        };
        assert!(needs_setup_from_providers_list(&list(false)));
        assert!(!needs_setup_from_providers_list(&list(true)));
        assert!(needs_setup_from_providers_list(&json!({})));
    }

    #[test]
    fn extract_turn_error_ignores_premature_speak_with_pending_tool() {
        let events = vec![
            json!({"id": 1, "place": "web:soul", "kind": "percept"}),
            json!({"id": 2, "place": "web:soul", "kind": "withheld",
                   "detail": {"detail_kind": "withheld", "reason": "premature_speak_with_pending_tool"}}),
        ];
        assert!(extract_turn_error(&events, "web:soul").is_none());

        let policy_events = vec![
            json!({"id": 1, "place": "web:soul", "kind": "percept"}),
            json!({"id": 2, "place": "web:soul", "kind": "withheld",
                   "detail": {"detail_kind": "withheld", "reason": "policy_blocked"}}),
        ];
        let err = extract_turn_error(&policy_events, "web:soul").expect("non-pending withheld");
        let payload = err.payload();
        assert_eq!(payload["code"], json!("reply_withheld"));
        assert_eq!(payload["user_message"], payload["message"]);
        assert_eq!(payload["technical_detail"], payload["detail"]);
    }

    #[test]
    fn derive_session_title_strips_attachment_lines_and_bounds_length() {
        let raw = "[attachment:att_1]\n  Summarize Q3 financial slides  \nSecond line";
        assert_eq!(
            crate::artifacts::derive_session_title(raw).as_deref(),
            Some("Summarize Q3 financial slides")
        );
        let att_only = "[attachment:att_1]\n[staged_workspace_file: path=\".uploads/a.pptx\"]";
        assert_eq!(crate::artifacts::derive_session_title(att_only), None);
    }

    #[test]
    fn dedup_flush_deltas_prevents_double_emit_after_preview_end() {
        // Case 1: Single wake streamed "Hello world", PreviewEvent::End cleared
        // current_draft while preserving last_emitted_draft = "Hello world".
        let texts = vec!["Hello world".to_owned()];
        let deltas = dedup_flush_deltas(&texts, "", "Hello world", "Hello world");
        assert!(deltas.is_empty(), "expected no duplicate delta: {deltas:?}");

        // Case 2: Multi-wake (tool call) where wake 1 streamed "Checking..."
        // and wake 2 streamed "Done!".
        let deltas2 = dedup_flush_deltas(&["Done!".to_owned()], "", "Done!", "Checking...Done!");
        assert!(
            deltas2.is_empty(),
            "expected no duplicate delta: {deltas2:?}"
        );

        // Case 3: Partial draft streamed "Hel", final chat.speak is "Hello".
        let deltas3 = dedup_flush_deltas(&["Hello".to_owned()], "", "Hel", "Hel");
        assert_eq!(deltas3, vec!["lo".to_owned()]);

        // Case 4: Non-streaming provider (no draft emitted yet).
        let deltas4 = dedup_flush_deltas(&["Full reply".to_owned()], "", "", "");
        assert_eq!(deltas4, vec!["Full reply".to_owned()]);
    }

    #[test]
    fn parse_approval_decision_accepts_approved_approve_and_decision() {
        assert_eq!(
            parse_approval_decision(&json!({ "approved": true })),
            Ok(true)
        );
        assert_eq!(
            parse_approval_decision(&json!({ "approved": false })),
            Ok(false)
        );
        assert_eq!(
            parse_approval_decision(&json!({ "approve": true })),
            Ok(true)
        );
        assert_eq!(
            parse_approval_decision(&json!({ "decision": "approve" })),
            Ok(true)
        );
        assert_eq!(
            parse_approval_decision(&json!({ "decision": "approved" })),
            Ok(true)
        );
        assert_eq!(
            parse_approval_decision(&json!({ "decision": "deny" })),
            Ok(false)
        );
        assert_eq!(
            parse_approval_decision(&json!({ "decision": "denied" })),
            Ok(false)
        );
        assert!(parse_approval_decision(&json!({ "decision": "maybe" })).is_err());
    }

    #[test]
    fn plugin_install_err_maps_upstream_404_and_download_failures() {
        let not_found = plugin_install_err(&AdminError::server(
            "download failed for 'https://api.github.com/repos/a/b/releases/latest': HTTP 404 Not Found"
                .to_owned(),
        ));
        assert_eq!(not_found.status(), StatusCode::NOT_FOUND);

        let bad_gateway = plugin_install_err(&AdminError::server(
            "download failed for 'https://api.github.com/repos/a/b/releases/latest': connection refused"
                .to_owned(),
        ));
        assert_eq!(bad_gateway.status(), StatusCode::BAD_GATEWAY);

        let invalid = plugin_install_err(&AdminError::invalid_params("invalid repo".to_owned()));
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);

        let no_release = plugin_install_err(&AdminError::server(
            "No prebuilt release published yet for AMQStudio/mono-whatsapp".to_owned(),
        ));
        assert_eq!(no_release.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn extract_turn_error_distinguishes_budget_doom_loop_and_tool_failure() {
        let budget = vec![json!({
            "place": "web:soul",
            "kind": "withheld",
            "detail": { "detail_kind": "withheld", "reason": "daily_token_budget_exhausted" }
        })];
        let b_err = extract_turn_error(&budget, "web:soul").expect("budget error");
        assert_eq!(b_err.code, "daily_token_budget_exhausted");

        // Too many unanswered questions is not the daily limit.
        let unanswered = vec![json!({
            "place": "web:soul",
            "kind": "door_verdict",
            "detail": {
                "detail_kind": "door_verdict",
                "rule": "valve.approval.untrusted_prompts_per_hour",
                "verdict": "refuse: oversight_budget_exhausted"
            }
        })];
        let u_err = extract_turn_error(&unanswered, "web:soul").expect("unanswered questions");
        assert_eq!(u_err.code, "unanswered_questions");

        let failed_budget = vec![json!({
            "place": "web:soul",
            "kind": "verdict",
            "payload": r#"{"reason":"budget_exhausted"}"#,
            "detail": { "detail_kind": "verdict", "label": "turn.failed" }
        })];
        let fb_err = extract_turn_error(&failed_budget, "web:soul").expect("turn.failed budget");
        assert_eq!(fb_err.code, "daily_token_budget_exhausted");

        let tool_fail = vec![
            json!({
                "place": "web:soul",
                "kind": "action",
                "detail": { "detail_kind": "action", "action_id": "act-9", "capability_id": "workspace.edit" }
            }),
            json!({
                "place": "web:soul",
                "kind": "receipt",
                "detail": { "detail_kind": "receipt", "action_id": "act-9", "outcome": "failed", "reason_code": "ERR_EDIT_FAILED" }
            }),
        ];
        let t_err = extract_turn_error(&tool_fail, "web:soul").expect("tool error");
        assert_eq!(t_err.code, "tool_failed");

        let doom = vec![
            json!({
                "place": "web:soul",
                "kind": "action",
                "detail": { "detail_kind": "action", "action_id": "act-10", "capability_id": "workspace.edit" }
            }),
            json!({
                "place": "web:soul",
                "kind": "receipt",
                "detail": { "detail_kind": "receipt", "action_id": "act-10", "outcome": "refused", "reason_code": "tool_loop_brake" }
            }),
        ];
        let d_err = extract_turn_error(&doom, "web:soul").expect("doom error");
        assert_eq!(d_err.code, "doom_loop");
    }

    #[test]
    fn admin_err_maps_soul_bounds_to_4xx_never_500() {
        use monoharness_gateway::souls::{
            ERR_DEFAULT_UNDELETABLE, ERR_SOUL_BOUND, ERR_SOUL_FORBIDDEN, ERR_SOUL_NOT_FOUND,
            ERR_TASK_NOT_FOUND, ERR_TENANT_MISMATCH,
        };
        let rate = admin_err(&AdminError::new(
            ERR_SOUL_BOUND,
            "assistant creation rate limit reached (6 per hour); try again later",
        ));
        assert_eq!(rate.status(), StatusCode::TOO_MANY_REQUESTS);

        let max = admin_err(&AdminError::new(
            ERR_SOUL_BOUND,
            "maximum of 8 assistants reached; delete an unused assistant before creating another",
        ));
        assert_eq!(max.status(), StatusCode::CONFLICT);

        let dup = admin_err(&AdminError::new(
            ERR_SOUL_BOUND,
            "soul_id already exists: sales",
        ));
        assert_eq!(dup.status(), StatusCode::CONFLICT);

        assert_eq!(
            admin_err(&AdminError::new(ERR_SOUL_NOT_FOUND, "missing")).status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            admin_err(&AdminError::new(ERR_TASK_NOT_FOUND, "missing")).status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            admin_err(&AdminError::new(ERR_SOUL_FORBIDDEN, "denied")).status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            admin_err(&AdminError::new(ERR_TENANT_MISMATCH, "mismatch")).status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            admin_err(&AdminError::new(ERR_DEFAULT_UNDELETABLE, "default")).status(),
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn derive_session_title_strips_bracket_prefixes_and_imperative_filler() {
        assert_eq!(
            derive_session_title("[NORMAL] Jelaskan singkat cara kerja Rust ownership"),
            Some("Kerja Rust ownership".to_owned())
        );
        assert_eq!(
            derive_session_title(
                "[attachment:att_1]\n  Summarize Q3 financial slides  \nSecond line"
            ),
            Some("Summarize Q3 financial slides".to_owned())
        );
    }

    #[test]
    fn clean_promise_condition_filters_internal_fragments_and_bells_distinguish_scheduled_alerts() {
        assert_eq!(
            clean_promise_condition(r#"{"effect":"notify","response":"ack"}"#),
            None
        );
        assert_eq!(
            clean_promise_condition(r#"{"condition":"Remind user at 9am","effect":"notify"}"#),
            Some("Remind user at 9am".to_owned())
        );
        let sched = format_schedule_promise_item(
            &json!({
                "id": "sch-1",
                "label": "Morning brief",
                "prompt": "Send morning brief",
                "place": "web:soul",
                "soul_id": "soul",
                "next_due_ms": 2000,
                "cron": "0 9 * * *",
                "status": "active",
            }),
            1000,
        )
        .expect("formatted schedule");
        assert_eq!(sched["text"], json!("Morning brief"));
        assert_eq!(sched["due_ms"], json!(2000));

        assert_eq!(
            sessions::active_schedule_count_for(std::slice::from_ref(&sched), "web:soul", "soul"),
            1
        );
    }

    #[test]
    fn dedup_flush_deltas_drops_near_duplicate_preambles() {
        let deltas = dedup_flush_deltas(
            &[
                "Sebentar ya, saya akan mengecek dulu.".to_owned(),
                "Selesai, file sudah dibuat.".to_owned(),
            ],
            "",
            "",
            "Sebentar ya, saya mengecek dulu.",
        );
        assert_eq!(deltas, vec!["Selesai, file sudah dibuat.".to_owned()]);
    }

    #[test]
    fn classify_turn_error_maps_relay_connection_failure_accurately() {
        let err = classify_turn_error(
            "model: model call failed (server): Web stream error\nCause: error sending request for url (http://127.0.0.1:4319/api/relay/chat/completions)",
        );
        assert_eq!(err.code, "provider_connection_failed");
        assert!(err.message.contains("connection"), "{}", err.message);
        assert!(!err.message.contains("127.0.0.1"), "{}", err.message);
    }
}
