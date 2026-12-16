//! `[valve]`, `[roles]`, `[places]`, and `[permission_bases]` TOML section parsers.

use toml_edit::Table;

use super::*;

pub(super) fn parse_valve_section(
    root: &Table,
    cfg: &mut GatewayConfig,
) -> Result<(), ConfigError> {
    if let Some(valve_tbl) = get_opt_table(root, "valve")? {
        if let Some(mode) = get_opt_str(valve_tbl, "mode", "valve.mode")? {
            match mode.trim() {
                "enforcing" | "partial" | "off" => cfg.valve.mode = mode.trim().to_owned(),
                _ => {
                    return Err(ConfigError::InvalidValue {
                        key: "valve.mode".to_owned(),
                        value: mode,
                        expected: "'enforcing', 'partial', or 'off'",
                    });
                }
            }
        }
        if let Some(mcw) = get_opt_i64(valve_tbl, "max_chain_wakes", "valve.max_chain_wakes")? {
            let v = check_u64_range("valve.max_chain_wakes", mcw, 1, 1_000, "1..=1000")?;
            cfg.valve.max_chain_wakes = v as u32;
        }
        if let Some(ga) = get_opt_bool(valve_tbl, "guest_access", "valve.guest_access")? {
            cfg.valve.guest_access = ga;
        }
        if let Some(v) = get_opt_bool(valve_tbl, "cedar_abac", "valve.cedar_abac")? {
            cfg.valve.cedar_abac = v;
        }
        if let Some(v) = get_opt_bool(valve_tbl, "line2_scope", "valve.line2_scope")? {
            cfg.valve.line2_scope = v;
        }
        if let Some(v) = get_opt_bool(valve_tbl, "taint_blocking", "valve.taint_blocking")? {
            cfg.valve.taint_blocking = v;
        }
        if let Some(v) = get_opt_bool(valve_tbl, "pending_approval", "valve.pending_approval")? {
            cfg.valve.pending_approval = v;
        }
        if let Some(v) = get_opt_bool(valve_tbl, "budget_guard", "valve.budget_guard")? {
            cfg.valve.budget_guard = v;
        }
        if let Some(v) = get_opt_bool(valve_tbl, "chain_brake", "valve.chain_brake")? {
            cfg.valve.chain_brake = v;
        }
        if let Some(v) = get_opt_bool(valve_tbl, "quiet_hours", "valve.quiet_hours")? {
            cfg.valve.quiet_hours = v;
        }
        if let Some(s) = get_opt_str(valve_tbl, "quiet_hours_start", "valve.quiet_hours_start")? {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                parse_quiet_hour_str(trimmed).map_err(|_| ConfigError::InvalidValue {
                    key: "valve.quiet_hours_start".to_owned(),
                    value: s.clone(),
                    expected: "HH:MM or hour 0..=23 (e.g. \"22:00\")",
                })?;
                cfg.valve.quiet_hours_start = Some(trimmed.to_owned());
            }
        }
        if let Some(s) = get_opt_str(valve_tbl, "quiet_hours_end", "valve.quiet_hours_end")? {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                parse_quiet_hour_str(trimmed).map_err(|_| ConfigError::InvalidValue {
                    key: "valve.quiet_hours_end".to_owned(),
                    value: s.clone(),
                    expected: "HH:MM or hour 0..=23 (e.g. \"06:00\")",
                })?;
                cfg.valve.quiet_hours_end = Some(trimmed.to_owned());
            }
        }
        if let Some(v) = get_opt_bool(valve_tbl, "proactive_cap", "valve.proactive_cap")? {
            cfg.valve.proactive_cap = v;
        }
    }

    Ok(())
}

pub(super) fn parse_rbac_sections(
    root: &Table,
    cfg: &mut GatewayConfig,
) -> Result<(), ConfigError> {
    let mut rbac = RbacConfig::default();
    let mut has_rbac = false;

    for person in &cfg.persons {
        if !person.roles.is_empty() {
            has_rbac = true;
            rbac.actor_roles
                .insert(person.actor_id.clone(), person.roles.clone());
        }
    }

    if let Some(roles_tbl) = get_opt_table(root, "roles")? {
        has_rbac = true;
        if let Some(fb) = get_opt_str(roles_tbl, "fallback", "roles.fallback")? {
            if fb.trim().is_empty() {
                return Err(ConfigError::InvalidValue {
                    key: "roles.fallback".to_owned(),
                    value: fb,
                    expected: "non-empty role name",
                });
            }
            rbac.fallback_role = Some(fb.trim().to_owned());
        }
        for (role_name, item) in roles_tbl.iter() {
            if role_name == "fallback" {
                continue;
            }
            let prefix = format!("roles.{role_name}");
            let tbl = item
                .as_table_like()
                .ok_or_else(|| ConfigError::InvalidType {
                    key: prefix.clone(),
                    expected: "table [roles.<name>]",
                })?;
            let base = match get_opt_str(tbl, "base", &format!("{prefix}.base"))? {
                Some(raw_base) => {
                    RoleTier::parse_str(&raw_base).ok_or_else(|| ConfigError::InvalidValue {
                        key: format!("{prefix}.base"),
                        value: raw_base,
                        expected: "'guest', 'member', 'trusted', 'admin', or 'owner'",
                    })?
                }
                None => RoleTier::parse_str(role_name).unwrap_or(RoleTier::Guest),
            };
            let allow = get_opt_str_array(tbl, "allow", &format!("{prefix}.allow"))?;
            let deny = get_opt_str_array(tbl, "deny", &format!("{prefix}.deny"))?;
            let approval = match get_opt_str(tbl, "approval", &format!("{prefix}.approval"))? {
                Some(raw_app) => Some(ApprovalMode::parse_str(&raw_app).ok_or_else(|| {
                    ConfigError::InvalidValue {
                        key: format!("{prefix}.approval"),
                        value: raw_app,
                        expected: "'yolo', 'auto', 'default', 'request', or 'strict'",
                    }
                })?),
                None => None,
            };
            let label = get_opt_str(tbl, "label", &format!("{prefix}.label"))?;
            let context = get_opt_str(tbl, "context", &format!("{prefix}.context"))?;
            let mut settings = BTreeMap::new();
            if let Some(settings_tbl) = get_opt_table(tbl, "settings")? {
                for (sk, sv) in settings_tbl.iter() {
                    let s_key = format!("{prefix}.settings.{sk}");
                    settings.insert(sk.to_owned(), toml_item_to_json(sv, &s_key)?);
                }
            }
            rbac.roles.insert(
                role_name.to_owned(),
                RoleDefinition {
                    name: role_name.to_owned(),
                    base,
                    allow,
                    deny,
                    approval,
                    label,
                    context,
                    settings,
                },
            );
        }
    }

    if let Some(places_tbl) = get_opt_table(root, "places")? {
        has_rbac = true;
        for (place_name, item) in places_tbl.iter() {
            let prefix = format!("places.{place_name}");
            let tbl = item
                .as_table_like()
                .ok_or_else(|| ConfigError::InvalidType {
                    key: prefix.clone(),
                    expected: "table [places.\"<place_id>\"]",
                })?;
            let allow = get_opt_str_array(tbl, "allow", &format!("{prefix}.allow"))?;
            let deny = get_opt_str_array(tbl, "deny", &format!("{prefix}.deny"))?;
            rbac.places
                .insert(PlaceId::new(place_name), PlaceAccessRule { allow, deny });
        }
    }

    if let Some(bases_tbl) = get_opt_table(root, "permission_bases")? {
        has_rbac = true;
        for (capability, item) in bases_tbl.iter() {
            let key = format!("permission_bases.{capability}");
            let raw = item.as_str().ok_or_else(|| ConfigError::InvalidType {
                key: key.clone(),
                expected: "tier name or \"owner-only\"",
            })?;
            let tier =
                if raw.trim().eq_ignore_ascii_case("owner-only") {
                    None
                } else {
                    Some(RoleTier::parse_str(raw).ok_or_else(|| ConfigError::InvalidValue {
                    key: key.clone(),
                    value: raw.to_owned(),
                    expected: "'guest', 'member', 'trusted', 'admin', 'owner' or 'owner-only'",
                })?)
                };
            rbac.permission_bases.insert(capability.to_owned(), tier);
        }
    }

    if has_rbac {
        cfg.rbac = Some(rbac);
    }

    Ok(())
}
