//! The name and the look that each plugin last declared about itself.
//!
//! Only a running plugin tells them; they are kept so that a chat, a card and the settings show
//! the same name and logo while it is stopped or not linked.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::plugins::PluginVisualMetadata;

/// Stands in the data folder.
pub(crate) const LOOKS_FILE: &str = "plugin_looks.json";

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct PluginLook {
    pub name: Option<String>,
    pub visual: PluginVisualMetadata,
    /// How the ids of its chats begin: `wa` for `wa:dm:62…`.
    pub app: Option<String>,
    /// The keys that it named only as missing.
    pub keys: BTreeSet<String>,
}

#[derive(Debug, Default)]
pub(crate) struct PluginLooks {
    path: Option<PathBuf>,
    by_plugin: BTreeMap<String, PluginLook>,
}

impl PluginLooks {
    /// Reads what is kept at `path`; a file that cannot be read counts as empty.
    pub fn open(path: PathBuf) -> Self {
        let by_plugin = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            path: Some(path),
            by_plugin,
        }
    }

    pub fn of(&self, plugin_id: &str) -> Option<&PluginLook> {
        self.by_plugin.get(plugin_id)
    }

    /// The plugin whose chats have ids that begin with `app`.
    pub fn of_app(&self, app: &str) -> Option<&str> {
        let mut plugins = self.by_plugin.iter();
        plugins
            .find(|(_, look)| look.app.as_deref() == Some(app))
            .map(|(id, _)| id.as_str())
    }

    /// Keeps which settings a plugin has; `schema` is what it said about them.
    pub fn remember_settings(&mut self, plugin_id: &str, schema: &serde_json::Value) {
        if let Ok(fields) = serde_json::from_value(schema.clone()) {
            let mut look = self.of(plugin_id).cloned().unwrap_or_default();
            look.visual.config_schema = fields;
            self.remember(plugin_id, look);
        }
    }

    /// Keys already claimed via `status --json` by any plugin other than `plugin_id`.
    pub fn keys_claimed_by_others(&self, plugin_id: &str) -> BTreeSet<String> {
        self.by_plugin
            .iter()
            .filter(|(id, _)| id.as_str() != plugin_id)
            .flat_map(|(_, look)| look.keys.iter().cloned())
            .collect()
    }

    /// Keeps the names of keys that a plugin asked for, besides those it asked for before.
    pub fn remember_keys(&mut self, plugin_id: &str, names: BTreeSet<String>) {
        let mut look = self.of(plugin_id).cloned().unwrap_or_default();
        look.keys.extend(names);
        self.remember(plugin_id, look);
    }

    pub fn remember(&mut self, plugin_id: &str, mut look: PluginLook) {
        if look == PluginLook::default() {
            return;
        }
        if let Some(before) = self.of(plugin_id) {
            look.keys.extend(before.keys.iter().cloned());
            if *before == look {
                return;
            }
        }
        self.by_plugin.insert(plugin_id.to_owned(), look);
        let Some(path) = &self.path else { return };
        let kept = serde_json::to_vec(&self.by_plugin)
            .map_err(std::io::Error::other)
            .and_then(|bytes| std::fs::write(path, bytes));
        if let Err(err) = kept {
            eprintln!("the look of plugin '{plugin_id}' was not kept: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_have_names_before_the_plugin_first_runs() {
        let schema = serde_json::json!([{ "key": "read_only", "type": "boolean", "label": { "id": "Hanya baca" } }]);
        let mut looks = PluginLooks::default();
        looks.remember_settings("chat-app", &schema);
        let known = &looks.of("chat-app").expect("kept").visual.config_schema;
        assert_eq!(known[0].key, "read_only");
    }

    #[test]
    fn a_look_is_still_known_after_a_restart_and_silence_does_not_erase_it() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("plugin_looks.json");
        let look = PluginLook {
            name: Some("WhatsApp".to_owned()),
            visual: PluginVisualMetadata {
                icon_svg: Some("<svg/>".to_owned()),
                ..PluginVisualMetadata::default()
            },
            app: Some("wa".to_owned()),
            ..PluginLook::default()
        };
        let mut looks = PluginLooks::open(path.clone());
        looks.remember("chat-app", look.clone());
        looks.remember("chat-app", PluginLook::default());
        let looks = PluginLooks::open(path);
        assert_eq!(looks.of("chat-app"), Some(&look));
        assert_eq!(
            (looks.of_app("wa"), looks.of_app("tg")),
            (Some("chat-app"), None)
        );
    }
}
