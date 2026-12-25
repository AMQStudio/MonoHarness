//! What each registered person may do, and changing it for that person only.
use super::*;
use monoharness_valve::{PERMISSION_AGENT_CONVERSE, agent_converse_permitted, matches_pattern};

/// Role of registered people once the first rule for one person exists.
const REGISTERED: &str = "registered";

impl GatewayOwner {
    /// Abilities of `actor` by plugin, under the label their owner declared:
    /// `{owner, groups:[{id, label, abilities:[{id, label, allowed, fixed}]}]}`. `fixed` marks an
    /// ability that a wider rule decides, so it cannot be changed for one person.
    pub fn person_abilities(&self, actor: &str) -> Result<Value, AdminError> {
        let cfg = self.config_snapshot();
        let actor = monoharness_protocol::ActorId::new(actor);
        let owner = self.owner_actor();
        let is_owner = &actor == owner;
        if !is_owner && !cfg.persons.iter().any(|p| p.actor_id == actor) {
            return Err(AdminError::invalid_params("unknown person"));
        }
        let rbac = cfg.rbac.as_ref();
        let own = own_role(&actor);
        let mut listed = self.capabilities_list();
        let groups: Vec<Value> = listed["groups"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .filter_map(|g| {
                let abilities: Vec<Value> = g["capabilities"]
                    .as_array()?
                    .iter()
                    .filter(|c| c["owner_only"] != json!(true))
                    .filter_map(|c| {
                        let id = c["id"].as_str()?;
                        let allowed = if id == PERMISSION_AGENT_CONVERSE {
                            agent_converse_permitted(rbac, Some(owner), &actor, None, true, true)
                        } else {
                            rbac.is_none_or(|r| r.is_permitted(&actor, owner, None, id))
                        };
                        let fixed = is_owner
                            || rbac.is_some_and(|r| {
                                r.permission_bases.get(id) == Some(&None)
                                    || r.effective_roles(&actor).iter().any(|role| {
                                        role.name != own
                                            && role.deny.iter().any(|p| matches_pattern(p, id))
                                    })
                            });
                        Some(json!({ "id": id, "label": c["display_name"], "allowed": allowed, "fixed": fixed }))
                    })
                    .collect();
                (!abilities.is_empty())
                    .then(|| json!({ "id": g["id"], "label": g["label"], "abilities": abilities }))
            })
            .collect();
        Ok(json!({ "owner": is_owner, "groups": groups }))
    }

    /// Allows or denies one ability for one person, in a role that only this person has.
    pub async fn set_person_ability(
        &self,
        actor: &str,
        ability: &str,
        allowed: bool,
    ) -> Result<Value, AdminError> {
        let current = self.person_abilities(actor)?;
        let known = current["groups"].as_array().into_iter().flatten().any(|g| {
            let abilities = g["abilities"].as_array().into_iter().flatten();
            abilities
                .into_iter()
                .any(|a| a["id"] == json!(ability) && a["fixed"] != json!(true))
        });
        if !known {
            return Err(AdminError::invalid_params(
                "this ability cannot be changed for one person",
            ));
        }
        let mut cfg = self.config_snapshot();
        let id = monoharness_protocol::ActorId::new(actor);
        let own = own_role(&id);
        let rbac = cfg.rbac.clone().unwrap_or_default();
        let (mut allow, mut deny) = rbac
            .roles
            .get(&own)
            .map(|r| (r.allow.clone(), r.deny.clone()))
            .unwrap_or_default();
        let mut roles = serde_json::Map::new();
        if cfg.rbac.is_none() {
            // Without any rule registered people may use every ability. The first rule must not
            // take that from the others, and must not give it to strangers.
            roles.insert(
                REGISTERED.to_owned(),
                json!({ "base": "member", "allow": ["*"] }),
            );
            for p in cfg.persons.iter_mut().filter(|p| !p.is_owner) {
                p.roles.push(REGISTERED.to_owned());
            }
        }
        allow.retain(|p| p != ability);
        deny.retain(|p| p != ability);
        if allowed {
            allow.push(ability.to_owned());
        } else {
            deny.push(ability.to_owned());
        }
        let person = cfg
            .persons
            .iter_mut()
            .find(|p| p.actor_id == id)
            .ok_or_else(|| AdminError::invalid_params("unknown person"))?;
        roles.insert(
            own.clone(),
            json!({ "base": "guest", "allow": allow, "deny": deny }),
        );
        if !person.roles.contains(&own) {
            if person.roles.is_empty() {
                // A role of one's own replaces the fallback role, so keep that one too.
                person.roles.extend(rbac.fallback_role.clone());
            }
            person.roles.push(own);
        }
        let mut patch = crate::concierge::persons_patch_json(&cfg.persons);
        patch["roles"] = Value::Object(roles);
        self.config_apply(&patch).await?;
        self.person_abilities(actor)
    }
}

fn own_role(actor: &monoharness_protocol::ActorId) -> String {
    let id: String = actor
        .as_str()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("only_{id}")
}
