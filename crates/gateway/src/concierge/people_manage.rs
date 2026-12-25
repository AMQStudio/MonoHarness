//! `system.people_manage`: the owner's people directory.
use super::*;

pub(super) async fn handle_people_manage(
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
                "message": "system.people_manage requires 'action' (list|upsert_person|delete_person|add_account|remove_account|link_initiate|link_verify|link_unlink)",
            }),
        );
    };

    let (rbac_now, persons_now) = owner.rbac_and_persons();

    match action {
        "list" => match owner
            .with_identity_resolver(|resolver| Ok(links::link_list_json(&persons_now, resolver)))
        {
            Ok(list) => done(json!({ "ok": true, "action": "list", "people": list })),
            Err(err) => failed("PEOPLE_LIST_FAILED", err.message),
        },
        "upsert_person" | "create_person" | "update_person" => {
            let Some(actor_id) = req_non_empty_str(&args, "actor_id") else {
                return refuse(
                    "MISSING_ACTOR_ID",
                    json!({ "code": "MISSING_ACTOR_ID", "message": "non-empty 'actor_id' is required" }),
                );
            };
            let mut persons = persons_now.clone();
            let existing_idx = persons.iter().position(|p| p.actor_id.as_str() == actor_id);
            let current_owner_count = persons.iter().filter(|p| p.is_owner).count();

            let requested_owner = args
                .get("owner")
                .or_else(|| args.get("is_owner"))
                .and_then(Value::as_bool);

            // Preserve single-owner invariant.
            if let Some(new_owner) = requested_owner {
                let was_owner = existing_idx.is_some_and(|i| persons[i].is_owner);
                if was_owner && !new_owner && current_owner_count <= 1 {
                    return refuse(
                        "SOLE_OWNER_PROTECTED",
                        json!({
                            "code": "SOLE_OWNER_PROTECTED",
                            "actor_id": actor_id,
                            "message": format!("cannot demote sole owner '{actor_id}'"),
                        }),
                    );
                }
                if !was_owner && new_owner && current_owner_count >= 1 {
                    return refuse(
                        "SINGLE_OWNER_INVARIANT",
                        json!({
                            "code": "SINGLE_OWNER_INVARIANT",
                            "actor_id": actor_id,
                            "message": "cannot create a second owner; exactly one owner is permitted",
                        }),
                    );
                }
            }

            let parsed_roles = if let Some(rv) = args.get("roles") {
                match parse_string_array(rv) {
                    Ok(v) => {
                        if let Some(rbac) = &rbac_now {
                            for r in &v {
                                if !rbac.roles.contains_key(r) {
                                    return refuse(
                                        "UNKNOWN_ROLE",
                                        json!({
                                            "code": "UNKNOWN_ROLE",
                                            "role": r,
                                            "message": format!("role '{r}' is not defined in [roles]"),
                                        }),
                                    );
                                }
                            }
                        }
                        Some(v)
                    }
                    Err(msg) => {
                        return refuse(
                            "INVALID_PARAMS",
                            json!({ "code": "INVALID_PARAMS", "field": "roles", "message": msg }),
                        );
                    }
                }
            } else {
                None
            };

            let parsed_accounts = if let Some(av) = args.get("accounts") {
                match parse_person_accounts(av) {
                    Ok(accts) => Some(accts),
                    Err(msg) => {
                        return refuse(
                            "INVALID_PARAMS",
                            json!({ "code": "INVALID_PARAMS", "field": "accounts", "message": msg }),
                        );
                    }
                }
            } else {
                None
            };

            let requested_name = args.get("name").map(|v| {
                v.as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            });

            if let Some(idx) = existing_idx {
                let p = &mut persons[idx];
                if let Some(name_opt) = requested_name {
                    p.name = name_opt;
                }
                if let Some(is_owner) = requested_owner {
                    p.is_owner = is_owner;
                }
                if let Some(roles) = parsed_roles {
                    p.roles = roles;
                }
                if let Some(accounts) = parsed_accounts {
                    p.accounts = accounts;
                }
            } else {
                persons.push(PersonMappingConfig {
                    actor_id: ActorId::new(actor_id),
                    name: requested_name.flatten(),
                    is_owner: requested_owner.unwrap_or(false),
                    accounts: parsed_accounts.unwrap_or_default(),
                    roles: parsed_roles.unwrap_or_default(),
                    limits: None,
                });
            }

            let patch = persons_patch_json(&persons);
            apply_people_patch(owner, action, &patch, json!({ "actor_id": actor_id })).await
        }
        "delete_person" | "remove_person" => {
            let Some(actor_id) = req_non_empty_str(&args, "actor_id") else {
                return refuse(
                    "MISSING_ACTOR_ID",
                    json!({ "code": "MISSING_ACTOR_ID", "message": "non-empty 'actor_id' is required" }),
                );
            };
            let mut persons = persons_now.clone();
            let Some(idx) = persons.iter().position(|p| p.actor_id.as_str() == actor_id) else {
                return refuse(
                    "UNKNOWN_PERSON",
                    json!({ "code": "UNKNOWN_PERSON", "actor_id": actor_id, "message": format!("person '{actor_id}' not found") }),
                );
            };
            let owner_count = persons.iter().filter(|p| p.is_owner).count();
            if (persons[idx].is_owner && owner_count <= 1)
                || actor_id == owner.owner_actor().as_str()
            {
                return refuse(
                    "SOLE_OWNER_PROTECTED",
                    json!({
                        "code": "SOLE_OWNER_PROTECTED",
                        "actor_id": actor_id,
                        "message": format!("cannot delete the sole owner '{actor_id}'"),
                    }),
                );
            }
            persons.remove(idx);
            let patch = persons_patch_json(&persons);
            apply_people_patch(
                owner,
                action,
                &patch,
                json!({ "deleted_actor_id": actor_id }),
            )
            .await
        }
        "add_account" => {
            let (actor_id, body_id, account_id) = match parse_account_triple(&args) {
                Ok(t) => t,
                Err(r) => return r,
            };
            let mut persons = persons_now.clone();
            if let Some(conflict) = persons.iter().find(|p| {
                p.actor_id.as_str() != actor_id
                    && p.accounts
                        .iter()
                        .any(|a| a.body_id.as_str() == body_id && a.account_id == account_id)
            }) {
                return refuse(
                    "ACCOUNT_ALREADY_ASSIGNED",
                    json!({
                        "code": "ACCOUNT_ALREADY_ASSIGNED",
                        "body_id": body_id,
                        "account_id": account_id,
                        "assigned_to": conflict.actor_id.as_str(),
                        "message": format!(
                            "account ({body_id}, {account_id}) is already assigned to '{}'",
                            conflict.actor_id.as_str()
                        ),
                    }),
                );
            }
            let Some(person) = persons.iter_mut().find(|p| p.actor_id.as_str() == actor_id) else {
                return refuse(
                    "UNKNOWN_PERSON",
                    json!({ "code": "UNKNOWN_PERSON", "actor_id": actor_id, "message": format!("person '{actor_id}' not found") }),
                );
            };
            if !person
                .accounts
                .iter()
                .any(|a| a.body_id.as_str() == body_id && a.account_id == account_id)
            {
                person.accounts.push(PersonAccountConfig {
                    body_id: BodyId::new(body_id),
                    account_id: account_id.to_owned(),
                });
            }
            let patch = persons_patch_json(&persons);
            apply_people_patch(
                owner,
                action,
                &patch,
                json!({ "actor_id": actor_id, "body_id": body_id, "account_id": account_id }),
            )
            .await
        }
        "remove_account" => {
            let (actor_id, body_id, account_id) = match parse_account_triple(&args) {
                Ok(t) => t,
                Err(r) => return r,
            };
            let mut persons = persons_now.clone();
            let Some(person) = persons.iter_mut().find(|p| p.actor_id.as_str() == actor_id) else {
                return refuse(
                    "UNKNOWN_PERSON",
                    json!({ "code": "UNKNOWN_PERSON", "actor_id": actor_id, "message": format!("person '{actor_id}' not found") }),
                );
            };
            let before = person.accounts.len();
            person
                .accounts
                .retain(|a| !(a.body_id.as_str() == body_id && a.account_id == account_id));
            if person.accounts.len() == before {
                return refuse(
                    "ACCOUNT_NOT_FOUND",
                    json!({
                        "code": "ACCOUNT_NOT_FOUND",
                        "actor_id": actor_id,
                        "body_id": body_id,
                        "account_id": account_id,
                        "message": format!("account ({body_id}, {account_id}) not found on '{actor_id}'"),
                    }),
                );
            }
            let patch = persons_patch_json(&persons);
            apply_people_patch(
                owner,
                action,
                &patch,
                json!({ "actor_id": actor_id, "removed_body_id": body_id, "removed_account_id": account_id }),
            )
            .await
        }
        "link_initiate" => {
            let (Some(pb), Some(pa), Some(sb), Some(sa)) = (
                req_non_empty_str(&args, "primary_body"),
                req_non_empty_str(&args, "primary_account"),
                req_non_empty_str(&args, "secondary_body"),
                req_non_empty_str(&args, "secondary_account"),
            ) else {
                return refuse(
                    "INVALID_PARAMS",
                    json!({
                        "code": "INVALID_PARAMS",
                        "message": "link_initiate requires primary_body, primary_account, secondary_body, secondary_account",
                    }),
                );
            };
            let emit_nonces = args
                .get("emit_nonces")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            match owner.with_identity_resolver(|resolver| {
                links::link_initiate_json(
                    resolver,
                    (pb, pa),
                    (sb, sa),
                    emit_nonces,
                    owner.handle().clock().now(),
                )
                .map_err(AdminError::server)
            }) {
                Ok(res) => done(json!({ "ok": true, "action": "link_initiate", "result": res })),
                Err(err) => refuse(
                    "LINK_INITIATE_FAILED",
                    json!({ "code": "LINK_INITIATE_FAILED", "message": err.message }),
                ),
            }
        }
        "link_verify" => {
            let (Some(challenge), Some(nonce1), Some(nonce2)) = (
                req_non_empty_str(&args, "challenge"),
                req_non_empty_str(&args, "nonce1"),
                req_non_empty_str(&args, "nonce2"),
            ) else {
                return refuse(
                    "INVALID_PARAMS",
                    json!({
                        "code": "INVALID_PARAMS",
                        "message": "link_verify requires challenge, nonce1, nonce2",
                    }),
                );
            };
            let owner_confirmed = args
                .get("owner_confirmed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            match owner.with_identity_resolver(|resolver| {
                links::link_verify_json(
                    resolver,
                    challenge,
                    nonce1,
                    nonce2,
                    owner_confirmed,
                    owner.handle().clock().now(),
                )
                .map_err(AdminError::server)
            }) {
                Ok(res) => done(json!({ "ok": true, "action": "link_verify", "result": res })),
                Err(err) => refuse(
                    "LINK_VERIFY_FAILED",
                    json!({ "code": "LINK_VERIFY_FAILED", "message": err.message }),
                ),
            }
        }
        "link_unlink" => {
            let body =
                req_non_empty_str(&args, "body_id").or_else(|| req_non_empty_str(&args, "body"));
            let account = req_non_empty_str(&args, "account_id")
                .or_else(|| req_non_empty_str(&args, "account"));
            let (Some(body), Some(account)) = (body, account) else {
                return refuse(
                    "INVALID_PARAMS",
                    json!({
                        "code": "INVALID_PARAMS",
                        "message": "link_unlink requires body_id (or body) and account_id (or account)",
                    }),
                );
            };
            let reason = args
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("unlinked via system.people_manage");
            match owner.with_identity_resolver(|resolver| {
                links::link_unlink_json(
                    resolver,
                    body,
                    account,
                    reason,
                    owner.handle().clock().now(),
                )
                .map_err(AdminError::server)
            }) {
                Ok(res) => done(json!({ "ok": true, "action": "link_unlink", "result": res })),
                Err(err) => refuse(
                    "LINK_UNLINK_FAILED",
                    json!({ "code": "LINK_UNLINK_FAILED", "message": err.message }),
                ),
            }
        }
        other => refuse(
            "INVALID_ACTION",
            json!({
                "code": "INVALID_ACTION",
                "action": other,
                "allowed": [
                    "list",
                    "upsert_person",
                    "delete_person",
                    "add_account",
                    "remove_account",
                    "link_initiate",
                    "link_verify",
                    "link_unlink"
                ],
                "message": format!("unknown people_manage action '{other}'"),
            }),
        ),
    }
}

async fn apply_people_patch(
    owner: &GatewayOwner,
    action: &str,
    patch: &Value,
    extra: Value,
) -> ConciergeOutcome {
    apply_config_patch_result(owner, action, patch, extra, "PEOPLE_APPLY_FAILED").await
}

#[must_use]
pub fn persons_patch_json(persons: &[PersonMappingConfig]) -> Value {
    if persons.is_empty() {
        return json!({ "person": Value::Null });
    }
    let items: Vec<Value> = persons
        .iter()
        .map(|p| {
            let mut m = Map::new();
            m.insert("actor_id".to_owned(), json!(p.actor_id.as_str()));
            if let Some(name) = &p.name {
                m.insert("name".to_owned(), json!(name));
            }
            if p.is_owner {
                m.insert("owner".to_owned(), json!(true));
            }
            if !p.accounts.is_empty() {
                m.insert(
                    "accounts".to_owned(),
                    Value::Array(
                        p.accounts
                            .iter()
                            .map(|a| {
                                json!({
                                    "body_id": a.body_id.as_str(),
                                    "account_id": a.account_id,
                                })
                            })
                            .collect(),
                    ),
                );
            }
            if !p.roles.is_empty() {
                m.insert("roles".to_owned(), json!(p.roles));
            }
            if let Some(limits) = &p.limits {
                m.insert("may".to_owned(), json!(limits.may));
                m.insert("sees".to_owned(), json!(limits.sees));
            }
            Value::Object(m)
        })
        .collect();
    json!({ "person": items })
}

fn parse_person_accounts(v: &Value) -> Result<Vec<PersonAccountConfig>, String> {
    let Some(arr) = v.as_array() else {
        return Err("accounts must be an array of { body_id, account_id }".to_owned());
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Err(format!("accounts[{idx}] must be an object"));
        };
        let Some(body_id) = obj
            .get("body_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err(format!(
                "accounts[{idx}].body_id must be a non-empty string"
            ));
        };
        let Some(account_id) = obj
            .get("account_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err(format!(
                "accounts[{idx}].account_id must be a non-empty string"
            ));
        };
        out.push(PersonAccountConfig {
            body_id: BodyId::new(body_id),
            account_id: account_id.to_owned(),
        });
    }
    Ok(out)
}

pub(super) fn parse_string_array(v: &Value) -> Result<Vec<String>, String> {
    let Some(arr) = v.as_array() else {
        return Err("expected a JSON array of strings".to_owned());
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let Some(s) = item.as_str() else {
            return Err(format!("element at index {idx} must be a string"));
        };
        out.push(s.to_owned());
    }
    Ok(out)
}

pub(super) fn req_non_empty_str<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// The words a search is for, given as one text or as a list.
pub(super) fn words_to_find(map: &Map<String, Value>) -> Option<String> {
    // Models that did not read the description call it a query.
    let words = match map.get("words").or_else(|| map.get("query"))? {
        Value::Array(words) => {
            let words: Vec<_> = words.iter().filter_map(Value::as_str).collect();
            words.join(" ")
        }
        one => one.as_str()?.to_owned(),
    };
    Some(words.trim().to_owned()).filter(|words| !words.is_empty())
}
