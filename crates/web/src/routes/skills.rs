//! Skill list, read, create, update, delete and promote routes.
use super::*;

pub async fn skills_list_handler(
    State(s): State<AppState>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Response {
    let soul = q
        .get("soul")
        .or_else(|| q.get("soul_id"))
        .map(String::as_str);
    match s.owner.skills_list(soul).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn skills_get_handler(
    State(s): State<AppState>,
    Path(slug): Path<String>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Response {
    let soul = q
        .get("soul")
        .or_else(|| q.get("soul_id"))
        .map(String::as_str);
    match s.owner.skills_read(&slug, soul).await {
        Ok(skill) => ok_json(json!({ "skill": skill })),
        Err(e) => admin_err(&e),
    }
}

pub async fn skills_create_handler(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    match s.owner.skills_create(&body) {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn skills_update_handler(
    State(s): State<AppState>,
    Path(slug): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    match s.owner.skills_update(&slug, &body) {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn skills_delete_handler(
    State(s): State<AppState>,
    Path(slug): Path<String>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Response {
    let scope = q.get("scope").map(String::as_str);
    let soul = q
        .get("soul")
        .or_else(|| q.get("soul_id"))
        .map(String::as_str);
    match s.owner.skills_delete(&slug, scope, soul) {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

pub async fn skills_promote_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<Value>>,
) -> Response {
    let body_val = body.map_or(Value::Null, |Json(v)| v);
    let soul = body_val
        .get("soul")
        .or_else(|| body_val.get("soul_id"))
        .and_then(Value::as_str);
    let scope = body_val.get("scope").and_then(Value::as_str);
    match s.owner.skills_promote_learned(&id, soul, scope).await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}
