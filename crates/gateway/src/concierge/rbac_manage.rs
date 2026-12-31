//! `system.rbac_manage`: role and grant management.
use super::*;

pub(super) async fn handle_rbac_manage(
    owner: &GatewayOwner,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_concierge_args(payload) {
        Ok(m) => m,
        Err(r) => return r,
    };

    let Some(action) = extract_action_str(&args).filter(|s| !s.is_empty()) else {
        return refuse(
            "MISSING_ACTION",
            json!({
                "code": "MISSING_ACTION",
                "message": "system.rbac_manage requires 'action' (upsert_role|delete_role|set_fallback_role|assign_roles|set_place_rule|delete_place_rule|set_permission_base)",
            }),
        );
    };

    let (rbac, known_persons) = owner.rbac_and_persons();

    match action {
        "upsert_role" | "create_role" | "update_role" => {
            let Some(role) = req_non_empty_str(&args, "role") else {
                return refuse(
                    "MISSING_ROLE",
                    json!({ "code": "MISSING_ROLE", "message": "non-empty 'role' name is required" }),
                );
            };
            if role == "fallback" {
                return refuse(
                    "INVALID_ROLE_NAME",
                    json!({ "code": "INVALID_ROLE_NAME", "message": "role name 'fallback' is reserved for roles.fallback" }),
                );
            }

            let mut role_patch = Map::new();
            if let Some(base_raw) = args.get("base").and_then(Value::as_str) {
                let Some(tier) = RoleTier::parse_str(base_raw) else {
                    return refuse(
                        "INVALID_ROLE_TIER",
                        json!({
                            "code": "INVALID_ROLE_TIER",
                            "value": base_raw,
                            "allowed": ["guest", "member", "trusted", "admin", "owner"],
                            "message": format!("invalid role base tier '{base_raw}'"),
                        }),
                    );
                };
                role_patch.insert("base".to_owned(), json!(tier.as_str()));
            }
            if let Some(allow) = args.get("allow") {
                match parse_string_array(allow) {
                    Ok(v) => {
                        role_patch.insert("allow".to_owned(), json!(v));
                    }
                    Err(msg) => {
                        return refuse(
                            "INVALID_PARAMS",
                            json!({ "code": "INVALID_PARAMS", "field": "allow", "message": msg }),
                        );
                    }
                }
            }
            if let Some(deny) = args.get("deny") {
                match parse_string_array(deny) {
                    Ok(v) => {
                        role_patch.insert("deny".to_owned(), json!(v));
                    }
                    Err(msg) => {
                        return refuse(
                            "INVALID_PARAMS",
                            json!({ "code": "INVALID_PARAMS", "field": "deny", "message": msg }),
                        );
                    }
                }
            }
            if let Some(app_val) = args.get("approval") {
                if app_val.is_null() {
                    role_patch.insert("approval".to_owned(), Value::Null);
                } else if let Some(s) = app_val.as_str() {
                    let norm = s.trim();
                    if norm.eq_ignore_ascii_case("inherit") || norm.is_empty() {
                        role_patch.insert("approval".to_owned(), Value::Null);
                    } else if let Some(mode) = ApprovalMode::parse_str(norm) {
                        role_patch.insert("approval".to_owned(), json!(mode.as_str()));
                    } else {
                        return refuse(
                            "INVALID_APPROVAL_MODE",
                            json!({
                                "code": "INVALID_APPROVAL_MODE",
                                "value": norm,
                                "allowed": ["yolo", "auto", "default", "request", "strict", "inherit"],
                                "message": format!("invalid approval mode '{norm}'"),
                            }),
                        );
                    }
                } else {
                    return refuse(
                        "INVALID_APPROVAL_MODE",
                        json!({ "code": "INVALID_APPROVAL_MODE", "message": "approval must be a string or null" }),
                    );
                }
            }
            if let Some(lbl) = args.get("label") {
                if lbl.is_null() || lbl.is_string() {
                    role_patch.insert("label".to_owned(), lbl.clone());
                } else {
                    return refuse(
                        "INVALID_PARAMS",
                        json!({ "code": "INVALID_PARAMS", "field": "label", "message": "label must be a string or null" }),
                    );
                }
            }
            if let Some(ctx) = args.get("context") {
                if ctx.is_null() || ctx.is_string() {
                    role_patch.insert("context".to_owned(), ctx.clone());
                } else {
                    return refuse(
                        "INVALID_PARAMS",
                        json!({ "code": "INVALID_PARAMS", "field": "context", "message": "context must be a string or null" }),
                    );
                }
            }

            // Ensure new role always writes at least a `base` key so `[roles.<name>]` is created.
            if role_patch.is_empty() {
                let default_tier = RoleTier::parse_str(role).unwrap_or(RoleTier::Guest);
                role_patch.insert("base".to_owned(), json!(default_tier.as_str()));
            }

            let patch = json!({ "roles": { role: Value::Object(role_patch) } });
            apply_rbac_patch(owner, action, &patch, json!({ "role": role })).await
        }
        "delete_role" | "remove_role" => {
            let Some(role) = req_non_empty_str(&args, "role") else {
                return refuse(
                    "MISSING_ROLE",
                    json!({ "code": "MISSING_ROLE", "message": "non-empty 'role' name is required" }),
                );
            };
            let role_exists = rbac.as_ref().is_some_and(|r| r.roles.contains_key(role));
            if !role_exists {
                return refuse(
                    "UNKNOWN_ROLE",
                    json!({ "code": "UNKNOWN_ROLE", "role": role, "message": format!("role '{role}' does not exist") }),
                );
            }
            if rbac.as_ref().and_then(|r| r.fallback_role.as_deref()) == Some(role) {
                return refuse(
                    "ROLE_REFERENCED",
                    json!({
                        "code": "ROLE_REFERENCED",
                        "role": role,
                        "referenced_by": "roles.fallback",
                        "message": format!("cannot delete role '{role}' while it is configured as roles.fallback"),
                    }),
                );
            }
            let referencing_actors: Vec<String> = known_persons
                .iter()
                .filter(|p| p.roles.iter().any(|r| r == role))
                .map(|p| p.actor_id.as_str().to_owned())
                .collect();
            if !referencing_actors.is_empty() {
                return refuse(
                    "ROLE_REFERENCED",
                    json!({
                        "code": "ROLE_REFERENCED",
                        "role": role,
                        "referenced_by": referencing_actors,
                        "message": format!("cannot delete role '{role}' while assigned to person(s): [{}]", referencing_actors.join(", ")),
                    }),
                );
            }
            let patch = json!({ "roles": { role: Value::Null } });
            apply_rbac_patch(owner, action, &patch, json!({ "deleted_role": role })).await
        }
        "set_fallback_role" => {
            let fb_val = args.get("fallback_role").or_else(|| args.get("role"));
            let patch_val = match fb_val {
                None | Some(Value::Null) => Value::Null,
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        Value::Null
                    } else {
                        let exists = rbac.as_ref().is_some_and(|r| r.roles.contains_key(trimmed));
                        if !exists {
                            return refuse(
                                "UNKNOWN_ROLE",
                                json!({
                                    "code": "UNKNOWN_ROLE",
                                    "role": trimmed,
                                    "message": format!("fallback role '{trimmed}' is not defined in [roles]"),
                                }),
                            );
                        }
                        json!(trimmed)
                    }
                }
                _ => {
                    return refuse(
                        "INVALID_PARAMS",
                        json!({ "code": "INVALID_PARAMS", "message": "fallback_role must be a string or null" }),
                    );
                }
            };
            let patch = json!({ "roles": { "fallback": patch_val } });
            apply_rbac_patch(owner, action, &patch, json!({ "fallback_role": patch_val })).await
        }
        "assign_roles" | "set_actor_roles" => {
            let Some(actor_id) = req_non_empty_str(&args, "actor_id") else {
                return refuse(
                    "MISSING_ACTOR_ID",
                    json!({ "code": "MISSING_ACTOR_ID", "message": "non-empty 'actor_id' is required" }),
                );
            };
            let roles_val = args.get("roles").cloned().unwrap_or_else(|| json!([]));
            let roles = match parse_string_array(&roles_val) {
                Ok(v) => v,
                Err(msg) => {
                    return refuse(
                        "INVALID_PARAMS",
                        json!({ "code": "INVALID_PARAMS", "field": "roles", "message": msg }),
                    );
                }
            };
            for r in &roles {
                if !rbac.as_ref().is_some_and(|rbac| rbac.roles.contains_key(r)) {
                    return refuse(
                        "UNKNOWN_ROLE",
                        json!({
                            "code": "UNKNOWN_ROLE",
                            "role": r,
                            "message": format!("cannot assign undefined role '{r}'"),
                        }),
                    );
                }
            }
            let mut persons = known_persons.clone();
            let resolved_actor = if actor_id.eq_ignore_ascii_case("owner") {
                owner.owner_actor().as_str()
            } else {
                actor_id
            };
            let Some(person) = persons
                .iter_mut()
                .find(|p| p.actor_id.as_str() == resolved_actor)
            else {
                return refuse(
                    "UNKNOWN_PERSON",
                    json!({
                        "code": "UNKNOWN_PERSON",
                        "actor_id": actor_id,
                        "message": format!("person '{actor_id}' is not configured in [[person]]"),
                    }),
                );
            };
            person.roles = roles.clone();
            let patch = persons_patch_json(&persons);
            apply_rbac_patch(
                owner,
                action,
                &patch,
                json!({ "actor_id": actor_id, "roles": roles }),
            )
            .await
        }
        "set_place_rule" | "upsert_place" => {
            let Some(place) = req_non_empty_str(&args, "place") else {
                return refuse(
                    "MISSING_PLACE",
                    json!({ "code": "MISSING_PLACE", "message": "non-empty 'place' is required" }),
                );
            };
            let mut place_patch = Map::new();
            if let Some(allow) = args.get("allow") {
                match parse_string_array(allow) {
                    Ok(v) => {
                        place_patch.insert("allow".to_owned(), json!(v));
                    }
                    Err(msg) => {
                        return refuse(
                            "INVALID_PARAMS",
                            json!({ "code": "INVALID_PARAMS", "field": "allow", "message": msg }),
                        );
                    }
                }
            }
            if let Some(deny) = args.get("deny") {
                match parse_string_array(deny) {
                    Ok(v) => {
                        place_patch.insert("deny".to_owned(), json!(v));
                    }
                    Err(msg) => {
                        return refuse(
                            "INVALID_PARAMS",
                            json!({ "code": "INVALID_PARAMS", "field": "deny", "message": msg }),
                        );
                    }
                }
            }
            if place_patch.is_empty() {
                place_patch.insert("allow".to_owned(), json!([]));
            }
            let patch = json!({ "places": { place: Value::Object(place_patch) } });
            apply_rbac_patch(owner, action, &patch, json!({ "place": place })).await
        }
        "delete_place_rule" | "remove_place" => {
            let Some(place) = req_non_empty_str(&args, "place") else {
                return refuse(
                    "MISSING_PLACE",
                    json!({ "code": "MISSING_PLACE", "message": "non-empty 'place' is required" }),
                );
            };
            let patch = json!({ "places": { place: Value::Null } });
            apply_rbac_patch(owner, action, &patch, json!({ "deleted_place": place })).await
        }
        "set_permission_base" => {
            let Some(cap) = req_non_empty_str(&args, "capability") else {
                return refuse(
                    "MISSING_CAPABILITY",
                    json!({ "code": "MISSING_CAPABILITY", "message": "non-empty 'capability' is required" }),
                );
            };
            let tier_val = match args.get("tier") {
                None | Some(Value::Null) => Value::Null,
                Some(Value::String(raw)) => {
                    let norm = raw.trim();
                    if norm.eq_ignore_ascii_case("owner-only") {
                        json!("owner-only")
                    } else if let Some(tier) = RoleTier::parse_str(norm) {
                        json!(tier.as_str())
                    } else {
                        return refuse(
                            "INVALID_ROLE_TIER",
                            json!({
                                "code": "INVALID_ROLE_TIER",
                                "value": norm,
                                "allowed": ["owner-only", "guest", "member", "trusted", "admin", "owner"],
                                "message": format!("invalid permission_bases tier '{norm}'"),
                            }),
                        );
                    }
                }
                _ => {
                    return refuse(
                        "INVALID_PARAMS",
                        json!({ "code": "INVALID_PARAMS", "message": "tier must be a string or null" }),
                    );
                }
            };
            let patch = json!({ "permission_bases": { cap: tier_val } });
            apply_rbac_patch(
                owner,
                action,
                &patch,
                json!({ "capability": cap, "tier": tier_val }),
            )
            .await
        }
        other => refuse(
            "INVALID_ACTION",
            json!({
                "code": "INVALID_ACTION",
                "action": other,
                "allowed": [
                    "upsert_role",
                    "delete_role",
                    "set_fallback_role",
                    "assign_roles",
                    "set_place_rule",
                    "delete_place_rule",
                    "set_permission_base"
                ],
                "message": format!("unknown rbac_manage action '{other}'"),
            }),
        ),
    }
}

async fn apply_rbac_patch(
    owner: &GatewayOwner,
    action: &str,
    patch: &Value,
    extra: Value,
) -> ConciergeOutcome {
    apply_config_patch_result(owner, action, patch, extra, "RBAC_APPLY_FAILED").await
}
