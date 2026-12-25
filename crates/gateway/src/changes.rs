//! What the owner or an assistant changed in the app, newest last, in one small file. An assistant
//! reads here why something it remembers is gone, instead of guessing.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::sync_util::UnpoisonedMutexExt as _;

const FILE: &str = "changes.jsonl";
/// So many are kept; the file is shortened when it has twice as many.
const KEPT: usize = 200;

tokio::task_local! {
    /// The assistant whose action is being carried out. Everything else is done by the owner.
    static ACTING: String;
}

/// Carries out `work` as something that `assistant` does.
pub(crate) async fn done_by<T>(assistant: Option<&str>, work: impl Future<Output = T>) -> T {
    match assistant {
        Some(id) => ACTING.scope(id.to_owned(), Box::pin(work)).await,
        None => work.await,
    }
}

/// What was done to a thing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Did {
    Added,
    Changed,
    Deleted,
    SwitchedOn,
    SwitchedOff,
}

/// The kind of thing that was changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Thing {
    Assistant,
    Channel,
    App,
    Settings,
}

/// One change. It names what was changed and never holds a value, which could be a key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub at_ms: u64,
    /// The id of the assistant that did it; `None` for the owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    pub did: Did,
    pub thing: Thing,
    /// The name as the person knew it at that time.
    pub name: String,
    /// The parts that changed, or the assistant that an app is for.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
}

/// The list of changes of one installation.
#[derive(Debug)]
pub struct Changes {
    path: PathBuf,
    writing: Mutex<()>,
}

impl Changes {
    #[must_use]
    pub fn of(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join(FILE),
            writing: Mutex::new(()),
        }
    }

    /// Writes down a change. The change itself counts, so a full disk does not undo it.
    pub(crate) fn note(&self, at_ms: u64, did: Did, thing: Thing, name: &str, about: &str) {
        let change = Change {
            at_ms,
            by: ACTING.try_with(Clone::clone).ok(),
            did,
            thing,
            name: name.to_owned(),
            about: about.to_owned(),
        };
        let _writing = self.writing.lock_unpoisoned("changes file lock");
        let mut all = self.read();
        all.push(change);
        if all.len() > KEPT * 2 {
            all.drain(..all.len() - KEPT);
        }
        let lines: Vec<_> = (all.iter())
            .filter_map(|change| serde_json::to_string(change).ok())
            .collect();
        let draft = self.path.with_extension("jsonl.new");
        if std::fs::write(&draft, lines.join("\n") + "\n").is_ok() {
            let _ = std::fs::rename(&draft, &self.path);
        }
    }

    /// The last `limit` changes, oldest first.
    #[must_use]
    pub fn last(&self, limit: usize) -> Vec<Change> {
        let mut all = self.read();
        all.split_off(all.len().saturating_sub(limit))
    }

    fn read(&self) -> Vec<Change> {
        let file = std::fs::read_to_string(&self.path).unwrap_or_default();
        (file.lines())
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }
}

/// What a change of the settings file is about: apps by their id, and the names of other settings.
pub(crate) fn of_settings(
    patch: &serde_json::Map<String, serde_json::Value>,
    is_installed: impl Fn(&str) -> bool,
) -> Vec<(Did, Thing, String, String)> {
    use serde_json::Value;
    let mut found = Vec::new();
    let mut settings = Vec::new();
    for (table, value) in patch {
        if table != "plugins" {
            match value.as_object().filter(|keys| !keys.is_empty()) {
                Some(keys) => settings.extend(keys.keys().map(|key| format!("{table}.{key}"))),
                None => settings.push(table.clone()),
            }
            continue;
        }
        for (id, entry) in value.as_object().into_iter().flatten() {
            let did = match entry {
                Value::Null => Did::Deleted,
                _ if !is_installed(id) => Did::Added,
                Value::Object(only) if only.len() == 1 && only.contains_key("enabled") => {
                    if only["enabled"] == Value::Bool(true) {
                        Did::SwitchedOn
                    } else {
                        Did::SwitchedOff
                    }
                }
                _ => Did::Changed,
            };
            found.push((did, Thing::App, id.clone(), String::new()));
        }
    }
    if !settings.is_empty() {
        let about = settings.join(", ");
        found.push((Did::Changed, Thing::Settings, String::new(), about));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn changes_say_who_did_what_and_the_oldest_go() {
        let dir = tempfile::tempdir().expect("folder");
        let changes = Changes::of(dir.path());
        assert!(changes.last(5).is_empty());
        changes.note(1, Did::Deleted, Thing::Assistant, "Toko", "");
        done_by(Some("mia"), async {
            changes.note(2, Did::SwitchedOff, Thing::App, "whatsapp", "Mia");
        })
        .await;
        let last = Changes::of(dir.path()).last(5);
        assert_eq!((last[0].name.as_str(), &last[0].by), ("Toko", &None));
        assert_eq!(last[1].by.as_deref(), Some("mia"));

        for n in 0..=(KEPT as u64 * 2) {
            changes.note(n, Did::Added, Thing::Channel, "Rumah", "");
        }
        let all = changes.last(usize::MAX);
        assert!(all.len() <= KEPT * 2 && all.last().expect("one").at_ms == KEPT as u64 * 2);
    }

    #[test]
    fn a_change_of_settings_names_keys_and_no_values() {
        let patch = json!({
            "plugins": { "whatsapp": null, "telegram": { "enabled": false }, "new": { "command": "x" } },
            "valve": { "mode": "strict" },
        });
        let found = of_settings(patch.as_object().expect("object"), |id| id != "new");
        let did = |id: &str| found.iter().find(|f| f.2 == id).map(|f| f.0);
        assert_eq!(did("whatsapp"), Some(Did::Deleted));
        assert_eq!(did("telegram"), Some(Did::SwitchedOff));
        assert_eq!(did("new"), Some(Did::Added));
        assert_eq!(did(""), Some(Did::Changed));
        assert!(found.iter().any(|f| f.3 == "valve.mode"));
        assert!(!format!("{found:?}").contains("strict"));
    }
}
