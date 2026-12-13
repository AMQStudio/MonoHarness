//! UI locale: free-form language tags (`auto` follows the system
//! locale; any other tag, e.g. `zh`, is a locale file name) plus the
//! plain-"Mono" status-string and greeting catalogs. Strings live in
//! TOML locale files (`crates/tui/locales/<tag>.toml` bundled, optional
//! `<config_dir>/locales/<tag>.toml` user overrides); a new language is
//! a new file, not new code. Missing keys fall back to English.
//! User-facing text never names the subject "gateway" or "runtime".

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// UI language preference (`language` in `tui.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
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
    /// Any other locale tag (e.g. `zh`); strings fall back to English
    /// per key when no locale file provides them.
    Other(String),
}

/// Normalizes a locale tag: trimmed, lowercased, `_` -> `-`, encoding
/// and modifier suffixes (`.UTF-8`, `@euro`) dropped.
#[must_use]
pub fn normalize_tag(raw: &str) -> String {
    let lowered = raw.trim().to_ascii_lowercase();
    let cut = lowered.split(['.', '@']).next().unwrap_or("");
    cut.replace('_', "-").trim_matches('-').to_owned()
}

impl LanguageSetting {
    /// Parses a setting string (`auto`/`id`/`en`/any other tag).
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match normalize_tag(raw).as_str() {
            "" | "auto" => Self::Auto,
            "id" => Self::Id,
            "en" => Self::En,
            other => Self::Other(other.to_owned()),
        }
    }

    /// The setting as written in `tui.toml`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Auto => "auto",
            Self::Id => "id",
            Self::En => "en",
            Self::Other(tag) => tag,
        }
    }

    /// Display label.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Id => "Id",
            Self::En => "En",
            Self::Other(_) => "Custom",
        }
    }

    /// Cycles to the next setting (custom tags cycle back to Auto).
    #[must_use]
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Id,
            Self::Id => Self::En,
            Self::En | Self::Other(_) => Self::Auto,
        }
    }
}

impl Serialize for LanguageSetting {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for LanguageSetting {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(Self::parse(&raw))
    }
}

impl schemars::JsonSchema for LanguageSetting {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "LanguageSetting".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        String::json_schema(generator)
    }
}

/// Resolved UI locale: a normalized language tag (`id`, `en`, `zh-cn`).
/// Any tag is allowed; missing translations fall back to English per key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiLocale {
    tag: String,
}

impl Default for UiLocale {
    fn default() -> Self {
        Self::en()
    }
}

impl UiLocale {
    /// Indonesian.
    #[must_use]
    pub fn id() -> Self {
        Self {
            tag: "id".to_owned(),
        }
    }

    /// English (fallback).
    #[must_use]
    pub fn en() -> Self {
        Self {
            tag: "en".to_owned(),
        }
    }

    /// Locale from any raw tag (`id_ID.UTF-8` -> `id-id`); empty -> `en`.
    #[must_use]
    pub fn new(raw: &str) -> Self {
        let tag = normalize_tag(raw);
        Self {
            tag: if tag.is_empty() { "en".to_owned() } else { tag },
        }
    }

    /// The full normalized tag.
    #[must_use]
    pub fn tag(&self) -> &str {
        &self.tag
    }

    /// Base language subtag (`zh` for `zh-cn`).
    #[must_use]
    pub fn base(&self) -> &str {
        self.tag.split('-').next().unwrap_or("en")
    }

    /// True when the base language is Indonesian.
    #[must_use]
    pub fn is_id(&self) -> bool {
        self.base() == "id"
    }

    /// Lookup candidates low-to-high precedence after bundled files:
    /// base tag first, then the full tag (full overrides base).
    fn candidates(&self) -> Vec<String> {
        let base = self.base().to_owned();
        if base == self.tag {
            vec![base]
        } else {
            vec![base, self.tag.clone()]
        }
    }

    /// Resolves the locale for `setting` using `lookup` for environment
    /// variables (pure/testable). Explicit settings win; Auto checks
    /// LC_ALL, then LC_MESSAGES, then LANG (first non-blank wins) and
    /// keeps the full normalized tag.
    #[must_use]
    pub fn resolve(setting: &LanguageSetting, lookup: impl Fn(&str) -> Option<String>) -> Self {
        match setting {
            LanguageSetting::Id => Self::id(),
            LanguageSetting::En => Self::en(),
            LanguageSetting::Other(tag) => Self::new(tag),
            LanguageSetting::Auto => {
                for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
                    if let Some(value) = lookup(var) {
                        if value.trim().is_empty() {
                            continue;
                        }
                        return Self::new(&value);
                    }
                }
                Self::en()
            }
        }
    }

    /// Resolves from the process environment.
    #[must_use]
    pub fn resolve_from_env(setting: &LanguageSetting) -> Self {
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
    /// Sidebar `+ New Chat` label.
    pub sidebar_new_chat: String,
    /// Sidebar `+ New Bot` label.
    pub sidebar_new_bot: String,
    /// Sidebar `PLUGINS` heading.
    pub sidebar_plugins: String,
    /// Sidebar subheader for chats with pending attention/reminders.
    pub sidebar_needs_attention: String,
    /// Settings inherited-from-global badge.
    pub settings_inherited_from_global: String,
    /// Settings per-bot override badge.
    pub settings_override: String,
    due_days_left_tpl: String,
    update_available_banner_tpl: String,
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
    /// "Mono lock last taken by pid {pid} (link: {link})".
    #[must_use]
    pub fn doctor_lock_last(&self, pid: u32, link: &str) -> String {
        self.doctor_lock_last_tpl
            .replace("{pid}", &pid.to_string())
            .replace("{link}", link)
    }

    /// "↑ {version} available (mono update)".
    #[must_use]
    pub fn update_available_banner(&self, version: &str) -> String {
        self.update_available_banner_tpl
            .replace("{version}", version)
    }
}

const EN_SRC: &str = include_str!("../locales/en.toml");
const ID_SRC: &str = include_str!("../locales/id.toml");

/// Catalog keys every locale file must provide (parity-tested).
#[cfg(test)]
const REQUIRED_KEYS: [&str; 29] = [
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
    "sidebar_new_chat",
    "sidebar_new_bot",
    "sidebar_plugins",
    "sidebar_needs_attention",
    "settings_inherited_from_global",
    "settings_override",
    "update_available_banner",
];

type LocaleMap = std::collections::BTreeMap<String, String>;

fn parse_locale(src: &str) -> Option<LocaleMap> {
    toml::from_str(src).ok()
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
        sidebar_new_chat: get("sidebar_new_chat"),
        sidebar_new_bot: get("sidebar_new_bot"),
        sidebar_plugins: get("sidebar_plugins"),
        sidebar_needs_attention: get("sidebar_needs_attention"),
        settings_inherited_from_global: get("settings_inherited_from_global"),
        settings_override: get("settings_override"),
        due_days_left_tpl: get("due_days_left"),
        update_available_banner_tpl: get("update_available_banner"),
        cannot_reach_owner_tpl: get("cannot_reach_owner"),
        boot_hint_key_tpl: get("boot_hint_key"),
        boot_hint_plain: get("boot_hint_plain"),
        attached_notice_tpl: get("attached_notice"),
        doctor_hosts_tpl: get("doctor_hosts"),
        doctor_attached_tpl: get("doctor_attached"),
        doctor_lock_last_tpl: get("doctor_lock_last"),
    }
}

fn bundled_en() -> Option<&'static LocaleMap> {
    static MAP: LazyLock<Option<LocaleMap>> = LazyLock::new(|| parse_locale(EN_SRC));
    MAP.as_ref()
}

fn bundled_id() -> Option<&'static LocaleMap> {
    static MAP: LazyLock<Option<LocaleMap>> = LazyLock::new(|| parse_locale(ID_SRC));
    MAP.as_ref()
}

/// Merged locale map for `locale`: bundled English base, bundled
/// Indonesian overlay for `id` bases, then user override files
/// `<config_dir>/locales/<candidate>.toml` (base tag, then full tag).
/// Missing keys fall back to English by construction.
#[must_use]
pub fn resolved_map(locale: &UiLocale, config_dir: Option<&Path>) -> LocaleMap {
    let mut merged: LocaleMap = bundled_en().cloned().unwrap_or_default();
    if locale.base() == "id"
        && let Some(id) = bundled_id()
    {
        merged.extend(id.clone());
    }
    if let Some(dir) = config_dir {
        for cand in locale.candidates() {
            let path = dir.join("locales").join(format!("{cand}.toml"));
            if let Ok(src) = std::fs::read_to_string(&path)
                && let Some(map) = parse_locale(&src)
            {
                merged.extend(map);
            }
        }
    }
    merged
}

type StringsCacheKey = (String, String);
type StringsCache = BTreeMap<StringsCacheKey, Arc<UiStrings>>;

static STRINGS_CACHE: LazyLock<Mutex<StringsCache>> = LazyLock::new(|| Mutex::new(BTreeMap::new()));

/// Catalog for `locale`, built once per (tag, config_dir) from the
/// resolved map over the bundled English fallback. Never panics:
/// malformed files simply contribute no keys.
#[must_use]
pub fn strings(locale: &UiLocale, config_dir: Option<&Path>) -> Arc<UiStrings> {
    let key = (
        locale.tag.clone(),
        config_dir
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
    );
    if let Some(hit) = STRINGS_CACHE.lock().unwrap().get(&key) {
        return hit.clone();
    }
    let merged = resolved_map(locale, config_dir);
    let built = Arc::new(build_strings(Some(&merged), bundled_en()));
    STRINGS_CACHE.lock().unwrap().insert(key, built.clone());
    built
}

/// Greeting pool for `bucket_key` (`pagi`/`siang`/`sore`/`malam`) in
/// `locale`: contiguous `greeting_<bucket>_<i>` keys from the resolved
/// map (per-key English fallback included). Empty only when even the
/// bundled English file lacks the keys.
#[must_use]
pub fn greeting_pool(
    locale: &UiLocale,
    config_dir: Option<&Path>,
    bucket_key: &str,
) -> Vec<String> {
    let map = resolved_map(locale, config_dir);
    let mut pool = Vec::new();
    for i in 0..64 {
        match map.get(&format!("greeting_{bucket_key}_{i}")) {
            Some(v) => pool.push(v.clone()),
            None => break,
        }
    }
    pool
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
            UiLocale::resolve(&LanguageSetting::Id, lookup(&[("LANG", "en_US.UTF-8")])),
            UiLocale::new("id")
        );
        assert_eq!(
            UiLocale::resolve(&LanguageSetting::En, lookup(&[("LANG", "id_ID.UTF-8")])),
            UiLocale::new("en")
        );
        assert_eq!(
            UiLocale::resolve(&LanguageSetting::parse("ZH_tw"), lookup(&[])),
            UiLocale::new("zh-tw")
        );
        assert_eq!(
            UiLocale::resolve(&LanguageSetting::Auto, lookup(&[("LANG", "id_ID.UTF-8")])),
            UiLocale::new("id-id")
        );
        assert_eq!(
            UiLocale::resolve(&LanguageSetting::Auto, lookup(&[("LANG", "zh_CN.UTF-8")])),
            UiLocale::new("zh-cn")
        );
        assert_eq!(
            UiLocale::resolve(&LanguageSetting::Auto, lookup(&[])),
            UiLocale::en()
        );
        // LC_ALL beats LANG; blank LC_ALL falls through to LC_MESSAGES.
        assert_eq!(
            UiLocale::resolve(
                &LanguageSetting::Auto,
                lookup(&[("LC_ALL", "en_US"), ("LANG", "id_ID")])
            ),
            UiLocale::new("en-us")
        );
        assert_eq!(
            UiLocale::resolve(
                &LanguageSetting::Auto,
                lookup(&[
                    ("LC_ALL", "  "),
                    ("LC_MESSAGES", "id_ID@euro"),
                    ("LANG", "en_US")
                ])
            ),
            UiLocale::new("id-id")
        );
        // Subtag case/delimiter handling; unknown tags are preserved
        // (string lookup falls back to English per key).
        assert_eq!(
            UiLocale::resolve(&LanguageSetting::Auto, lookup(&[("LANG", "ID-ID")])),
            UiLocale::new("id-id")
        );
        assert_eq!(
            UiLocale::resolve(&LanguageSetting::Auto, lookup(&[("LANG", "jv_ID")])),
            UiLocale::new("jv-id")
        );
        assert_eq!(LanguageSetting::parse("zh").as_str(), "zh");
        assert_eq!(LanguageSetting::parse("auto"), LanguageSetting::Auto);
    }

    #[test]
    fn catalogs_are_complete_and_placeholder_free_after_render() {
        for locale in [UiLocale::en(), UiLocale::id()] {
            let s = strings(&locale, None);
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
        let en = strings(&UiLocale::en(), None);
        assert_eq!(
            en.cannot_reach_owner("/x", "boom"),
            "cannot reach Mono at '/x': boom"
        );
        assert_eq!(
            en.boot_hint(Some("model.provider")),
            "Fix 'model.provider' in /settings, then /retry (Ctrl+R) to activate Mono."
        );
        let id = strings(&UiLocale::id(), None);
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
        for locale in [UiLocale::en(), UiLocale::id()] {
            let s = strings(&locale, None);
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
