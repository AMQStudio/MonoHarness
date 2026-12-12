# Design

## Seam (per coordinator spec part 1)
- `LanguageSetting::{Auto(default), Id, En}`, serde lowercase,
  JsonSchema, variant docs in MotionMode pattern.
- `UiLocale::{Id, En}`; `resolve(setting, lookup)`: explicit wins;
  Auto checks LC_ALL, LC_MESSAGES, LANG (first non-blank); subtag =
  lowercase token before `.`/`@`/`-`/`_`; `id` -> Id else En.
- `UiStrings` fields are `&'static str` templates; both locales must
  complete every field/helper for the code to compile.

## Catalog (exact strings from spec)
mono_not_running, connection_lost, doctor_no_lock_holder,
gateway_offline_setup, cannot_reach_owner(path,error),
boot_hint(key), attached_notice(who), doctor_hosts(pid),
doctor_attached(pid), doctor_lock_last(pid,link).

## Wiring decisions (part 2 not received; recorded)
- `UiLocale` resolved once in `TuiAppState::new` from prefs via
  `resolve_from_env`; stored `state.locale`; `state.strings()` helper.
  Changing the setting applies on restart (phase 1).
- Doctor: `DoctorInput` gains `strings: &'static UiStrings`.
- OwnerGone: toast + disabled reason use `connection_lost`; the
  timeline notice appends restart guidance to it.
- Client layer (client.rs cannot-reach) stays plain English Mono.

## Amendment 13b: external locale files
Catalog strings live in editable bundled TOML files
(`crates/tui/locales/en.toml`, `id.toml`, flat keys, placeholders
preserved literally), parsed once via `OnceLock` into owned
`UiStrings`. Fallback per key: selected locale -> English ->
emergency set (`mono_not_running` only); malformed files never panic.
User-local override files deferred (no existing path helper to reuse
trivially; bundled files are the phase-1 surface).
