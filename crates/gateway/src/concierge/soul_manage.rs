//! `system.soul_manage`: creating, listing and retiring assistants.
use super::*;

fn resolve_soul_epoch(owner: &GatewayOwner, soul_id: &str) -> Result<u64, String> {
    let listed = owner.souls_list().map_err(|e| e.message)?;
    listed
        .get("souls")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|s| s.get("soul_id").and_then(Value::as_str) == Some(soul_id))
                .and_then(|s| s.get("epoch").and_then(Value::as_u64))
        })
        .ok_or_else(|| format!("soul '{soul_id}' not found"))
}

pub(super) async fn handle_soul_manage(
    owner: &GatewayOwner,
    payload: &[u8],
    prov: Option<&crate::waist2::ActionProvenance>,
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_optional_json_object(payload) {
        Ok(m) => m,
        Err(msg) => return invalid_params(&msg),
    };
    let action = req_non_empty_str(&args, "action").unwrap_or("list");
    match action {
        "list" => match owner.souls_list() {
            Ok(v) => {
                let souls = v.get("souls").cloned().unwrap_or(json!([]));
                let active = souls.as_array().map_or(0, Vec::len);
                done(json!({
                    "ok": true,
                    "action": "list",
                    "souls": souls,
                    "default_soul_id": v.get("default_soul_id").cloned().unwrap_or(json!("soul")),
                    "limits": {
                        "active": active,
                        "max_assistants": crate::souls::MAX_SOULS_PER_TENANT,
                        "max_created_per_hour": crate::souls::CREATE_RATE_PER_HOUR,
                    },
                }))
            }
            Err(e) => refuse(
                "SOUL_LIST_FAILED",
                json!({ "code": "SOUL_LIST_FAILED", "message": e.message }),
            ),
        },
        "create" => {
            let display_name = req_non_empty_str(&args, "display_name")
                .or_else(|| req_non_empty_str(&args, "name"));
            let soul_id = req_non_empty_str(&args, "soul_id")
                .or_else(|| req_non_empty_str(&args, "id"))
                .map(ToOwned::to_owned)
                .or_else(|| {
                    display_name.map(|n| {
                        let slug: String = n
                            .chars()
                            .map(|c| {
                                if c.is_ascii_alphanumeric() {
                                    c.to_ascii_lowercase()
                                } else {
                                    '-'
                                }
                            })
                            .collect();
                        slug.trim_matches('-').to_owned()
                    })
                })
                .filter(|s| !s.is_empty());
            let Some(sid) = soul_id else {
                return refuse(
                    "MISSING_SOUL_ID",
                    json!({ "code": "MISSING_SOUL_ID", "message": "create requires 'soul_id' or 'display_name'" }),
                );
            };
            let mut create_params = Map::new();
            create_params.insert("soul_id".to_owned(), json!(sid));
            let idem_key = req_non_empty_str(&args, "idempotency_key")
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| {
                    format!(
                        "concierge-{sid}-{}",
                        owner.handle().clock().now().as_millis()
                    )
                });
            create_params.insert("idempotency_key".to_owned(), json!(idem_key));
            populate_soul_mutation_params(&args, &mut create_params, display_name);
            match owner.souls_create(&Value::Object(create_params)) {
                Ok(soul) => {
                    let activated = soul
                        .get("soul_id")
                        .and_then(Value::as_str)
                        .and_then(|id| owner.souls_activate(id).ok())
                        .unwrap_or(soul);
                    done(json!({ "ok": true, "action": "create", "soul": activated }))
                }
                Err(e) => refuse(
                    "SOUL_CREATE_FAILED",
                    json!({ "code": "SOUL_CREATE_FAILED", "message": e.message }),
                ),
            }
        }
        "update" => {
            let Some(sid) =
                req_non_empty_str(&args, "soul_id").or_else(|| req_non_empty_str(&args, "id"))
            else {
                return refuse(
                    "MISSING_SOUL_ID",
                    json!({ "code": "MISSING_SOUL_ID", "message": "update requires 'soul_id'" }),
                );
            };
            let epoch = match args.get("expected_epoch").and_then(Value::as_u64) {
                Some(e) => e,
                None => match resolve_soul_epoch(owner, sid) {
                    Ok(e) => e,
                    Err(msg) => {
                        return refuse(
                            "SOUL_NOT_FOUND",
                            json!({ "code": "SOUL_NOT_FOUND", "message": msg }),
                        );
                    }
                },
            };
            let mut update_params = Map::new();
            update_params.insert("soul_id".to_owned(), json!(sid));
            update_params.insert("expected_epoch".to_owned(), json!(epoch));
            let display_name = req_non_empty_str(&args, "display_name")
                .or_else(|| req_non_empty_str(&args, "name"));
            populate_soul_mutation_params(&args, &mut update_params, display_name);
            let new = (update_params.get("config_patch"))
                .and_then(|patch| patch["soul"]["instructions"].as_str());
            let old = owner.soul_record(sid).and_then(|soul| soul.instructions());
            if let (Some(new), Some(old)) = (new, old)
                && let Some(refused) = chats::taught_elsewhere(owner, prov, sid, &old, new).await
            {
                return refused;
            }
            match owner.souls_update(&Value::Object(update_params)).await {
                Ok(soul) => done(json!({ "ok": true, "action": "update", "soul": soul })),
                Err(e) => refuse(
                    "SOUL_UPDATE_FAILED",
                    json!({ "code": "SOUL_UPDATE_FAILED", "message": e.message }),
                ),
            }
        }
        "delete" => {
            let Some(sid) =
                req_non_empty_str(&args, "soul_id").or_else(|| req_non_empty_str(&args, "id"))
            else {
                return refuse(
                    "MISSING_SOUL_ID",
                    json!({ "code": "MISSING_SOUL_ID", "message": "delete requires 'soul_id'" }),
                );
            };
            let epoch = match args.get("expected_epoch").and_then(Value::as_u64) {
                Some(e) => e,
                None => match resolve_soul_epoch(owner, sid) {
                    Ok(e) => e,
                    Err(msg) => {
                        return refuse(
                            "SOUL_NOT_FOUND",
                            json!({ "code": "SOUL_NOT_FOUND", "message": msg }),
                        );
                    }
                },
            };
            match owner.souls_delete(&json!({ "soul_id": sid, "expected_epoch": epoch })) {
                Ok(v) => done(json!({ "ok": true, "action": "delete", "result": v })),
                Err(e) => refuse(
                    "SOUL_DELETE_FAILED",
                    json!({ "code": "SOUL_DELETE_FAILED", "message": e.message }),
                ),
            }
        }
        other => refuse(
            "INVALID_ACTION",
            json!({
                "code": "INVALID_ACTION",
                "action": other,
                "allowed": ["list", "create", "update", "delete"],
                "message": format!("unknown soul_manage action '{other}'"),
            }),
        ),
    }
}
