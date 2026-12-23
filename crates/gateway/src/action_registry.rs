//! Single registry of every mutating setting and management action used by both web routes
//! and assistant proposals. Ensures every settable `config_schema` key has a risk classification.

use serde::{Deserialize, Serialize};

use crate::config_schema::{SettingTier, config_schema};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionRisk {
    Light,
    Normal,
    Risky,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionEntry {
    pub id: String,
    pub title: String,
    pub area: String,
    pub risk: ActionRisk,
}

/// Canonical domain actions required across channels, assistants, memory, appearance,
/// and notifications.
const DOMAIN_ACTIONS: &[(&str, &str, &str, ActionRisk)] = &[
    ("channel.create", "Create channel", "channels", ActionRisk::Normal),
    ("channel.rename", "Rename channel", "channels", ActionRisk::Light),
    ("channel.members", "Change channel members", "channels", ActionRisk::Normal),
    ("channel.main", "Change main assistant in channel", "channels", ActionRisk::Normal),
    ("channel.level", "Change channel participation level", "channels", ActionRisk::Light),
    ("channel.director", "Change channel director", "channels", ActionRisk::Normal),
    ("channel.delete", "Delete channel", "channels", ActionRisk::Risky),
    ("soul.create", "Create assistant", "assistants", ActionRisk::Normal),
    ("soul.rename", "Rename assistant", "assistants", ActionRisk::Light),
    ("soul.look", "Change assistant icon or color", "assistants", ActionRisk::Light),
    ("soul.model", "Change assistant model", "assistants", ActionRisk::Normal),
    ("soul.thinking", "Change assistant thinking level", "assistants", ActionRisk::Light),
    ("soul.folder", "Move assistant to folder", "assistants", ActionRisk::Light),
    ("soul.approval_mode", "Change assistant approval mode", "assistants", ActionRisk::Risky),
    ("soul.daily_limit", "Change assistant daily limit", "assistants", ActionRisk::Normal),
    ("soul.peers", "Toggle assistant peer communication", "assistants", ActionRisk::Normal),
    ("soul.delete", "Delete assistant", "assistants", ActionRisk::Risky),
    ("memory.keep", "Keep memory entry", "memory", ActionRisk::Light),
    ("memory.forget", "Remove memory entry", "memory", ActionRisk::Normal),
    ("appearance.theme", "Change theme", "appearance", ActionRisk::Light),
    ("appearance.language", "Change language", "appearance", ActionRisk::Light),
    ("notifications.update", "Update notification preferences", "notifications", ActionRisk::Light),
];

/// Returns the complete registry: all domain actions plus every settable `config_schema` key.
#[must_use]
pub fn action_registry() -> Vec<ActionEntry> {
    let mut entries: Vec<ActionEntry> = DOMAIN_ACTIONS
        .iter()
        .map(|(id, title, area, risk)| ActionEntry {
            id: (*id).to_owned(),
            title: (*title).to_owned(),
            area: (*area).to_owned(),
            risk: *risk,
        })
        .collect();
    for s in config_schema().settings {
        let risk = match s.tier {
            SettingTier::Primary => ActionRisk::Normal,
            SettingTier::Advanced => ActionRisk::Risky,
        };
        entries.push(ActionEntry {
            id: format!("config.{}", s.key),
            title: s.label,
            area: "config".to_owned(),
            risk,
        });
    }
    entries
}

/// Looks up one action entry by id.
#[must_use]
pub fn find_action(id: &str) -> Option<ActionEntry> {
    action_registry().into_iter().find(|e| e.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_every_config_schema_key_and_required_domain_action() {
        let reg = action_registry();
        for s in config_schema().settings {
            let expected = format!("config.{}", s.key);
            assert!(
                reg.iter().any(|e| e.id == expected),
                "missing action registry entry for config key '{expected}'"
            );
        }
        for (id, _, _, _) in DOMAIN_ACTIONS {
            assert!(
                reg.iter().any(|e| e.id == *id),
                "missing domain action '{id}'"
            );
        }
        // Risky approval-mode changes can never be marked Light.
        assert_eq!(find_action("soul.approval_mode").unwrap().risk, ActionRisk::Risky);
        assert_eq!(find_action("soul.delete").unwrap().risk, ActionRisk::Risky);
        assert_eq!(find_action("channel.delete").unwrap().risk, ActionRisk::Risky);
    }
}
