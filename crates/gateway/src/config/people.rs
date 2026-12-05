//! `[identity]` and `[[person]]` TOML section parsers.

use toml_edit::Table;

use super::*;

pub(super) fn parse_identity_and_people_sections(
    root: &Table,
    cfg: &mut GatewayConfig,
) -> Result<(), ConfigError> {
    if let Some(id_tbl) = get_opt_table(root, "identity")? {
        if let Some(heur) = get_opt_bool(
            id_tbl,
            "heuristic_merge_enabled",
            "identity.heuristic_merge_enabled",
        )? {
            if heur {
                return Err(ConfigError::InvalidValue {
                    key: "identity.heuristic_merge_enabled".to_owned(),
                    value: "true".to_owned(),
                    expected: "false (invariant-locked T_mu = +inf)",
                });
            }
            cfg.identity.heuristic_merge_enabled = false;
        }
        if let Some(ttl_s) = get_opt_i64(
            id_tbl,
            "link_challenge_ttl_s",
            "identity.link_challenge_ttl_s",
        )? {
            cfg.identity.link_challenge_ttl_s = check_u64_range(
                "identity.link_challenge_ttl_s",
                ttl_s,
                1,
                86_400,
                "1..=86400",
            )?;
        }
        if let Some(attempts) =
            get_opt_i64(id_tbl, "link_max_attempts", "identity.link_max_attempts")?
        {
            let v = check_u64_range("identity.link_max_attempts", attempts, 1, 20, "1..=20")?;
            cfg.identity.link_max_attempts = v as u32;
        }
        if let Some(retro) =
            get_opt_bool(id_tbl, "retroactive_merge", "identity.retroactive_merge")?
        {
            cfg.identity.retroactive_merge = retro;
        }
        if let Some(guard) = get_opt_bool(
            id_tbl,
            "owner_escalation_guard",
            "identity.owner_escalation_guard",
        )? {
            if !guard {
                return Err(ConfigError::InvalidValue {
                    key: "identity.owner_escalation_guard".to_owned(),
                    value: "false".to_owned(),
                    expected: "true (invariant-locked Absolute Line 1 guard)",
                });
            }
            cfg.identity.owner_escalation_guard = true;
        }
    }

    if let Some(person_item) = root.get("person") {
        let arr = person_item
            .as_array_of_tables()
            .ok_or(ConfigError::InvalidType {
                key: "person".to_owned(),
                expected: "array of tables [[person]]",
            })?;
        for (idx, tbl) in arr.iter().enumerate() {
            let prefix = format!("person[{idx}]");
            let actor_raw = get_opt_str(tbl, "actor_id", &format!("{prefix}.actor_id"))?
                .or(get_opt_str(tbl, "id", &format!("{prefix}.id"))?)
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
            let is_owner = get_opt_bool(tbl, "owner", &format!("{prefix}.owner"))?
                .or(get_opt_bool(
                    tbl,
                    "is_owner",
                    &format!("{prefix}.is_owner"),
                )?)
                .unwrap_or(false);

            let mut accounts = Vec::new();
            if let (Some(bid), Some(aid)) = (
                get_opt_str(tbl, "body_id", &format!("{prefix}.body_id"))?,
                get_opt_str(tbl, "account_id", &format!("{prefix}.account_id"))?,
            ) {
                accounts.push(PersonAccountConfig {
                    body_id: BodyId::new(bid),
                    account_id: aid,
                });
            }
            if let Some(accts_item) = tbl.get("accounts") {
                let accts_arr = accts_item
                    .as_array()
                    .ok_or_else(|| ConfigError::InvalidType {
                        key: format!("{prefix}.accounts"),
                        expected: "array of { body_id, account_id } tables",
                    })?;
                for (aidx, val) in accts_arr.iter().enumerate() {
                    let it = val
                        .as_inline_table()
                        .ok_or_else(|| ConfigError::InvalidType {
                            key: format!("{prefix}.accounts[{aidx}]"),
                            expected: "inline table { body_id = ..., account_id = ... }",
                        })?;
                    let bid = it.get("body_id").and_then(|v| v.as_str()).ok_or_else(|| {
                        ConfigError::MissingField {
                            key: format!("{prefix}.accounts[{aidx}].body_id"),
                        }
                    })?;
                    let aid = it
                        .get("account_id")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| ConfigError::MissingField {
                            key: format!("{prefix}.accounts[{aidx}].account_id"),
                        })?;
                    accounts.push(PersonAccountConfig {
                        body_id: BodyId::new(bid),
                        account_id: aid.to_owned(),
                    });
                }
            }
            let name = get_opt_str(tbl, "name", &format!("{prefix}.name"))?
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let roles = get_opt_str_array(tbl, "roles", &format!("{prefix}.roles"))?;
            cfg.persons.push(PersonMappingConfig {
                actor_id: ActorId::new(actor_raw),
                name,
                is_owner,
                accounts,
                roles,
            });
        }
    }

    Ok(())
}
