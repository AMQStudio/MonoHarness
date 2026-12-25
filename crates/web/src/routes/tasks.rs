//! Task reversible file change routes (`GET /api/tasks/{id}/changes`, `restore`, `reapply`).

use super::*;

fn query_soul(q: &Value) -> Option<&str> {
    q.get("soul_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn task_changes_response(res: Result<Value, (u16, Value)>) -> Response {
    match res {
        Ok(val) => ok_json(val),
        Err((status, val)) => {
            let code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            (code, Json(val)).into_response()
        }
    }
}

/// `GET /api/tasks/{id}/changes`; most turns change no file, which is no error.
pub async fn task_changes_handler(
    State(s): State<AppState>,
    Path(task_id): Path<String>,
    Query(q): Query<Value>,
) -> Response {
    let changes = s
        .owner
        .task_changes_call("list", &task_id, &[], query_soul(&q))
        .await;
    match changes {
        Err((404, _)) => {
            ok_json(json!({ "state": "applied", "running": false, "files": [], "skipped": [] }))
        }
        other => task_changes_response(other),
    }
}

/// `POST /api/tasks/{id}/restore` `{force?: [path], soul_id?: string}`
pub async fn task_restore_handler(
    State(s): State<AppState>,
    Path(task_id): Path<String>,
    body: Option<Json<Value>>,
) -> Response {
    let payload = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let force: Vec<String> = payload
        .get("force")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    task_changes_response(
        s.owner
            .task_changes_call("restore", &task_id, &force, query_soul(&payload))
            .await,
    )
}

/// `POST /api/tasks/{id}/reapply` `{force?: [path], soul_id?: string}`
pub async fn task_reapply_handler(
    State(s): State<AppState>,
    Path(task_id): Path<String>,
    body: Option<Json<Value>>,
) -> Response {
    let payload = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let force: Vec<String> = payload
        .get("force")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    task_changes_response(
        s.owner
            .task_changes_call("reapply", &task_id, &force, query_soul(&payload))
            .await,
    )
}
