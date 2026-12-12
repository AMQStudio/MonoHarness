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

/// User-facing status strings for one locale. Both locales are
/// compile-complete: a missing field or helper breaks the build.
#[derive(Debug)]
pub struct UiStrings {
    /// "Mono is not running" / "Mono tidak berjalan".
    pub mono_not_running: &'static str,
    /// "connection to Mono lost" / "koneksi ke Mono terputus".
    pub connection_lost: &'static str,
    /// "no Mono lock holder recorded" / ID equivalent.
    pub doctor_no_lock_holder: &'static str,
    /// "Mono offline — configure a provider in Setup Wizard" / ID equivalent.
    pub gateway_offline_setup: &'static str,
    cannot_reach_owner_tpl: &'static str,
    boot_hint_key_tpl: &'static str,
    boot_hint_plain: &'static str,
    attached_notice_tpl: &'static str,
    doctor_hosts_tpl: &'static str,
    doctor_attached_tpl: &'static str,
    doctor_lock_last_tpl: &'static str,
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
            None => self.boot_hint_plain.to_owned(),
        }
    }

    /// "Connected to the running Mono (hosted by {who})…".
    #[must_use]
    pub fn attached_notice(&self, who: &str) -> String {
        self.attached_notice_tpl.replace("{who}", who)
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

/// English catalog.
pub const STRINGS_EN: UiStrings = UiStrings {
    mono_not_running: "Mono is not running",
    connection_lost: "connection to Mono lost",
    doctor_no_lock_holder: "no Mono lock holder recorded",
    gateway_offline_setup: "Mono offline — configure a provider in Setup Wizard",
    cannot_reach_owner_tpl: "cannot reach Mono at '{path}': {error}",
    boot_hint_key_tpl: "Fix '{key}' in /settings, then /retry (Ctrl+R) to activate Mono.",
    boot_hint_plain: "Fix the configuration in /settings, then /retry (Ctrl+R) to activate Mono.",
    attached_notice_tpl: "Connected to the running Mono (hosted by {who}). Closing this TUI leaves it running.",
    doctor_hosts_tpl: "this TUI hosts Mono (pid {pid})",
    doctor_attached_tpl: "attached to Mono hosted by pid {pid}",
    doctor_lock_last_tpl: "Mono lock last taken by pid {pid} (link: {link})",
};

/// Indonesian catalog.
pub const STRINGS_ID: UiStrings = UiStrings {
    mono_not_running: "Mono tidak berjalan",
    connection_lost: "koneksi ke Mono terputus",
    doctor_no_lock_holder: "tidak ada proses Mono lain yang tercatat",
    gateway_offline_setup: "Mono tidak aktif — atur provider di Setup Wizard",
    cannot_reach_owner_tpl: "tidak bisa terhubung ke Mono di '{path}': {error}",
    boot_hint_key_tpl: "Perbaiki '{key}' di /settings, lalu /retry (Ctrl+R) untuk mengaktifkan Mono.",
    boot_hint_plain: "Perbaiki konfigurasinya di /settings, lalu /retry (Ctrl+R) untuk mengaktifkan Mono.",
    attached_notice_tpl: "Terhubung ke Mono yang sedang berjalan (oleh {who}). Menutup layar ini tidak mematikannya.",
    doctor_hosts_tpl: "layar ini menjalankan Mono (pid {pid})",
    doctor_attached_tpl: "terhubung ke Mono yang dijalankan pid {pid}",
    doctor_lock_last_tpl: "kunci Mono terakhir dipegang pid {pid} (link: {link})",
};

/// Catalog for `locale`.
#[must_use]
pub const fn strings(locale: UiLocale) -> &'static UiStrings {
    match locale {
        UiLocale::Id => &STRINGS_ID,
        UiLocale::En => &STRINGS_EN,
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
    fn english_catalog_never_names_gateway_or_runtime() {
        let s = strings(UiLocale::En);
        let all = [
            s.mono_not_running,
            s.connection_lost,
            s.doctor_no_lock_holder,
            s.gateway_offline_setup,
            s.cannot_reach_owner_tpl,
            s.boot_hint_key_tpl,
            s.boot_hint_plain,
            s.attached_notice_tpl,
            s.doctor_hosts_tpl,
            s.doctor_attached_tpl,
            s.doctor_lock_last_tpl,
        ]
        .join(" ")
        .to_lowercase();
        assert!(!all.contains("gateway"), "catalog must say Mono: {all}");
        assert!(!all.contains("runtime"), "catalog must say Mono: {all}");
    }
}
