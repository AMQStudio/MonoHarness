//! `board.manage`: owner-only living room Board tool (`list`, `add`, `update`, `remove`).
//!
//! Lets the owner manage notes, decisions, and references purely by talking to an assistant.
//! Scoped strictly to `(prov.soul_id, prov.place)` and gated by `is_owner_trusted` (and excluded
//! from `monoharness_valve::is_for_everyone`), so external or untrusted guests can never read or
//! mutate the owner's Board.

use super::*;
use crate::board::{
    BoardError, BoardItemKind, BoardItemOrigin, BoardItemPatch, add_board_item_with_origin,
    delete_board_item, list_board_items, update_board_item,
};
use crate::waist2::ActionProvenance;

fn board_err_outcome(e: &BoardError) -> ConciergeOutcome {
    match e {
        BoardError::Io(_) => failed(e.code(), e.to_string()),
        other => refuse(
            other.code(),
            json!({ "code": other.code(), "message": other.to_string() }),
        ),
    }
}

fn required_string<'a>(
    args: &'a Map<String, Value>,
    key: &str,
) -> Result<&'a str, ConciergeOutcome> {
    match args.get(key).and_then(Value::as_str).map(str::trim) {
        Some(v) if !v.is_empty() => Ok(v),
        _ => Err(invalid_params(&format!(
            "board.manage requires non-empty string '{key}'"
        ))),
    }
}

fn optional_string<'a>(
    args: &'a Map<String, Value>,
    key: &str,
    allow_null_empty: bool,
) -> Result<Option<&'a str>, ConciergeOutcome> {
    match args.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(Value::Null) if allow_null_empty => Ok(Some("")),
        Some(_) => Err(invalid_params(&format!(
            "board.manage field '{key}' must be a string"
        ))),
    }
}

fn parse_optional_kind(
    args: &Map<String, Value>,
) -> Result<Option<BoardItemKind>, ConciergeOutcome> {
    match optional_string(args, "kind", false)? {
        None => Ok(None),
        Some(raw) => BoardItemKind::parse(raw)
            .map(Some)
            .map_err(|e| board_err_outcome(&e)),
    }
}

pub(super) async fn handle_board_manage(
    owner: &GatewayOwner,
    payload: &[u8],
    prov: Option<&ActionProvenance>,
) -> ConciergeOutcome {
    if let Err(msg) = is_owner_trusted(owner, super::CAP_BOARD_MANAGE, prov) {
        return refuse(
            "OWNER_TRUSTED_ONLY",
            json!({ "code": "OWNER_TRUSTED_ONLY", "message": msg }),
        );
    }
    let Some(prov) = prov else {
        return refuse(
            "OWNER_TRUSTED_ONLY",
            json!({
                "code": "OWNER_TRUSTED_ONLY",
                "message": "board.manage requires verified owner turn provenance",
            }),
        );
    };
    if prov.soul_id.trim().is_empty() || prov.place.trim().is_empty() {
        return invalid_params("board.manage requires a conversation soul_id and place");
    }
    let args = match parse_concierge_args(payload) {
        Ok(m) => m,
        Err(r) => return r,
    };
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let soul_id = prov.soul_id.trim();
    let place = prov.place.trim();
    let now = owner.handle().clock().now().as_millis();
    let data_dir = owner.data_dir();

    match action {
        "list" => match list_board_items(data_dir, soul_id, place) {
            Ok(items) => done(json!({ "soul_id": soul_id, "place": place, "items": items })),
            Err(e) => board_err_outcome(&e),
        },
        "add" => {
            let kind = match parse_optional_kind(&args) {
                Ok(k) => k.unwrap_or(BoardItemKind::Note),
                Err(r) => return r,
            };
            let title = match required_string(&args, "title") {
                Ok(t) => t,
                Err(r) => return r,
            };
            let body = match optional_string(&args, "body", true) {
                Ok(b) => b.unwrap_or(""),
                Err(r) => return r,
            };
            let origin_channel = owner.channel_by_place(place).map(|ch| ch.title);
            let origin_author = origin_channel
                .as_ref()
                .map(|_| owner.soul_display_name(soul_id));
            match add_board_item_with_origin(
                data_dir,
                soul_id,
                place,
                kind,
                title,
                body,
                BoardItemOrigin {
                    source_channel: origin_channel.as_deref(),
                    author_name: origin_author.as_deref(),
                },
                now,
            ) {
                Ok(item) => {
                    owner.handle().notify_board_changed(soul_id, place);
                    done(json!({ "item": item }))
                }
                Err(e) => board_err_outcome(&e),
            }
        }
        "update" => {
            let id = match required_string(&args, "id") {
                Ok(id) => id,
                Err(r) => return r,
            };
            let kind = match parse_optional_kind(&args) {
                Ok(k) => k,
                Err(r) => return r,
            };
            let title = match optional_string(&args, "title", false) {
                Ok(t) => t,
                Err(r) => return r,
            };
            let body = match optional_string(&args, "body", true) {
                Ok(b) => b,
                Err(r) => return r,
            };
            match update_board_item(
                data_dir,
                soul_id,
                place,
                id,
                BoardItemPatch { kind, title, body },
                now,
            ) {
                Ok(item) => {
                    owner.handle().notify_board_changed(soul_id, place);
                    done(json!({ "item": item }))
                }
                Err(e) => board_err_outcome(&e),
            }
        }
        "remove" => {
            let id = match required_string(&args, "id") {
                Ok(id) => id,
                Err(r) => return r,
            };
            match delete_board_item(data_dir, soul_id, place, id) {
                Ok(()) => {
                    owner.handle().notify_board_changed(soul_id, place);
                    done(json!({ "ok": true, "deleted_id": id }))
                }
                Err(e) => board_err_outcome(&e),
            }
        }
        other => refuse(
            "INVALID_ACTION",
            json!({
                "code": "INVALID_ACTION",
                "action": other,
                "allowed": ["list", "add", "update", "remove"],
                "message": format!("unknown board.manage action '{other}'"),
            }),
        ),
    }
}
