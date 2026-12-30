//! `system.people_manage`: the owner's people directory.
use std::collections::BTreeMap;

use monoharness_core::{EventKind, LogSeq};

use super::*;
use crate::plugins::ActivityText;
use crate::waist2::KnownApp;

const OWNER_ALIAS: &str = "owner";

/// Human-readable bilingual permission-card text for `system.people_manage` calls that link or
/// unlink the owner's own account. Returns `None` for other actions so the default card renders.
#[must_use]
pub fn people_approval_text(
    owner: &GatewayOwner,
    args: &Value,
) -> Option<(String, BTreeMap<String, ActivityText>)> {
    let obj = args.as_object()?;
    let action = extract_action_str(obj)?;
    if !matches!(action, "add_account" | "remove_account") {
        return None;
    }
    let (_, persons) = owner.rbac_and_persons();
    let owner_actor = owner_actor_of(&persons, owner.owner_actor());
    let actor_raw = req_non_empty_str(obj, "actor_id").unwrap_or("");
    let targets_owner = actor_raw.eq_ignore_ascii_case(OWNER_ALIAS)
        || actor_raw == owner_actor.as_str()
        || obj.get("owner").and_then(Value::as_bool) == Some(true);
    if !targets_owner {
        return None;
    }

    let known_apps = owner.handle().router().known_apps();
    let guest_aliases = owner
        .with_identity_resolver(|r| Ok(r.guest_aliases_snapshot()))
        .unwrap_or_default();

    let (account_label, app_label_en, app_label_id) =
        describe_card_target(obj, &known_apps, &guest_aliases)?;

    let subject = if app_label_en == app_label_id {
        format!("{account_label} ({app_label_en})")
    } else {
        account_label
    };
    let all_apps = app_label_en != app_label_id;

    let (en_run, en_done, id_run, id_done) = match (action, all_apps) {
        ("add_account", false) => (
            "Make {subject} count as the owner. Whoever has it can do everything.",
            "Made {subject} count as the owner.",
            "Jadikan {subject} dianggap sebagai pemilik. Siapa pun yang memilikinya bisa melakukan segalanya.",
            "Menjadikan {subject} dianggap sebagai pemilik.",
        ),
        ("add_account", true) => (
            "Make {subject} (all apps) count as the owner. Whoever has it can do everything.",
            "Made {subject} (all apps) count as the owner.",
            "Jadikan {subject} (semua aplikasi) dianggap sebagai pemilik. Siapa pun yang memilikinya bisa melakukan segalanya.",
            "Menjadikan {subject} (semua aplikasi) dianggap sebagai pemilik.",
        ),
        ("remove_account", false) => (
            "Unlink {subject} from the owner account.",
            "Unlinked {subject} from the owner account.",
            "Lepas {subject} dari akun pemilik.",
            "Melepas {subject} dari akun pemilik.",
        ),
        ("remove_account", true) => (
            "Unlink {subject} (all apps) from the owner account.",
            "Unlinked {subject} (all apps) from the owner account.",
            "Lepas {subject} (semua aplikasi) dari akun pemilik.",
            "Melepas {subject} (semua aplikasi) dari akun pemilik.",
        ),
        _ => return None,
    };

    let mut activity = BTreeMap::new();
    activity.insert(
        "en".to_owned(),
        ActivityText {
            running: en_run.to_owned(),
            done: en_done.to_owned(),
        },
    );
    activity.insert(
        "id".to_owned(),
        ActivityText {
            running: id_run.to_owned(),
            done: id_done.to_owned(),
        },
    );
    Some((subject, activity))
}

fn describe_card_target(
    obj: &Map<String, Value>,
    known_apps: &[KnownApp],
    guest_aliases: &[(BodyId, String)],
) -> Option<(String, String, String)> {
    let chat = req_non_empty_str(obj, "chat");
    let phone = req_non_empty_str(obj, "phone");
    let body_raw = req_non_empty_str(obj, "body_id");
    let account_raw = req_non_empty_str(obj, "account_id");

    let app_labels = |body_id: &str| -> (String, String) {
        if body_id == crate::config::ANY_APP {
            return ("all apps".to_owned(), "semua aplikasi".to_owned());
        }
        let name = app_display_name(known_apps, body_id);
        (name.clone(), name)
    };

    if let Some(chat) = chat {
        let mut label = chat.to_owned();
        let mut body_id = body_raw.map(str::to_owned);
        if let Some((scheme, peer)) = split_chat_place(chat) {
            if let Some((bid, acct)) = guest_aliases
                .iter()
                .find(|(_, a)| account_matches_chat(a, scheme, peer))
            {
                if body_id.is_none() {
                    body_id = Some(bid.as_str().to_owned());
                }
                label = acct.clone();
            } else if body_id.is_none()
                && let Some(app) = known_apps
                    .iter()
                    .find(|a| a.schemes.iter().any(|s| s == scheme))
            {
                body_id = Some(app.body_id.as_str().to_owned());
            }
        }
        if let Some(p) = phone {
            label = p.to_owned();
        }
        let (en, id) = body_id
            .as_deref()
            .map(app_labels)
            .unwrap_or_else(|| ("app".to_owned(), "aplikasi".to_owned()));
        return Some((label, en, id));
    }

    if let Some(phone) = phone {
        let matched = guest_aliases
            .iter()
            .filter(|(bid, acct)| {
                body_raw.is_none_or(|b| bid.as_str() == b)
                    && monoharness_valve::phone::is_number_of(phone, acct)
            })
            .collect::<Vec<_>>();
        let body_id = if let Some(b) = body_raw {
            b.to_owned()
        } else if matched.len() == 1 {
            matched[0].0.as_str().to_owned()
        } else {
            crate::config::ANY_APP.to_owned()
        };
        let (en, id) = app_labels(&body_id);
        return Some((phone.to_owned(), en, id));
    }

    let account = account_raw?;
    let body_id = body_raw.unwrap_or(crate::config::ANY_APP);
    let (en, id) = app_labels(body_id);
    Some((account.to_owned(), en, id))
}

pub(super) async fn handle_people_manage(
    owner: &GatewayOwner,
    payload: &[u8],
    prov: Option<&crate::waist2::ActionProvenance>,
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
    let owner_actor = owner_actor_of(&persons_now, owner.owner_actor());

    if action != "list"
        && let Some(p) = prov
    {
        if p.soul_id != crate::souls::DEFAULT_SOUL_ID {
            return refuse(
                "FORBIDDEN",
                json!({
                    "code": "FORBIDDEN",
                    "message": "only the owner in the main assistant chat can manage people and owner accounts",
                }),
            );
        }
        let caller_is_owner = p.origin_actor == owner_actor
            || persons_now
                .iter()
                .any(|person| person.is_owner && person.actor_id == p.origin_actor);
        if !caller_is_owner || p.is_handed_for_owner {
            return refuse(
                "FORBIDDEN",
                json!({
                    "code": "FORBIDDEN",
                    "message": "only the owner can manage people and owner accounts",
                }),
            );
        }
        if is_multi_person_chat(owner, &p.place).await {
            return refuse(
                "FORBIDDEN",
                json!({
                    "code": "FORBIDDEN",
                    "message": "cannot manage people or owner accounts from a group chat",
                }),
            );
        }
    }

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
            let actor_id = match resolve_target_actor_id(&args, &persons_now, &owner_actor, true) {
                Ok(id) => id,
                Err(r) => return r,
            };
            let target =
                match resolve_account_target(owner, &args, &persons_now, &actor_id, false).await {
                    Ok(t) => t,
                    Err(r) => return r,
                };
            let mut persons = persons_now.clone();
            if let Some(conflict) = persons.iter().find(|p| {
                p.actor_id.as_str() != actor_id
                    && p.accounts.iter().any(|a| {
                        a.body_id.as_str() == target.body_id && a.account_id == target.account_id
                    })
            }) {
                return refuse(
                    "ACCOUNT_ALREADY_ASSIGNED",
                    json!({
                        "code": "ACCOUNT_ALREADY_ASSIGNED",
                        "body_id": target.body_id,
                        "account_id": target.account_id,
                        "assigned_to": conflict.actor_id.as_str(),
                        "message": format!(
                            "account ({}, {}) is already assigned to '{}'",
                            target.body_id,
                            target.account_id,
                            conflict.actor_id.as_str()
                        ),
                    }),
                );
            }
            if let Some(person) = persons.iter_mut().find(|p| p.actor_id.as_str() == actor_id) {
                if !person.accounts.iter().any(|a| {
                    a.body_id.as_str() == target.body_id && a.account_id == target.account_id
                }) {
                    person.accounts.push(PersonAccountConfig {
                        body_id: BodyId::new(&target.body_id),
                        account_id: target.account_id.clone(),
                    });
                }
            } else if actor_id == owner_actor.as_str() && !persons.iter().any(|p| p.is_owner) {
                // Default install with no explicit [[person]] entry yet: create the sole owner row.
                persons.push(PersonMappingConfig {
                    actor_id: owner_actor.clone(),
                    name: None,
                    is_owner: true,
                    accounts: vec![PersonAccountConfig {
                        body_id: BodyId::new(&target.body_id),
                        account_id: target.account_id.clone(),
                    }],
                    roles: Vec::new(),
                    limits: None,
                });
            } else {
                return refuse(
                    "UNKNOWN_PERSON",
                    json!({
                        "code": "UNKNOWN_PERSON",
                        "actor_id": actor_id,
                        "message": format!("person '{actor_id}' not found"),
                    }),
                );
            }
            let patch = persons_patch_json(&persons);
            let applied =
                apply_people_patch(owner, action, &patch, json!({ "actor_id": actor_id })).await;
            if applied.0 != ReceiptOutcome::Done {
                return applied;
            }
            read_back_account_outcome(owner, action, &target, applied.2)
        }
        "remove_account" => {
            let actor_id = match resolve_target_actor_id(&args, &persons_now, &owner_actor, false) {
                Ok(id) => id,
                Err(r) => return r,
            };
            let target =
                match resolve_account_target(owner, &args, &persons_now, &actor_id, true).await {
                    Ok(t) => t,
                    Err(r) => return r,
                };
            let mut persons = persons_now.clone();
            let Some(person) = persons.iter_mut().find(|p| p.actor_id.as_str() == actor_id) else {
                return refuse(
                    "UNKNOWN_PERSON",
                    json!({
                        "code": "UNKNOWN_PERSON",
                        "actor_id": actor_id,
                        "message": format!("person '{actor_id}' not found"),
                    }),
                );
            };
            let before = person.accounts.len();
            person.accounts.retain(|a| {
                !account_matches_remove(
                    a,
                    &target,
                    req_non_empty_str(&args, "phone"),
                    req_non_empty_str(&args, "chat"),
                    req_non_empty_str(&args, "body_id"),
                )
            });
            let removed_from_config = person.accounts.len() < before;
            if !removed_from_config {
                let unlinked = owner
                    .with_identity_resolver(|resolver| {
                        links::link_unlink_json(
                            resolver,
                            &target.body_id,
                            &target.account_id,
                            "unlinked via system.people_manage",
                            owner.handle().clock().now(),
                        )
                        .map_err(AdminError::server)
                    })
                    .is_ok();
                if !unlinked {
                    return refuse(
                        "ACCOUNT_NOT_FOUND",
                        json!({
                            "code": "ACCOUNT_NOT_FOUND",
                            "actor_id": actor_id,
                            "body_id": target.body_id,
                            "account_id": target.account_id,
                            "message": format!(
                                "account ({}, {}) not found on '{actor_id}'",
                                target.body_id, target.account_id
                            ),
                        }),
                    );
                }
                let mut detail = json!({
                    "ok": true,
                    "action": action,
                    "result": {
                        "removed_body_id": target.body_id,
                        "removed_account_id": target.account_id,
                    }
                });
                return read_back_account_outcome(owner, action, &target, detail.take());
            }
            let patch = persons_patch_json(&persons);
            let applied = apply_people_patch(
                owner,
                action,
                &patch,
                json!({
                    "removed_body_id": target.body_id,
                    "removed_account_id": target.account_id,
                }),
            )
            .await;
            if applied.0 != ReceiptOutcome::Done {
                return applied;
            }
            read_back_account_outcome(owner, action, &target, applied.2)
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

struct ResolvedAccountTarget {
    body_id: String,
    account_id: String,
    app_label: String,
}

fn owner_actor_of(persons: &[PersonMappingConfig], fallback: &ActorId) -> ActorId {
    persons
        .iter()
        .find(|p| p.is_owner)
        .map(|p| p.actor_id.clone())
        .unwrap_or_else(|| fallback.clone())
}

fn resolve_target_actor_id(
    args: &Map<String, Value>,
    persons: &[PersonMappingConfig],
    owner_actor: &ActorId,
    check_owner_flag: bool,
) -> Result<String, ConciergeOutcome> {
    let raw = req_non_empty_str(args, "actor_id");
    let owner_flag = args.get("owner").and_then(Value::as_bool);
    let actor_id = match (raw, owner_flag) {
        (Some(id), _) if id.eq_ignore_ascii_case(OWNER_ALIAS) => owner_actor.as_str().to_owned(),
        (Some(id), _) => id.to_owned(),
        (None, Some(true)) => owner_actor.as_str().to_owned(),
        (None, _) => {
            return Err(refuse(
                "MISSING_ACTOR_ID",
                json!({
                    "code": "MISSING_ACTOR_ID",
                    "message": "non-empty 'actor_id' is required (use 'owner' for the owner)",
                }),
            ));
        }
    };
    if check_owner_flag && owner_flag == Some(true) {
        let is_owner = actor_id == owner_actor.as_str()
            || persons
                .iter()
                .any(|p| p.is_owner && p.actor_id.as_str() == actor_id);
        if !is_owner {
            return Err(refuse(
                "SINGLE_OWNER_INVARIANT",
                json!({
                    "code": "SINGLE_OWNER_INVARIANT",
                    "actor_id": actor_id,
                    "message": "cannot create a second owner; exactly one owner is permitted (use actor_id='owner' to link an account to the owner)",
                }),
            ));
        }
    }
    Ok(actor_id)
}

fn read_back_account_outcome(
    owner: &GatewayOwner,
    action: &str,
    target: &ResolvedAccountTarget,
    mut detail: Value,
) -> ConciergeOutcome {
    let (_, persons_after) = owner.rbac_and_persons();
    let resolved = owner
        .with_identity_resolver(|r| {
            Ok(r.resolve_registered(&BodyId::new(&target.body_id), &target.account_id))
        })
        .ok()
        .flatten();
    let is_owner = resolved.as_ref().is_some_and(|aid| {
        persons_after
            .iter()
            .any(|p| p.is_owner && p.actor_id == *aid)
    });
    let counts_as = match &resolved {
        Some(_) if is_owner => "owner".to_owned(),
        Some(aid) => aid.as_str().to_owned(),
        None => "guest".to_owned(),
    };
    if let Some(obj) = detail.as_object_mut() {
        let res = obj
            .entry("result")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(res_obj) = res.as_object_mut() {
            res_obj.insert("body_id".to_owned(), json!(target.body_id));
            res_obj.insert("account_id".to_owned(), json!(target.account_id));
            res_obj.insert("app".to_owned(), json!(target.app_label));
            res_obj.insert(
                "actor_id".to_owned(),
                resolved
                    .as_ref()
                    .map_or(Value::Null, |aid| json!(aid.as_str())),
            );
            res_obj.insert("counts_as".to_owned(), json!(counts_as));
            res_obj.insert("is_owner".to_owned(), json!(is_owner));
            res_obj.insert("action".to_owned(), json!(action));
        }
    }
    done(detail)
}

fn app_display_name(known_apps: &[KnownApp], body_id: &str) -> String {
    known_apps
        .iter()
        .find(|a| a.body_id.as_str() == body_id)
        .and_then(|a| a.display_name.clone().or_else(|| a.plugin_id.clone()))
        .unwrap_or_else(|| body_id.to_owned())
}

fn available_apps_summary(known_apps: &[KnownApp]) -> String {
    let mut parts: Vec<String> = known_apps
        .iter()
        .filter(|a| a.is_messaging)
        .map(|a| {
            let name = a
                .display_name
                .as_deref()
                .or(a.plugin_id.as_deref())
                .unwrap_or(a.body_id.as_str());
            if a.schemes.is_empty() {
                format!("{} ({name})", a.body_id.as_str())
            } else {
                format!(
                    "{} ({name}, prefix: {})",
                    a.body_id.as_str(),
                    a.schemes.join("|")
                )
            }
        })
        .collect();
    parts.push("'*' (phone number across all apps)".to_owned());
    parts.join(", ")
}

fn split_chat_place(place: &str) -> Option<(&str, &str)> {
    let mut parts = place.splitn(3, ':');
    let scheme = parts.next()?.trim();
    let kind = parts.next()?.trim();
    let peer = parts.next()?.trim();
    if scheme.is_empty() || kind.is_empty() || peer.is_empty() {
        return None;
    }
    Some((scheme, peer))
}

fn is_group_place_syntax(place: &str) -> bool {
    crate::channels::is_group_place(place)
        || place
            .split(':')
            .nth(1)
            .is_some_and(|kind| matches!(kind, "group" | "channel"))
}

async fn is_multi_person_chat(owner: &GatewayOwner, place: &str) -> bool {
    if is_group_place_syntax(place) {
        return true;
    }
    if !chats::is_connected_app(place) {
        return false;
    }
    let askers = chats::whose_chats(owner, crate::souls::DEFAULT_SOUL_ID);
    for soul in &askers {
        let last = owner.handle().last_seq_for_soul(Some(soul)).await;
        let from = last.unwrap_or(0).saturating_sub(500);
        if let Ok((_, events)) = owner
            .handle()
            .read_events_after_seq(Some(soul), Some(LogSeq::new(from)), 500)
            .await
            && events.iter().any(|ev| {
                ev.kind == EventKind::Percept
                    && ev.place.as_str() == place
                    && serde_json::from_slice::<Value>(ev.payload.as_bytes())
                        .is_ok_and(|v| matches!(v["chat_kind"].as_str(), Some("group" | "channel")))
            })
        {
            return true;
        }
    }
    if let Some(archive) = owner.handle().router().archive() {
        for soul in &askers {
            for (last, _) in archive.chats(soul) {
                if last.place == place
                    && serde_json::from_str::<Value>(&last.payload)
                        .is_ok_and(|v| matches!(v["chat_kind"].as_str(), Some("group" | "channel")))
                {
                    return true;
                }
            }
        }
    }
    false
}

fn account_matches_chat(account_id: &str, scheme: &str, peer: &str) -> bool {
    let Some((a_scheme, a_rest)) = account_id.split_once(':') else {
        return false;
    };
    if a_scheme != scheme {
        return false;
    }
    let a_peer = a_rest.split_once(':').map_or(a_rest, |(_, p)| p);
    a_peer == peer || monoharness_valve::phone::is_number_of(peer, account_id)
}

fn normalize_phone_digits(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '(' | ')' | ' ' | '.'))
    {
        return None;
    }
    let digits: String = trimmed.chars().filter(char::is_ascii_digit).collect();
    (digits.len() >= 7).then_some(digits)
}

fn resolve_known_app<'a>(
    raw: &str,
    known_apps: &'a [KnownApp],
) -> Result<Option<&'a KnownApp>, ConciergeOutcome> {
    let wanted = raw.trim();
    if wanted == crate::config::ANY_APP {
        return Ok(None);
    }
    if let Some(exact) = known_apps.iter().find(|a| a.body_id.as_str() == wanted) {
        if !exact.is_messaging {
            return Err(refuse(
                "INVALID_APP",
                json!({
                    "code": "INVALID_APP",
                    "body_id": wanted,
                    "message": format!(
                        "app '{wanted}' is not a messaging app; possible apps: {}",
                        available_apps_summary(known_apps)
                    ),
                }),
            ));
        }
        return Ok(Some(exact));
    }
    let by_plugin: Vec<&KnownApp> = known_apps
        .iter()
        .filter(|a| {
            a.is_messaging
                && (a
                    .plugin_id
                    .as_deref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(wanted))
                    || a.display_name
                        .as_deref()
                        .is_some_and(|d| d.eq_ignore_ascii_case(wanted))
                    || a.schemes.iter().any(|s| s.eq_ignore_ascii_case(wanted)))
        })
        .collect();
    match by_plugin.as_slice() {
        [single] => Ok(Some(*single)),
        [] => Err(refuse(
            "UNKNOWN_APP",
            json!({
                "code": "UNKNOWN_APP",
                "body_id": wanted,
                "message": format!(
                    "unknown app '{wanted}'; possible apps: {}",
                    available_apps_summary(known_apps)
                ),
            }),
        )),
        many => {
            let ids: Vec<&str> = many.iter().map(|a| a.body_id.as_str()).collect();
            Err(refuse(
                "AMBIGUOUS_APP",
                json!({
                    "code": "AMBIGUOUS_APP",
                    "body_id": wanted,
                    "candidates": ids,
                    "message": format!(
                        "app '{wanted}' matches multiple connected instances: {}; specify 'body_id' or 'chat'",
                        ids.join(", ")
                    ),
                }),
            ))
        }
    }
}

fn account_matches_remove(
    entry: &PersonAccountConfig,
    target: &ResolvedAccountTarget,
    phone: Option<&str>,
    chat: Option<&str>,
    body_filter: Option<&str>,
) -> bool {
    if entry.body_id.as_str() == target.body_id && entry.account_id == target.account_id {
        return true;
    }
    if body_filter.is_some() && entry.body_id.as_str() != target.body_id {
        return false;
    }
    if let Some(phone) = phone
        && monoharness_valve::phone::is_number_of(phone, &entry.account_id)
    {
        return true;
    }
    if let Some(chat) = chat
        && let Some((scheme, peer)) = split_chat_place(chat)
    {
        if account_matches_chat(&entry.account_id, scheme, peer) {
            return true;
        }
        if entry.body_id.as_str() == crate::config::ANY_APP
            && monoharness_valve::phone::is_number_of(&entry.account_id, peer)
        {
            return true;
        }
    }
    false
}

async fn resolve_account_target(
    owner: &GatewayOwner,
    args: &Map<String, Value>,
    persons: &[PersonMappingConfig],
    actor_id: &str,
    for_remove: bool,
) -> Result<ResolvedAccountTarget, ConciergeOutcome> {
    let known_apps = owner.handle().router().known_apps();
    let guest_aliases = owner
        .with_identity_resolver(|r| Ok(r.guest_aliases_snapshot()))
        .unwrap_or_default();

    let body_raw = req_non_empty_str(args, "body_id");
    let account_raw = req_non_empty_str(args, "account_id");
    let phone_raw = req_non_empty_str(args, "phone");
    let chat_raw = req_non_empty_str(args, "chat").or_else(|| {
        account_raw.filter(|a| is_group_place_syntax(a) || a.split(':').nth(1) == Some("dm"))
    });

    if let Some(chat) = chat_raw {
        if is_multi_person_chat(owner, chat).await {
            return Err(refuse(
                "GROUP_CHAT_REFUSED",
                json!({
                    "code": "GROUP_CHAT_REFUSED",
                    "chat": chat,
                    "message": "cannot link a group or channel chat to a person; pass a private chat id from chats.read or a phone number",
                }),
            ));
        }
        if !chats::is_connected_app(chat) {
            return Err(refuse(
                "INVALID_ACCOUNT",
                json!({
                    "code": "INVALID_ACCOUNT",
                    "chat": chat,
                    "message": format!(
                        "'{chat}' is not a connected-app chat; pass a chat id from chats.read or a phone number. Possible apps: {}",
                        available_apps_summary(&known_apps)
                    ),
                }),
            ));
        }
        let Some((scheme, peer)) = split_chat_place(chat) else {
            return Err(refuse(
                "INVALID_ACCOUNT",
                json!({
                    "code": "INVALID_ACCOUNT",
                    "chat": chat,
                    "message": format!(
                        "chat '{chat}' is not a valid private chat id; possible apps: {}",
                        available_apps_summary(&known_apps)
                    ),
                }),
            ));
        };
        let app_filter = match body_raw {
            Some(b) => resolve_known_app(b, &known_apps)?.map(|a| a.body_id.as_str().to_owned()),
            None => None,
        };

        // 1. Prefer the exact (body_id, raw_account_id) recorded from the chat's events.
        let mut found: Vec<(String, String)> = Vec::new();
        for soul in chats::whose_chats(owner, crate::souls::DEFAULT_SOUL_ID) {
            let last = owner.handle().last_seq_for_soul(Some(&soul)).await;
            let from = last.unwrap_or(0).saturating_sub(2_000);
            if let Ok((_, events)) = owner
                .handle()
                .read_events_after_seq(Some(&soul), Some(LogSeq::new(from)), 2_000)
                .await
            {
                for ev in events.iter().rev() {
                    if ev.kind == EventKind::Percept
                        && ev.place.as_str() == chat
                        && ev.actor.as_str().starts_with("guest_")
                        && let Ok(Some((bid, acct))) =
                            owner.with_identity_resolver(|r| Ok(r.lookup_guest_alias(&ev.actor)))
                        && app_filter.as_deref().is_none_or(|f| f == bid.as_str())
                        && !found.iter().any(|(b, a)| b == bid.as_str() && a == &acct)
                    {
                        found.push((bid.as_str().to_owned(), acct));
                    }
                }
            }
        }
        // 2. Fall back to guest_aliases snapshot.
        if found.is_empty() {
            for (bid, acct) in &guest_aliases {
                if app_filter.as_deref().is_none_or(|f| f == bid.as_str())
                    && account_matches_chat(acct, scheme, peer)
                    && !found.iter().any(|(b, a)| b == bid.as_str() && a == acct)
                {
                    found.push((bid.as_str().to_owned(), acct.clone()));
                }
            }
        }
        // 3. For unlink or already-assigned accounts, check configured persons.
        if found.is_empty()
            && for_remove
            && let Some(person) = persons.iter().find(|p| p.actor_id.as_str() == actor_id)
        {
            for acct in &person.accounts {
                let matches_app = app_filter
                    .as_deref()
                    .is_none_or(|f| f == acct.body_id.as_str());
                let matches_acct = account_matches_chat(&acct.account_id, scheme, peer)
                    || (acct.body_id.as_str() == crate::config::ANY_APP
                        && monoharness_valve::phone::is_number_of(&acct.account_id, peer));
                if matches_app && matches_acct {
                    return Ok(ResolvedAccountTarget {
                        body_id: acct.body_id.as_str().to_owned(),
                        account_id: acct.account_id.clone(),
                        app_label: if acct.body_id.as_str() == crate::config::ANY_APP {
                            "all apps".to_owned()
                        } else {
                            app_display_name(&known_apps, acct.body_id.as_str())
                        },
                    });
                }
            }
        }
        // 4. Fall back to the unique connected app owning `scheme`.
        if found.is_empty() {
            let apps: Vec<&KnownApp> = known_apps
                .iter()
                .filter(|a| {
                    a.is_messaging
                        && a.schemes.iter().any(|s| s == scheme)
                        && app_filter
                            .as_deref()
                            .is_none_or(|f| f == a.body_id.as_str())
                })
                .collect();
            match apps.as_slice() {
                [single] => {
                    found.push((
                        single.body_id.as_str().to_owned(),
                        format!("{scheme}:user:{peer}"),
                    ));
                }
                [] => {
                    return Err(refuse(
                        "UNKNOWN_APP",
                        json!({
                            "code": "UNKNOWN_APP",
                            "chat": chat,
                            "message": format!(
                                "no connected app handles chat '{chat}'; possible apps: {}",
                                available_apps_summary(&known_apps)
                            ),
                        }),
                    ));
                }
                many => {
                    let ids: Vec<&str> = many.iter().map(|a| a.body_id.as_str()).collect();
                    return Err(refuse(
                        "AMBIGUOUS_APP",
                        json!({
                            "code": "AMBIGUOUS_APP",
                            "chat": chat,
                            "candidates": ids,
                            "message": format!(
                                "chat '{chat}' matches multiple connected apps: {}; specify 'body_id'",
                                ids.join(", ")
                            ),
                        }),
                    ));
                }
            }
        }

        if found.len() > 1 {
            let ids: Vec<&str> = found.iter().map(|(b, _)| b.as_str()).collect();
            return Err(refuse(
                "AMBIGUOUS_APP",
                json!({
                    "code": "AMBIGUOUS_APP",
                    "chat": chat,
                    "candidates": ids,
                    "message": format!(
                        "chat '{chat}' appeared on multiple connected apps: {}; specify 'body_id'",
                        ids.join(", ")
                    ),
                }),
            ));
        }

        let (body_id, account_id) = found.remove(0);
        let app_label = app_display_name(&known_apps, &body_id);
        return Ok(ResolvedAccountTarget {
            body_id,
            account_id,
            app_label,
        });
    }

    if let Some(phone) = phone_raw {
        let Some(digits) = normalize_phone_digits(phone) else {
            return Err(refuse(
                "INVALID_PHONE",
                json!({
                    "code": "INVALID_PHONE",
                    "phone": phone,
                    "message": format!("'{phone}' is not a valid phone number (need at least 7 digits)"),
                }),
            ));
        };
        if let Some(b) = body_raw {
            let Some(app) = resolve_known_app(b, &known_apps)? else {
                return Ok(ResolvedAccountTarget {
                    body_id: crate::config::ANY_APP.to_owned(),
                    account_id: digits,
                    app_label: "all apps".to_owned(),
                });
            };
            let matches: Vec<&(BodyId, String)> = guest_aliases
                .iter()
                .filter(|(bid, acct)| {
                    *bid == app.body_id && monoharness_valve::phone::is_number_of(phone, acct)
                })
                .collect();
            if matches.len() == 1 {
                let (bid, acct) = matches[0];
                return Ok(ResolvedAccountTarget {
                    body_id: bid.as_str().to_owned(),
                    account_id: acct.clone(),
                    app_label: app_display_name(&known_apps, bid.as_str()),
                });
            }
            if for_remove
                && let Some(person) = persons.iter().find(|p| p.actor_id.as_str() == actor_id)
                && let Some(acct) = person.accounts.iter().find(|a| {
                    a.body_id == app.body_id
                        && monoharness_valve::phone::is_number_of(phone, &a.account_id)
                })
            {
                return Ok(ResolvedAccountTarget {
                    body_id: acct.body_id.as_str().to_owned(),
                    account_id: acct.account_id.clone(),
                    app_label: app_display_name(&known_apps, acct.body_id.as_str()),
                });
            }
            return Err(refuse(
                "INVALID_ACCOUNT",
                json!({
                    "code": "INVALID_ACCOUNT",
                    "body_id": app.body_id.as_str(),
                    "phone": phone,
                    "message": format!(
                        "no account for phone '{phone}' has been seen on '{}'; omit 'body_id' to link by phone across apps, or pass 'chat' from chats.read",
                        app.body_id.as_str()
                    ),
                }),
            ));
        }
        let mut matched: Vec<(String, String)> = Vec::new();
        for (bid, acct) in &guest_aliases {
            if monoharness_valve::phone::is_number_of(phone, acct)
                && !matched.iter().any(|(b, a)| b == bid.as_str() && a == acct)
            {
                matched.push((bid.as_str().to_owned(), acct.clone()));
            }
        }
        if matched.len() == 1 {
            let (body_id, account_id) = matched.remove(0);
            let app_label = app_display_name(&known_apps, &body_id);
            return Ok(ResolvedAccountTarget {
                body_id,
                account_id,
                app_label,
            });
        }
        return Ok(ResolvedAccountTarget {
            body_id: crate::config::ANY_APP.to_owned(),
            account_id: digits,
            app_label: "all apps".to_owned(),
        });
    }

    let (Some(body_id_in), Some(account_in)) = (body_raw, account_raw) else {
        return Err(refuse(
            "MISSING_ACCOUNT_TARGET",
            json!({
                "code": "MISSING_ACCOUNT_TARGET",
                "message": "provide 'chat' (from chats.read), 'phone', or both 'body_id' and 'account_id'",
            }),
        ));
    };

    let Some(app) = resolve_known_app(body_id_in, &known_apps)? else {
        let Some(digits) = normalize_phone_digits(account_in) else {
            return Err(refuse(
                "INVALID_ACCOUNT",
                json!({
                    "code": "INVALID_ACCOUNT",
                    "body_id": crate::config::ANY_APP,
                    "account_id": account_in,
                    "message": "body_id '*' expects a phone number with at least 7 digits",
                }),
            ));
        };
        return Ok(ResolvedAccountTarget {
            body_id: crate::config::ANY_APP.to_owned(),
            account_id: digits,
            app_label: "all apps".to_owned(),
        });
    };

    if is_group_place_syntax(account_in) {
        return Err(refuse(
            "GROUP_CHAT_REFUSED",
            json!({
                "code": "GROUP_CHAT_REFUSED",
                "account_id": account_in,
                "message": "cannot link a group or channel chat to a person",
            }),
        ));
    }

    if !app.schemes.is_empty() {
        if let Some((prefix, rest)) = account_in.split_once(':') {
            if !app.schemes.iter().any(|s| s == prefix) || rest.trim().is_empty() {
                return Err(refuse(
                    "INVALID_ACCOUNT",
                    json!({
                        "code": "INVALID_ACCOUNT",
                        "body_id": app.body_id.as_str(),
                        "account_id": account_in,
                        "message": format!(
                            "account '{account_in}' does not match app '{}' (expected prefix: {}:user:<id>); pass 'chat' from chats.read or 'phone' without 'body_id'",
                            app.body_id.as_str(),
                            app.schemes.join("|")
                        ),
                    }),
                ));
            }
        } else if normalize_phone_digits(account_in).is_some() {
            if let Some((bid, acct)) = guest_aliases.iter().find(|(bid, acct)| {
                *bid == app.body_id && monoharness_valve::phone::is_number_of(account_in, acct)
            }) {
                return Ok(ResolvedAccountTarget {
                    body_id: bid.as_str().to_owned(),
                    account_id: acct.clone(),
                    app_label: app_display_name(&known_apps, bid.as_str()),
                });
            }
            return Err(refuse(
                "INVALID_ACCOUNT",
                json!({
                    "code": "INVALID_ACCOUNT",
                    "body_id": app.body_id.as_str(),
                    "account_id": account_in,
                    "message": format!(
                        "app '{}' expects '{}:user:<id>', not a bare number; pass 'chat' from chats.read or 'phone' without 'body_id'",
                        app.body_id.as_str(),
                        app.schemes[0]
                    ),
                }),
            ));
        } else {
            return Err(refuse(
                "INVALID_ACCOUNT",
                json!({
                    "code": "INVALID_ACCOUNT",
                    "body_id": app.body_id.as_str(),
                    "account_id": account_in,
                    "message": format!(
                        "account '{account_in}' is not valid for app '{}' (expected '{}:user:<id>')",
                        app.body_id.as_str(),
                        app.schemes[0]
                    ),
                }),
            ));
        }
    }

    Ok(ResolvedAccountTarget {
        body_id: app.body_id.as_str().to_owned(),
        account_id: account_in.to_owned(),
        app_label: app_display_name(&known_apps, app.body_id.as_str()),
    })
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
