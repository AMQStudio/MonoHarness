//! UI locale (Amendment 13): `auto|id|en` resolution plus the
//! plain-"Mono" status-string catalog. User-facing text never names
//! the subject "gateway" or "runtime".

use serde::{Deserialize, Serialize};

/// UI language preference (`language` in `tui.toml`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum LanguageSetting {
    /// # Auto
    /// Follow the system locale (LC_ALL, LC_MESSAGES, LANG)
    #[default]
    Auto,
    /// # Id
    /// Indonesian
    Id,
    /// # En
    /// English
    En,
}

impl LanguageSetting {
    /// Display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Id => "Id",
            Self::En => "En",
        }
    }

    /// Cycles to the next setting.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Auto => Self::Id,
            Self::Id => Self::En,
            Self::En => Self::Auto,
        }
    }
}

/// Resolved UI locale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiLocale {
    /// Indonesian.
    Id,
    /// English (fallback).
    #[default]
    En,
}

impl UiLocale {
    /// Resolves the locale for `setting` using `lookup` for environment
    /// variables (pure/testable). Explicit Id/En wins; Auto checks
    /// LC_ALL, then LC_MESSAGES, then LANG (first non-blank wins);
    /// anything but an `id` subtag resolves to English.
    #[must_use]
    pub fn resolve(setting: LanguageSetting, lookup: impl Fn(&str) -> Option<String>) -> Self {
        match setting {
            LanguageSetting::Id => Self::Id,
            LanguageSetting::En => Self::En,
            LanguageSetting::Auto => {
                for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
                    if let Some(value) = lookup(var) {
                        let value = value.trim();
                        if value.is_empty() {
                            continue;
                        }
                        let subtag: String = value
                            .chars()
                            .take_while(|c| !matches!(c, '.' | '@' | '-' | '_'))
                            .collect();
                        return if subtag.eq_ignore_ascii_case("id") {
                            Self::Id
                        } else {
                            Self::En
                        };
                    }
                }
                Self::En
            }
        }
    }

    /// Resolves from the process environment.
    #[must_use]
    pub fn resolve_from_env(setting: LanguageSetting) -> Self {
        Self::resolve(setting, |k| std::env::var(k).ok())
    }
}

/// User-facing status strings for one locale, loaded from the bundled
/// TOML files in `crates/tui/locales/` (Amendment 13b).
#[derive(Debug, Clone)]
pub struct UiStrings {
    /// "Mono is not running" / "Mono tidak berjalan".
    pub mono_not_running: String,
    /// "connection to Mono lost" / "koneksi ke Mono terputus".
    pub connection_lost: String,
    /// "no Mono lock holder recorded" / ID equivalent.
    pub doctor_no_lock_holder: String,
    /// "Mono offline — configure a provider in Setup Wizard" / ID equivalent.
    pub gateway_offline_setup: String,
    /// Promises tab title.
    pub promises_title: String,
    /// Promises group header: overdue.
    pub promises_overdue: String,
    /// Promises group header: due today.
    pub promises_due_today: String,
    /// Promises group header: upcoming.
    pub promises_upcoming: String,
    /// Promises group header: recently resolved.
    pub promises_recently_resolved: String,
    /// Promises empty-list text.
    pub promises_empty: String,
    /// Toast when a promise has no linked local chat.
    pub promises_no_linked_chat: String,
    /// Promises footer hint line.
    pub promises_footer: String,
    /// Relative due word for past-due promises.
    pub due_overdue_word: String,
    /// Relative due word for tomorrow.
    pub due_tomorrow_word: String,
    due_days_left_tpl: String,
    cannot_reach_owner_tpl: String,
    boot_hint_key_tpl: String,
    boot_hint_plain: String,
    attached_notice_tpl: String,
    doctor_hosts_tpl: String,
    doctor_attached_tpl: String,
    doctor_lock_last_tpl: String,
}

impl UiStrings {
    /// "cannot reach Mono at '{path}': {error}".
    #[must_use]
    pub fn cannot_reach_owner(&self, path: &str, error: &str) -> String {
        self.cannot_reach_owner_tpl
            .replace("{path}", path)
            .replace("{error}", error)
    }

    /// Boot-hint line, naming the offending config key when known.
    #[must_use]
    pub fn boot_hint(&self, key: Option<&str>) -> String {
        match key {
            Some(key) => self.boot_hint_key_tpl.replace("{key}", key),
            None => self.boot_hint_plain.clone(),
        }
    }

    /// "Connected to the running Mono (hosted by {who})…".
    #[must_use]
    pub fn attached_notice(&self, who: &str) -> String {
        self.attached_notice_tpl.replace("{who}", who)
    }

    /// "{n} days left" / "{n} hari lagi".
    #[must_use]
    pub fn due_days_left(&self, days: i64) -> String {
        self.due_days_left_tpl.replace("{n}", &days.to_string())
    }

    /// "this TUI hosts Mono (pid {pid})".
    #[must_use]
    pub fn doctor_hosts(&self, pid: u32) -> String {
        self.doctor_hosts_tpl.replace("{pid}", &pid.to_string())
    }

    /// "attached to Mono hosted by pid {pid}".
    #[must_use]
    pub fn doctor_attached(&self, pid: u32) -> String {
        self.doctor_attached_tpl.replace("{pid}", &pid.to_string())
    }

    /// "Mono lock last taken by pid {pid} (link: {link})".
    #[must_use]
    pub fn doctor_lock_last(&self, pid: u32, link: &str) -> String {
        self.doctor_lock_last_tpl
            .replace("{pid}", &pid.to_string())
            .replace("{link}", link)
    }
}

const EN_SRC: &str = include_str!("../locales/en.toml");
const ID_SRC: &str = include_str!("../locales/id.toml");

/// Catalog keys every locale file must provide (parity-tested).
#[cfg(test)]
const REQUIRED_KEYS: [&str; 22] = [
    "mono_not_running",
    "connection_lost",
    "doctor_no_lock_holder",
    "gateway_offline_setup",
    "cannot_reach_owner",
    "boot_hint_key",
    "boot_hint_plain",
    "attached_notice",
    "doctor_hosts",
    "doctor_attached",
    "doctor_lock_last",
    "promises_title",
    "promises_overdue",
    "promises_due_today",
    "promises_upcoming",
    "promises_recently_resolved",
    "promises_empty",
    "promises_no_linked_chat",
    "promises_footer",
    "due_overdue_word",
    "due_tomorrow_word",
    "due_days_left",
];

type LocaleMap = std::collections::BTreeMap<String, String>;

fn parse_locale(src: &str) -> Option<LocaleMap> {
    toml::from_str(src).ok()
}

/// Tiny emergency set used only if even the bundled English file fails
/// to parse: `mono_not_running` only, everything else empty.
fn emergency_strings() -> UiStrings {
    UiStrings {
        mono_not_running: "Mono is not running".to_owned(),
        connection_lost: String::new(),
        doctor_no_lock_holder: String::new(),
        gateway_offline_setup: String::new(),
        promises_title: String::new(),
        promises_overdue: String::new(),
        promises_due_today: String::new(),
        promises_upcoming: String::new(),
        promises_recently_resolved: String::new(),
        promises_empty: String::new(),
        promises_no_linked_chat: String::new(),
        promises_footer: String::new(),
        due_overdue_word: String::new(),
        due_tomorrow_word: String::new(),
        due_days_left_tpl: String::new(),
        cannot_reach_owner_tpl: String::new(),
        boot_hint_key_tpl: String::new(),
        boot_hint_plain: String::new(),
        attached_notice_tpl: String::new(),
        doctor_hosts_tpl: String::new(),
        doctor_attached_tpl: String::new(),
        doctor_lock_last_tpl: String::new(),
    }
}

/// Builds strings with per-key fallback: primary locale, then fallback
/// (English), then the emergency default for `mono_not_running`.
fn build_strings(primary: Option<&LocaleMap>, fallback: Option<&LocaleMap>) -> UiStrings {
    let get = |key: &str| {
        primary
            .and_then(|m| m.get(key))
            .or_else(|| fallback.and_then(|m| m.get(key)))
            .cloned()
            .unwrap_or_else(|| {
                if key == "mono_not_running" {
                    "Mono is not running".to_owned()
                } else {
                    String::new()
                }
            })
    };
    UiStrings {
        mono_not_running: get("mono_not_running"),
        connection_lost: get("connection_lost"),
        doctor_no_lock_holder: get("doctor_no_lock_holder"),
        gateway_offline_setup: get("gateway_offline_setup"),
        promises_title: get("promises_title"),
        promises_overdue: get("promises_overdue"),
        promises_due_today: get("promises_due_today"),
        promises_upcoming: get("promises_upcoming"),
        promises_recently_resolved: get("promises_recently_resolved"),
        promises_empty: get("promises_empty"),
        promises_no_linked_chat: get("promises_no_linked_chat"),
        promises_footer: get("promises_footer"),
        due_overdue_word: get("due_overdue_word"),
        due_tomorrow_word: get("due_tomorrow_word"),
        due_days_left_tpl: get("due_days_left"),
        cannot_reach_owner_tpl: get("cannot_reach_owner"),
        boot_hint_key_tpl: get("boot_hint_key"),
        boot_hint_plain: get("boot_hint_plain"),
        attached_notice_tpl: get("attached_notice"),
        doctor_hosts_tpl: get("doctor_hosts"),
        doctor_attached_tpl: get("doctor_attached"),
        doctor_lock_last_tpl: get("doctor_lock_last"),
    }
}

static STRINGS_EN: std::sync::OnceLock<UiStrings> = std::sync::OnceLock::new();
static STRINGS_ID: std::sync::OnceLock<UiStrings> = std::sync::OnceLock::new();

/// Catalog for `locale`, parsed once from the bundled TOML files.
/// A malformed selected-locale file falls back to English; a malformed
/// English file falls back to the emergency set. Never panics.
#[must_use]
pub fn strings(locale: UiLocale) -> &'static UiStrings {
    match locale {
        UiLocale::En => STRINGS_EN.get_or_init(|| {
            let en = parse_locale(EN_SRC);
            match &en {
                Some(map) => build_strings(Some(map), Some(map)),
                None => emergency_strings(),
            }
        }),
        UiLocale::Id => STRINGS_ID.get_or_init(|| {
            let id = parse_locale(ID_SRC);
            let en = parse_locale(EN_SRC);
            build_strings(id.as_ref(), en.as_ref())
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |k: &str| {
            owned
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.clone())
        }
    }

    #[test]
    fn resolve_explicit_and_auto_matrix() {
        assert_eq!(
            UiLocale::resolve(LanguageSetting::Id, lookup(&[("LANG", "en_US.UTF-8")])),
            UiLocale::Id
        );
        assert_eq!(
            UiLocale::resolve(LanguageSetting::En, lookup(&[("LANG", "id_ID.UTF-8")])),
            UiLocale::En
        );
        assert_eq!(
            UiLocale::resolve(LanguageSetting::Auto, lookup(&[("LANG", "id_ID.UTF-8")])),
            UiLocale::Id
        );
        assert_eq!(
            UiLocale::resolve(LanguageSetting::Auto, lookup(&[("LANG", "en_US.UTF-8")])),
            UiLocale::En
        );
        assert_eq!(
            UiLocale::resolve(LanguageSetting::Auto, lookup(&[])),
            UiLocale::En
        );
        // LC_ALL beats LANG; blank LC_ALL falls through to LC_MESSAGES.
        assert_eq!(
            UiLocale::resolve(
                LanguageSetting::Auto,
                lookup(&[("LC_ALL", "en_US"), ("LANG", "id_ID")])
            ),
            UiLocale::En
        );
        assert_eq!(
            UiLocale::resolve(
                LanguageSetting::Auto,
                lookup(&[
                    ("LC_ALL", "  "),
                    ("LC_MESSAGES", "id_ID@euro"),
                    ("LANG", "en_US")
                ])
            ),
            UiLocale::Id
        );
        // Subtag case/delimiter handling.
        assert_eq!(
            UiLocale::resolve(LanguageSetting::Auto, lookup(&[("LANG", "ID-ID")])),
            UiLocale::Id
        );
        assert_eq!(
            UiLocale::resolve(LanguageSetting::Auto, lookup(&[("LANG", "jv_ID")])),
            UiLocale::En,
            "non-id subtag falls back to English"
        );
    }

    #[test]
    fn catalogs_are_complete_and_placeholder_free_after_render() {
        for locale in [UiLocale::En, UiLocale::Id] {
            let s = strings(locale);
            assert!(!s.mono_not_running.is_empty());
            assert!(!s.connection_lost.is_empty());
            assert!(!s.doctor_no_lock_holder.is_empty());
            assert!(!s.gateway_offline_setup.is_empty());
            for rendered in [
                s.cannot_reach_owner("/data/g.sock", "refused"),
                s.boot_hint(Some("model.provider")),
                s.boot_hint(None),
                s.attached_notice("pid 7"),
                s.doctor_hosts(7),
                s.doctor_attached(7),
                s.doctor_lock_last(7, "attached"),
            ] {
                assert!(
                    !rendered.contains('{'),
                    "unrendered placeholder: {rendered}"
                );
                assert!(!rendered.is_empty());
            }
        }
        let en = strings(UiLocale::En);
        assert_eq!(
            en.cannot_reach_owner("/x", "boom"),
            "cannot reach Mono at '/x': boom"
        );
        assert_eq!(
            en.boot_hint(Some("model.provider")),
            "Fix 'model.provider' in /settings, then /retry (Ctrl+R) to activate Mono."
        );
        let id = strings(UiLocale::Id);
        assert_eq!(id.mono_not_running, "Mono tidak berjalan");
        assert_eq!(id.doctor_hosts(42), "layar ini menjalankan Mono (pid 42)");
    }

    #[test]
    fn bundled_files_parse_and_key_parity() {
        let en = parse_locale(EN_SRC).expect("en.toml parses");
        let id = parse_locale(ID_SRC).expect("id.toml parses");
        let en_keys: Vec<&str> = en.keys().map(String::as_str).collect();
        let id_keys: Vec<&str> = id.keys().map(String::as_str).collect();
        assert_eq!(en_keys, id_keys, "locale key parity");
        for key in REQUIRED_KEYS {
            assert!(en.contains_key(key), "en.toml missing {key}");
            assert!(id.contains_key(key), "id.toml missing {key}");
        }
    }

    #[test]
    fn locale_values_never_name_gateway_or_runtime() {
        for src in [EN_SRC, ID_SRC] {
            let map = parse_locale(src).expect("bundled locale parses");
            let all = map
                .values()
                .cloned()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            assert!(!all.contains("gateway"), "values must say Mono: {all}");
            assert!(!all.contains("runtime"), "values must say Mono: {all}");
        }
        for locale in [UiLocale::En, UiLocale::Id] {
            let s = strings(locale);
            let rendered = [
                s.cannot_reach_owner("/x", "boom"),
                s.boot_hint(Some("model.provider")),
                s.attached_notice("pid 7"),
                s.doctor_hosts(7),
            ]
            .join(" ")
            .to_lowercase();
            assert!(!rendered.contains("gateway"), "{rendered}");
            assert!(!rendered.contains("runtime"), "{rendered}");
        }
    }

    #[test]
    fn per_key_fallback_and_emergency_set() {
        let en: LocaleMap = [
            ("mono_not_running", "Mono is not running"),
            ("connection_lost", "connection to Mono lost"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let id_partial: LocaleMap = [("mono_not_running", "Mono tidak berjalan")]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let built = build_strings(Some(&id_partial), Some(&en));
        assert_eq!(built.mono_not_running, "Mono tidak berjalan");
        assert_eq!(
            built.connection_lost, "connection to Mono lost",
            "per-key English fallback"
        );
        let emergency = build_strings(None, None);
        assert_eq!(emergency.mono_not_running, "Mono is not running");
        assert!(emergency.connection_lost.is_empty());
        assert!(
            emergency.cannot_reach_owner("/x", "boom").contains("/x")
                || emergency.cannot_reach_owner_tpl.is_empty()
        );
    }
}
