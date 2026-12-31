//! `system.people_manage`: the owner's people directory and single account resolver.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::*;
use crate::plugins::ActivityText;
use crate::waist2::{BodyRouter, KnownApp};

const OWNER_ALIAS: &str = "owner";
const OWNER_LINK_HINT: &str = "owner accounts can only be linked or unlinked via \
    system.people_manage action 'add_account' or 'remove_account' with actor_id='owner'";
const OWNER_UPSERT_HINT: &str = "the owner already exists; call system.people_manage with \
    action='add_account', actor_id='owner', and 'chat' or 'phone' to link an account \
    (or pass only 'name' to rename the owner)";
const ALLOWED_ACTIONS: [&str; 8] = [
    "list",
    "upsert_person",
    "delete_person",
    "add_account",
    "remove_account",
    "link_initiate",
    "link_verify",
    "link_unlink",
];

type ResolveErr = (&'static str, String);

fn fail(code: &'static str, msg: impl Into<String>) -> ResolveErr {
    (code, msg.into())
}

fn err<T>(code: &'static str, msg: impl Into<String>) -> Result<T, ResolveErr> {
    Err((code, msg.into()))
}

fn refuse_err((code, message): ResolveErr) -> ConciergeOutcome {
    refuse(code, json!({ "code": code, "message": message }))
}

fn refuse_msg(code: &'static str, msg: impl Into<String>) -> ConciergeOutcome {
    refuse_err((code, msg.into()))
}

fn link_out(action: &str, code: &'static str, res: Result<Value, AdminError>) -> ConciergeOutcome {
    match res {
        Ok(result) => done(json!({ "ok": true, "action": action, "result": result })),
        Err(err) => refuse_msg(code, err.message),
    }
}

/// Snapshot of runtime state needed by the single `system.people_manage` resolver.
pub(crate) struct PeopleResolveEnv {
    pub owner_actor: ActorId,
    pub persons: Vec<PersonMappingConfig>,
    pub known_apps: Vec<KnownApp>,
    pub guest_aliases: Vec<(BodyId, String)>,
    pub place_senders: BTreeMap<String, Vec<(BodyId, String)>>,
    pub group_places: BTreeSet<String>,
    pub archive: Option<Arc<crate::app_archive::AppArchive>>,
    pub identity: Option<Arc<crate::identity::IdentityResolver>>,
}

impl PeopleResolveEnv {
    pub(crate) fn from_router(
        router: &BodyRouter,
        fallback_owner: Option<ActorId>,
        extra_groups: &BTreeSet<String>,
    ) -> Self {
        let persons = router
            .identity_seam()
            .map_or_else(Vec::new, |r| r.persons_snapshot());
        let fallback = fallback_owner.unwrap_or_else(|| ActorId::new("per_owner"));
        Self::new(router, persons, &fallback, extra_groups)
    }

    pub(crate) fn from_owner(owner: &GatewayOwner) -> Self {
        let (_, persons) = owner.rbac_and_persons();
        Self::new(
            owner.handle().router(),
            persons,
            owner.owner_actor(),
            &BTreeSet::new(),
        )
    }

    fn new(
        router: &BodyRouter,
        persons: Vec<PersonMappingConfig>,
        fallback_owner: &ActorId,
        extra_groups: &BTreeSet<String>,
    ) -> Self {
        let identity = router.identity_seam();
        let mut group_places = router.group_places_snapshot();
        group_places.extend(extra_groups.iter().cloned());
        let owner_actor = persons
            .iter()
            .find(|p| p.is_owner)
            .map_or_else(|| fallback_owner.clone(), |p| p.actor_id.clone());
        let guest_aliases = identity
            .as_ref()
            .map_or_else(Vec::new, |r| r.guest_aliases_snapshot());
        Self {
            owner_actor,
            persons,
            known_apps: router.known_apps(),
            guest_aliases,
            place_senders: router.place_senders_snapshot(),
            group_places,
            archive: router.archive(),
            identity,
        }
    }

    fn is_owner_actor(&self, actor_id: &str) -> bool {
        actor_id.eq_ignore_ascii_case(OWNER_ALIAS)
            || actor_id == self.owner_actor.as_str()
            || self
                .persons
                .iter()
                .any(|p| p.is_owner && p.actor_id.as_str() == actor_id)
    }

    fn is_owner_account(&self, body_id: &str, account_id: &str) -> bool {
        let via_id = self.identity.as_ref().is_some_and(|id| {
            id.resolve_registered(&BodyId::new(body_id), account_id)
                .is_some_and(|a| self.is_owner_actor(a.as_str()))
        });
        via_id
            || self.persons.iter().filter(|p| p.is_owner).any(|p| {
                p.accounts.iter().any(|a| {
                    (a.body_id.as_str() == body_id && a.account_id == account_id)
                        || (a.body_id.as_str() == crate::config::ANY_APP
                            && monoharness_valve::phone::is_number_of(&a.account_id, account_id))
                })
            })
    }

    pub(crate) fn is_group_place(&self, place: &str) -> bool {
        is_group_place_syntax(place)
            || self.group_places.contains(place)
            || self.archive.as_ref().is_some_and(|archive| {
                archive.chats("").into_iter().any(|(last, _)| {
                    last.place == place
                        && serde_json::from_str::<Value>(&last.payload).is_ok_and(|v| {
                            matches!(v["chat_kind"].as_str(), Some("group" | "channel"))
                        })
                })
            })
    }

    fn is_live_messaging(&self, bid: &BodyId) -> bool {
        self.known_apps
            .iter()
            .any(|a| a.body_id == *bid && a.is_messaging)
    }

    fn is_known_account(&self, body_id: &str, account_id: &str) -> bool {
        let bid = BodyId::new(body_id);
        self.persons.iter().any(|p| {
            p.accounts
                .iter()
                .any(|a| a.body_id == bid && a.account_id == account_id)
        }) || self
            .guest_aliases
            .iter()
            .any(|(b, a)| b == &bid && a == account_id)
            || self
                .place_senders
                .values()
                .flatten()
                .any(|(b, a)| b == &bid && a == account_id)
            || self
                .identity
                .as_ref()
                .is_some_and(|id| id.has_active_link(&bid, account_id))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedAccount {
    actor_id: String,
    is_owner: bool,
    body_id: String,
    account_id: String,
    app_label: String,
}

/// Ensures `configured_persons` always includes the owner with `actor_id: "owner"` (also on a
/// fresh installation) so callers never think they must create the owner first.
fn ensure_owner_in_list(list: &mut Value, persons: &[PersonMappingConfig]) {
    let Some(arr) = list
        .get_mut("configured_persons")
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    if let Some(row) = arr.iter_mut().find(|p| p["is_owner"] == true) {
        row["actor_id"] = json!(OWNER_ALIAS);
        return;
    }
    if !persons.iter().any(|p| p.is_owner) {
        arr.insert(
            0,
            json!({
                "actor_id": OWNER_ALIAS,
                "name": Value::Null,
                "is_owner": true,
                "accounts": [],
            }),
        );
    }
}

fn derive_dm_place(account_id: &str) -> Option<String> {
    let (scheme, rest) = account_id.split_once(':')?;
    let peer = rest.split_once(':').map_or(rest, |(_, p)| p).trim();
    (!scheme.is_empty() && !peer.is_empty()).then(|| format!("{scheme}:dm:{peer}"))
}

fn private_sender_name_from_events(
    place: &str,
    events: &[monoharness_core::EventRecord],
) -> Option<String> {
    events.iter().rev().find_map(|ev| {
        let msg = crate::concierge::chats::AppMessage::read(place, ev.payload.as_bytes())?;
        if msg.from_me || msg.assistant.is_some() || msg.is_group {
            return None;
        }
        msg.chat
            .as_deref()
            .or(msg.from.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    })
}

async fn lookup_display_name_for_account(
    owner: &GatewayOwner,
    env: &PeopleResolveEnv,
    body_id: &str,
    account_id: &str,
) -> Option<String> {
    if body_id == crate::config::ANY_APP {
        return None;
    }
    let bid = BodyId::new(body_id);
    let mut places: Vec<String> = env
        .place_senders
        .iter()
        .filter(|(place, senders)| {
            !env.is_group_place(place) && senders.iter().any(|(b, a)| b == &bid && a == account_id)
        })
        .map(|(place, _)| place.clone())
        .collect();
    if let Some(derived) = derive_dm_place(account_id)
        && !env.is_group_place(&derived)
        && !places.contains(&derived)
    {
        places.push(derived);
    }
    let soul = crate::waist2::soul_binding_of(&bid)
        .unwrap_or_else(|| crate::souls::DEFAULT_SOUL_ID.to_owned());
    let kinds = [monoharness_core::EventKind::Percept];
    for place in &places {
        if let Ok(events) = owner
            .handle()
            .place_tail_for_soul(
                Some(&soul),
                PlaceId::new(place.as_str()),
                &kinds,
                None,
                50,
            )
            .await
            && let Some(name) = private_sender_name_from_events(place, &events)
        {
            return Some(name);
        }
    }
    let archive = env.archive.as_ref()?;
    places.into_iter().find_map(|place| {
        archive.title(&soul, &place).or_else(|| {
            (soul != crate::souls::DEFAULT_SOUL_ID)
                .then(|| archive.title(crate::souls::DEFAULT_SOUL_ID, &place))
                .flatten()
        })
    })
}

/// Renders bilingual permission-card text for `system.people_manage` calls using the single
/// account resolver and Valve's shared `format_account_for_card` helper.
#[must_use]
pub async fn people_approval_text(
    owner: &GatewayOwner,
    args: &Value,
) -> Option<(String, BTreeMap<String, ActivityText>)> {
    let obj = args.as_object()?;
    let action = extract_action_str(obj)?;
    let env = PeopleResolveEnv::from_owner(owner);
    let txt = |running, done| ActivityText { running, done };
    let pair = |en_run, en_done, id_run, id_done| {
        BTreeMap::from([
            ("en".to_owned(), txt(en_run, en_done)),
            ("id".to_owned(), txt(id_run, id_done)),
        ])
    };
    match action {
        "add_account" | "remove_account" => {
            let resolved = parse_bound_account(obj, &env)
                .or_else(|| resolve_account_call(action, obj, &env).ok())?;
            let display_name =
                lookup_display_name_for_account(owner, &env, &resolved.body_id, &resolved.account_id)
                    .await;
            let en_subj = monoharness_valve::format_account_for_card(
                &resolved.body_id,
                &resolved.account_id,
                &resolved.app_label,
                display_name.as_deref(),
                "en",
            );
            let id_subj = monoharness_valve::format_account_for_card(
                &resolved.body_id,
                &resolved.account_id,
                &resolved.app_label,
                display_name.as_deref(),
                "id",
            );
            let map = match (action, resolved.is_owner) {
                ("add_account", true) => pair(
                    format!(
                        "Count {en_subj} as you, the owner. Whoever holds it can do everything."
                    ),
                    format!("Counted {en_subj} as you, the owner."),
                    format!(
                        "Anggap {id_subj} sebagai kamu, pemiliknya. Siapa pun yang memegangnya bisa melakukan segalanya."
                    ),
                    format!("Menganggap {id_subj} sebagai kamu, pemiliknya."),
                ),
                ("remove_account", true) => pair(
                    format!("Unlink {en_subj} from your owner account."),
                    format!("Unlinked {en_subj} from your owner account."),
                    format!("Lepas {id_subj} dari akun pemilikmu."),
                    format!("Melepas {id_subj} dari akun pemilikmu."),
                ),
                ("add_account", false) => pair(
                    format!("Link {en_subj} to {}.", resolved.actor_id),
                    format!("Linked {en_subj} to {}.", resolved.actor_id),
                    format!("Tautkan {id_subj} ke {}.", resolved.actor_id),
                    format!("Menautkan {id_subj} ke {}.", resolved.actor_id),
                ),
                _ => pair(
                    format!("Unlink {en_subj} from {}.", resolved.actor_id),
                    format!("Unlinked {en_subj} from {}.", resolved.actor_id),
                    format!("Lepas {id_subj} dari {}.", resolved.actor_id),
                    format!("Melepas {id_subj} dari {}.", resolved.actor_id),
                ),
            };
            Some((en_subj, map))
        }
        "upsert_person" | "create_person" | "update_person" => {
            let actor = req_non_empty_str(obj, "actor_id")?;
            let name = req_non_empty_str(obj, "name");
            if env.is_owner_actor(actor) {
                let name = name?;
                return Some((
                    name.to_owned(),
                    pair(
                        format!("Change your owner display name to {name}."),
                        format!("Changed your owner display name to {name}."),
                        format!("Ubah nama tampilan pemilik menjadi {name}."),
                        format!("Mengubah nama tampilan pemilik menjadi {name}."),
                    ),
                ));
            }
            let who = name.map_or_else(|| actor.to_owned(), |n| format!("{n} ({actor})"));
            Some((
                who.clone(),
                pair(
                    format!("Save person {who}."),
                    format!("Saved person {who}."),
                    format!("Simpan data orang {who}."),
                    format!("Menyimpan data orang {who}."),
                ),
            ))
        }
        "delete_person" | "remove_person" => {
            let actor = req_non_empty_str(obj, "actor_id")?;
            Some((
                actor.to_owned(),
                pair(
                    format!("Remove person {actor}."),
                    format!("Removed person {actor}."),
                    format!("Hapus data orang {actor}."),
                    format!("Menghapus data orang {actor}."),
                ),
            ))
        }
        _ => None,
    }
}

/// Validates and canonicalizes a `system.people_manage` action before the permission card appears
/// (`is_recheck == false`) and re-verifies the bound target after approval (`is_recheck == true`).
pub(crate) fn prepare_people_manage_action(
    action: &mut monoharness_protocol::Action,
    assistant: &str,
    conversation_place: Option<&PlaceId>,
    env: &PeopleResolveEnv,
    is_recheck: bool,
) -> Result<(), String> {
    if assistant != crate::souls::DEFAULT_SOUL_ID {
        return Err(
            "only the owner in the main assistant chat can manage people and owner accounts"
                .to_owned(),
        );
    }
    if !is_recheck && conversation_place.is_some_and(|p| env.is_group_place(p.as_str())) {
        return Err("cannot manage people or owner accounts from a group chat".to_owned());
    }
    let Ok(Value::Object(args)) = serde_json::from_slice::<Value>(action.payload.as_bytes()) else {
        return Err("system.people_manage payload must be a JSON object".to_owned());
    };
    let Some(act) = extract_action_str(&args).filter(|s| !s.is_empty()) else {
        return Err(format!(
            "system.people_manage requires 'action' ({})",
            ALLOWED_ACTIONS.join("|")
        ));
    };
    match act {
        "list" | "delete_person" | "remove_person" | "link_unlink" => Ok(()),
        "add_account" | "remove_account" if is_recheck => {
            let bound = parse_bound_account(&args, env).ok_or_else(|| {
                "approved account payload is missing bound target; nothing was linked".to_owned()
            })?;
            verify_bound_account(act, &bound, env).map_err(|(_, m)| m)
        }
        "add_account" | "remove_account" => {
            let resolved = resolve_account_call(act, &args, env).map_err(|(_, m)| m)?;
            let mut canonical = Map::from_iter([
                ("action".to_owned(), json!(act)),
                ("actor_id".to_owned(), json!(resolved.actor_id)),
                ("body_id".to_owned(), json!(resolved.body_id)),
                ("account_id".to_owned(), json!(resolved.account_id)),
                ("app_label".to_owned(), json!(resolved.app_label)),
            ]);
            if resolved.is_owner {
                canonical.insert("owner".to_owned(), json!(true));
            }
            if let Some(hp) = args.get("human_prompt") {
                canonical.insert("human_prompt".to_owned(), hp.clone());
            }
            let bytes = serde_json::to_vec(&Value::Object(canonical))
                .map_err(|e| format!("failed to serialize resolved people_manage call: {e}"))?;
            action.payload = monoharness_protocol::OpaquePayload::from_bytes(bytes);
            Ok(())
        }
        "upsert_person" | "create_person" | "update_person" | "link_initiate" | "link_verify" => {
            check_owner_policy(act, &args, env).map_err(|(_, m)| m)
        }
        other => Err(format!("unknown people_manage action '{other}'")),
    }
}

/// Refuses `harness.change` (`people.link` / `people.unlink`) calls touching the owner so all
/// owner account linking goes through `system.people_manage` and its dedicated permission card.
pub(crate) fn reject_owner_harness_link(
    owner: &GatewayOwner,
    id: &str,
    input: &Value,
) -> Option<String> {
    let env = PeopleResolveEnv::from_owner(owner);
    let obj = input.as_object()?;
    let act = if id == "people.unlink" {
        "link_unlink"
    } else {
        extract_action_str(obj).unwrap_or("")
    };
    if matches!(act, "add_account" | "remove_account") {
        let actor = req_non_empty_str(obj, "actor_id").unwrap_or("");
        if env.is_owner_actor(actor) || obj.get("owner").and_then(Value::as_bool) == Some(true) {
            return Some(OWNER_LINK_HINT.to_owned());
        }
        return resolve_account_call(act, obj, &env).err().map(|(_, m)| m);
    }
    check_owner_policy(act, obj, &env).err().map(|(_, m)| m)
}

fn check_owner_policy(
    action: &str,
    args: &Map<String, Value>,
    env: &PeopleResolveEnv,
) -> Result<(), ResolveErr> {
    match action {
        "upsert_person" | "create_person" | "update_person" => {
            let actor = req_non_empty_str(args, "actor_id").unwrap_or("");
            let req_owner = args
                .get("owner")
                .or_else(|| args.get("is_owner"))
                .and_then(Value::as_bool);
            if req_owner == Some(true)
                && !env.is_owner_actor(actor)
                && env.persons.iter().any(|p| p.is_owner)
            {
                return err(
                    "SINGLE_OWNER_INVARIANT",
                    format!("cannot create a second owner; {OWNER_UPSERT_HINT}"),
                );
            }
            if env.is_owner_actor(actor) || req_owner == Some(true) {
                let forbidden = [
                    "owner",
                    "is_owner",
                    "roles",
                    "accounts",
                    "chat",
                    "phone",
                    "body_id",
                    "account_id",
                ]
                .iter()
                .any(|k| args.get(*k).is_some_and(|v| !v.is_null()));
                if forbidden || req_non_empty_str(args, "name").is_none() {
                    return err("OWNER_LINK_USE_ADD_ACCOUNT", OWNER_UPSERT_HINT);
                }
            }
        }
        "link_initiate" => {
            let pairs = [
                ("primary_body", "primary_account"),
                ("secondary_body", "secondary_account"),
            ];
            if pairs.into_iter().any(|(bk, ak)| {
                matches!(
                    (req_non_empty_str(args, bk), req_non_empty_str(args, ak)),
                    (Some(b), Some(a)) if env.is_owner_account(b, a)
                )
            }) {
                return err("OWNER_LINK_USE_ADD_ACCOUNT", OWNER_LINK_HINT);
            }
            if let (Some(pb), Some(pa)) = (
                req_non_empty_str(args, "primary_body"),
                req_non_empty_str(args, "primary_account"),
            ) && !env.is_known_account(pb, pa)
            {
                return err(
                    "UNKNOWN_ACCOUNT",
                    format!("primary account ({pb}, {pa}) does not exist"),
                );
            }
        }
        "link_verify" => {
            if let Some(ch) = req_non_empty_str(args, "challenge")
                && let Some(id) = &env.identity
            {
                if id.challenge_involves_owner(ch) {
                    return err("OWNER_LINK_USE_ADD_ACCOUNT", OWNER_LINK_HINT);
                }
                if !id.has_challenge(ch) {
                    return err(
                        "UNKNOWN_CHALLENGE",
                        format!("link challenge '{ch}' does not exist"),
                    );
                }
            }
        }
        "link_unlink" => {
            let b = req_non_empty_str(args, "body_id").or_else(|| req_non_empty_str(args, "body"));
            let a = req_non_empty_str(args, "account_id")
                .or_else(|| req_non_empty_str(args, "account"));
            if let (Some(b), Some(a)) = (b, a)
                && env.is_owner_account(b, a)
            {
                return err("OWNER_LINK_USE_ADD_ACCOUNT", OWNER_LINK_HINT);
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) async fn handle_people_manage(
    owner: &GatewayOwner,
    payload: &[u8],
    prov: Option<&crate::waist2::ActionProvenance>,
) -> ConciergeOutcome {
    let args = match parse_concierge_args(payload) {
        Ok(m) => m,
        Err(r) => return r,
    };
    let Some(action) = extract_action_str(&args).filter(|s| !s.is_empty()) else {
        return refuse_msg(
            "MISSING_ACTION",
            format!("requires 'action' ({})", ALLOWED_ACTIONS.join("|")),
        );
    };
    let (rbac_now, persons_now) = owner.rbac_and_persons();
    let env = PeopleResolveEnv::from_owner(owner);
    if action != "list"
        && let Some(p) = prov
    {
        if p.soul_id != crate::souls::DEFAULT_SOUL_ID {
            return refuse_msg(
                "FORBIDDEN",
                "only the owner in the main assistant chat can manage people and owner accounts",
            );
        }
        if !env.is_owner_actor(p.origin_actor.as_str()) || p.is_handed_for_owner {
            return refuse_msg(
                "FORBIDDEN",
                "only the owner can manage people and owner accounts",
            );
        }
        if env.is_group_place(&p.place) {
            return refuse_msg(
                "FORBIDDEN",
                "cannot manage people or owner accounts from a group chat",
            );
        }
    }

    let now = owner.handle().clock().now();
    match action {
        "list" => {
            match owner.with_identity_resolver(|r| Ok(links::link_list_json(&persons_now, r))) {
                Ok(mut list) => {
                    ensure_owner_in_list(&mut list, &persons_now);
                    done(json!({ "ok": true, "action": "list", "people": list }))
                }
                Err(err) => failed("PEOPLE_LIST_FAILED", err.message),
            }
        }
        "upsert_person" | "create_person" | "update_person" => {
            handle_upsert_person(owner, action, &args, &env, rbac_now.as_ref(), persons_now).await
        }
        "delete_person" | "remove_person" => {
            let Some(actor_id) = req_non_empty_str(&args, "actor_id") else {
                return refuse_msg("MISSING_ACTOR_ID", "non-empty 'actor_id' is required");
            };
            let mut persons = persons_now;
            let Some(idx) = persons.iter().position(|p| p.actor_id.as_str() == actor_id) else {
                return refuse_msg("UNKNOWN_PERSON", format!("person '{actor_id}' not found"));
            };
            if env.is_owner_actor(actor_id)
                || (persons[idx].is_owner && persons.iter().filter(|p| p.is_owner).count() <= 1)
                || actor_id == owner.owner_actor().as_str()
            {
                return refuse_msg(
                    "SOLE_OWNER_PROTECTED",
                    format!("cannot delete the sole owner '{actor_id}'"),
                );
            }
            persons.remove(idx);
            let patch = persons_patch_json(&persons);
            let extra = json!({ "deleted_actor_id": actor_id });
            apply_config_patch_result(owner, action, &patch, extra, "PEOPLE_APPLY_FAILED").await
        }
        "add_account" | "remove_account" => {
            handle_account_mutation(owner, action, &args, &env, persons_now).await
        }
        "link_initiate" => {
            if let Err(e) = check_owner_policy(action, &args, &env) {
                return refuse_err(e);
            }
            let (Some(pb), Some(pa), Some(sb), Some(sa)) = (
                req_non_empty_str(&args, "primary_body"),
                req_non_empty_str(&args, "primary_account"),
                req_non_empty_str(&args, "secondary_body"),
                req_non_empty_str(&args, "secondary_account"),
            ) else {
                return refuse_msg(
                    "INVALID_PARAMS",
                    "link_initiate requires primary_body, primary_account, secondary_body, secondary_account",
                );
            };
            let emit = args
                .get("emit_nonces")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let res = owner.with_identity_resolver(|r| {
                links::link_initiate_json(r, (pb, pa), (sb, sa), emit, now)
                    .map_err(AdminError::server)
            });
            link_out(action, "LINK_INITIATE_FAILED", res)
        }
        "link_verify" => {
            if let Err(e) = check_owner_policy(action, &args, &env) {
                return refuse_err(e);
            }
            let (Some(ch), Some(n1), Some(n2)) = (
                req_non_empty_str(&args, "challenge"),
                req_non_empty_str(&args, "nonce1"),
                req_non_empty_str(&args, "nonce2"),
            ) else {
                return refuse_msg(
                    "INVALID_PARAMS",
                    "link_verify requires challenge, nonce1, nonce2",
                );
            };
            let ok = args
                .get("owner_confirmed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let res = owner.with_identity_resolver(|r| {
                links::link_verify_json(r, ch, n1, n2, ok, now).map_err(AdminError::server)
            });
            link_out(action, "LINK_VERIFY_FAILED", res)
        }
        "link_unlink" => {
            let b =
                req_non_empty_str(&args, "body_id").or_else(|| req_non_empty_str(&args, "body"));
            let a = req_non_empty_str(&args, "account_id")
                .or_else(|| req_non_empty_str(&args, "account"));
            let (Some(b), Some(a)) = (b, a) else {
                return refuse_msg(
                    "INVALID_PARAMS",
                    "link_unlink requires body_id and account_id",
                );
            };
            let why =
                req_non_empty_str(&args, "reason").unwrap_or("unlinked via system.people_manage");
            let res = owner.with_identity_resolver(|r| {
                links::link_unlink_json(r, b, a, why, now).map_err(AdminError::server)
            });
            link_out(action, "LINK_UNLINK_FAILED", res)
        }
        other => refuse(
            "INVALID_ACTION",
            json!({
                "code": "INVALID_ACTION", "action": other, "allowed": ALLOWED_ACTIONS,
                "message": format!("unknown people_manage action '{other}'"),
            }),
        ),
    }
}

async fn handle_upsert_person(
    owner: &GatewayOwner,
    action: &str,
    args: &Map<String, Value>,
    env: &PeopleResolveEnv,
    rbac_now: Option<&monoharness_valve::RbacConfig>,
    mut persons: Vec<PersonMappingConfig>,
) -> ConciergeOutcome {
    if let Err(e) = check_owner_policy(action, args, env) {
        return refuse_err(e);
    }
    let Some(raw_actor) = req_non_empty_str(args, "actor_id") else {
        return refuse_msg("MISSING_ACTOR_ID", "non-empty 'actor_id' is required");
    };
    let is_owner_target = env.is_owner_actor(raw_actor);
    let actor_id = if is_owner_target {
        env.owner_actor.as_str()
    } else {
        raw_actor
    };
    let idx = persons.iter().position(|p| p.actor_id.as_str() == actor_id);
    let owners = persons.iter().filter(|p| p.is_owner).count();
    let req_owner = if is_owner_target {
        Some(true)
    } else {
        args.get("owner")
            .or_else(|| args.get("is_owner"))
            .and_then(Value::as_bool)
    };
    if let Some(new_owner) = req_owner {
        let was_owner = idx.is_some_and(|i| persons[i].is_owner);
        if was_owner && !new_owner && owners <= 1 {
            return refuse_msg(
                "SOLE_OWNER_PROTECTED",
                format!("cannot demote sole owner '{actor_id}'"),
            );
        }
        if !was_owner && new_owner && owners >= 1 {
            return refuse_msg("SINGLE_OWNER_INVARIANT", "cannot create a second owner");
        }
    }
    let roles = match args.get("roles").map(parse_string_array).transpose() {
        Ok(Some(v)) => {
            if let Some(bad) = rbac_now.and_then(|r| v.iter().find(|k| !r.roles.contains_key(*k))) {
                return refuse_msg("UNKNOWN_ROLE", format!("role '{bad}' is not in [roles]"));
            }
            Some(v)
        }
        Ok(None) => None,
        Err(msg) => return refuse_msg("INVALID_PARAMS", msg),
    };
    let accounts = match args.get("accounts").map(parse_person_accounts).transpose() {
        Ok(v) => v,
        Err(msg) => return refuse_msg("INVALID_PARAMS", msg),
    };
    let name = args.get("name").map(|v| {
        v.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    });
    if let Some(i) = idx {
        let p = &mut persons[i];
        if let Some(n) = name {
            p.name = n;
        }
        if let Some(o) = req_owner {
            p.is_owner = o;
        }
        if let Some(r) = roles {
            p.roles = r;
        }
        if let Some(a) = accounts {
            p.accounts = a;
        }
    } else {
        persons.push(PersonMappingConfig {
            actor_id: ActorId::new(actor_id),
            name: name.flatten(),
            is_owner: req_owner.unwrap_or(false),
            accounts: accounts.unwrap_or_default(),
            roles: roles.unwrap_or_default(),
            limits: None,
        });
    }
    let patch = persons_patch_json(&persons);
    apply_config_patch_result(
        owner,
        action,
        &patch,
        json!({ "actor_id": actor_id }),
        "PEOPLE_APPLY_FAILED",
    )
    .await
}

async fn handle_account_mutation(
    owner: &GatewayOwner,
    action: &str,
    args: &Map<String, Value>,
    env: &PeopleResolveEnv,
    mut persons: Vec<PersonMappingConfig>,
) -> ConciergeOutcome {
    let target = match parse_bound_account(args, env) {
        Some(b) => match verify_bound_account(action, &b, env) {
            Ok(()) => b,
            Err(e) => return refuse_err(e),
        },
        None => match resolve_account_call(action, args, env) {
            Ok(t) => t,
            Err(e) => return refuse_err(e),
        },
    };
    let same = |a: &PersonAccountConfig| {
        a.body_id.as_str() == target.body_id && a.account_id == target.account_id
    };
    let extra = if action == "add_account" {
        let entry = PersonAccountConfig {
            body_id: BodyId::new(&target.body_id),
            account_id: target.account_id.clone(),
        };
        if let Some(p) = persons
            .iter_mut()
            .find(|p| p.actor_id.as_str() == target.actor_id)
        {
            if !p.accounts.iter().any(same) {
                p.accounts.push(entry);
            }
        } else if target.is_owner && !persons.iter().any(|p| p.is_owner) {
            persons.push(PersonMappingConfig {
                actor_id: env.owner_actor.clone(),
                name: None,
                is_owner: true,
                accounts: vec![entry],
                roles: Vec::new(),
                limits: None,
            });
        } else {
            return refuse_msg(
                "UNKNOWN_PERSON",
                format!("person '{}' not found", target.actor_id),
            );
        }
        json!({ "actor_id": target.actor_id })
    } else {
        let Some(p) = persons
            .iter_mut()
            .find(|p| p.actor_id.as_str() == target.actor_id)
        else {
            return refuse_msg(
                "UNKNOWN_PERSON",
                format!("person '{}' not found", target.actor_id),
            );
        };
        let before = p.accounts.len();
        p.accounts.retain(|a| !same(a));
        let rm_extra =
            json!({ "removed_body_id": target.body_id, "removed_account_id": target.account_id });
        if p.accounts.len() == before {
            let now = owner.handle().clock().now();
            let res = owner.with_identity_resolver(|r| {
                links::link_unlink_json(
                    r,
                    &target.body_id,
                    &target.account_id,
                    "unlinked via system.people_manage",
                    now,
                )
                .map_err(AdminError::server)
            });
            if res.is_err() {
                return refuse_msg(
                    "ACCOUNT_NOT_FOUND",
                    format!(
                        "account ({}, {}) not found on '{}'",
                        target.body_id, target.account_id, target.actor_id
                    ),
                );
            }
            let detail = json!({ "ok": true, "action": action, "result": rm_extra });
            return read_back_account_outcome(owner, action, &target, detail);
        }
        rm_extra
    };
    let patch = persons_patch_json(&persons);
    let applied =
        apply_config_patch_result(owner, action, &patch, extra, "PEOPLE_APPLY_FAILED").await;
    if applied.0 != ReceiptOutcome::Done {
        return applied;
    }
    read_back_account_outcome(owner, action, &target, applied.2)
}

fn parse_bound_account(
    args: &Map<String, Value>,
    env: &PeopleResolveEnv,
) -> Option<ResolvedAccount> {
    if req_non_empty_str(args, "chat").is_some() || req_non_empty_str(args, "phone").is_some() {
        return None;
    }
    let actor_raw = req_non_empty_str(args, "actor_id")?;
    let actor_id = if actor_raw.eq_ignore_ascii_case(OWNER_ALIAS) {
        env.owner_actor.as_str().to_owned()
    } else {
        actor_raw.to_owned()
    };
    Some(ResolvedAccount {
        actor_id,
        is_owner: env.is_owner_actor(actor_raw)
            || args.get("owner").and_then(Value::as_bool) == Some(true),
        body_id: req_non_empty_str(args, "body_id")?.to_owned(),
        account_id: req_non_empty_str(args, "account_id")?.to_owned(),
        app_label: req_non_empty_str(args, "app_label")?.to_owned(),
    })
}

fn verify_bound_account(
    action: &str,
    bound: &ResolvedAccount,
    env: &PeopleResolveEnv,
) -> Result<(), ResolveErr> {
    if env.is_group_place(&bound.account_id) {
        return err("GROUP_CHAT_REFUSED", "cannot link a group or channel chat");
    }
    if bound.body_id == crate::config::ANY_APP {
        if parse_phone(&bound.account_id)
            .and_then(|p| p.international_plus)
            .is_none()
        {
            return err("INVALID_ACCOUNT", "all-apps phone must start with '+'");
        }
    } else {
        let Some(app) = env
            .known_apps
            .iter()
            .find(|a| a.body_id.as_str() == bound.body_id && a.is_messaging)
        else {
            return err(
                "APP_NOT_CONNECTED",
                format!(
                    "app '{}' is no longer connected; nothing was changed",
                    bound.body_id
                ),
            );
        };
        let scheme_ok = app.schemes.is_empty()
            || bound
                .account_id
                .split_once(':')
                .is_some_and(|(p, r)| app.schemes.iter().any(|s| s == p) && !r.trim().is_empty());
        if !scheme_ok {
            return err(
                "INVALID_ACCOUNT",
                format!(
                    "account '{}' no longer matches app '{}'; nothing was changed",
                    bound.account_id, bound.body_id
                ),
            );
        }
    }
    check_membership(action, bound, env)
}

fn check_membership(
    action: &str,
    target: &ResolvedAccount,
    env: &PeopleResolveEnv,
) -> Result<(), ResolveErr> {
    let same = |a: &PersonAccountConfig| {
        a.body_id.as_str() == target.body_id && a.account_id == target.account_id
    };
    if action == "add_account" {
        if let Some(c) = env
            .persons
            .iter()
            .find(|p| p.actor_id.as_str() != target.actor_id && p.accounts.iter().any(same))
        {
            return err(
                "ACCOUNT_ALREADY_ASSIGNED",
                format!(
                    "account ({}, {}) is already assigned to '{}'",
                    target.body_id,
                    target.account_id,
                    c.actor_id.as_str()
                ),
            );
        }
        if !target.is_owner
            && !env
                .persons
                .iter()
                .any(|p| p.actor_id.as_str() == target.actor_id)
        {
            return err(
                "UNKNOWN_PERSON",
                format!("person '{}' not found", target.actor_id),
            );
        }
    } else if action == "remove_account" {
        let Some(p) = env
            .persons
            .iter()
            .find(|p| p.actor_id.as_str() == target.actor_id)
        else {
            return err(
                "UNKNOWN_PERSON",
                format!("person '{}' not found", target.actor_id),
            );
        };
        let in_links = env
            .identity
            .as_ref()
            .is_some_and(|r| r.has_active_link(&BodyId::new(&target.body_id), &target.account_id));
        if !p.accounts.iter().any(same) && !in_links {
            return err(
                "ACCOUNT_NOT_FOUND",
                format!(
                    "account ({}, {}) not found on '{}'",
                    target.body_id, target.account_id, target.actor_id
                ),
            );
        }
    }
    Ok(())
}

/// The single resolver for `add_account` / `remove_account`. Cross-checks all supplied fields
/// (`chat`, `phone`, `body_id`, `account_id`) and refuses any mismatch before a card appears.
fn resolve_account_call(
    action: &str,
    args: &Map<String, Value>,
    env: &PeopleResolveEnv,
) -> Result<ResolvedAccount, ResolveErr> {
    let owner_flag = args.get("owner").and_then(Value::as_bool);
    let actor_id = match (req_non_empty_str(args, "actor_id"), owner_flag) {
        (Some(id), _) if id.eq_ignore_ascii_case(OWNER_ALIAS) => {
            env.owner_actor.as_str().to_owned()
        }
        (Some(id), _) => id.to_owned(),
        (None, Some(true)) => env.owner_actor.as_str().to_owned(),
        (None, _) => {
            return err(
                "MISSING_ACTOR_ID",
                "non-empty 'actor_id' is required (use 'owner' for the owner)",
            );
        }
    };
    let is_owner = env.is_owner_actor(&actor_id);
    if action == "add_account" && owner_flag == Some(true) && !is_owner {
        return err(
            "SINGLE_OWNER_INVARIANT",
            "cannot create a second owner; use actor_id='owner' to link an account to the owner",
        );
    }

    let for_rm = action == "remove_account";
    let (body_raw, acct_raw, phone_raw, chat_raw) = (
        req_non_empty_str(args, "body_id"),
        req_non_empty_str(args, "account_id"),
        req_non_empty_str(args, "phone"),
        req_non_empty_str(args, "chat"),
    );
    let app_filter = body_raw
        .map(|b| resolve_known_app(b, &env.known_apps))
        .transpose()?;

    let (body_id, account_id) = if let Some(chat) = chat_raw {
        resolve_from_chat(chat, app_filter, &actor_id, for_rm, env)?
    } else if let Some(phone) = phone_raw {
        resolve_from_phone(phone, app_filter, &actor_id, for_rm, env)?
    } else if let (Some(app_opt), Some(acct)) = (app_filter, acct_raw) {
        if env.is_group_place(acct) {
            return err("GROUP_CHAT_REFUSED", "cannot link a group or channel chat");
        }
        resolve_from_explicit(app_opt, acct, &actor_id, for_rm, env)?
    } else {
        return err(
            "MISSING_ACCOUNT_TARGET",
            "provide 'chat' (from chats.read), 'phone', or both 'body_id' and 'account_id'",
        );
    };

    if let Some(phone) = phone_raw {
        let parsed = parse_phone(phone).ok_or_else(|| {
            fail(
                "INVALID_PHONE",
                format!("'{phone}' is not a valid phone number"),
            )
        })?;
        if !monoharness_valve::phone::is_number_of(parsed.raw, &account_id)
            && parsed.international_plus.as_deref() != Some(account_id.as_str())
        {
            return err(
                "CONFLICTING_TARGET",
                format!("'phone' ({phone}) and resolved account ({account_id}) do not match"),
            );
        }
    }
    if let Some(acct) = acct_raw {
        let ok = acct == account_id
            || chat_raw == Some(acct)
            || (parse_phone(acct).is_some()
                && monoharness_valve::phone::is_number_of(acct, &account_id));
        if !ok {
            return err(
                "CONFLICTING_TARGET",
                format!("'account_id' ({acct}) and resolved account ({account_id}) do not match"),
            );
        }
    }
    if let Some(app_opt) = app_filter {
        let want = app_opt.map_or(crate::config::ANY_APP, |a| a.body_id.as_str());
        if want != body_id {
            return err(
                "CONFLICTING_TARGET",
                format!("'body_id' ({want}) does not match resolved app ({body_id})"),
            );
        }
    }

    let app_label = if body_id == crate::config::ANY_APP {
        "all apps".to_owned()
    } else {
        app_display_name(&env.known_apps, &body_id)
    };
    let resolved = ResolvedAccount {
        actor_id,
        is_owner,
        body_id,
        account_id,
        app_label,
    };
    check_membership(action, &resolved, env)?;
    Ok(resolved)
}

fn push_unique(out: &mut Vec<(String, String)>, b: &str, a: &str) {
    if !out.iter().any(|(eb, ea)| eb == b && ea == a) {
        out.push((b.to_owned(), a.to_owned()));
    }
}

fn resolve_from_chat(
    chat: &str,
    app_filter: Option<Option<&KnownApp>>,
    actor_id: &str,
    for_rm: bool,
    env: &PeopleResolveEnv,
) -> Result<(String, String), ResolveErr> {
    if env.is_group_place(chat) {
        return err(
            "GROUP_CHAT_REFUSED",
            "cannot link a group or channel chat; pass a private chat id or phone number",
        );
    }
    let Some((scheme, peer)) = chats::is_connected_app(chat)
        .then(|| split_chat_place(chat))
        .flatten()
    else {
        return err(
            "INVALID_ACCOUNT",
            format!(
                "invalid chat '{chat}'; possible apps: {}",
                apps_summary(&env.known_apps)
            ),
        );
    };
    let filter = match app_filter {
        Some(Some(app)) => Some(app.body_id.as_str()),
        Some(None) => {
            return err("CONFLICTING_TARGET", "body_id '*' conflicts with 'chat'");
        }
        None => None,
    };

    let mut found = Vec::new();
    if let Some(senders) = env.place_senders.get(chat) {
        for (bid, acct) in senders {
            if filter.is_none_or(|f| f == bid.as_str()) && env.is_live_messaging(bid) {
                push_unique(&mut found, bid.as_str(), acct);
            }
        }
    }
    if found.is_empty() {
        for (bid, acct) in &env.guest_aliases {
            if filter.is_none_or(|f| f == bid.as_str())
                && account_matches_chat(acct, scheme, peer)
                && env.is_live_messaging(bid)
            {
                push_unique(&mut found, bid.as_str(), acct);
            }
        }
    }
    if found.is_empty()
        && for_rm
        && let Some(p) = env.persons.iter().find(|p| p.actor_id.as_str() == actor_id)
    {
        for a in &p.accounts {
            let ok = filter.is_none_or(|f| f == a.body_id.as_str())
                && (account_matches_chat(&a.account_id, scheme, peer)
                    || (a.body_id.as_str() == crate::config::ANY_APP
                        && monoharness_valve::phone::is_number_of(&a.account_id, peer)));
            if ok {
                return Ok((a.body_id.as_str().to_owned(), a.account_id.clone()));
            }
        }
    }
    if found.is_empty() {
        for a in &env.known_apps {
            if a.is_messaging
                && a.schemes.iter().any(|s| s == scheme)
                && filter.is_none_or(|f| f == a.body_id.as_str())
            {
                push_unique(
                    &mut found,
                    a.body_id.as_str(),
                    &format!("{scheme}:user:{peer}"),
                );
            }
        }
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => err(
            "UNKNOWN_APP",
            format!(
                "no app handles '{chat}'; possible apps: {}",
                apps_summary(&env.known_apps)
            ),
        ),
        _ => {
            let ids: Vec<&str> = found.iter().map(|(b, _)| b.as_str()).collect();
            err(
                "AMBIGUOUS_APP",
                format!(
                    "chat '{chat}' matches multiple apps ({}); pass 'body_id'",
                    ids.join(", ")
                ),
            )
        }
    }
}

struct ParsedPhone<'a> {
    raw: &'a str,
    international_plus: Option<String>,
}

fn parse_phone(raw: &str) -> Option<ParsedPhone<'_>> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '(' | ')' | ' ' | '.'))
    {
        return None;
    }
    let digits: String = trimmed.chars().filter(char::is_ascii_digit).collect();
    let plus = if trimmed.starts_with('+') {
        Some(digits.trim_start_matches('0'))
    } else {
        digits.strip_prefix("00").map(|r| r.trim_start_matches('0'))
    }
    .filter(|b| b.len() >= 7)
    .map(|b| format!("+{b}"));
    (digits.trim_start_matches('0').len() >= 7).then_some(ParsedPhone {
        raw: trimmed,
        international_plus: plus,
    })
}

fn resolve_from_phone(
    phone: &str,
    app_filter: Option<Option<&KnownApp>>,
    actor_id: &str,
    for_rm: bool,
    env: &PeopleResolveEnv,
) -> Result<(String, String), ResolveErr> {
    let parsed = parse_phone(phone).ok_or_else(|| {
        fail(
            "INVALID_PHONE",
            format!("'{phone}' is not a valid phone number"),
        )
    })?;
    if for_rm && let Some(p) = env.persons.iter().find(|p| p.actor_id.as_str() == actor_id) {
        let existing: Vec<_> = p
            .accounts
            .iter()
            .filter(|a| {
                let app_ok = match app_filter {
                    Some(Some(app)) => a.body_id == app.body_id,
                    Some(None) => a.body_id.as_str() == crate::config::ANY_APP,
                    None => true,
                };
                app_ok && monoharness_valve::phone::is_number_of(parsed.raw, &a.account_id)
            })
            .collect();
        if existing.len() == 1 {
            return Ok((
                existing[0].body_id.as_str().to_owned(),
                existing[0].account_id.clone(),
            ));
        }
    }
    let need_cc = || {
        fail(
            "COUNTRY_CODE_REQUIRED",
            "phone number not seen yet; provide full number with country code starting with '+' (e.g. '+62...')",
        )
    };
    if matches!(app_filter, Some(None)) {
        return Ok((
            crate::config::ANY_APP.to_owned(),
            parsed.international_plus.ok_or_else(need_cc)?,
        ));
    }
    let want_bid = app_filter.flatten().map(|a| &a.body_id);
    let mut matched = Vec::new();
    for (bid, acct) in &env.guest_aliases {
        if want_bid.map_or_else(|| env.is_live_messaging(bid), |w| bid == w)
            && monoharness_valve::phone::is_number_of(parsed.raw, acct)
        {
            push_unique(&mut matched, bid.as_str(), acct);
        }
    }
    if matched.len() == 1 {
        return Ok(matched.remove(0));
    }
    if let Some(app) = app_filter.flatten() {
        return err(
            "INVALID_ACCOUNT",
            format!(
                "no account for '{phone}' seen on '{}'; omit 'body_id' with '+' country code or pass 'chat'",
                app.body_id.as_str()
            ),
        );
    }
    Ok((
        crate::config::ANY_APP.to_owned(),
        parsed.international_plus.ok_or_else(need_cc)?,
    ))
}

fn resolve_from_explicit(
    app_opt: Option<&KnownApp>,
    account_in: &str,
    actor_id: &str,
    for_rm: bool,
    env: &PeopleResolveEnv,
) -> Result<(String, String), ResolveErr> {
    let Some(app) = app_opt else {
        let plus = parse_phone(account_in)
            .and_then(|p| p.international_plus)
            .ok_or_else(|| {
                fail(
                    "COUNTRY_CODE_REQUIRED",
                    "body_id '*' requires a '+' phone number",
                )
            })?;
        return Ok((crate::config::ANY_APP.to_owned(), plus));
    };
    if !app.schemes.is_empty() {
        if let Some((prefix, rest)) = account_in.split_once(':') {
            if !app.schemes.iter().any(|s| s == prefix) || rest.trim().is_empty() {
                return err(
                    "INVALID_ACCOUNT",
                    format!(
                        "account '{account_in}' does not match '{}' (expected {}:user:<id>)",
                        app.body_id.as_str(),
                        app.schemes.join("|")
                    ),
                );
            }
        } else if parse_phone(account_in).is_some() {
            return resolve_from_phone(account_in, Some(Some(app)), actor_id, for_rm, env);
        } else {
            return err(
                "INVALID_ACCOUNT",
                format!(
                    "account '{account_in}' is not valid for '{}' (expected '{}:user:<id>')",
                    app.body_id.as_str(),
                    app.schemes[0]
                ),
            );
        }
    }
    Ok((app.body_id.as_str().to_owned(), account_in.to_owned()))
}

fn read_back_account_outcome(
    owner: &GatewayOwner,
    action: &str,
    target: &ResolvedAccount,
    mut detail: Value,
) -> ConciergeOutcome {
    let (_, persons_after) = owner.rbac_and_persons();
    let resolved = owner
        .with_identity_resolver(|r| {
            let direct = r.resolve_registered(&BodyId::new(&target.body_id), &target.account_id);
            if direct.is_some() || target.body_id != crate::config::ANY_APP {
                return Ok(direct);
            }
            let probe = format!("app:user:{}", target.account_id);
            Ok(r.resolve_registered(&BodyId::new("_probe"), &probe))
        })
        .ok()
        .flatten();
    let is_owner = resolved.as_ref().is_some_and(|aid| {
        persons_after
            .iter()
            .any(|p| p.is_owner && p.actor_id == *aid)
    });
    if action == "add_account"
        && resolved.as_ref().map(ActorId::as_str) != Some(target.actor_id.as_str())
    {
        return failed(
            "PEOPLE_READBACK_MISMATCH",
            format!(
                "saved account ({}, {}) did not read back as '{}'",
                target.body_id, target.account_id, target.actor_id
            ),
        );
    }
    let counts_as = match &resolved {
        Some(_) if is_owner => "owner".to_owned(),
        Some(aid) => aid.as_str().to_owned(),
        None => "guest".to_owned(),
    };
    let disp = monoharness_valve::format_account_for_card(
        &target.body_id,
        &target.account_id,
        &target.app_label,
        None,
        "en",
    );
    let summary = match (action, is_owner, target.body_id == crate::config::ANY_APP) {
        ("add_account", true, true) => {
            format!("{disp} counts as the owner as soon as it writes.")
        }
        ("add_account", true, false) => {
            format!("{disp} now counts as the owner.")
        }
        ("remove_account", false, _) => {
            format!("{disp} is unlinked and now counts as {counts_as}.")
        }
        _ => format!("{disp} now counts as {counts_as}."),
    };
    if let Some(res) = detail.as_object_mut().and_then(|o| {
        o.entry("result")
            .or_insert_with(|| json!({}))
            .as_object_mut()
    }) {
        let fields = json!({
            "body_id": target.body_id,
            "account_id": target.account_id,
            "app": target.app_label,
            "actor_id": resolved.as_ref().map(ActorId::as_str),
            "counts_as": counts_as,
            "is_owner": is_owner,
            "action": action,
            "summary": summary,
        });
        if let Value::Object(map) = fields {
            res.extend(map);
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

fn apps_summary(known_apps: &[KnownApp]) -> String {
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
    parts.push("'*' (international phone across all apps)".to_owned());
    parts.join(", ")
}

fn split_chat_place(place: &str) -> Option<(&str, &str)> {
    let mut p = place.splitn(3, ':');
    let (scheme, kind, peer) = (p.next()?.trim(), p.next()?.trim(), p.next()?.trim());
    (!scheme.is_empty() && !kind.is_empty() && !peer.is_empty()).then_some((scheme, peer))
}

fn is_group_place_syntax(place: &str) -> bool {
    crate::channels::is_group_place(place)
        || place
            .split(':')
            .nth(1)
            .is_some_and(|k| matches!(k, "group" | "channel"))
}

fn account_matches_chat(account_id: &str, scheme: &str, peer: &str) -> bool {
    let Some((a_scheme, a_rest)) = account_id.split_once(':') else {
        return false;
    };
    let a_peer = a_rest.split_once(':').map_or(a_rest, |(_, p)| p);
    a_scheme == scheme
        && (a_peer == peer || monoharness_valve::phone::is_number_of(peer, account_id))
}

fn resolve_known_app<'a>(
    raw: &str,
    known_apps: &'a [KnownApp],
) -> Result<Option<&'a KnownApp>, ResolveErr> {
    let wanted = raw.trim();
    if wanted == crate::config::ANY_APP {
        return Ok(None);
    }
    if let Some(exact) = known_apps.iter().find(|a| a.body_id.as_str() == wanted) {
        if !exact.is_messaging {
            return err(
                "INVALID_APP",
                format!(
                    "'{wanted}' is not a messaging app; possible apps: {}",
                    apps_summary(known_apps)
                ),
            );
        }
        return Ok(Some(exact));
    }
    let by_name: Vec<&KnownApp> = known_apps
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
    match by_name.as_slice() {
        [single] => Ok(Some(*single)),
        [] => err(
            "UNKNOWN_APP",
            format!(
                "unknown app '{wanted}'; possible apps: {}",
                apps_summary(known_apps)
            ),
        ),
        many => {
            let ids: Vec<&str> = many.iter().map(|a| a.body_id.as_str()).collect();
            err(
                "AMBIGUOUS_APP",
                format!(
                    "app '{wanted}' matches multiple instances ({}); pass 'body_id'",
                    ids.join(", ")
                ),
            )
        }
    }
}

#[must_use]
pub fn persons_patch_json(persons: &[PersonMappingConfig]) -> Value {
    if persons.is_empty() {
        return json!({ "person": Value::Null });
    }
    let items: Vec<Value> = persons
        .iter()
        .map(|p| {
            let mut m = Map::from_iter([("actor_id".to_owned(), json!(p.actor_id.as_str()))]);
            if let Some(name) = &p.name {
                m.insert("name".to_owned(), json!(name));
            }
            if p.is_owner {
                m.insert("owner".to_owned(), json!(true));
            }
            if !p.accounts.is_empty() {
                let accts = p
                    .accounts
                    .iter()
                    .map(|a| json!({ "body_id": a.body_id.as_str(), "account_id": a.account_id }))
                    .collect();
                m.insert("accounts".to_owned(), Value::Array(accts));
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
    let arr = v
        .as_array()
        .ok_or_else(|| "accounts must be an array of { body_id, account_id }".to_owned())?;
    arr.iter()
        .enumerate()
        .map(|(i, item)| {
            let obj = item
                .as_object()
                .ok_or_else(|| format!("accounts[{i}] must be an object"))?;
            let bid = req_non_empty_str(obj, "body_id")
                .ok_or_else(|| format!("accounts[{i}].body_id must be a non-empty string"))?;
            let aid = req_non_empty_str(obj, "account_id")
                .ok_or_else(|| format!("accounts[{i}].account_id must be a non-empty string"))?;
            Ok(PersonAccountConfig {
                body_id: BodyId::new(bid),
                account_id: aid.to_owned(),
            })
        })
        .collect()
}

pub(super) fn parse_string_array(v: &Value) -> Result<Vec<String>, String> {
    let arr = v
        .as_array()
        .ok_or_else(|| "expected a JSON array of strings".to_owned())?;
    arr.iter()
        .enumerate()
        .map(|(i, item)| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("element at index {i} must be a string"))
        })
        .collect()
}

pub(super) fn req_non_empty_str<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// The words a search is for, given as one text or as a list.
pub(super) fn words_to_find(map: &Map<String, Value>) -> Option<String> {
    let words = match map.get("words").or_else(|| map.get("query"))? {
        Value::Array(words) => words
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" "),
        one => one.as_str()?.to_owned(),
    };
    Some(words.trim().to_owned()).filter(|words| !words.is_empty())
}
