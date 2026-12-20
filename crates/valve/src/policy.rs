//! Plain allow/ask/deny policy table replacing Cedar and `cedar-policy-symcc` (cvc5).
//! Encodes the exact 9 rules previously in `default.cedar` with Absolute Line 1 hard invariants
//! evaluated in Rust before any table lookup.

use core::fmt;
use std::collections::BTreeMap;

use monoharness_protocol::{ActorId, CapabilityFlags, CapabilityId, PlaceId};
use serde::{Deserialize, Serialize};

use crate::approvals::RiskTier;
use crate::roles::AttestedRoles;

/// Policy decision returned by door evaluations (`Allow` or `Deny`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Deny,
}

/// Per-tool / risk-tier table effect (`Allow`, `Ask`, or `Deny`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyEffect {
    Allow,
    Ask,
    Deny,
}

/// Static descriptor of one built-in policy rule (mirrors the 9 original `default.cedar` rules).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PolicyRule {
    pub id: &'static str,
    pub kind: &'static str,
    pub source: &'static str,
}

/// The 9 built-in rules preserving exact parity with the former `default.cedar`.
pub const DEFAULT_POLICY_RULES: &[PolicyRule] = &[
    PolicyRule {
        id: "rule_01_permit_inbound",
        kind: "permit",
        source: "InboundPercept allowed when has_audience && (owner || attested_role)",
    },
    PolicyRule {
        id: "rule_02_permit_context",
        kind: "permit",
        source: "ContextAssemble allowed when has_scope",
    },
    PolicyRule {
        id: "rule_03_permit_owner_self_modify",
        kind: "permit",
        source: "SelfModify allowed for verified owner",
    },
    PolicyRule {
        id: "rule_04_permit_owner_invoke",
        kind: "permit",
        source: "InvokeCapability allowed for verified owner (subject to risk table)",
    },
    PolicyRule {
        id: "rule_05_permit_non_owner_invoke",
        kind: "permit",
        source: "InvokeCapability allowed for non-owner with attested_role when !identity_changing",
    },
    PolicyRule {
        id: "rule_06_permit_owner_write_memory",
        kind: "permit",
        source: "WriteMemory allowed for owner when !tainted && (!is_procedure || owner_signed)",
    },
    PolicyRule {
        id: "rule_07_permit_non_owner_write_memory",
        kind: "permit",
        source: "WriteMemory allowed for non-owner when !tainted && !is_procedure && trusted",
    },
    PolicyRule {
        id: "rule_08_forbid_non_owner_self_modify",
        kind: "forbid",
        source: "Absolute Line 1: SelfModify denied for non-owner",
    },
    PolicyRule {
        id: "rule_09_forbid_non_owner_identity_changing",
        kind: "forbid",
        source: "Absolute Line 1: InvokeCapability with identity_changing denied for non-owner",
    },
];

/// Fail-closed policy error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyError {
    InvalidRule(String),
}

impl fmt::Display for PolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRule(e) => write!(f, "invalid policy rule: {e}"),
        }
    }
}

impl std::error::Error for PolicyError {}

/// Memory-write attributes evaluated by [`PolicyBundle::eval_memory_write`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryWritePolicyAttrs<'a> {
    pub item_id: &'a str,
    pub is_procedure: bool,
    pub owner_signed: bool,
    pub trusted: bool,
    pub tainted: bool,
}

/// Plain deterministic allow/ask/deny policy table.
///
/// Absolute Line 1 hard invariants (non-owner `SelfModify` and non-owner
/// `identity_changing` capabilities) are enforced directly in Rust before any
/// table lookup so no override can ever widen them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicyBundle {
    tool_overrides: BTreeMap<String, PolicyEffect>,
}

impl PolicyBundle {
    /// Constructs the default policy table encoding all 9 rules in [`DEFAULT_POLICY_RULES`].
    pub fn default_verified() -> Result<Self, PolicyError> {
        Ok(Self::default())
    }

    /// Constructs a policy table with explicit per-capability overrides (`allow` / `ask` / `deny`).
    #[must_use]
    pub fn with_overrides(tool_overrides: BTreeMap<String, PolicyEffect>) -> Self {
        Self { tool_overrides }
    }

    /// Evaluates the per-tool `(capability_id, risk_tier)` table effect.
    /// Defaults: `R0`/`R1` -> `Allow`, `R2`/`R3` -> `Ask`.
    #[must_use]
    pub fn eval_tool_risk(&self, capability_id: &str, risk: RiskTier) -> PolicyEffect {
        if let Some(effect) = self.tool_overrides.get(capability_id) {
            return *effect;
        }
        match risk {
            RiskTier::R0 | RiskTier::R1 => PolicyEffect::Allow,
            RiskTier::R2 | RiskTier::R3 => PolicyEffect::Ask,
        }
    }

    /// Evaluates the Inbound door policy (Rule #1).
    #[must_use]
    pub fn eval_inbound(
        &self,
        _actor: &ActorId,
        roles: AttestedRoles,
        _place: &PlaceId,
        has_audience: bool,
    ) -> Decision {
        if has_audience && (roles.is_owner || has_attested_role(roles)) {
            Decision::Allow
        } else {
            Decision::Deny
        }
    }

    /// Evaluates the Context door policy (Rule #2).
    #[must_use]
    pub fn eval_context(
        &self,
        _actor: &ActorId,
        _roles: AttestedRoles,
        _place: Option<&PlaceId>,
        has_scope: bool,
    ) -> Decision {
        if has_scope {
            Decision::Allow
        } else {
            Decision::Deny
        }
    }

    /// Evaluates the Action door policy (`SelfModify` and `InvokeCapability`:
    /// Rules #3, #4, #5, #8, #9).
    #[must_use]
    pub fn eval_action(
        &self,
        _actor: &ActorId,
        roles: AttestedRoles,
        capability_id: &CapabilityId,
        flags: CapabilityFlags,
    ) -> Decision {
        // Hard Absolute Line 1 invariants BEFORE any table lookup (Rules #8 & #9).
        if flags.identity_changing && !roles.is_owner {
            return Decision::Deny;
        }
        // Explicit per-tool deny override cannot be bypassed.
        if self.tool_overrides.get(capability_id.as_str()) == Some(&PolicyEffect::Deny) {
            return Decision::Deny;
        }
        if roles.is_owner || has_attested_role(roles) {
            Decision::Allow
        } else {
            Decision::Deny
        }
    }

    /// Evaluates `SelfModify` explicitly (Rules #3 & #8).
    #[must_use]
    pub fn eval_self_modify(&self, roles: AttestedRoles) -> Decision {
        if roles.is_owner {
            Decision::Allow
        } else {
            Decision::Deny
        }
    }

    /// Evaluates the Memory-write door policy (Rules #6 & #7).
    #[must_use]
    pub fn eval_memory_write(
        &self,
        _actor: &ActorId,
        roles: AttestedRoles,
        attrs: MemoryWritePolicyAttrs<'_>,
    ) -> Decision {
        if attrs.tainted {
            return Decision::Deny;
        }
        if roles.is_owner {
            if !attrs.is_procedure || attrs.owner_signed {
                Decision::Allow
            } else {
                Decision::Deny
            }
        } else if !attrs.is_procedure && attrs.trusted {
            Decision::Allow
        } else {
            Decision::Deny
        }
    }
}

#[inline]
const fn has_attested_role(roles: AttestedRoles) -> bool {
    roles.known_actor || roles.room_present || roles.physically_present
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exact boolean reference of the 9 rules previously compiled from `default.cedar`.
    fn legacy_cedar_inbound(roles: AttestedRoles, has_audience: bool) -> Decision {
        // Rule 1
        if has_audience
            && (roles.is_owner
                || roles.known_actor
                || roles.room_present
                || roles.physically_present)
        {
            Decision::Allow
        } else {
            Decision::Deny
        }
    }

    fn legacy_cedar_context(has_scope: bool) -> Decision {
        // Rule 2
        if has_scope {
            Decision::Allow
        } else {
            Decision::Deny
        }
    }

    fn legacy_cedar_self_modify(roles: AttestedRoles) -> Decision {
        // Rule 3 (permit owner) + Rule 8 (forbid non-owner)
        if roles.is_owner {
            Decision::Allow
        } else {
            Decision::Deny
        }
    }

    fn legacy_cedar_invoke(roles: AttestedRoles, identity_changing: bool) -> Decision {
        // Rule 9 (forbid non-owner identity_changing)
        if !roles.is_owner && identity_changing {
            return Decision::Deny;
        }
        // Rule 4 (permit owner) + Rule 5 (permit non-owner attested role when !identity_changing)
        if roles.is_owner
            || (!identity_changing
                && (roles.known_actor || roles.room_present || roles.physically_present))
        {
            Decision::Allow
        } else {
            Decision::Deny
        }
    }

    fn legacy_cedar_write_memory(
        roles: AttestedRoles,
        tainted: bool,
        is_procedure: bool,
        owner_signed: bool,
        trusted: bool,
    ) -> Decision {
        if roles.is_owner {
            // Rule 6
            if !tainted && (!is_procedure || owner_signed) {
                Decision::Allow
            } else {
                Decision::Deny
            }
        } else {
            // Rule 7
            if !tainted && !is_procedure && trusted {
                Decision::Allow
            } else {
                Decision::Deny
            }
        }
    }

    fn all_roles() -> Vec<AttestedRoles> {
        let mut out = Vec::with_capacity(16);
        for is_owner in [false, true] {
            for known_actor in [false, true] {
                for room_present in [false, true] {
                    for physically_present in [false, true] {
                        out.push(AttestedRoles {
                            is_owner,
                            known_actor,
                            room_present,
                            physically_present,
                            guest: false,
                        });
                    }
                }
            }
        }
        out
    }

    #[test]
    fn table_matches_all_nine_legacy_cedar_rules_exhaustively() {
        let table = PolicyBundle::default_verified().expect("default table");
        let actor = ActorId::new("test_actor");
        let place = PlaceId::new("chat:1");
        let cap = CapabilityId::new("tool.echo");
        assert_eq!(DEFAULT_POLICY_RULES.len(), 9);

        for roles in all_roles() {
            // Rule 1: InboundPercept
            for has_audience in [false, true] {
                assert_eq!(
                    table.eval_inbound(&actor, roles, &place, has_audience),
                    legacy_cedar_inbound(roles, has_audience),
                    "Inbound mismatch for {roles:?}, has_audience={has_audience}"
                );
            }
            // Rule 2: ContextAssemble
            for has_scope in [false, true] {
                assert_eq!(
                    table.eval_context(&actor, roles, Some(&place), has_scope),
                    legacy_cedar_context(has_scope),
                    "Context mismatch for {roles:?}, has_scope={has_scope}"
                );
            }
            // Rules 3 & 8: SelfModify
            assert_eq!(
                table.eval_self_modify(roles),
                legacy_cedar_self_modify(roles),
                "SelfModify mismatch for {roles:?}"
            );
            // Rules 4, 5 & 9: InvokeCapability
            for identity_changing in [false, true] {
                let flags = CapabilityFlags {
                    identity_changing,
                    irreversible: false,
                    communicative: false,
                    gateway_internal: false,
                    pin_static_core: false,
                    ..CapabilityFlags::default()
                };
                assert_eq!(
                    table.eval_action(&actor, roles, &cap, flags),
                    legacy_cedar_invoke(roles, identity_changing),
                    "InvokeCapability mismatch for {roles:?}, identity_changing={identity_changing}"
                );
            }
            // Rules 6 & 7: WriteMemory
            for tainted in [false, true] {
                for is_procedure in [false, true] {
                    for owner_signed in [false, true] {
                        for trusted in [false, true] {
                            let attrs = MemoryWritePolicyAttrs {
                                item_id: "mem-1",
                                is_procedure,
                                owner_signed,
                                trusted,
                                tainted,
                            };
                            assert_eq!(
                                table.eval_memory_write(&actor, roles, attrs),
                                legacy_cedar_write_memory(
                                    roles,
                                    tainted,
                                    is_procedure,
                                    owner_signed,
                                    trusted
                                ),
                                "WriteMemory mismatch for {roles:?}, {attrs:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn absolute_line_1_cannot_be_widened_by_table_override() {
        let mut overrides = BTreeMap::new();
        overrides.insert("soul.edit".to_owned(), PolicyEffect::Allow);
        let table = PolicyBundle::with_overrides(overrides);
        let non_owner = AttestedRoles {
            is_owner: false,
            known_actor: true,
            room_present: true,
            physically_present: true,
            guest: false,
        };
        let flags = CapabilityFlags {
            identity_changing: true,
            irreversible: false,
            communicative: false,
            gateway_internal: false,
            pin_static_core: false,
            ..CapabilityFlags::default()
        };
        assert_eq!(
            table.eval_action(
                &ActorId::new("bob"),
                non_owner,
                &CapabilityId::new("soul.edit"),
                flags,
            ),
            Decision::Deny
        );
        assert_eq!(table.eval_self_modify(non_owner), Decision::Deny);
    }
}
