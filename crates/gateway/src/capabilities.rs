//! Friendly capability labels and best-effort on-disk capability metadata cache.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use monoharness_protocol::{CapabilityDescriptor, CapabilityKind, sort_capabilities};
use serde::{Deserialize, Serialize};

use crate::plugins::{ActivityText, PluginCapabilityMeta};

/// File name of the capability descriptor cache inside `<data_dir>`.
pub const CAPABILITY_CACHE_FILENAME: &str = "capability_cache.json";

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Returns a human-friendly display label for a capability identifier, preferring a
/// plugin-declared label (`_meta.capability_labels.<id>` from `body/discover`), then
/// Gateway/Core/Valve built-in labels (`agent.*`, `approval.*`, `system.*`), and finally
/// a deterministic Title-Case rendering of the trailing dot-separated segment.
#[must_use]
pub fn friendly_capability_label_with_declared(id: &str, declared_label: Option<&str>) -> String {
    if let Some(label) = declared_label.map(str::trim).filter(|s| !s.is_empty()) {
        return label.to_owned();
    }
    if let Some(label) = builtin_capability_label(id) {
        return label.to_owned();
    }
    humanize_suffix(id)
}

/// Returns a human-friendly display label for a capability identifier without plugin-declared
/// metadata (uses built-in Gateway/Core/Valve labels or generic Title-Case fallback).
#[must_use]
pub fn friendly_capability_label(id: &str) -> String {
    friendly_capability_label_with_declared(id, None)
}

/// How to describe an action of one capability to a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityText {
    pub kind: Option<CapabilityKind>,
    pub label: String,
    /// Name of the argument that says what the action works on.
    pub subject: Option<String>,
    pub activity: BTreeMap<String, ActivityText>,
    /// Where the plugin works when the conversation has no context, by language.
    pub context_default: BTreeMap<String, String>,
}

impl CapabilityText {
    pub(crate) fn new(
        id: &str,
        kind: Option<CapabilityKind>,
        advertised_label: Option<&str>,
        manifest: PluginCapabilityMeta,
        context_default: BTreeMap<String, String>,
    ) -> Self {
        let reads = matches!(
            id,
            "skill.read"
                | "memory.search"
                | "chats.read"
                | "records.read"
                | "receipt.read"
                | "tool.describe"
                | "task.start"
                | "task.report"
                | "system.config_inspect"
                | "system.status_diagnose"
                | "system.subscription_info"
                | "harness.state"
        );
        let writes = matches!(
            id,
            "harness.change"
                | "records.keep"
                | "owner.tell"
                | "assistant.ask"
                | "assistant.hand_over"
                | "board.manage"
                | "chat.speak"
                | "chat.send_media"
        );
        Self {
            context_default,
            // Display/work-summary kind: every tool that stores, changes, or sends something
            // counts as a change even when approval gating keeps its own descriptor flags.
            kind: if writes {
                Some(CapabilityKind::Write)
            } else {
                kind.or(reads.then_some(CapabilityKind::Read))
            },
            label: friendly_capability_label_with_declared(
                id,
                advertised_label.or(manifest.label.as_deref()),
            ),
            subject: manifest.subject.or_else(|| match id {
                "task.start" => Some("title".to_owned()),
                "system.plugin_manage" | "system.plugin_config" | "system.plugin_write" => {
                    Some("plugin_id".to_owned())
                }
                _ => None,
            }),
            activity: if manifest.activity.is_empty() {
                builtin_activity(id).unwrap_or_default()
            } else {
                manifest.activity
            },
        }
    }

    /// The same words, made exact by what this call asks for.
    #[must_use]
    pub fn for_call(mut self, id: &str, arguments: Option<&serde_json::Value>) -> Self {
        let action = arguments.and_then(|a| a.get("action").or_else(|| a.get("op"))?.as_str());
        let exact = match id {
            "system.plugin_manage" => action.and_then(plugin_activity),
            "system.schedule_manage" => action.and_then(schedule_activity),
            "board.manage" => action.map(|act| {
                activity(if act == "list" {
                    [
                        "Checking the board",
                        "Checked the board",
                        "Melihat papan",
                        "Papan dilihat",
                    ]
                } else {
                    [
                        "Updating board",
                        "Updated board",
                        "Memperbarui papan",
                        "Papan diperbarui",
                    ]
                })
            }),
            "system.plugin_config" => Some(activity(if action == Some("set") {
                [
                    "Changing how {subject} is set up",
                    "Changed how {subject} is set up",
                    "Mengubah setelan {subject}",
                    "Setelan {subject} diubah",
                ]
            } else {
                [
                    "Looking at the settings of {subject}",
                    "Looked at the settings of {subject}",
                    "Melihat setelan {subject}",
                    "Setelan {subject} dilihat",
                ]
            })),
            _ => None,
        };
        if let Some(exact) = exact {
            self.activity = exact;
        }
        // Looking something up with a tool that can also change it is no change.
        let looks = matches!(action, Some("list" | "status" | "discover" | "inspect"));
        let reads_draft = id == "system.plugin_write"
            && arguments.is_some_and(|a| {
                a.get("code").is_none_or(serde_json::Value::is_null)
                    && a.get("edits")
                        .is_none_or(|e| e.is_null() || e.as_array().is_some_and(Vec::is_empty))
            });
        if (reads_draft || (looks && (id.starts_with("system.") || id == "board.manage")))
            && self.kind.is_some()
        {
            self.kind = Some(CapabilityKind::Read);
        }
        self
    }
}

/// What exactly a call of `system.schedule_manage` does, by its `action`.
fn schedule_activity(action: &str) -> Option<BTreeMap<String, ActivityText>> {
    Some(activity(match action {
        "list" => [
            "Looking at the schedules",
            "Looked at the schedules",
            "Melihat jadwal",
            "Jadwal dilihat",
        ],
        "create" => [
            "Making a schedule",
            "Made a schedule",
            "Membuat jadwal",
            "Jadwal dibuat",
        ],
        "update" => [
            "Changing a schedule",
            "Changed a schedule",
            "Mengubah jadwal",
            "Jadwal diubah",
        ],
        "pause" => [
            "Pausing a schedule",
            "Paused a schedule",
            "Menghentikan jadwal sementara",
            "Jadwal dihentikan sementara",
        ],
        "resume" => [
            "Resuming a schedule",
            "Resumed a schedule",
            "Menjalankan lagi jadwal",
            "Jadwal berjalan lagi",
        ],
        "delete" => [
            "Deleting a schedule",
            "Deleted a schedule",
            "Menghapus jadwal",
            "Jadwal dihapus",
        ],
        _ => return None,
    }))
}

/// What exactly a call of `system.plugin_manage` does, by its `action`.
fn plugin_activity(action: &str) -> Option<BTreeMap<String, ActivityText>> {
    Some(activity(match action {
        "install" | "register" => [
            "Installing {subject}",
            "Installed {subject}",
            "Memasang {subject}",
            "{subject} dipasang",
        ],
        "uninstall" | "unregister" | "remove" => [
            "Removing {subject}",
            "Removed {subject}",
            "Menghapus {subject}",
            "{subject} dihapus",
        ],
        "setup" | "pair" => [
            "Connecting {subject}",
            "Connected {subject}",
            "Menghubungkan {subject}",
            "{subject} dihubungkan",
        ],
        "enable" | "start" => [
            "Switching {subject} on",
            "Switched {subject} on",
            "Menyalakan {subject}",
            "{subject} dinyalakan",
        ],
        "disable" | "stop" => [
            "Switching {subject} off",
            "Switched {subject} off",
            "Mematikan {subject}",
            "{subject} dimatikan",
        ],
        "restart" => [
            "Restarting {subject}",
            "Restarted {subject}",
            "Memulai ulang {subject}",
            "{subject} dimulai ulang",
        ],
        _ => return None,
    }))
}

/// Sentences for a running and a finished step, in English and Indonesian.
fn activity(
    [en_running, en_done, id_running, id_done]: [&str; 4],
) -> BTreeMap<String, ActivityText> {
    let text = |running: &str, done: &str| ActivityText {
        running: running.to_owned(),
        done: done.to_owned(),
    };
    BTreeMap::from([
        ("en".to_owned(), text(en_running, en_done)),
        ("id".to_owned(), text(id_running, id_done)),
    ])
}

/// Step sentences of the Gateway and Core capabilities.
fn builtin_activity(id: &str) -> Option<BTreeMap<String, ActivityText>> {
    Some(activity(match id {
        "skill.read" => [
            "Reading a guide",
            "Read a guide",
            "Membaca panduan",
            "Panduan dibaca",
        ],
        "receipt.read" => [
            "Reading an earlier result",
            "Read an earlier result",
            "Membaca hasil sebelumnya",
            "Hasil sebelumnya dibaca",
        ],
        "tool.describe" => [
            "Looking up how a tool works",
            "Looked up how a tool works",
            "Mencari cara kerja alat",
            "Cara kerja alat ditemukan",
        ],
        "task.start" => [
            "Working on {subject}",
            "Finished {subject}",
            "Mengerjakan {subject}",
            "Selesai {subject}",
        ],
        "task.report" => [
            "Reporting the task result",
            "Reported the task result",
            "Melaporkan hasil tugas",
            "Hasil tugas dilaporkan",
        ],
        "system.interaction_request" => [
            "Asking you a question",
            "Asked you a question",
            "Mengajukan pertanyaan",
            "Pertanyaan diajukan",
        ],
        "system.soul_manage" => [
            "Changing assistants",
            "Changed assistants",
            "Mengubah asisten",
            "Asisten diubah",
        ],
        "system.schedule_manage" => [
            "Working on schedules",
            "Worked on schedules",
            "Mengurus jadwal",
            "Jadwal diurus",
        ],
        "system.status_diagnose" => [
            "Checking the system",
            "Checked the system",
            "Memeriksa sistem",
            "Sistem diperiksa",
        ],
        "system.config_inspect" | "harness.state" => [
            "Looking at settings",
            "Looked at settings",
            "Melihat pengaturan",
            "Pengaturan dilihat",
        ],
        "memory.search" => [
            "Looking in earlier chats",
            "Looked in earlier chats",
            "Mencari di obrolan lama",
            "Obrolan lama dicari",
        ],
        "chats.read" => [
            "Reading chats",
            "Read chats",
            "Membaca obrolan",
            "Obrolan dibaca",
        ],
        "owner.tell" => [
            "Telling the owner",
            "Told the owner",
            "Memberi tahu pemilik",
            "Pemilik diberi tahu",
        ],
        "records.keep" => ["Noting it down", "Noted it down", "Mencatat", "Dicatat"],
        "records.read" => [
            "Looking at the records",
            "Looked at the records",
            "Melihat catatan",
            "Catatan dilihat",
        ],
        "board.manage" => [
            "Updating board",
            "Updated board",
            "Memperbarui papan",
            "Papan diperbarui",
        ],
        "system.config_set" | "system.plugin_config" | "harness.change" => [
            "Changing settings",
            "Changed settings",
            "Mengubah pengaturan",
            "Pengaturan diubah",
        ],
        "system.plugin_manage" => [
            "Looking at the connected apps",
            "Looked at the connected apps",
            "Mengecek aplikasi yang tersambung",
            "Mengecek aplikasi yang tersambung",
        ],
        "system.plugin_write" => [
            "Writing the app {subject}",
            "Wrote the app {subject}",
            "Menulis aplikasi {subject}",
            "Aplikasi {subject} ditulis",
        ],
        "system.people_manage" => [
            "Managing people",
            "Managed people",
            "Mengurus orang",
            "Orang diurus",
        ],
        "system.rbac_manage" => [
            "Managing permissions",
            "Managed permissions",
            "Mengurus izin",
            "Izin diurus",
        ],
        "system.subscription_info" => [
            "Looking at the usage",
            "Looked at the usage",
            "Melihat pemakaian",
            "Pemakaian dilihat",
        ],
        "assistant.ask" => [
            "Asking another assistant",
            "Asked another assistant",
            "Bertanya ke asisten lain",
            "Asisten lain ditanya",
        ],
        "assistant.hand_over" => [
            "Handing over a task",
            "Handed over a task",
            "Menyerahkan tugas",
            "Tugas diserahkan",
        ],
        _ => return None,
    }))
}

/// Returns a human-friendly display label for a plugin, preferring plugin-declared
/// `display_name` metadata and falling back to generic `humanize_words(id)`.
#[must_use]
pub fn friendly_plugin_label(id: &str, declared_display_name: Option<&str>) -> String {
    if let Some(name) = declared_display_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return name.to_owned();
    }
    humanize_words(id)
}

/// Labels strictly for Gateway/Core/Valve built-in capabilities (zero plugin-specific entries).
fn builtin_capability_label(id: &str) -> Option<&'static str> {
    Some(match id {
        "agent.converse" => "Allow Conversation",
        "approval.prompt" => "Approval Prompts",
        "system.config_inspect" => "Inspect Settings",
        "system.status_diagnose" => "Diagnose Status",
        "system.config_set" => "Change Settings",
        "system.plugin_manage" => "Manage Plugins",
        "system.plugin_config" => "Configure Plugin Settings",
        "system.interaction_request" => "Interactive User Prompt",
        "system.rbac_manage" => "Manage Roles & Permissions",
        "system.people_manage" => "Manage People & Links",
        "system.soul_manage" => "Manage Assistants",
        "system.schedule_manage" => "Manage Schedules",
        "board.manage" => "Manage Board",
        "system.subscription_info" => "View Plan & Usage",
        "skill.read" => "Read Skill SOP",
        "task.start" => "Start Task",
        "task.report" => "Report Task",
        _ => return None,
    })
}

fn humanize_suffix(id: &str) -> String {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let suffix = trimmed
        .rsplit('.')
        .find(|s| !s.is_empty())
        .unwrap_or(trimmed);
    let label = humanize_words(suffix);
    if label.is_empty() {
        trimmed.to_owned()
    } else {
        label
    }
}

fn humanize_words(raw: &str) -> String {
    let words: Vec<String> = raw
        .split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(title_case_word)
        .collect();
    if words.is_empty() {
        raw.trim().to_owned()
    } else {
        words.join(" ")
    }
}

fn title_case_word(word: &str) -> String {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(word.len());
    out.extend(first.to_uppercase());
    out.extend(chars.flat_map(char::to_lowercase));
    out
}

/// Per-plugin cache of last-discovered [`CapabilityDescriptor`]s persisted to
/// `<data_dir>/capability_cache.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CapabilityCache {
    pub plugins: BTreeMap<String, Vec<CapabilityDescriptor>>,
}

impl CapabilityCache {
    /// Path of the capability cache file inside `data_dir`.
    #[must_use]
    pub fn cache_path(data_dir: &Path) -> PathBuf {
        data_dir.join(CAPABILITY_CACHE_FILENAME)
    }

    /// Loads `<data_dir>/capability_cache.json`, returning an empty cache on missing or invalid data.
    #[must_use]
    pub fn load(data_dir: &Path) -> Self {
        let path = Self::cache_path(data_dir);
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    /// Returns cached capabilities for `plugin_id`, if any.
    #[must_use]
    pub fn get(&self, plugin_id: &str) -> Option<&[CapabilityDescriptor]> {
        self.plugins.get(plugin_id).map(Vec::as_slice)
    }

    /// Replaces the cached capabilities for `plugin_id` (sorted deterministically) and returns
    /// `true` when the entry changed.
    pub fn update_plugin(&mut self, plugin_id: &str, mut caps: Vec<CapabilityDescriptor>) -> bool {
        sort_capabilities(&mut caps);
        if self.plugins.get(plugin_id) == Some(&caps) {
            return false;
        }
        self.plugins.insert(plugin_id.to_owned(), caps);
        true
    }

    /// Best-effort atomic write to `<data_dir>/capability_cache.json` (temp file + rename).
    /// Never panics or fails runtime operations on I/O errors.
    pub fn save(&self, data_dir: &Path) {
        let Ok(json) = serde_json::to_vec_pretty(self) else {
            return;
        };
        if std::fs::create_dir_all(data_dir).is_err() {
            return;
        }
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = data_dir.join(format!(
            ".capability_cache.{}.{seq}.tmp",
            std::process::id()
        ));
        let write_ok = (|| -> std::io::Result<()> {
            let mut file = std::fs::File::create(&tmp)?;
            file.write_all(&json)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp, Self::cache_path(data_dir))
        })();
        if write_ok.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monoharness_protocol::{CapabilityFlags, CapabilityId, CapabilitySchemaHash, PlaceId};

    #[test]
    fn every_step_of_the_app_itself_has_words_for_a_person() {
        for capability in crate::concierge::concierge_capabilities() {
            let id = capability.id.as_str();
            assert!(builtin_activity(id).is_some(), "{id}");
        }
    }

    #[test]
    fn looking_up_what_a_tool_could_change_is_reading() {
        let id = "system.plugin_manage";
        let kind = |action: &str| {
            let (none, meta) = (BTreeMap::new(), PluginCapabilityMeta::default());
            let text = CapabilityText::new(id, Some(CapabilityKind::Write), None, meta, none);
            let call = serde_json::json!({ "action": action });
            text.for_call(id, Some(&call)).kind
        };
        assert_eq!(kind("discover"), Some(CapabilityKind::Read));
        assert_eq!(kind("install"), Some(CapabilityKind::Write));
    }

    #[test]
    fn curated_and_fallback_capability_labels() {
        assert_eq!(
            friendly_capability_label("agent.converse"),
            "Allow Conversation"
        );
        assert_eq!(
            friendly_capability_label("approval.prompt"),
            "Approval Prompts"
        );
        // Plugin-declared labels always take precedence over fallback; undeclared plugin caps
        // fall back generically with zero plugin hardcoding in Gateway.
        assert_eq!(
            friendly_capability_label_with_declared("chat.speak", Some("Send Messages")),
            "Send Messages"
        );
        assert_eq!(friendly_capability_label("chat.speak"), "Speak");
        assert_eq!(
            friendly_capability_label_with_declared("robot.move_arm", Some("Move Robot Arm")),
            "Move Robot Arm"
        );
        assert_eq!(friendly_capability_label("robot.move_arm"), "Move Arm");
        assert_eq!(
            friendly_capability_label("system.config_inspect"),
            "Inspect Settings"
        );
        assert_eq!(
            friendly_capability_label("system.status_diagnose"),
            "Diagnose Status"
        );
        assert_eq!(
            friendly_capability_label("system.config_set"),
            "Change Settings"
        );
        assert_eq!(
            friendly_capability_label("system.plugin_manage"),
            "Manage Plugins"
        );
        assert_eq!(
            friendly_capability_label("system.rbac_manage"),
            "Manage Roles & Permissions"
        );
        assert_eq!(
            friendly_capability_label("system.people_manage"),
            "Manage People & Links"
        );
        assert_eq!(
            friendly_capability_label("mcp.github.create_issue"),
            "Create Issue"
        );
        assert_eq!(friendly_capability_label("custom.foo_bar"), "Foo Bar");
        assert_eq!(friendly_capability_label("single"), "Single");
    }

    #[test]
    fn plugin_label_prefers_declared_display_name_and_humanizes_unknown_ids() {
        assert_eq!(
            friendly_plugin_label("whatsapp", Some("WhatsApp")),
            "WhatsApp"
        );
        assert_eq!(
            friendly_plugin_label("body-matrix", Some("Matrix Bridge")),
            "Matrix Bridge"
        );
        assert_eq!(
            friendly_plugin_label("body-matrix", Some("   ")),
            "Body Matrix"
        );
        assert_eq!(friendly_plugin_label("body-matrix", None), "Body Matrix");
        assert_eq!(friendly_plugin_label("web-fetch", None), "Web Fetch");
    }

    #[test]
    fn capability_cache_roundtrip_and_invalid_resilience() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(CapabilityCache::load(dir.path()).plugins.is_empty());

        let mut cache = CapabilityCache::default();
        let cap = CapabilityDescriptor {
            id: CapabilityId::new("chat.speak"),
            description: "Speak".to_owned(),
            places: vec![PlaceId::new("tg:1")],
            flags: CapabilityFlags {
                communicative: true,
                identity_changing: false,
                irreversible: false,
                pin_static_core: true,
                gateway_internal: false,
                ..CapabilityFlags::default()
            },
            typical_latency_ms: 10,
            capability_schema_hash: CapabilitySchemaHash::new("h1"),
            sensed_effect: None,
            parameters: None,
        };
        assert!(cache.update_plugin("telegram", vec![cap.clone()]));
        assert!(!cache.update_plugin("telegram", vec![cap.clone()]));
        cache.save(dir.path());

        let reloaded = CapabilityCache::load(dir.path());
        assert_eq!(reloaded.get("telegram"), Some(std::slice::from_ref(&cap)));

        // Corrupted JSON falls back cleanly without panicking.
        std::fs::write(CapabilityCache::cache_path(dir.path()), b"{not valid json").unwrap();
        assert!(CapabilityCache::load(dir.path()).plugins.is_empty());
    }

    #[test]
    fn board_manage_status_chips_are_bilingual_and_list_is_read() {
        let base = CapabilityText::new(
            "board.manage",
            None,
            None,
            PluginCapabilityMeta::default(),
            BTreeMap::new(),
        );
        assert_eq!(base.label, "Manage Board");
        assert_eq!(base.activity["en"].running, "Updating board");
        assert_eq!(base.activity["id"].running, "Memperbarui papan");

        let list_call = base.clone().for_call(
            "board.manage",
            Some(&serde_json::json!({ "action": "list" })),
        );
        assert_eq!(list_call.activity["en"].running, "Checking the board");
        assert_eq!(list_call.activity["id"].running, "Melihat papan");
        assert_eq!(
            CapabilityText::new(
                "board.manage",
                Some(CapabilityKind::Write),
                None,
                PluginCapabilityMeta::default(),
                BTreeMap::new(),
            )
            .for_call(
                "board.manage",
                Some(&serde_json::json!({ "action": "list" }))
            )
            .kind,
            Some(CapabilityKind::Read)
        );
    }

    #[test]
    fn board_manage_descriptor_marks_mutations_as_write_and_list_as_read() {
        let desc = crate::concierge::concierge_capabilities()
            .into_iter()
            .find(|c| c.id.as_str() == crate::concierge::CAP_BOARD_MANAGE)
            .expect("board.manage descriptor");
        let kind_for = |action: &str| {
            CapabilityText::new(
                "board.manage",
                desc.flags.kind,
                None,
                PluginCapabilityMeta::default(),
                BTreeMap::new(),
            )
            .for_call(
                "board.manage",
                Some(&serde_json::json!({ "action": action })),
            )
            .kind
        };
        assert_eq!(kind_for("list"), Some(CapabilityKind::Read));
        assert_eq!(kind_for("add"), Some(CapabilityKind::Write));
        assert_eq!(kind_for("update"), Some(CapabilityKind::Write));
        assert_eq!(kind_for("remove"), Some(CapabilityKind::Write));

        let plugin_write = CapabilityText::new(
            "system.plugin_write",
            Some(CapabilityKind::Write),
            None,
            PluginCapabilityMeta::default(),
            BTreeMap::new(),
        );
        assert_eq!(
            plugin_write
                .clone()
                .for_call(
                    "system.plugin_write",
                    Some(&serde_json::json!({ "plugin_id": "x" }))
                )
                .kind,
            Some(CapabilityKind::Read)
        );
        assert_eq!(
            plugin_write
                .for_call(
                    "system.plugin_write",
                    Some(&serde_json::json!({ "plugin_id": "x", "code": "export default {}" })),
                )
                .kind,
            Some(CapabilityKind::Write)
        );

        let records_keep = crate::concierge::concierge_capabilities()
            .into_iter()
            .find(|c| c.id.as_str() == crate::concierge::CAP_RECORDS_KEEP)
            .expect("records.keep descriptor");
        assert_eq!(records_keep.flags.kind, Some(CapabilityKind::Write));
        assert!(
            records_keep.flags.undoable,
            "records.keep must stay undoable so owner work can keep records after reading outside text"
        );
    }

    #[test]
    fn every_mutating_or_sending_capability_counts_as_write_in_work_summary() {
        let kind_of = |id: &str| {
            CapabilityText::new(
                id,
                Some(CapabilityKind::Read),
                None,
                PluginCapabilityMeta::default(),
                BTreeMap::new(),
            )
            .kind
        };
        for id in [
            "records.keep",
            "owner.tell",
            "assistant.ask",
            "assistant.hand_over",
            "harness.change",
            "board.manage",
            "chat.speak",
            "chat.send_media",
        ] {
            assert_eq!(kind_of(id), Some(CapabilityKind::Write), "{id}");
        }
        for id in [
            "records.read",
            "chats.read",
            "memory.search",
            "skill.read",
            "receipt.read",
            "system.config_inspect",
            "system.status_diagnose",
            "system.subscription_info",
            "harness.state",
        ] {
            assert_eq!(kind_of(id), Some(CapabilityKind::Read), "{id}");
        }
    }
}
