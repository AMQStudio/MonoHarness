//! End-to-end HTTP + prompt-context tests for the universal living room Board API (`/api/board`).

use std::sync::Arc;

use axum::http::StatusCode;
use serde_json::json;

use crate::common::{self, CaptureProvider, send_json};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn board_api_crud_validation_and_runtime_context_injection() {
    let provider = Arc::new(CaptureProvider::default());
    let (env, _clock) =
        common::boot_valve_env(1_700_000_000_000, provider.clone(), false, true).await;

    // Starts empty.
    let (st, list) = send_json(
        &env,
        "GET",
        "/api/board?soul_id=soul&place=web%3Asoul",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "list failed: {list}");
    assert_eq!(list["items"], json!([]));

    // Rejects invalid soul_id, unknown soul_id, invalid kind, and missing title.
    let (st, _) = send_json(&env, "GET", "/api/board?soul_id=..&place=web%3Asoul", None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(
        &env,
        "GET",
        "/api/board?soul_id=ghost&place=web%3Asoul",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = send_json(
        &env,
        "POST",
        "/api/board",
        Some(json!({ "soul_id": "soul", "place": "web:soul", "kind": "task", "title": "Nope" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(
        &env,
        "POST",
        "/api/board",
        Some(json!({ "soul_id": "soul", "place": "web:soul", "kind": "note", "title": "   " })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let mut board_rx = env.state.owner.handle().subscribe_board_changed();

    // Create a Decision item.
    let (st, created) = send_json(
        &env,
        "POST",
        "/api/board",
        Some(json!({
            "soul_id": "soul",
            "place": "web:soul",
            "kind": "decision",
            "title": "Editorial monochrome UI",
            "body": "Keep chats calm and uncluttered."
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create failed: {created}");
    assert_eq!(
        board_rx.try_recv().ok(),
        Some(("soul".to_owned(), "web:soul".to_owned()))
    );
    let id = created["item"]["id"].as_str().expect("id").to_owned();
    assert_eq!(created["item"]["kind"], "decision");

    // Update it.
    let (st, patched) = send_json(
        &env,
        "PATCH",
        &format!("/api/board/{id}"),
        Some(json!({
            "soul_id": "soul",
            "place": "web:soul",
            "title": "Editorial monochrome UI v2"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "patch failed: {patched}");
    assert_eq!(patched["item"]["title"], "Editorial monochrome UI v2");
    assert_eq!(
        board_rx.try_recv().ok(),
        Some(("soul".to_owned(), "web:soul".to_owned()))
    );

    // Sending a chat message injects the active Board item into the Reason prompt.
    let (st, _) = send_json(
        &env,
        "POST",
        "/api/sessions/web%3Asoul/chat",
        Some(json!({ "text": "Remind me what we decided?" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let mut saw_board = false;
    for _ in 0..40 {
        let prompts = provider.prompts.lock().unwrap().clone();
        if prompts.iter().any(|p| {
            p.contains("[ROOM BOARD — LIVING CONTEXT]")
                && p.contains(
                    "[decision] Editorial monochrome UI v2: Keep chats calm and uncluttered.",
                )
        }) {
            saw_board = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(
        saw_board,
        "expected Board block in Reason prompt: {:?}",
        provider.prompts.lock().unwrap()
    );

    // Delete item and confirm empty.
    let (st, deleted) = send_json(
        &env,
        "DELETE",
        &format!("/api/board/{id}?soul_id=soul&place=web%3Asoul"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "delete failed: {deleted}");
    assert_eq!(deleted["ok"], true);
    assert_eq!(
        board_rx.try_recv().ok(),
        Some(("soul".to_owned(), "web:soul".to_owned()))
    );
    let (st, after) = send_json(
        &env,
        "GET",
        "/api/board?soul_id=soul&place=web%3Asoul",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(after["items"], json!([]));
}
