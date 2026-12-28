//! `[valve]`, `[roles]`, `[places]`, and `[permission_bases]` sections.

use super::*;

#[derive(Deserialize)]
#[serde(expecting = "a table")]
pub(super) struct RawValve {
    mode: Option<String>,
    max_chain_wakes: Option<i64>,
    answer_everyone: Option<bool>,
    never_answer: Option<Vec<String>>,
    always_answer: Option<Vec<String>>,
    guest_in: Option<Vec<String>>,
    cedar_abac: Option<bool>,
    line2_scope: Option<bool>,
    taint_blocking: Option<bool>,
    pending_approval: Option<bool>,
    budget_guard: Option<bool>,
    chain_brake: Option<bool>,
    quiet_hours: Option<bool>,
    quiet_hours_start: Option<String>,
    quiet_hours_end: Option<String>,
    proactive_cap: Option<bool>,
    owner_takeover_minutes: Option<i64>,
}

/// `[roles]`: a `fallback` role name, and one `[roles.<name>]` table per role.
#[derive(Deserialize)]
#[serde(expecting = "a table")]
pub(super) struct RawRoles {
    fallback: Option<String>,
    #[serde(flatten)]
    roles: Entries<RawRole>,
}

#[derive(Deserialize)]
#[serde(expecting = "a table")]
pub(super) struct RawRole {
    base: Option<String>,
    allow: Option<Vec<String>>,
    deny: Option<Vec<String>>,
    approval: Option<String>,
    label: Option<String>,
    context: Option<String>,
    settings: Option<Entries<serde::de::IgnoredAny>>,
}

#[derive(Deserialize)]
#[serde(expecting = "a table")]
pub(super) struct RawPlace {
    allow: Option<Vec<String>>,
    deny: Option<Vec<String>>,
}

pub(super) fn validate_valve(
    raw: RawValve,
    valve: &mut ValveSectionConfig,
) -> Result<(), ConfigError> {
    if let Some(mode) = raw.mode {
        match mode.trim() {
            "enforcing" | "partial" | "off" => valve.mode = mode.trim().to_owned(),
            _ => {
                return Err(ConfigError::InvalidValue {
                    key: "valve.mode".to_owned(),
                    value: mode,
                    expected: "'enforcing', 'partial', or 'off'",
                });
            }
        }
    }
    if let Some(mcw) = raw.max_chain_wakes {
        valve.max_chain_wakes =
            check_u64_range("valve.max_chain_wakes", mcw, 1, 1_000, "1..=1000")? as u32;
    }
    valve.answer_everyone = raw.answer_everyone.unwrap_or(valve.answer_everyone);
    valve.never_answer = raw.never_answer.unwrap_or_default();
    valve.always_answer = raw.always_answer.unwrap_or_default();
    valve.guest_in = raw.guest_in.unwrap_or_default();
    valve.cedar_abac = raw.cedar_abac.unwrap_or(valve.cedar_abac);
    valve.line2_scope = raw.line2_scope.unwrap_or(valve.line2_scope);
    valve.taint_blocking = raw.taint_blocking.unwrap_or(valve.taint_blocking);
    valve.pending_approval = raw.pending_approval.unwrap_or(valve.pending_approval);
    valve.budget_guard = raw.budget_guard.unwrap_or(valve.budget_guard);
    valve.chain_brake = raw.chain_brake.unwrap_or(valve.chain_brake);
    valve.quiet_hours = raw.quiet_hours.unwrap_or(valve.quiet_hours);
    valve.proactive_cap = raw.proactive_cap.unwrap_or(valve.proactive_cap);
    if let Some(mins) = raw.owner_takeover_minutes {
        valve.owner_takeover_minutes =
            check_u64_range("valve.owner_takeover_minutes", mins, 1, 1_440, "1..=1440")? as u32;
    }
    if let Some(s) = raw.quiet_hours_start {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            parse_quiet_time(trimmed).map_err(|_| ConfigError::InvalidValue {
                key: "valve.quiet_hours_start".to_owned(),
                value: s.clone(),
                expected: "HH:MM or hour 0..=23 (e.g. \"22:00\")",
            })?;
            valve.quiet_hours_start = Some(trimmed.to_owned());
        }
    }
    if let Some(s) = raw.quiet_hours_end {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            parse_quiet_time(trimmed).map_err(|_| ConfigError::InvalidValue {
                key: "valve.quiet_hours_end".to_owned(),
                value: s.clone(),
                expected: "HH:MM or hour 0..=23 (e.g. \"06:00\")",
            })?;
            valve.quiet_hours_end = Some(trimmed.to_owned());
        }
    }
    Ok(())
}

pub(super) fn validate_rbac(
    roles: Option<RawRoles>,
    places: Option<Entries<RawPlace>>,
    permission_bases: Option<Entries<String>>,
    _root: &Table,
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

    if let Some(roles) = roles {
        has_rbac = true;
        if let Some(fb) = roles.fallback {
            if fb.trim().is_empty() {
                return Err(ConfigError::InvalidValue {
                    key: "roles.fallback".to_owned(),
                    value: fb,
                    expected: "non-empty role name",
                });
            }
            rbac.fallback_role = Some(fb.trim().to_owned());
        }
        for (role_name, role) in roles.roles.0 {
            let prefix = format!("roles.{role_name}");
            let base = match role.base {
                Some(raw_base) => {
                    RoleTier::parse_str(&raw_base).ok_or_else(|| ConfigError::InvalidValue {
                        key: format!("{prefix}.base"),
                        value: raw_base,
                        expected: "'guest', 'member', 'trusted', 'admin', or 'owner'",
                    })?
                }
                None => RoleTier::parse_str(&role_name).unwrap_or(RoleTier::Guest),
            };
            let approval = match role.approval {
                Some(raw_app) => Some(ApprovalMode::parse_str(&raw_app).ok_or_else(|| {
                    ConfigError::InvalidValue {
                        key: format!("{prefix}.approval"),
                        value: raw_app,
                        expected: "'yolo', 'auto', 'default', 'request', or 'strict'",
                    }
                })?),
                None => None,
            };
            if role.settings.is_some() {
                return Err(ConfigError::RemovedKey {
                    key: format!("{prefix}.settings"),
                    replacement: "remove this unused role settings key",
                });
            }
            rbac.roles.insert(
                role_name.clone(),
                RoleDefinition {
                    name: role_name,
                    base,
                    allow: role.allow.unwrap_or_default(),
                    deny: role.deny.unwrap_or_default(),
                    approval,
                    label: role.label,
                    context: role.context,
                },
            );
        }
    }

    if let Some(places) = places {
        has_rbac = true;
        for (place_name, place) in places.0 {
            rbac.places.insert(
                PlaceId::new(place_name),
                PlaceAccessRule {
                    allow: place.allow.unwrap_or_default(),
                    deny: place.deny.unwrap_or_default(),
                },
            );
        }
    }

    if let Some(bases) = permission_bases {
        has_rbac = true;
        for (capability, raw) in bases.0 {
            let tier = if raw.trim().eq_ignore_ascii_case("owner-only") {
                None
            } else {
                Some(
                    RoleTier::parse_str(&raw).ok_or_else(|| ConfigError::InvalidValue {
                        key: format!("permission_bases.{capability}"),
                        value: raw.clone(),
                        expected: "'guest', 'member', 'trusted', 'admin', 'owner' or 'owner-only'",
                    })?,
                )
            };
            rbac.permission_bases.insert(capability, tier);
        }
    }

    if has_rbac {
        cfg.rbac = Some(rbac);
    }

    Ok(())
}
