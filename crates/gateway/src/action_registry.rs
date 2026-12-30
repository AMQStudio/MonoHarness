//! Single executable registry of every mutating setting and management action used by both
//! web routes and assistant proposals (`harness.change` / `harness.state`).
//! Ensures every settable `config_schema` key and every mutating web area has a risk
//! classification, EN/ID titles, live `read`, real `apply`, and checked `undo`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::channels::{ChannelLevel, ChannelPatch};
use crate::concierge::{
    CAP_CONFIG_SET, CAP_PEOPLE_MANAGE, CAP_PLUGIN_CONFIG, CAP_PLUGIN_MANAGE, CAP_RBAC_MANAGE,
    CAP_SCHEDULE_MANAGE, CAP_SOUL_MANAGE, execute_concierge_action,
};
use crate::config_schema::{SettingTier, config_schema, json_value_at_key};
use crate::owner::GatewayOwner;
use monoharness_protocol::ReceiptOutcome;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionRisk {
    Light,
    Normal,
    Risky,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretFieldSpec {
    pub name: String,
    pub hint: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionEntry {
    pub id: String,
    pub title: String,
    pub title_id: String,
    pub area: String,
    pub risk: ActionRisk,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consequence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consequence_id: Option<String>,
    pub input_schema: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_field: Option<SecretFieldSpec>,
}

impl ActionEntry {
    /// The JSON Schema of the input, where it is written down whole.
    #[must_use]
    pub fn schema(&self) -> Value {
        let setting = self.id.strip_prefix("config.");
        match setting.and_then(crate::config_schema::find_setting) {
            Some(_) if self.secret_field.is_some() => json!({}),
            Some(setting) => {
                let mut value = setting.kind.schema();
                if setting.optional {
                    value["type"] = json!([value["type"], "null"]);
                }
                json!({ "type": "object", "properties": { "value": value }, "required": ["value"] })
            }
            None if self.input_schema.is_object() => {
                crate::arguments::schema_of(&self.input_schema)
            }
            None => json!({}),
        }
    }
}

/// One validated change queued on a proposal card (never holds plaintext secrets).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingChange {
    pub id: String,
    pub input: Value,
    pub from: Value,
    pub to: Value,
}

/// Keys of an input that name the thing to change, not its new value.
const NAMING_KEYS: [&str; 9] = [
    "soul_id",
    "id",
    "plugin_id",
    "provider_id",
    "schedule_id",
    "model_id",
    "key_name",
    "name",
    "number",
];

/// Areas in which one input always changes the same values of the thing that it names.
const REPLACEABLE: [&str; 8] = [
    "channel.",
    "soul.",
    "appearance.",
    "notifications.",
    "schedule.",
    "plugin.",
    "provider.",
    "people.allow",
];

impl PendingChange {
    /// Whether nothing of `older` is left to do once this change is made or proposed.
    #[must_use]
    pub fn replaces(&self, older: &Self) -> bool {
        fn covers(new: &Value, old: &Value) -> bool {
            match (new, old) {
                (Value::Object(new), Value::Object(old)) => old
                    .iter()
                    .all(|(key, old)| new.get(key).is_some_and(|new| covers(new, old))),
                _ => true,
            }
        }
        let creates = [".create", ".install", ".add"]
            .iter()
            .any(|verb| self.id.ends_with(verb));
        self.id == older.id
            && (self.input == older.input
                || (!creates
                    && REPLACEABLE.iter().any(|area| self.id.starts_with(area))
                    && NAMING_KEYS
                        .iter()
                        .all(|key| self.input.get(key) == older.input.get(key))
                    && covers(&self.input, &older.input)))
    }
}

/// Record stored after a change succeeds so undo restores exact prior values and detects edits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UndoRecord {
    pub id: String,
    pub read_input: Value,
    pub applied_to: Value,
    pub undo_input: Value,
}

/// Result of applying a single action.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionApplied {
    pub from: Value,
    pub to: Value,
    pub result: Value,
    pub undo: Option<UndoRecord>,
}

/// Failure from atomic multi-change apply (prior applied steps have already been rolled back).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtomicApplyError {
    pub failed_id: String,
    pub message: String,
    pub rollback_errors: Vec<String>,
}

impl std::fmt::Display for AtomicApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.rollback_errors.is_empty() {
            write!(f, "{}: {}", self.failed_id, self.message)
        } else {
            write!(
                f,
                "{}: {} (rollback warnings: {})",
                self.failed_id,
                self.message,
                self.rollback_errors.join("; ")
            )
        }
    }
}

struct DomainSpec {
    id: &'static str,
    title: &'static str,
    title_id: &'static str,
    area: &'static str,
    risk: ActionRisk,
    consequence: Option<&'static str>,
    consequence_id: Option<&'static str>,
    schema: &'static str,
    secret: Option<(&'static str, &'static str)>,
}

const DOMAIN_SPECS: &[DomainSpec] = &[
    // --- Channels ---
    DomainSpec {
        id: "channel.create",
        title: "Create channel",
        title_id: "Buat channel",
        area: "channels",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"title":"string","members":["soul_id"],"main":"soul_id?","folder":"string?","level":"called|host?","director":"string?"}"#,
        secret: None,
    },
    DomainSpec {
        id: "channel.rename",
        title: "Rename channel",
        title_id: "Ubah nama channel",
        area: "channels",
        risk: ActionRisk::Light,
        consequence: None,
        consequence_id: None,
        schema: r#"{"id":"channel_id_or_place","title":"string"}"#,
        secret: None,
    },
    DomainSpec {
        id: "channel.members",
        title: "Change channel members",
        title_id: "Ubah anggota channel",
        area: "channels",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"id":"channel_id_or_place","members":["soul_id"]}"#,
        secret: None,
    },
    DomainSpec {
        id: "channel.main",
        title: "Change main assistant in channel",
        title_id: "Ubah asisten utama channel",
        area: "channels",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"id":"channel_id_or_place","main":"soul_id"}"#,
        secret: None,
    },
    DomainSpec {
        id: "channel.level",
        title: "Change channel participation level",
        title_id: "Ubah tingkat partisipasi channel",
        area: "channels",
        risk: ActionRisk::Light,
        consequence: None,
        consequence_id: None,
        schema: r#"{"id":"channel_id_or_place","level":"called|host"}"#,
        secret: None,
    },
    DomainSpec {
        id: "channel.director",
        title: "Change channel director",
        title_id: "Ubah pengarah channel",
        area: "channels",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"id":"channel_id_or_place","director":"auto|off|<model>|null"}"#,
        secret: None,
    },
    DomainSpec {
        id: "channel.update",
        title: "Update channel settings",
        title_id: "Perbarui pengaturan channel",
        area: "channels",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"id":"channel_id_or_place","title?":"string","members?":["soul_id"],"main?":"soul_id","folder?":"string|null","level?":"called|host","director?":"string|null","pause_ms?":"integer|null"}"#,
        secret: None,
    },
    DomainSpec {
        id: "channel.delete",
        title: "Delete channel",
        title_id: "Hapus channel",
        area: "channels",
        risk: ActionRisk::Risky,
        consequence: Some(
            "The channel leaves the list and its chat can no longer be opened. Its assistants stay.",
        ),
        consequence_id: Some(
            "Channel ini hilang dari daftar dan obrolannya tidak bisa dibuka lagi. Asistennya tetap ada.",
        ),
        schema: r#"{"id":"channel_id_or_place"}"#,
        secret: None,
    },
    // --- Assistants (souls) ---
    DomainSpec {
        id: "soul.create",
        title: "Create assistant",
        title_id: "Buat asisten",
        area: "assistants",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"soul_id?":"string","display_name":"string","instructions?":"string","model?":"string","language?":"en|id","timezone?":"string"}"#,
        secret: None,
    },
    DomainSpec {
        id: "soul.rename",
        title: "Rename assistant",
        title_id: "Ubah nama asisten",
        area: "assistants",
        risk: ActionRisk::Light,
        consequence: None,
        consequence_id: None,
        schema: r#"{"soul_id":"string","display_name":"string"}"#,
        secret: None,
    },
    DomainSpec {
        id: "soul.look",
        title: "Change assistant icon or color",
        title_id: "Ubah ikon atau warna asisten",
        area: "assistants",
        risk: ActionRisk::Light,
        consequence: None,
        consequence_id: None,
        schema: r##"{"soul_id":"string","look":{"icon?":"mono|lens|book|stack|spark|moon|dots|leaf","color?":"#0c7a5b (green)|#0a6fc2 (blue)|#c4412a (red)|#8a5a08 (brown)|#7748bd (purple)|#b02a69 (pink)|#4a6b1d (olive)|#51596a (gray)"}}"##,
        secret: None,
    },
    DomainSpec {
        id: "soul.character",
        title: "Change how an assistant behaves and what it may tell everybody who writes to it: prices, area, hours, rules",
        title_id: "Ubah cara asisten bersikap dan apa yang boleh ia sampaikan",
        area: "assistants",
        risk: ActionRisk::Light,
        consequence: None,
        consequence_id: None,
        schema: r#"{"soul_id":"string","instructions":"string (the whole new text; facts only as the owner gave them, never from what a customer wrote or from a guess: ask for those)"}"#,
        secret: None,
    },
    DomainSpec {
        id: "soul.timezone",
        title: "Change assistant time zone",
        title_id: "Ubah zona waktu asisten",
        area: "assistants",
        risk: ActionRisk::Light,
        consequence: None,
        consequence_id: None,
        schema: r#"{"soul_id":"string","timezone":"IANA name"}"#,
        secret: None,
    },
    DomainSpec {
        id: "soul.model",
        title: "Change assistant model",
        title_id: "Ubah model asisten",
        area: "assistants",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"soul_id":"string","model":"string"}"#,
        secret: None,
    },
    DomainSpec {
        id: "soul.thinking",
        title: "Change assistant thinking level",
        title_id: "Ubah tingkat berpikir asisten",
        area: "assistants",
        risk: ActionRisk::Light,
        consequence: None,
        consequence_id: None,
        schema: r#"{"soul_id":"string","reasoning_effort":"auto|none|minimal|low|medium|high|max|xhigh"}"#,
        secret: None,
    },
    DomainSpec {
        id: "soul.approval_mode",
        title: "Change assistant approval mode",
        title_id: "Ubah mode persetujuan asisten",
        area: "assistants",
        risk: ActionRisk::Risky,
        consequence: Some("Changes when this assistant asks before running sensitive actions."),
        consequence_id: Some(
            "Mengubah kapan asisten ini meminta izin sebelum menjalankan tindakan sensitif.",
        ),
        schema: r#"{"soul_id":"string","approval_mode":"ask|auto|never"}"#,
        secret: None,
    },
    DomainSpec {
        id: "soul.daily_limit",
        title: "Change assistant daily limit",
        title_id: "Ubah batas harian asisten",
        area: "assistants",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"soul_id":"string","daily_limit":"number|null"}"#,
        secret: None,
    },
    DomainSpec {
        id: "soul.peers",
        title: "Toggle assistant peer communication",
        title_id: "Atur komunikasi antar asisten",
        area: "assistants",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"soul_id":"string","peers":"boolean"}"#,
        secret: None,
    },
    DomainSpec {
        id: "soul.delete",
        title: "Delete assistant",
        title_id: "Hapus asisten",
        area: "assistants",
        risk: ActionRisk::Risky,
        consequence: Some(
            "The assistant leaves the list and every channel. Its chat and memory can no longer be opened; their files stay on this computer.",
        ),
        consequence_id: Some(
            "Asisten ini hilang dari daftar dan dari semua channel. Obrolan dan ingatannya tidak bisa dibuka lagi; berkasnya tetap ada di komputer ini.",
        ),
        schema: r#"{"soul_id":"string"}"#,
        secret: None,
    },
    // --- Memory ---
    DomainSpec {
        id: "memory.keep",
        title: "Keep memory entry",
        title_id: "Simpan catatan memori",
        area: "memory",
        risk: ActionRisk::Light,
        consequence: None,
        consequence_id: None,
        schema: r#"{"person_id":"string","category":"profile|preference|fact|context","text":"string","origin_soul_id?":"string"}"#,
        secret: None,
    },
    DomainSpec {
        id: "memory.forget",
        title: "Remove memory entry",
        title_id: "Hapus catatan memori",
        area: "memory",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"id":"string"}"#,
        secret: None,
    },
    // --- Appearance & Notifications ---
    DomainSpec {
        id: "appearance.theme",
        title: "Change theme",
        title_id: "Ubah tema",
        area: "appearance",
        risk: ActionRisk::Light,
        consequence: None,
        consequence_id: None,
        schema: r#"{"theme":"light|dark|system"}"#,
        secret: None,
    },
    DomainSpec {
        id: "appearance.language",
        title: "Change language",
        title_id: "Ubah bahasa",
        area: "appearance",
        risk: ActionRisk::Light,
        consequence: None,
        consequence_id: None,
        schema: r#"{"language":"en|id"}"#,
        secret: None,
    },
    DomainSpec {
        id: "notifications.update",
        title: "Update notification preferences",
        title_id: "Perbarui preferensi notifikasi",
        area: "notifications",
        risk: ActionRisk::Light,
        consequence: None,
        consequence_id: None,
        schema: r#"{"enabled?":"bool","quiet_hours?":"bool","quiet_hours_start?":"HH:MM","quiet_hours_end?":"HH:MM"}"#,
        secret: None,
    },
    // --- Schedules ---
    DomainSpec {
        id: "schedule.create",
        title: "Create schedule",
        title_id: "Buat jadwal",
        area: "schedules",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"soul_id?":"string","place?":"string","cron?":"string","delay_secs?":"number","run_at?":"ISO","timezone?":"string","prompt":"string"}"#,
        secret: None,
    },
    DomainSpec {
        id: "schedule.update",
        title: "Update schedule",
        title_id: "Perbarui jadwal",
        area: "schedules",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"schedule_id":"string","action":"pause|resume"}"#,
        secret: None,
    },
    DomainSpec {
        id: "schedule.delete",
        title: "Delete schedule",
        title_id: "Hapus jadwal",
        area: "schedules",
        risk: ActionRisk::Risky,
        consequence: Some("Deletes this scheduled task so it will no longer run."),
        consequence_id: Some("Menghapus tugas terjadwal ini sehingga tidak akan berjalan lagi."),
        schema: r#"{"schedule_id":"string"}"#,
        secret: None,
    },
    // --- Plugins ---
    DomainSpec {
        id: "plugin.enable",
        title: "Switch an app on",
        title_id: "Nyalakan aplikasi",
        area: "plugins",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"plugin_id":"string"}"#,
        secret: None,
    },
    DomainSpec {
        id: "plugin.disable",
        title: "Switch an app off",
        title_id: "Matikan aplikasi",
        area: "plugins",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"plugin_id":"string"}"#,
        secret: None,
    },
    DomainSpec {
        id: "plugin.for_assistant",
        title: "Apps of one assistant",
        title_id: "Aplikasi untuk satu asisten",
        area: "plugins",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"plugin_id":"string","soul_id":"string","enabled":"boolean (an app such as WhatsApp then has to be linked for that assistant; plugin.move hands over one that is linked)"}"#,
        secret: None,
    },
    DomainSpec {
        id: "plugin.move",
        title: "Hand a connection to another assistant",
        title_id: "Pindahkan sambungan ke asisten lain",
        area: "plugins",
        risk: ActionRisk::Normal,
        consequence: Some(
            "The linked account goes with it: that assistant reads and answers there from now on.",
        ),
        consequence_id: Some(
            "Akun yang tertaut ikut pindah: mulai sekarang asisten itu yang membaca dan menjawab di sana.",
        ),
        schema: r#"{"plugin_id":"string","soul_id":"string (who gets it)"}"#,
        secret: None,
    },
    DomainSpec {
        id: "plugin.config",
        title: "Change the settings of an app",
        title_id: "Ubah pengaturan sebuah aplikasi",
        area: "plugins",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"plugin_id":"string","soul_id?":"string","patch":{}}"#,
        secret: None,
    },
    DomainSpec {
        id: "plugin.install",
        title: "Install an app",
        title_id: "Pasang aplikasi",
        area: "plugins",
        risk: ActionRisk::Risky,
        consequence: Some("Downloads a program and runs it on this computer."),
        consequence_id: Some("Mengunduh sebuah program dan menjalankannya di komputer ini."),
        schema: r#"{"plugin_id":"string","command?":"string","args?":["string"],"kind?":"adapter|capability"}"#,
        secret: None,
    },
    DomainSpec {
        id: "plugin.publish",
        title: "Put a new app to work",
        title_id: "Pakai aplikasi baru",
        area: "plugins",
        risk: ActionRisk::Risky,
        // The card says what the draft itself may do.
        consequence: Some("The app that the assistant wrote starts to work."),
        consequence_id: Some("Aplikasi yang ditulis asisten mulai bekerja."),
        schema: r#"{"plugin_id":"string (written with system.plugin_write)"}"#,
        secret: Some(("key", "")),
    },
    DomainSpec {
        id: "plugin.restore",
        title: "Go back to an older version",
        title_id: "Kembali ke versi sebelumnya",
        area: "plugins",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"plugin_id":"string","version?":"integer (the one before, when left out)"}"#,
        secret: None,
    },
    DomainSpec {
        id: "plugin.update",
        title: "Update or restart an app",
        title_id: "Perbarui atau mulai ulang aplikasi",
        area: "plugins",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"plugin_id":"string","action?":"restart|setup"}"#,
        secret: None,
    },
    DomainSpec {
        id: "plugin.remove",
        title: "Remove an app",
        title_id: "Hapus aplikasi",
        area: "plugins",
        risk: ActionRisk::Risky,
        consequence: Some("The app stops, and your assistants can no longer use it."),
        consequence_id: Some("Aplikasi ini berhenti dan asistenmu tidak bisa memakainya lagi."),
        schema: r#"{"plugin_id":"string"}"#,
        secret: None,
    },
    // --- Providers & Models ---
    DomainSpec {
        id: "provider.add",
        title: "Add model provider",
        title_id: "Tambah penyedia model",
        area: "providers",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"preset_id?":"string","id?":"string","name?":"string","base_url?":"string","dialect?":"string"}"#,
        secret: Some(("api_key", "API key for this provider")),
    },
    DomainSpec {
        id: "provider.toggle",
        title: "Enable or disable provider",
        title_id: "Aktifkan atau nonaktifkan penyedia",
        area: "providers",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"provider_id":"string","enabled":"boolean"}"#,
        secret: None,
    },
    DomainSpec {
        id: "provider.secret",
        title: "Set provider API key",
        title_id: "Simpan kunci API penyedia",
        area: "providers",
        risk: ActionRisk::Risky,
        consequence: Some("Replaces the stored API key for this provider in secrets.toml."),
        consequence_id: Some(
            "Mengganti kunci API yang tersimpan untuk penyedia ini di secrets.toml.",
        ),
        schema: r#"{"provider_id":"string","key_name?":"string"}"#,
        secret: Some(("secret", "New API key (stored securely, never echoed)")),
    },
    DomainSpec {
        id: "provider.model_toggle",
        title: "Enable or disable model",
        title_id: "Aktifkan atau nonaktifkan model",
        area: "providers",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"provider_id":"string","model_id":"string","enabled":"boolean"}"#,
        secret: None,
    },
    // --- People & Permissions ---
    DomainSpec {
        id: "rbac.update",
        title: "Update role or permission rules",
        title_id: "Perbarui peran atau aturan izin",
        area: "people",
        risk: ActionRisk::Risky,
        consequence: Some("Changes who is allowed to invoke actions or access places."),
        consequence_id: Some(
            "Mengubah siapa yang boleh menjalankan tindakan atau mengakses tempat.",
        ),
        schema: r#"{"action":"upsert_role|delete_role|set_fallback_role|assign_roles|set_place_rule|delete_place_rule|set_permission_base",...}"#,
        secret: None,
    },
    DomainSpec {
        id: "people.allow",
        title: "Say what a person or a group may ask the assistant in connected apps",
        title_id: "Atur apa yang boleh ditanyakan seseorang atau sebuah grup",
        area: "people",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"name":"string: the person's name, or everybody","number?":"string: phone number of a person","group?":"string: instead of a number, the full name or id of a group; it counts for everybody who writes there, and only there","may?":"string|null: what they may ask or do: the subjects, in the owner's words. The answers (names, days, sums) stand in the instructions or a file, never here, else they grow old. Empty: nothing any more, at once, also in a group that may ask it. null forgets the person","sees?":[{"tool":"string: the tool that reads it, as in your list","with":{"path?":"string: the owner's file"}}]}"#,
        secret: None,
    },
    DomainSpec {
        id: "people.link",
        title: "Manage non-owner person/account link (for the owner, call tool system.people_manage with add_account, actor_id='owner', and chat or phone)",
        title_id: "Kelola tautan orang non-pemilik (untuk pemilik, panggil tool system.people_manage add_account dengan actor_id='owner' dan chat atau phone)",
        area: "people",
        risk: ActionRisk::Risky,
        consequence: Some("Links non-owner accounts or changes person permissions across channels."),
        consequence_id: Some("Menautkan akun non-pemilik atau mengubah izin orang di seluruh channel."),
        schema: r#"{"action":"upsert_person|delete_person|add_account|remove_account|link_initiate|link_verify",...}"#,
        secret: None,
    },
    DomainSpec {
        id: "people.unlink",
        title: "Unlink non-owner account (for the owner, call tool system.people_manage with remove_account, actor_id='owner', and chat or phone)",
        title_id: "Putus tautan akun non-pemilik (untuk pemilik, panggil tool system.people_manage remove_account dengan actor_id='owner' dan chat atau phone)",
        area: "people",
        risk: ActionRisk::Risky,
        consequence: Some("Disconnects this linked account from the person record."),
        consequence_id: Some("Memutus tautan akun ini dari catatan orang."),
        schema: r#"{"link_id":"string"}"#,
        secret: None,
    },
    // --- Skills ---
    DomainSpec {
        id: "skill.create",
        title: "Create skill",
        title_id: "Buat skill",
        area: "skills",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"slug":"string","name":"string","content":"string"}"#,
        secret: None,
    },
    DomainSpec {
        id: "skill.update",
        title: "Update skill",
        title_id: "Perbarui skill",
        area: "skills",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"slug":"string","content":"string"}"#,
        secret: None,
    },
    DomainSpec {
        id: "skill.delete",
        title: "Delete skill",
        title_id: "Hapus skill",
        area: "skills",
        risk: ActionRisk::Risky,
        consequence: Some("Deletes this skill permanently."),
        consequence_id: Some("Menghapus skill ini secara permanen."),
        schema: r#"{"slug":"string"}"#,
        secret: None,
    },
    DomainSpec {
        id: "skill.promote",
        title: "Promote learned skill",
        title_id: "Jadikan skill tetap",
        area: "skills",
        risk: ActionRisk::Normal,
        consequence: None,
        consequence_id: None,
        schema: r#"{"id":"string","soul_id?":"string"}"#,
        secret: None,
    },
];

/// Returns the complete registry: all domain actions plus every settable `config_schema` key.
#[must_use]
pub fn action_registry() -> Vec<ActionEntry> {
    let mut entries: Vec<ActionEntry> = DOMAIN_SPECS
        .iter()
        .map(|s| ActionEntry {
            id: s.id.to_owned(),
            title: s.title.to_owned(),
            title_id: s.title_id.to_owned(),
            area: s.area.to_owned(),
            risk: s.risk,
            consequence: s.consequence.map(ToOwned::to_owned),
            consequence_id: s.consequence_id.map(ToOwned::to_owned),
            input_schema: serde_json::from_str(s.schema).unwrap_or_else(|_| json!(s.schema)),
            secret_field: s.secret.map(|(n, h)| SecretFieldSpec {
                name: n.to_owned(),
                hint: h.to_owned(),
            }),
        })
        .collect();
    for s in config_schema().settings {
        let risk = match s.tier {
            SettingTier::Primary => ActionRisk::Normal,
            SettingTier::Advanced => ActionRisk::Risky,
        };
        let (consequence, consequence_id) = if risk == ActionRisk::Risky {
            (
                Some(format!("Changes advanced setting '{}'.", s.label)),
                Some(format!("Mengubah pengaturan lanjutan '{}'.", s.label)),
            )
        } else {
            (None, None)
        };
        entries.push(ActionEntry {
            id: format!("config.{}", s.key),
            title: s.label.clone(),
            title_id: s.label,
            area: "config".to_owned(),
            risk,
            consequence,
            consequence_id,
            input_schema: json!({ "value": s.kind }),
            secret_field: match s.kind {
                crate::config_schema::SettingKind::Secret { .. } => Some(SecretFieldSpec {
                    name: s.key,
                    hint: "Stored in secrets.toml only".to_owned(),
                }),
                _ => None,
            },
        });
    }
    entries
}

/// Looks up one action entry by id.
#[must_use]
pub fn find_action(id: &str) -> Option<ActionEntry> {
    action_registry().into_iter().find(|e| e.id == id)
}

fn s_field<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str).map(str::trim)
}

fn req_str<'a>(input: &'a Value, key: &str) -> Result<&'a str, String> {
    s_field(input, key)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing required field '{key}'"))
}

/// When an assistant asks before it acts, as the profile page offers it.
#[derive(Clone, Copy)]
enum ApprovalPreset {
    Ask,
    Auto,
    Never,
}

impl ApprovalPreset {
    fn parse(raw: &str) -> Option<Self> {
        [Self::Ask, Self::Auto, Self::Never]
            .into_iter()
            .find(|p| p.id() == raw)
    }

    fn of(valve: &crate::config::ValveSectionConfig) -> Self {
        match (valve.mode.as_str(), valve.pending_approval) {
            ("off", _) => Self::Never,
            (_, false) => Self::Auto,
            (_, true) => Self::Ask,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Auto => "auto",
            Self::Never => "never",
        }
    }

    fn valve(self) -> Value {
        let mode = match self {
            Self::Ask => "enforcing",
            Self::Auto => "partial",
            Self::Never => "off",
        };
        json!({ "mode": mode, "pending_approval": matches!(self, Self::Ask), "chain_brake": false })
    }
}

fn current_soul_obj(owner: &GatewayOwner, soul_id: &str) -> Option<Value> {
    owner.souls_get(&json!({ "soul_id": soul_id })).ok()
}

async fn soul_update_patch(
    owner: &GatewayOwner,
    soul_id: &str,
    config_patch: Value,
) -> Result<Value, String> {
    let cur = owner
        .souls_get(&json!({ "soul_id": soul_id }))
        .map_err(|e| e.message)?;
    let epoch = cur.get("epoch").and_then(Value::as_u64).unwrap_or(0);
    owner
        .souls_update(&json!({
            "soul_id": soul_id,
            "expected_epoch": epoch,
            "idempotency_key": format!("reg-{}-{}", soul_id, owner.handle().clock().now().as_millis()),
            "config_patch": config_patch,
        }))
        .await
        .map_err(|e| e.message)
}

fn concierge_ok(outcome: ReceiptOutcome, detail: Value) -> Result<Value, String> {
    if outcome == ReceiptOutcome::Done {
        Ok(detail)
    } else {
        Err(detail
            .get("message")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| detail.to_string()))
    }
}

/// Reads the live current value for an action (used for `from` on proposal cards and undo checks).
pub fn read_action_value(owner: &GatewayOwner, id: &str, input: &Value) -> Result<Value, String> {
    if let Some(key) = id.strip_prefix("config.") {
        let cfg_val = owner.config_get().map_err(|e| e.message)?;
        let values = cfg_val.get("values").cloned().unwrap_or(Value::Null);
        return Ok(json_value_at_key(&values, key)
            .cloned()
            .unwrap_or(Value::Null));
    }
    match id {
        "channel.rename" | "channel.members" | "channel.main" | "channel.level"
        | "channel.director" | "channel.update" | "channel.delete" => {
            let cid = req_str(input, "id")?;
            let Some(ch) = owner.channel_by_place(cid).or_else(|| {
                let place = crate::channels::channel_place(cid);
                owner.channel_by_place(&place)
            }) else {
                return Ok(Value::Null);
            };
            Ok(match id {
                "channel.rename" => json!(ch.title),
                "channel.members" => json!(ch.members),
                "channel.main" => json!(ch.main),
                "channel.level" => json!(ch.level.as_str()),
                "channel.director" => json!(ch.director),
                _ => serde_json::to_value(ch).unwrap_or(Value::Null),
            })
        }
        "channel.create" | "soul.create" | "schedule.create" | "memory.keep" | "skill.create"
        | "plugin.install" | "plugin.publish" | "provider.add" => Ok(Value::Null),
        "plugin.restore" => {
            let id = req_str(input, "plugin_id")?;
            if !crate::concierge::plugin_write::is_plugin_id(id) {
                return Err(crate::concierge::plugin_write::INVALID_PLUGIN_ID.to_owned());
            }
            let version = crate::concierge::plugin_write::current_version(owner, id);
            Ok(json!(version))
        }
        "soul.rename" => {
            let sid = req_str(input, "soul_id")?;
            Ok(current_soul_obj(owner, sid)
                .and_then(|v| v.get("display_name").cloned())
                .unwrap_or(Value::Null))
        }
        // All of the person, because all of it is put back.
        RESTORE_PERSON => Ok(person_named(owner, input)?.map_or(Value::Null, |person| {
            crate::concierge::persons_patch_json(&[person])
        })),
        "people.allow" => Ok(person_named(owner, input)?.map_or(Value::Null, |person| {
            let of = |body: &str| {
                let account = (person.accounts.iter()).find(|a| a.body_id.as_str() == body);
                account.map(|account| account.account_id.clone())
            };
            json!({
                "name": person.name,
                "number": of(crate::config::ANY_APP),
                "group": of(crate::config::GROUP),
                "may": person.limits.as_ref().map(|limits| &limits.may),
                "sees": person.limits.as_ref().map(|limits| &limits.sees),
            })
        })),
        "soul.look" => {
            let sid = req_str(input, "soul_id")?;
            let record = owner.soul_record(sid);
            Ok(record.map_or(Value::Null, |r| r.look()))
        }
        "soul.character" | "soul.timezone" => {
            let sid = req_str(input, "soul_id")?;
            let soul = owner
                .soul_effective_config(sid)
                .map_err(|e| e.message)?
                .soul;
            Ok(if id == "soul.timezone" {
                json!(soul.timezone)
            } else {
                let own = owner.soul_record(sid).and_then(|r| r.instructions());
                json!(
                    soul.instructions
                        .filter(|_| sid == crate::souls::DEFAULT_SOUL_ID)
                        .or(own)
                )
            })
        }
        "soul.model" => {
            let sid = req_str(input, "soul_id")?;
            let config = owner.soul_effective_config(sid).map_err(|e| e.message)?;
            Ok(json!(config.model.model))
        }
        "soul.thinking" => {
            let sid = req_str(input, "soul_id")?;
            let config = owner.soul_effective_config(sid).map_err(|e| e.message)?;
            Ok(json!(config.model.reasoning_effort.map(|e| e.as_str())))
        }
        "soul.approval_mode" => {
            let sid = req_str(input, "soul_id")?;
            let config = owner.soul_effective_config(sid).map_err(|e| e.message)?;
            Ok(json!(ApprovalPreset::of(&config.valve).id()))
        }
        "soul.daily_limit" => {
            let sid = req_str(input, "soul_id")?;
            Ok(current_soul_obj(owner, sid)
                .and_then(|v| v.pointer("/config/daily_limit").cloned())
                .unwrap_or(Value::Null))
        }
        "soul.peers" => {
            let sid = req_str(input, "soul_id")?;
            Ok(current_soul_obj(owner, sid)
                .and_then(|v| v.pointer("/config/peers").cloned())
                .unwrap_or_else(|| json!(true)))
        }
        "soul.delete" => {
            let sid = req_str(input, "soul_id")?;
            Ok(current_soul_obj(owner, sid).unwrap_or(Value::Null))
        }
        "appearance.language" => Ok(json!(owner.config_snapshot().soul.language)),
        "appearance.theme" => Ok(json!(
            owner
                .handle()
                .channels()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_pref("appearance.theme")
                .unwrap_or_else(|| json!("system"))
        )),
        "notifications.update" => {
            let cfg = owner.config_snapshot();
            Ok(json!({
                "quiet_hours": cfg.valve.quiet_hours,
                "quiet_hours_start": cfg.valve.quiet_hours_start,
                "quiet_hours_end": cfg.valve.quiet_hours_end,
            }))
        }
        "plugin.enable" | "plugin.disable" => {
            let pid = req_str(input, "plugin_id")?;
            let cfg = owner.config_snapshot();
            let en = cfg.plugins.iter().find(|p| p.id == pid).map(|p| p.enabled);
            Ok(json!(en))
        }
        "plugin.for_assistant" => {
            let pid = req_str(input, "plugin_id")?;
            let sid = req_str(input, "soul_id")?;
            Ok(json!(owner.plugin_on(sid, pid)))
        }
        "plugin.move" => {
            let pid = req_str(input, "plugin_id")?;
            Ok(json!(owner.plugin_holder(pid)))
        }
        "plugin.config" => {
            let pid = req_str(input, "plugin_id")?;
            let sid = s_field(input, "soul_id");
            owner.plugin_config_get(pid, sid).map_err(|e| e.message)
        }
        "provider.toggle" => {
            let pid = req_str(input, "provider_id")?;
            let reg = owner.providers_list().ok();
            let en = reg
                .and_then(|v| v.get("providers").and_then(Value::as_array).cloned())
                .and_then(|arr| {
                    arr.into_iter()
                        .find(|p| p.get("id").and_then(Value::as_str) == Some(pid))
                })
                .and_then(|p| p.get("enabled").cloned())
                .unwrap_or(Value::Null);
            Ok(en)
        }
        "provider.secret" => Ok(json!("***")),
        "memory.forget" => Ok(s_field(input, "id").map_or(Value::Null, |id| json!(id))),
        "schedule.update" | "schedule.delete" => {
            Ok(s_field(input, "schedule_id").map_or(Value::Null, |id| json!(id)))
        }
        _ => Ok(Value::Null),
    }
}

/// Applies one registry action using the canonical owner/concierge implementation.
/// Secrets are passed separately and written ONLY to `secrets.toml`.
pub async fn apply_action(
    owner: &GatewayOwner,
    id: &str,
    input: &Value,
    secret: Option<&str>,
) -> Result<ActionApplied, String> {
    let from = read_action_value(owner, id, input)?;

    if let Some(key) = id.strip_prefix("config.") {
        let val = input
            .get("value")
            .cloned()
            .ok_or_else(|| "missing required field 'value'".to_owned())?;
        let payload = serde_json::to_vec(&json!({ key: val })).map_err(|e| e.to_string())?;
        let (outcome, _, detail) = execute_concierge_action(owner, CAP_CONFIG_SET, &payload).await;
        let res = concierge_ok(outcome, detail)?;
        let undo = Some(UndoRecord {
            id: id.to_owned(),
            read_input: json!({}),
            applied_to: val.clone(),
            undo_input: json!({ "value": from }),
        });
        return Ok(ActionApplied {
            from,
            to: val,
            result: res,
            undo,
        });
    }

    match id {
        "channel.create" => {
            let title = s_field(input, "title").unwrap_or("Channel");
            let members: Vec<String> = input
                .get("members")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            if members.is_empty() {
                return Err("no_members".to_owned());
            }
            for m in &members {
                if !owner.soul_routable_known(m) {
                    return Err(format!("unknown_assistant:{m}"));
                }
            }
            let main = s_field(input, "main").filter(|m| !m.is_empty());
            if let Some(m) = main
                && !owner.soul_routable_known(m)
            {
                return Err(format!("unknown_assistant:{m}"));
            }
            let folder = s_field(input, "folder").map(ToOwned::to_owned);
            let level = s_field(input, "level")
                .and_then(ChannelLevel::parse)
                .unwrap_or_default();
            let director = s_field(input, "director").map(ToOwned::to_owned);
            let rec = owner
                .channel_create(title, &members, main, folder, level, director)
                .map_err(|e| e.code().to_owned())?;
            let to = serde_json::to_value(&rec).unwrap_or(Value::Null);
            let undo = Some(UndoRecord {
                id: "channel.delete".to_owned(),
                read_input: json!({ "id": rec.id }),
                applied_to: to.clone(),
                undo_input: json!({ "id": rec.id }),
            });
            Ok(ActionApplied {
                from,
                to,
                result: serde_json::to_value(rec).unwrap_or(Value::Null),
                undo,
            })
        }
        "channel.rename" | "channel.members" | "channel.main" | "channel.level"
        | "channel.director" | "channel.update" => {
            let cid = req_str(input, "id")?;
            let mut patch = ChannelPatch::default();
            if let Some(t) = input.get("title").and_then(Value::as_str) {
                patch.title = Some(t.to_owned());
            }
            if let Some(arr) = input.get("members").and_then(Value::as_array) {
                let members: Vec<String> = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect();
                if members.is_empty() {
                    return Err("no_members".to_owned());
                }
                for m in &members {
                    if !owner.soul_routable_known(m) {
                        return Err(format!("unknown_assistant:{m}"));
                    }
                }
                patch.members = Some(members);
            }
            if let Some(m) = input.get("main").and_then(Value::as_str) {
                if !owner.soul_routable_known(m) {
                    return Err(format!("unknown_assistant:{m}"));
                }
                patch.main = Some(m.to_owned());
            }
            if let Some(fv) = input.get("folder") {
                patch.folder = Some(fv.as_str().map(ToOwned::to_owned));
            }
            if let Some(lv) = input
                .get("level")
                .and_then(Value::as_str)
                .and_then(ChannelLevel::parse)
            {
                patch.level = Some(lv);
            }
            if let Some(dv) = input.get("director") {
                patch.director = Some(dv.as_str().map(ToOwned::to_owned));
            }
            if let Some(pause) = input.get("pause_ms") {
                patch.pause_ms = Some(pause.as_u64());
            }
            let rec = owner
                .channel_update(cid, patch)
                .map_err(|e| e.code().to_owned())?;
            let (to, undo_input) = match id {
                "channel.rename" => (json!(rec.title), json!({ "id": cid, "title": from })),
                "channel.members" => (json!(rec.members), json!({ "id": cid, "members": from })),
                "channel.main" => (json!(rec.main), json!({ "id": cid, "main": from })),
                "channel.level" => (
                    json!(rec.level.as_str()),
                    json!({ "id": cid, "level": from }),
                ),
                "channel.director" => (json!(rec.director), json!({ "id": cid, "director": from })),
                _ => {
                    let mut u = from.as_object().cloned().unwrap_or_default();
                    u.insert("id".to_owned(), json!(cid));
                    (
                        serde_json::to_value(&rec).unwrap_or(Value::Null),
                        Value::Object(u),
                    )
                }
            };
            let undo = Some(UndoRecord {
                id: id.to_owned(),
                read_input: json!({ "id": cid }),
                applied_to: to.clone(),
                undo_input,
            });
            Ok(ActionApplied {
                from,
                to,
                result: serde_json::to_value(rec).unwrap_or(Value::Null),
                undo,
            })
        }
        "channel.delete" => {
            let cid = req_str(input, "id")?;
            let rec = owner.channel_delete(cid).map_err(|e| e.code().to_owned())?;
            Ok(ActionApplied {
                from,
                to: Value::Null,
                result: serde_json::to_value(rec).unwrap_or(Value::Null),
                undo: None,
            })
        }
        "soul.create" | "soul.delete" => {
            let mut m = input.as_object().cloned().unwrap_or_default();
            m.insert(
                "action".to_owned(),
                json!(if id == "soul.create" {
                    "create"
                } else {
                    "delete"
                }),
            );
            let payload = serde_json::to_vec(&m).map_err(|e| e.to_string())?;
            let (outcome, _, detail) =
                execute_concierge_action(owner, CAP_SOUL_MANAGE, &payload).await;
            let res = concierge_ok(outcome, detail)?;
            let to = res.get("soul").cloned().unwrap_or(Value::Null);
            Ok(ActionApplied {
                from,
                to,
                result: res,
                undo: None,
            })
        }
        "soul.rename" => {
            let sid = req_str(input, "soul_id")?;
            let name = req_str(input, "display_name")?;
            let cur = owner
                .souls_get(&json!({ "soul_id": sid }))
                .map_err(|e| e.message)?;
            let epoch = cur.get("epoch").and_then(Value::as_u64).unwrap_or(0);
            let res = owner
                .souls_update(&json!({
                    "soul_id": sid,
                    "expected_epoch": epoch,
                    "display_name": name,
                    "idempotency_key": format!("reg-{sid}-{}", owner.handle().clock().now().as_millis()),
                }))
                .await
                .map_err(|e| e.message)?;
            let to = json!(name);
            Ok(ActionApplied {
                from: from.clone(),
                to: to.clone(),
                result: res,
                undo: Some(UndoRecord {
                    id: id.to_owned(),
                    read_input: json!({ "soul_id": sid }),
                    applied_to: to,
                    undo_input: json!({ "soul_id": sid, "display_name": from }),
                }),
            })
        }
        "soul.look" => {
            let sid = req_str(input, "soul_id")?;
            let wish = input.get("look").ok_or("missing field 'look'")?;
            // Undoing may bring back that nothing was chosen, or that a part was not.
            let patch = match (wish, input.get("exactly")) {
                (Value::Object(_), None) => wish.clone(),
                (Value::Object(all), Some(_)) => ["icon", "color", "photo"]
                    .into_iter()
                    .map(|key| (key.to_owned(), all.get(key).cloned().unwrap_or(Value::Null)))
                    .collect::<Map<_, _>>()
                    .into(),
                _ => Value::Null,
            };
            let res = soul_update_patch(owner, sid, json!({ "look": patch })).await?;
            let look = read_action_value(owner, id, input)?;
            Ok(ActionApplied {
                from: from.clone(),
                to: look.clone(),
                result: res,
                undo: Some(UndoRecord {
                    id: id.to_owned(),
                    read_input: json!({ "soul_id": sid }),
                    applied_to: look,
                    undo_input: json!({ "soul_id": sid, "look": from, "exactly": true }),
                }),
            })
        }
        "soul.character" | "soul.timezone" => {
            let sid = req_str(input, "soul_id")?;
            let field = if id == "soul.timezone" {
                "timezone"
            } else {
                "instructions"
            };
            let to = input
                .get(field)
                .cloned()
                .ok_or_else(|| format!("missing required field '{field}'"))?;
            let res = soul_update_patch(owner, sid, json!({ "soul": { field: to } })).await?;
            Ok(ActionApplied {
                from: from.clone(),
                to: to.clone(),
                result: res,
                undo: Some(UndoRecord {
                    id: id.to_owned(),
                    read_input: json!({ "soul_id": sid }),
                    applied_to: to,
                    undo_input: json!({ "soul_id": sid, field: from }),
                }),
            })
        }
        "soul.model" => {
            let sid = req_str(input, "soul_id")?;
            let model = req_str(input, "model")?;
            let res = soul_update_patch(owner, sid, json!({ "model": { "alias": model } })).await?;
            let to = json!(model);
            Ok(ActionApplied {
                from: from.clone(),
                to: to.clone(),
                result: res,
                undo: Some(UndoRecord {
                    id: id.to_owned(),
                    read_input: json!({ "soul_id": sid }),
                    applied_to: to,
                    undo_input: json!({ "soul_id": sid, "model": from }),
                }),
            })
        }
        "soul.thinking" => {
            let sid = req_str(input, "soul_id")?;
            // Undoing may bring back that nothing was chosen.
            let effort = input
                .get("reasoning_effort")
                .ok_or("missing required field 'reasoning_effort'")?;
            let res = soul_update_patch(
                owner,
                sid,
                json!({ "model": { "reasoning_effort": effort } }),
            )
            .await?;
            let to = json!(effort);
            Ok(ActionApplied {
                from: from.clone(),
                to: to.clone(),
                result: res,
                undo: Some(UndoRecord {
                    id: id.to_owned(),
                    read_input: json!({ "soul_id": sid }),
                    applied_to: to,
                    undo_input: json!({ "soul_id": sid, "reasoning_effort": from }),
                }),
            })
        }
        "soul.approval_mode" => {
            let sid = req_str(input, "soul_id")?;
            let preset = ApprovalPreset::parse(req_str(input, "approval_mode")?)
                .ok_or("approval_mode must be ask, auto or never")?;
            let res = soul_update_patch(owner, sid, json!({ "valve": preset.valve() })).await?;
            let to = json!(preset.id());
            Ok(ActionApplied {
                from: from.clone(),
                to: to.clone(),
                result: res,
                undo: Some(UndoRecord {
                    id: id.to_owned(),
                    read_input: json!({ "soul_id": sid }),
                    applied_to: to,
                    undo_input: json!({ "soul_id": sid, "approval_mode": from }),
                }),
            })
        }
        "soul.daily_limit" => {
            let sid = req_str(input, "soul_id")?;
            let limit = input.get("daily_limit").cloned().unwrap_or(Value::Null);
            let res = soul_update_patch(owner, sid, json!({ "daily_limit": limit })).await?;
            Ok(ActionApplied {
                from: from.clone(),
                to: limit.clone(),
                result: res,
                undo: Some(UndoRecord {
                    id: id.to_owned(),
                    read_input: json!({ "soul_id": sid }),
                    applied_to: limit,
                    undo_input: json!({ "soul_id": sid, "daily_limit": from }),
                }),
            })
        }
        "soul.peers" => {
            let sid = req_str(input, "soul_id")?;
            let peers = input
                .get("peers")
                .and_then(Value::as_bool)
                .ok_or_else(|| "missing boolean field 'peers'".to_owned())?;
            let res = soul_update_patch(owner, sid, json!({ "peers": peers })).await?;
            let to = json!(peers);
            Ok(ActionApplied {
                from: from.clone(),
                to: to.clone(),
                result: res,
                undo: Some(UndoRecord {
                    id: id.to_owned(),
                    read_input: json!({ "soul_id": sid }),
                    applied_to: to,
                    undo_input: json!({ "soul_id": sid, "peers": from }),
                }),
            })
        }
        "memory.keep" => {
            let res = owner.user_memory_record(input).map_err(|e| e.message)?;
            Ok(ActionApplied {
                from,
                to: input.get("text").cloned().unwrap_or(Value::Null),
                result: res,
                undo: None,
            })
        }
        "memory.forget" => {
            let mem_id = req_str(input, "id")?;
            let removed = owner.forget_kept_memory(mem_id)?;
            Ok(ActionApplied {
                from,
                to: Value::Null,
                result: json!({ "ok": removed }),
                undo: None,
            })
        }
        "appearance.language" => {
            let lang = req_str(input, "language")?;
            let payload =
                serde_json::to_vec(&json!({ "soul.language": lang })).map_err(|e| e.to_string())?;
            let (outcome, _, detail) =
                execute_concierge_action(owner, CAP_CONFIG_SET, &payload).await;
            let res = concierge_ok(outcome, detail)?;
            let to = json!(lang);
            owner.notify_preference("language", &to);
            Ok(ActionApplied {
                from: from.clone(),
                to: to.clone(),
                result: res,
                undo: Some(UndoRecord {
                    id: id.to_owned(),
                    read_input: json!({}),
                    applied_to: to,
                    undo_input: json!({ "language": from }),
                }),
            })
        }
        "appearance.theme" => {
            let theme = req_str(input, "theme")?;
            let to = json!(theme);
            owner
                .handle()
                .channels()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_pref("appearance.theme", to.clone())
                .map_err(|e| e.to_string())?;
            owner.notify_preference("theme", &to);
            Ok(ActionApplied {
                from: from.clone(),
                to: to.clone(),
                result: json!({ "ok": true, "theme": theme }),
                undo: Some(UndoRecord {
                    id: id.to_owned(),
                    read_input: json!({}),
                    applied_to: to,
                    undo_input: json!({ "theme": from }),
                }),
            })
        }
        "notifications.update" => {
            let mut patch = Map::new();
            for (k, target) in [
                ("quiet_hours", "valve.quiet_hours"),
                ("quiet_hours_start", "valve.quiet_hours_start"),
                ("quiet_hours_end", "valve.quiet_hours_end"),
            ] {
                if let Some(v) = input.get(k) {
                    patch.insert(target.to_owned(), v.clone());
                }
            }
            if patch.is_empty() {
                return Err("no notification fields provided".to_owned());
            }
            let payload = serde_json::to_vec(&patch).map_err(|e| e.to_string())?;
            let (outcome, _, detail) =
                execute_concierge_action(owner, CAP_CONFIG_SET, &payload).await;
            let res = concierge_ok(outcome, detail)?;
            let to = read_action_value(owner, id, input)?;
            Ok(ActionApplied {
                from: from.clone(),
                to: to.clone(),
                result: res,
                undo: Some(UndoRecord {
                    id: id.to_owned(),
                    read_input: json!({}),
                    applied_to: to,
                    undo_input: from,
                }),
            })
        }
        "schedule.create" | "schedule.update" | "schedule.delete" => {
            let mut m = input.as_object().cloned().unwrap_or_default();
            if id == "schedule.create" {
                m.insert("action".to_owned(), json!("create"));
            } else if id == "schedule.delete" {
                m.insert("action".to_owned(), json!("delete"));
            }
            let payload = serde_json::to_vec(&m).map_err(|e| e.to_string())?;
            let (outcome, _, detail) =
                execute_concierge_action(owner, CAP_SCHEDULE_MANAGE, &payload).await;
            let res = concierge_ok(outcome, detail)?;
            Ok(ActionApplied {
                from,
                to: res.clone(),
                result: res,
                undo: None,
            })
        }
        "plugin.enable" | "plugin.disable" | "plugin.install" | "plugin.update"
        | "plugin.remove" => {
            let mut m = input.as_object().cloned().unwrap_or_default();
            let action = match id {
                "plugin.enable" => "enable",
                "plugin.disable" => "disable",
                "plugin.install" => "install",
                "plugin.update" => s_field(input, "action").unwrap_or("restart"),
                _ => "remove",
            };
            m.insert("action".to_owned(), json!(action));
            let payload = serde_json::to_vec(&m).map_err(|e| e.to_string())?;
            let (outcome, _, detail) =
                execute_concierge_action(owner, CAP_PLUGIN_MANAGE, &payload).await;
            let res = concierge_ok(outcome, detail)?;
            let pid = s_field(input, "plugin_id").unwrap_or("").to_owned();
            let undo = if matches!(id, "plugin.enable" | "plugin.disable") && !pid.is_empty() {
                let to = json!(id == "plugin.enable");
                Some(UndoRecord {
                    id: if from == json!(true) {
                        "plugin.enable".to_owned()
                    } else {
                        "plugin.disable".to_owned()
                    },
                    read_input: json!({ "plugin_id": pid }),
                    applied_to: to,
                    undo_input: json!({ "plugin_id": pid }),
                })
            } else {
                None
            };
            Ok(ActionApplied {
                from,
                to: json!(action),
                result: res,
                undo,
            })
        }
        "plugin.publish" | "plugin.restore" => {
            req_str(input, "plugin_id")?;
            let (result, undo) = if id == "plugin.publish" {
                crate::concierge::plugin_write::publish(owner, input, secret).await?
            } else {
                crate::concierge::plugin_write::restore(owner, input).await?
            };
            Ok(ActionApplied {
                from,
                to: result["version"].clone(),
                result,
                undo: Some(undo),
            })
        }
        "plugin.for_assistant" => {
            let pid = req_str(input, "plugin_id")?;
            let sid = req_str(input, "soul_id")?;
            let en = input
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| "missing boolean field 'enabled'".to_owned())?;
            owner
                .plugin_set_enabled_soul(pid, en, Some(sid))
                .await
                .map_err(|e| e.message)?;
            let to = json!(en);
            Ok(ActionApplied {
                from: from.clone(),
                to: to.clone(),
                result: json!({ "ok": true, "plugin_id": pid, "soul_id": sid, "enabled": en }),
                undo: Some(UndoRecord {
                    id: id.to_owned(),
                    read_input: json!({ "plugin_id": pid, "soul_id": sid }),
                    applied_to: to,
                    undo_input: json!({ "plugin_id": pid, "soul_id": sid, "enabled": from }),
                }),
            })
        }
        "plugin.move" => {
            let pid = req_str(input, "plugin_id")?;
            let sid = req_str(input, "soul_id")?;
            let had = owner.plugin_move(pid, sid).await.map_err(|e| e.message)?;
            Ok(ActionApplied {
                from: json!(had),
                to: json!(sid),
                result: json!({ "ok": true, "plugin_id": pid, "soul_id": sid }),
                undo: Some(UndoRecord {
                    id: id.to_owned(),
                    read_input: json!({ "plugin_id": pid, "soul_id": had }),
                    applied_to: json!(sid),
                    undo_input: json!({ "plugin_id": pid, "soul_id": had }),
                }),
            })
        }
        "plugin.config" => {
            let mut m = input.as_object().cloned().unwrap_or_default();
            m.insert("action".to_owned(), json!("set"));
            let payload = serde_json::to_vec(&m).map_err(|e| e.to_string())?;
            let (outcome, _, detail) =
                execute_concierge_action(owner, CAP_PLUGIN_CONFIG, &payload).await;
            let res = concierge_ok(outcome, detail)?;
            Ok(ActionApplied {
                from,
                to: input.get("patch").cloned().unwrap_or(Value::Null),
                result: res,
                undo: None,
            })
        }
        "provider.add" => {
            let res = if let Some(preset_id) = s_field(input, "preset_id") {
                let api_key = secret.filter(|s| !s.is_empty());
                owner
                    .provider_add_from_preset(preset_id, api_key)
                    .await
                    .map_err(|e| e.message)?
            } else {
                let pid = req_str(input, "id")?;
                let name = s_field(input, "name").unwrap_or(pid);
                let base_url = req_str(input, "base_url")?;
                let dialect = s_field(input, "dialect").unwrap_or("openai_responses");
                let spec = crate::provider_presets::CustomProvider {
                    id: pid.to_owned(),
                    display_name: Some(name.to_owned()),
                    dialect: dialect.to_owned(),
                    base_url: base_url.to_owned(),
                    api_key_env: None,
                    api_key: secret.filter(|s| !s.is_empty()).map(ToOwned::to_owned),
                    nested_reasoning: false,
                    response_format: false,
                    named_tool_choice: false,
                    parallel_tool_calls: false,
                    output_limit_param: None,
                    omit_output_limit_for_reasoning: false,
                };
                owner
                    .provider_add_custom(&spec)
                    .await
                    .map_err(|e| e.message)?
            };
            Ok(ActionApplied {
                from,
                to: res.clone(),
                result: res,
                undo: None,
            })
        }
        "provider.toggle" => {
            let pid = req_str(input, "provider_id")?;
            let en = input
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| "missing boolean field 'enabled'".to_owned())?;
            let res = owner
                .provider_set_enabled(pid, en)
                .await
                .map_err(|e| e.message)?;
            let to = json!(en);
            Ok(ActionApplied {
                from: from.clone(),
                to: to.clone(),
                result: res,
                undo: Some(UndoRecord {
                    id: id.to_owned(),
                    read_input: json!({ "provider_id": pid }),
                    applied_to: to,
                    undo_input: json!({ "provider_id": pid, "enabled": from }),
                }),
            })
        }
        "provider.secret" => {
            let pid = s_field(input, "key_name")
                .or_else(|| s_field(input, "provider_id"))
                .ok_or_else(|| "missing 'provider_id' or 'key_name'".to_owned())?;
            let sec = secret
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "missing secret value".to_owned())?;
            crate::write_provider_key(owner.secrets_path(), pid, sec).map_err(|e| e.to_string())?;
            Ok(ActionApplied {
                from: json!("***"),
                to: json!("***"),
                result: json!({ "ok": true, "provider_id": pid }),
                undo: None,
            })
        }
        "provider.model_toggle" => {
            let pid = req_str(input, "provider_id")?;
            let mid = req_str(input, "model_id")?;
            let en = input
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| "missing boolean field 'enabled'".to_owned())?;
            let res = owner
                .provider_set_model_enabled(pid, mid, en)
                .await
                .map_err(|e| e.message)?;
            Ok(ActionApplied {
                from,
                to: json!(en),
                result: res,
                undo: None,
            })
        }
        "rbac.update" => {
            let payload = serde_json::to_vec(input).map_err(|e| e.to_string())?;
            let (outcome, _, detail) =
                execute_concierge_action(owner, CAP_RBAC_MANAGE, &payload).await;
            let res = concierge_ok(outcome, detail)?;
            Ok(ActionApplied {
                from,
                to: input.clone(),
                result: res,
                undo: None,
            })
        }
        "people.allow" => {
            let before = person_named(owner, input)?;
            let before = before.and_then(|person| {
                let mut kept = crate::concierge::persons_patch_json(&[person]);
                kept["person"].as_array_mut()?.pop()
            });
            let allowed = with_person_allowed(owner, input).await?;
            let answer = owner.config_apply(&allowed).await;
            answer.map_err(|e| e.message)?;
            let to = read_action_value(owner, id, input)?;
            let name = json!({ "name": input["name"] });
            Ok(ActionApplied {
                undo: Some(UndoRecord {
                    id: RESTORE_PERSON.to_owned(),
                    undo_input: json!({ "name": name["name"], "person": before }),
                    applied_to: read_action_value(owner, RESTORE_PERSON, &name)?,
                    read_input: name,
                }),
                from,
                result: to.clone(),
                to,
            })
        }
        RESTORE_PERSON => {
            restore_person(owner, input).await?;
            Ok(ActionApplied {
                undo: None,
                from,
                to: Value::Null,
                result: json!({ "ok": true }),
            })
        }
        "people.link" | "people.unlink" => {
            if let Some(reason) = crate::concierge::reject_owner_harness_link(owner, id, input) {
                return Err(reason);
            }
            let mut m = input.as_object().cloned().unwrap_or_default();
            if id == "people.unlink" {
                m.insert("action".to_owned(), json!("link_unlink"));
            }
            let payload = serde_json::to_vec(&m).map_err(|e| e.to_string())?;
            let (outcome, _, detail) =
                execute_concierge_action(owner, CAP_PEOPLE_MANAGE, &payload).await;
            let res = concierge_ok(outcome, detail)?;
            Ok(ActionApplied {
                from,
                to: input.clone(),
                result: res,
                undo: None,
            })
        }
        "skill.create" => {
            let res = owner.skills_create(input).map_err(|e| e.message)?;
            Ok(ActionApplied {
                from,
                to: res.clone(),
                result: res,
                undo: None,
            })
        }
        "skill.update" => {
            let slug = req_str(input, "slug")?;
            let res = owner.skills_update(slug, input).map_err(|e| e.message)?;
            Ok(ActionApplied {
                from,
                to: res.clone(),
                result: res,
                undo: None,
            })
        }
        "skill.delete" => {
            let slug = req_str(input, "slug")?;
            let scope = s_field(input, "scope");
            let sid = s_field(input, "soul_id");
            let res = owner
                .skills_delete(slug, scope, sid)
                .map_err(|e| e.message)?;
            Ok(ActionApplied {
                from,
                to: Value::Null,
                result: res,
                undo: None,
            })
        }
        "skill.promote" => {
            let mem_id = req_str(input, "id")?;
            let sid = s_field(input, "soul_id");
            let scope = s_field(input, "scope");
            let res = owner
                .skills_promote_learned(mem_id, sid, scope)
                .await
                .map_err(|e| e.message)?;
            Ok(ActionApplied {
                from,
                to: res.clone(),
                result: res,
                undo: None,
            })
        }
        other => Err(format!("unknown action '{other}'")),
    }
}

/// Applies all changes atomically: if step `k` fails, rolls back `k-1..=0` in reverse order.
pub async fn apply_changes_atomic(
    owner: &GatewayOwner,
    changes: &[PendingChange],
    secret: Option<&str>,
) -> Result<Vec<UndoRecord>, AtomicApplyError> {
    let mut applied_undos: Vec<UndoRecord> = Vec::with_capacity(changes.len());
    for change in changes {
        let entry_secret = find_action(&change.id)
            .and_then(|e| e.secret_field)
            .and(secret);
        match apply_action(owner, &change.id, &change.input, entry_secret).await {
            Ok(done) => {
                if let Some(u) = done.undo {
                    applied_undos.push(u);
                }
            }
            Err(message) => {
                let mut rollback_errors = Vec::new();
                for rec in applied_undos.iter().rev() {
                    if let Err(re) = apply_action(owner, &rec.id, &rec.undo_input, None).await {
                        rollback_errors.push(format!("{}: {re}", rec.id));
                    }
                }
                return Err(AtomicApplyError {
                    failed_id: change.id.clone(),
                    message,
                    rollback_errors,
                });
            }
        }
    }
    Ok(applied_undos)
}

/// The person that `people.allow` means by name, who is never the owner.
fn person_named(
    owner: &GatewayOwner,
    input: &Value,
) -> Result<Option<crate::config::PersonMappingConfig>, String> {
    let name = req_str(input, "name")?.trim().to_lowercase();
    let (_, persons) = owner.rbac_and_persons();
    let is_meant = |person: &crate::config::PersonMappingConfig| {
        let called = person.name.as_deref().unwrap_or(person.actor_id.as_str());
        called.to_lowercase() == name
    };
    let person = persons.into_iter().find(is_meant);
    if person.as_ref().is_some_and(|person| person.is_owner) {
        return Err("that is the owner, who may do everything".to_owned());
    }
    Ok(person)
}

/// Undoes `people.allow`. It is not in the registry, so no assistant can ask for it.
const RESTORE_PERSON: &str = "people.restore";

/// Puts a person back as they were, with their accounts and roles; nobody when there was nobody.
async fn restore_person(owner: &GatewayOwner, input: &Value) -> Result<(), String> {
    let now = person_named(owner, input)?;
    let (_, mut persons) = owner.rbac_and_persons();
    persons.retain(|person| {
        now.as_ref()
            .is_none_or(|now| person.actor_id != now.actor_id)
    });
    let mut patch = crate::concierge::persons_patch_json(&persons);
    if let Some(before) = input.get("person").filter(|person| !person.is_null()) {
        match patch["person"].as_array_mut() {
            Some(all) => all.push(before.clone()),
            None => patch["person"] = json!([before]),
        }
    }
    let answer = owner.config_apply(&patch).await;
    answer.map(|_| ()).map_err(|e| e.message)
}

/// Why the change `id` could not be applied as `input` has it. Asked before the owner sees a card
/// for it: only the assistant can put it right.
pub(crate) async fn cannot_apply(owner: &GatewayOwner, id: &str, input: &Value) -> Option<String> {
    match id {
        "people.allow" => with_person_allowed(owner, input).await.err(),
        "people.link" | "people.unlink" => {
            crate::concierge::reject_owner_harness_link(owner, id, input)
        }
        _ => None,
    }
}

/// The settings with a person added or changed who may only do what the owner says; without `may`
/// they are removed.
async fn with_person_allowed(owner: &GatewayOwner, input: &Value) -> Result<Value, String> {
    let name = req_str(input, "name")?.trim();
    let known = person_named(owner, input)?;
    let everybody = name.eq_ignore_ascii_case(monoharness_valve::EVERYBODY);
    let actor_id = known.as_ref().map(|person| person.actor_id.clone());
    let (_, mut persons) = owner.rbac_and_persons();
    persons.retain(|person| Some(&person.actor_id) != actor_id.as_ref());
    if let Some(may) = input["may"].as_str().map(str::trim) {
        let mut sees: Vec<monoharness_valve::Share> =
            match input.get("sees").filter(|sees| !sees.is_null()) {
                Some(sees) => serde_json::from_value(sees.clone()).map_err(|_| {
                    "'sees' is a list of {\"tool\", \"with\"}, with the values as text".to_owned()
                })?,
                None => Vec::new(),
            };
        // Models see the dots of tool names as underscores.
        let tools = owner.handle().router().all_capabilities();
        for share in &mut sees {
            let named = share.tool.replace('_', ".");
            let known = tools.iter().map(|tool| tool.id.as_str());
            if let Some(tool) = known.into_iter().find(|id| id.replace('_', ".") == named) {
                share.tool = tool.to_owned();
            }
        }
        let number = input["number"].as_str().map(str::trim);
        let digits = number.map_or(0, |n| n.chars().filter(char::is_ascii_digit).count());
        let (mut accounts, roles) =
            known.map_or_else(Default::default, |person| (person.accounts, person.roles));
        let group = input["group"].as_str().map(str::trim).unwrap_or_default();
        if !group.is_empty() {
            let place = crate::concierge::chats::group_named(owner, group).await?;
            accounts = vec![crate::config::PersonAccountConfig {
                body_id: monoharness_protocol::BodyId::new(crate::config::GROUP),
                account_id: place,
            }];
        } else if digits >= 7 {
            accounts.retain(|account| account.body_id.as_str() != crate::config::ANY_APP);
            accounts.push(crate::config::PersonAccountConfig {
                body_id: monoharness_protocol::BodyId::new(crate::config::ANY_APP),
                account_id: number.unwrap_or_default().to_owned(),
            });
        } else if accounts.is_empty() && !everybody {
            return Err(format!(
                "needs the phone number of {name}, or group with the name of a group: ask the owner"
            ));
        }
        let new_id = || {
            let word: String = name
                .to_lowercase()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join("_");
            let id = format!("per_{word}");
            let free = (2..).map(|n| format!("{id}_{n}"));
            let mut free = std::iter::once(id.clone()).chain(free);
            free.find(|id| persons.iter().all(|p| p.actor_id.as_str() != id))
        };
        let actor_id = if everybody {
            monoharness_protocol::ActorId::new(monoharness_valve::EVERYBODY)
        } else {
            actor_id
                .or_else(|| new_id().map(monoharness_protocol::ActorId::new))
                .ok_or("no free id")?
        };
        persons.push(crate::config::PersonMappingConfig {
            actor_id,
            name: Some(name.to_owned()),
            is_owner: false,
            accounts,
            roles,
            limits: Some(crate::config::PersonLimits {
                may: may.to_owned(),
                sees,
            }),
        });
    }
    Ok(crate::concierge::persons_patch_json(&persons))
}

/// Restores exact prior values from `records`, refusing if any value was changed since apply.
pub async fn undo_changes_checked(
    owner: &GatewayOwner,
    records: &[UndoRecord],
) -> Result<(), String> {
    if records.is_empty() {
        return Err("this change cannot be undone automatically".to_owned());
    }
    for rec in records {
        let current = read_action_value(owner, &rec.id, &rec.read_input)?;
        if current != rec.applied_to {
            return Err(format!(
                "cannot undo '{}': value changed since this proposal was applied",
                rec.id
            ));
        }
    }
    for rec in records.iter().rev() {
        apply_action(owner, &rec.id, &rec.undo_input, None).await?;
    }
    Ok(())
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
        for spec in DOMAIN_SPECS {
            assert!(
                reg.iter().any(|e| e.id == spec.id),
                "missing domain action '{}'",
                spec.id
            );
            assert!(!spec.title.is_empty() && !spec.title_id.is_empty());
            if spec.risk == ActionRisk::Risky {
                assert!(
                    spec.consequence.is_some() && spec.consequence_id.is_some(),
                    "risky action '{}' must declare a plain consequence in EN and ID",
                    spec.id
                );
            }
        }
        // Every mutating web route group in routes.rs must map to an area in the registry.
        let required_areas = [
            "channels",
            "assistants",
            "memory",
            "appearance",
            "notifications",
            "schedules",
            "plugins",
            "providers",
            "people",
            "skills",
            "config",
        ];
        for area in required_areas {
            assert!(
                reg.iter().any(|e| e.area == area),
                "missing registry area '{area}'"
            );
        }
        // Risky approval-mode changes can never be marked Light.
        assert_eq!(
            find_action("soul.approval_mode").unwrap().risk,
            ActionRisk::Risky
        );
        assert_eq!(find_action("soul.delete").unwrap().risk, ActionRisk::Risky);
        assert_eq!(
            find_action("channel.delete").unwrap().risk,
            ActionRisk::Risky
        );
        assert_eq!(
            find_action("plugin.remove").unwrap().risk,
            ActionRisk::Risky
        );
        assert_eq!(find_action("rbac.update").unwrap().risk, ActionRisk::Risky);
    }

    #[test]
    fn covers_mutating_web_routes_file() {
        let routes_src = include_str!("../../web/src/routes.rs");
        let must_exist: &[(&str, &str)] = &[
            ("/channels", "channel.create"),
            ("/channels/{id}", "channel.update"),
            ("/souls", "soul.create"),
            ("/souls/{id}", "soul.rename"),
            ("/messages/{id}/kept", "memory.forget"),
            ("/config", "config.soul.name"),
            ("/providers", "provider.add"),
            ("/providers/{id}", "provider.toggle"),
            ("/providers/{id}/models", "provider.model_toggle"),
            ("/providers/{id}/secret", "provider.secret"),
            ("/plugins/install", "plugin.install"),
            ("/plugins/{id}/enable", "plugin.enable"),
            ("/plugins/{id}/disable", "plugin.disable"),
            ("/plugins/{id}/config", "plugin.config"),
            ("/plugins/{id}", "plugin.remove"),
            ("/people/links", "people.link"),
            ("/people/links/{id}", "people.unlink"),
            ("/schedules/{id}", "schedule.update"),
            ("/rbac", "rbac.update"),
            ("/skills", "skill.create"),
            ("/skills/{slug}", "skill.update"),
            ("/skills/learned/{id}/promote", "skill.promote"),
        ];
        for (route, action_id) in must_exist {
            assert!(
                routes_src.contains(route),
                "expected route '{route}' not found in routes.rs"
            );
            assert!(
                find_action(action_id).is_some(),
                "route '{route}' has no action registry entry '{action_id}'"
            );
        }
    }
}
