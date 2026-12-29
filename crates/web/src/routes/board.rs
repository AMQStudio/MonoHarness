//! Living room Board REST routes (`GET/POST /api/board`, `PATCH/DELETE /api/board/{id}`).

use super::*;
use monoharness_gateway::board::{
    BoardError, BoardItemKind, BoardItemOrigin, BoardItemPatch, add_board_item_with_origin,
    delete_board_item, list_board_items, update_board_item,
};
use serde::Deserialize;

fn board_err(e: &BoardError) -> Response {
    let status = match e {
        BoardError::InvalidSoulId
        | BoardError::InvalidPlace
        | BoardError::InvalidItemId
        | BoardError::InvalidKind
        | BoardError::MissingTitle => StatusCode::BAD_REQUEST,
        BoardError::BoardFull => StatusCode::CONFLICT,
        BoardError::NotFound => StatusCode::NOT_FOUND,
        BoardError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    err_json(status, e.code())
}

fn ensure_known_soul(s: &AppState, soul_id: &str) -> Result<String, (StatusCode, &'static str)> {
    let soul_id = monoharness_gateway::board::validate_soul_id(soul_id)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.code()))?;
    if !s.owner.soul_routable_known(&soul_id) {
        return Err((StatusCode::NOT_FOUND, "soul_not_found"));
    }
    Ok(soul_id)
}

#[derive(Deserialize)]
pub struct BoardQuery {
    soul_id: String,
    place: String,
}

#[derive(Deserialize)]
pub struct CreateBoardBody {
    soul_id: String,
    place: String,
    kind: String,
    title: String,
    #[serde(default)]
    body: String,
}

#[derive(Deserialize)]
pub struct UpdateBoardBody {
    soul_id: String,
    place: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
}

/// `GET /api/board?soul_id=...&place=...`
pub async fn board_list_handler(
    State(s): State<AppState>,
    Query(q): Query<BoardQuery>,
) -> Response {
    let soul_id = match ensure_known_soul(&s, &q.soul_id) {
        Ok(id) => id,
        Err((status, code)) => return err_json(status, code),
    };
    match list_board_items(&s.data_dir, &soul_id, &q.place) {
        Ok(items) => ok_json(json!({
            "soul_id": soul_id,
            "place": q.place.trim(),
            "items": items,
        })),
        Err(e) => board_err(&e),
    }
}

/// `POST /api/board` (`{ soul_id, place, kind, title, body }`)
pub async fn board_create_handler(
    State(s): State<AppState>,
    Json(body): Json<CreateBoardBody>,
) -> Response {
    let soul_id = match ensure_known_soul(&s, &body.soul_id) {
        Ok(id) => id,
        Err((status, code)) => return err_json(status, code),
    };
    let kind = match BoardItemKind::parse(&body.kind) {
        Ok(k) => k,
        Err(e) => return board_err(&e),
    };
    let origin_channel = s.owner.channel_by_place(body.place.trim()).map(|ch| ch.title);
    let origin_author = origin_channel
        .as_ref()
        .map(|_| s.owner.owner_display_name());
    match add_board_item_with_origin(
        &s.data_dir,
        &soul_id,
        &body.place,
        kind,
        &body.title,
        &body.body,
        BoardItemOrigin {
            source_channel: origin_channel.as_deref(),
            author_name: origin_author.as_deref(),
        },
        now_ms(&s.owner),
    ) {
        Ok(item) => {
            s.owner
                .handle()
                .notify_board_changed(&soul_id, body.place.trim());
            (StatusCode::CREATED, Json(json!({ "item": item }))).into_response()
        }
        Err(e) => board_err(&e),
    }
}

/// `PATCH /api/board/{id}` (`{ soul_id, place, kind?, title?, body? }`)
pub async fn board_update_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<UpdateBoardBody>,
) -> Response {
    let soul_id = match ensure_known_soul(&s, &body.soul_id) {
        Ok(id) => id,
        Err((status, code)) => return err_json(status, code),
    };
    let kind = match body.kind.as_deref() {
        Some(raw) => match BoardItemKind::parse(raw) {
            Ok(k) => Some(k),
            Err(e) => return board_err(&e),
        },
        None => None,
    };
    match update_board_item(
        &s.data_dir,
        &soul_id,
        &body.place,
        &id,
        BoardItemPatch {
            kind,
            title: body.title.as_deref(),
            body: body.body.as_deref(),
        },
        now_ms(&s.owner),
    ) {
        Ok(item) => {
            s.owner
                .handle()
                .notify_board_changed(&soul_id, body.place.trim());
            ok_json(json!({ "item": item }))
        }
        Err(e) => board_err(&e),
    }
}

/// `DELETE /api/board/{id}?soul_id=...&place=...`
pub async fn board_delete_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<BoardQuery>,
) -> Response {
    let soul_id = match ensure_known_soul(&s, &q.soul_id) {
        Ok(id) => id,
        Err((status, code)) => return err_json(status, code),
    };
    match delete_board_item(&s.data_dir, &soul_id, &q.place, &id) {
        Ok(()) => {
            s.owner
                .handle()
                .notify_board_changed(&soul_id, q.place.trim());
            ok_json(json!({ "ok": true, "deleted_id": id }))
        }
        Err(e) => board_err(&e),
    }
}
