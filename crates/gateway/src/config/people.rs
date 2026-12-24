//! `[identity]` and `[[person]]` sections.

use super::*;

#[derive(Deserialize)]
#[serde(expecting = "a table")]
pub(super) struct RawIdentity {
    heuristic_merge_enabled: Option<bool>,
    link_challenge_ttl_s: Option<i64>,
    link_max_attempts: Option<i64>,
    retroactive_merge: Option<bool>,
    owner_escalation_guard: Option<bool>,
}

#[derive(Deserialize)]
#[serde(expecting = "a table")]
pub(super) struct RawPerson {
    actor_id: Option<String>,
    id: Option<String>,
    owner: Option<bool>,
    is_owner: Option<bool>,
    body_id: Option<String>,
    account_id: Option<String>,
    accounts: Option<Vec<RawAccount>>,
    name: Option<String>,
    roles: Option<Vec<String>>,
    may: Option<String>,
    sees: Option<Vec<monoharness_valve::Share>>,
}

#[derive(Deserialize)]
#[serde(expecting = "a table")]
struct RawAccount {
    body_id: Option<String>,
    account_id: Option<String>,
}

pub(super) fn validate_identity_and_people(
    identity: Option<RawIdentity>,
    person: Option<Vec<RawPerson>>,
    root: &Table,
    cfg: &mut GatewayConfig,
) -> Result<(), ConfigError> {
    if let Some(raw) = identity {
        validate_identity(raw, &mut cfg.identity)?;
    }
    let Some(persons) = person else {
        return Ok(());
    };
    // `[[person]]` and its `accounts = [{ .. }]` are accepted only in these TOML forms; serde
    // cannot see the form, so it is checked on the document.
    let person_tables = root
        .get("person")
        .and_then(Item::as_array_of_tables)
        .ok_or_else(|| ConfigError::InvalidType {
            key: "person".to_owned(),
            expected: "array of tables [[person]]",
        })?;
    for (idx, person) in persons.into_iter().enumerate() {
        let prefix = format!("person[{idx}]");
        let actor_raw = person
            .actor_id
            .or(person.id)
            .ok_or_else(|| ConfigError::MissingField {
                key: format!("{prefix}.actor_id"),
            })?;
        if actor_raw.trim().is_empty() {
            return Err(ConfigError::InvalidValue {
                key: format!("{prefix}.actor_id"),
                value: actor_raw,
                expected: "non-empty actor_id",
            });
        }
        let is_owner = person.owner.or(person.is_owner).unwrap_or(false);

        let mut accounts = Vec::new();
        if let (Some(bid), Some(aid)) = (person.body_id, person.account_id) {
            accounts.push(PersonAccountConfig {
                body_id: BodyId::new(bid),
                account_id: aid,
            });
        }
        if let Some(raw_accounts) = person.accounts {
            let written_inline = person_tables
                .get(idx)
                .and_then(|tbl| tbl.get("accounts"))
                .is_some_and(Item::is_value);
            if !written_inline {
                return Err(ConfigError::InvalidType {
                    key: format!("{prefix}.accounts"),
                    expected: "array of { body_id, account_id } tables",
                });
            }
            for (aidx, account) in raw_accounts.into_iter().enumerate() {
                let missing = |field: &str| ConfigError::MissingField {
                    key: format!("{prefix}.accounts[{aidx}].{field}"),
                };
                let bid = account.body_id.ok_or_else(|| missing("body_id"))?;
                let aid = account.account_id.ok_or_else(|| missing("account_id"))?;
                accounts.push(PersonAccountConfig {
                    body_id: BodyId::new(bid),
                    account_id: aid,
                });
            }
        }
        let name = person
            .name
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        cfg.persons.push(PersonMappingConfig {
            actor_id: ActorId::new(actor_raw),
            name,
            is_owner,
            accounts,
            roles: person.roles.unwrap_or_default(),
            limits: person.may.map(|may| super::PersonLimits {
                may,
                sees: person.sees.unwrap_or_default(),
            }),
        });
    }
    Ok(())
}

fn validate_identity(raw: RawIdentity, identity: &mut IdentityConfig) -> Result<(), ConfigError> {
    if let Some(heur) = raw.heuristic_merge_enabled {
        if heur {
            return Err(ConfigError::InvalidValue {
                key: "identity.heuristic_merge_enabled".to_owned(),
                value: "true".to_owned(),
                expected: "false (invariant-locked T_mu = +inf)",
            });
        }
        identity.heuristic_merge_enabled = false;
    }
    if let Some(ttl_s) = raw.link_challenge_ttl_s {
        identity.link_challenge_ttl_s = check_u64_range(
            "identity.link_challenge_ttl_s",
            ttl_s,
            1,
            86_400,
            "1..=86400",
        )?;
    }
    if let Some(attempts) = raw.link_max_attempts {
        identity.link_max_attempts =
            check_u64_range("identity.link_max_attempts", attempts, 1, 20, "1..=20")? as u32;
    }
    if let Some(retro) = raw.retroactive_merge {
        identity.retroactive_merge = retro;
    }
    if let Some(guard) = raw.owner_escalation_guard {
        if !guard {
            return Err(ConfigError::InvalidValue {
                key: "identity.owner_escalation_guard".to_owned(),
                value: "false".to_owned(),
                expected: "true (invariant-locked Absolute Line 1 guard)",
            });
        }
        identity.owner_escalation_guard = true;
    }
    Ok(())
}
