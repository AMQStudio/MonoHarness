//! Policy inspector data: the single source behind `monoharness inspector` and `policy.get`.

use monoharness_valve::{DEFAULT_POLICY_RULES, PolicyRule, ValveReasonTag};
use serde::Serialize;

use crate::config::{PolicySections, ValveRuleToggles};

use super::approvals::build_valve_config;

/// One policy rule summary printed by `monoharness inspector` and `policy.get`.
#[derive(Debug, Clone, Serialize)]
pub struct PolicyRuleEntry {
    pub id: String,
    pub kind: String,
    pub source: String,
}

impl From<&PolicyRule> for PolicyRuleEntry {
    fn from(r: &PolicyRule) -> Self {
        Self {
            id: r.id.to_owned(),
            kind: r.kind.to_owned(),
            source: r.source.to_owned(),
        }
    }
}

/// Inspector payload (`monoharness inspector --json` fields plus rule summaries and RBAC summary).
#[derive(Debug, Clone, Serialize)]
pub struct PolicyReport {
    pub valve_mode: String,
    pub rule_toggles: ValveRuleToggles,
    /// Identifiers, identical to the CLI's `active_rule_names`.
    pub active_rule_names: Vec<String>,
    pub canonical_reason_tags: Vec<String>,
    pub rules: Vec<PolicyRuleEntry>,
    pub rbac: RbacSummary,
    /// The two absolute lines (`ARCHITECTURE.md`), fixed text.
    pub absolute_lines: Vec<String>,
}

/// Read-only RBAC summary.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RbacSummary {
    pub fallback_role: Option<String>,
    pub roles: Vec<String>,
    pub actor_roles: Vec<(String, Vec<String>)>,
    pub place_rules: usize,
}

/// Builds the report for `cfg`.
///
/// # Errors
/// Returns an error string if policy report construction fails.
pub fn policy_report(cfg: PolicySections<'_>) -> Result<PolicyReport, String> {
    let valve_cfg = build_valve_config(cfg);
    let rules: Vec<PolicyRuleEntry> = DEFAULT_POLICY_RULES.iter().map(Into::into).collect();
    let rbac = cfg
        .rbac
        .as_ref()
        .map_or_else(RbacSummary::default, |r| RbacSummary {
            fallback_role: r.fallback_role.clone(),
            roles: r.roles.keys().cloned().collect(),
            actor_roles: r
                .actor_roles
                .iter()
                .map(|(a, roles)| (a.as_str().to_owned(), roles.clone()))
                .collect(),
            place_rules: r.places.len(),
        });
    Ok(PolicyReport {
        valve_mode: valve_cfg.mode.as_str().to_owned(),
        rule_toggles: cfg.valve.rule_toggles(),
        active_rule_names: rules.iter().map(|r| r.id.clone()).collect(),
        canonical_reason_tags: ValveReasonTag::ALL
            .iter()
            .map(|t| t.as_str().to_owned())
            .collect(),
        rules,
        rbac,
        absolute_lines: vec![
            "Line 1: Only the verified owner may modify soul identity or invoke identity-changing capabilities.".to_owned(),
            "Line 2: Cross-audience disclosure requires an explicit owner declassification token.".to_owned(),
        ],
    })
}
