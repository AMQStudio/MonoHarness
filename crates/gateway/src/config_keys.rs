//! Hand-kept inventory of every key `monoharness.toml` can parse, used by the TUI settings
//! coverage test (`crates/tui/tests/settings_complete_tests.rs`): each key needs a settings
//! row, an editor, or a documented exclusion there.
//!
//! The list is checked against the parser in `config.rs` by [`tests::parser_keys_are_listed`],
//! which fails when a key is read by the parser but missing here. A segment in angle brackets
//! (`<id>`) stands for a user-chosen name.

/// Every dotted key of `monoharness.toml` (`[[person]]` and `[[bodies]]` entries use `person.*`
/// and `bodies.*`).
pub const CONFIG_KEYS: &[&str] = &[
    "version",
    "data_dir",
    "soul.name",
    "soul.language",
    "soul.timezone",
    "soul.seed",
    "soul.core_config",
    "soul.instructions",
    "runtime.hook_timeout_ms",
    "runtime.action_timeout_ms",
    "runtime.model_timeout_ms",
    "runtime.model_max_retries",
    "runtime.working_cue_ms",
    "runtime.progress_note_ms",
    "runtime.body_shutdown_grace_ms",
    "runtime.burst_debounce_ms",
    "runtime.burst_max_wait_ms",
    "model.provider",
    "providers.enabled",
    "providers.custom.<name>.base_url",
    "providers.custom.<name>.dialect",
    "providers.custom.<name>.keyless",
    "providers.custom.<name>.enabled",
    "providers.custom.<name>.managed",
    "providers.custom.<name>.display_name",
    "providers.custom.<name>.send_reasoning_body",
    "providers.custom.<name>.omit_output_limit_for_reasoning",
    "providers.custom.<name>.omit_response_format",
    "providers.custom.<name>.output_limit_param",
    "models.preferences.<id>.enabled_in_selector",
    "models.preferences.<id>.default_effort",
    "model.provider_options.base_url",
    "model.purposes.<purpose>.model",
    "model.purposes.<purpose>.provider",
    "model.prices.<id>.input_per_mtok",
    "model.prices.<id>.output_per_mtok",
    "model.model",
    "model.daily_token_budget",
    "model.max_output_tokens",
    "model.temperature",
    "model.reasoning_effort",
    "model.output_limit_param",
    "model.output_limits.reason",
    "model.output_limits.classify",
    "model.output_limits.consolidate",
    "model.extra_headers.<name>",
    "model.usage_paths.input_tokens",
    "model.usage_paths.output_tokens",
    "model.usage_paths.cached_tokens",
    "model.usage_paths.reasoning_tokens",
    "model.usage_paths.total_tokens",
    "model.usage_paths.cost",
    "model.fallback.targets",
    "model.fallback.failure_threshold",
    "model.fallback.cooldown_secs",
    "model.fallback.backoff_base_ms",
    "model.fallback.max_retries",
    "valve.mode",
    "valve.max_chain_wakes",
    "valve.guest_access",
    "valve.cedar_abac",
    "valve.line2_scope",
    "valve.taint_blocking",
    "valve.pending_approval",
    "valve.budget_guard",
    "valve.chain_brake",
    "valve.quiet_hours",
    "valve.quiet_hours_start",
    "valve.quiet_hours_end",
    "valve.proactive_cap",
    "embed.backend",
    "embed.model_ver",
    "embed.dim_d",
    "embed.timeout_ms",
    "embed.model_path",
    "embed.endpoint_url",
    "embed.program",
    "embed.args",
    "embed.remote_model",
    "identity.heuristic_merge_enabled",
    "identity.link_challenge_ttl_s",
    "identity.link_max_attempts",
    "identity.retroactive_merge",
    "identity.owner_escalation_guard",
    "web.dictation",
    "plugins.<id>.display_name",
    "plugins.<id>.enabled",
    "plugins.<id>.kind",
    "plugins.<id>.transport",
    "plugins.<id>.command",
    "plugins.<id>.args",
    "plugins.<id>.socket_path",
    "plugins.<id>.dependencies",
    "plugins.<id>.optional_dependencies",
    "plugins.<id>.sandbox",
    "plugins.<id>.managed",
    "plugins.<id>.runtime_managed_lifecycle",
    "bodies",
    "person.actor_id",
    "person.name",
    "person.id",
    "person.owner",
    "person.is_owner",
    "person.body_id",
    "person.account_id",
    "person.accounts",
    "person.roles",
    "roles.fallback",
    "roles.<name>.base",
    "roles.<name>.allow",
    "roles.<name>.deny",
    "roles.<name>.approval",
    "roles.<name>.label",
    "roles.<name>.context",
    "roles.<name>.settings.<key>",
    "places.<place>.allow",
    "places.<place>.deny",
    "permission_bases.<capability>",
];

/// Keys of `secrets.toml` (never in `monoharness.toml`).
pub const SECRET_KEYS: &[&str] = &[
    "embed_api_key",
    "attachment_master_key",
    "attestation_key",
    "env.<NAME>",
    "providers.<id>.api_key",
];

#[cfg(test)]
mod tests {
    use super::CONFIG_KEYS;
    use std::collections::BTreeSet;

    /// Leaf names the parser asks for: `get_opt_*(tbl, "leaf", ..)`, `get_required_*`, and
    /// `root.get("section")`.
    fn parser_leaves() -> BTreeSet<String> {
        let sources = [
            include_str!("config/mod.rs"),
            include_str!("config/model.rs"),
            include_str!("config/embed.rs"),
            include_str!("config/valve.rs"),
            include_str!("config/plugins.rs"),
            include_str!("config/people.rs"),
            include_str!("config/migrate.rs"),
        ];
        let src: String = sources
            .into_iter()
            .flat_map(|raw| {
                raw.split("#[cfg(test)]")
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .filter(|c| !c.is_whitespace())
            })
            .collect();
        let mut out = BTreeSet::new();
        for marker in ["get_opt_", "get_required_"] {
            for (at, _) in src.match_indices(marker) {
                let rest = &src[at + marker.len()..];
                let Some(open) = rest.find('(') else { continue };
                if rest[..open]
                    .chars()
                    .any(|c| !(c.is_ascii_alphanumeric() || c == '_'))
                {
                    continue;
                }
                let args = &rest[open + 1..];
                let Some(comma) = args.find(',') else {
                    continue;
                };
                let after = &args[comma + 1..];
                if let Some(lit) = after.strip_prefix('"')
                    && let Some(end) = lit.find('"')
                {
                    out.insert(lit[..end].to_owned());
                }
            }
        }
        for (at, _) in src.match_indices("root.get(\"") {
            let lit = &src[at + "root.get(\"".len()..];
            if let Some(end) = lit.find('"') {
                out.insert(lit[..end].to_owned());
            }
        }
        out
    }

    fn listed_leaves() -> BTreeSet<String> {
        CONFIG_KEYS
            .iter()
            .flat_map(|k| k.split('.'))
            .filter(|seg| !seg.starts_with('<'))
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn parser_keys_are_listed() {
        let listed = listed_leaves();
        let missing: Vec<String> = parser_leaves().difference(&listed).cloned().collect();
        assert!(
            missing.is_empty(),
            "keys read by config.rs but missing from CONFIG_KEYS (add them, then give the TUI a settings row): {missing:?}"
        );
    }

    #[test]
    fn config_schema_covers_all_parser_leaves_config_keys_and_secrets_without_leaks() {
        use super::SECRET_KEYS;
        use crate::config_schema::{SettingKind, config_schema};

        let schema = config_schema();

        // 1. Every parser leaf in `config/*.rs` must be represented in `schema.settings` or `schema.exclusions`.
        let schema_leaves: BTreeSet<String> = schema
            .settings
            .iter()
            .map(|s| s.key.as_str())
            .chain(schema.exclusions.iter().map(|e| e.key.as_str()))
            .flat_map(|k| k.split('.'))
            .filter(|seg| !seg.starts_with('<'))
            .map(str::to_owned)
            .collect();
        let missing_parser_leaves: Vec<String> = parser_leaves()
            .difference(&schema_leaves)
            .cloned()
            .collect();
        assert!(
            missing_parser_leaves.is_empty(),
            "keys parsed by config/*.rs missing from config_schema(): {missing_parser_leaves:?}"
        );

        // 2. Lockstep verification between CONFIG_KEYS / SECRET_KEYS and config_schema().
        let schema_keys: BTreeSet<&str> = schema
            .settings
            .iter()
            .map(|s| s.key.as_str())
            .chain(schema.exclusions.iter().map(|e| e.key.as_str()))
            .collect();

        for key in CONFIG_KEYS.iter().chain(SECRET_KEYS.iter()) {
            let expanded: Vec<String> = if key.contains("<purpose>") {
                ["reason", "classify", "consolidate"]
                    .iter()
                    .map(|p| key.replace("<purpose>", p))
                    .collect()
            } else {
                vec![(*key).to_owned()]
            };
            for candidate in expanded {
                assert!(
                    schema_keys.contains(candidate.as_str()),
                    "key '{candidate}' (from CONFIG_KEYS/SECRET_KEYS) missing from config_schema()"
                );
            }
        }

        // Reverse check: every key in config_schema() must trace back to CONFIG_KEYS or SECRET_KEYS.
        let flat_keys: BTreeSet<String> = CONFIG_KEYS
            .iter()
            .chain(SECRET_KEYS.iter())
            .flat_map(|k| {
                if k.contains("<purpose>") {
                    ["reason", "classify", "consolidate"]
                        .iter()
                        .map(|p| k.replace("<purpose>", p))
                        .collect::<Vec<_>>()
                } else {
                    vec![(*k).to_owned()]
                }
            })
            .collect();
        for key in &schema_keys {
            assert!(
                flat_keys.contains(*key),
                "schema key '{key}' is not listed in CONFIG_KEYS or SECRET_KEYS"
            );
        }

        // 3. Secret descriptors must NEVER carry plaintext default values.
        for desc in &schema.settings {
            if matches!(desc.kind, SettingKind::Secret { .. }) {
                assert!(
                    desc.default_value.is_none(),
                    "secret descriptor '{}' must never have a default_value",
                    desc.key
                );
            }
        }
    }

    #[test]
    fn scanner_finds_the_known_keys() {
        let leaves = parser_leaves();
        for k in [
            "seed",
            "hook_timeout_ms",
            "body_shutdown_grace_ms",
            "fallback",
            "permission_bases",
            "person",
        ] {
            assert!(leaves.contains(k), "scanner missed {k}: {leaves:?}");
        }
    }

    #[test]
    fn permission_bases_parse_tiers_and_owner_only() {
        use crate::config::parse_config_str;
        use std::path::Path;
        let cfg = parse_config_str(
            "version = 1\n[permission_bases]\n\"tool.shell\" = \"owner-only\"\n\"chat.speak\" = \"Member\"\n",
            Path::new("m.toml"),
            Path::new("s.toml"),
        )
        .expect("parses");
        let bases = cfg.rbac.expect("rbac").permission_bases;
        assert_eq!(bases["tool.shell"], None);
        assert_eq!(
            bases["chat.speak"],
            Some(monoharness_valve::rbac::RoleTier::Member)
        );
        let bad = parse_config_str(
            "version = 1\n[permission_bases]\n\"x\" = \"king\"\n",
            Path::new("m.toml"),
            Path::new("s.toml"),
        );
        assert!(bad.is_err());
    }

    #[test]
    fn valve_rule_toggles_parse_defaults_overrides_and_build_valve_config() {
        use crate::config::parse_config_str;
        use crate::{build_valve_config, build_valve_snapshot};
        use monoharness_protocol::{ActorId, Time};
        use std::path::Path;

        let default_cfg =
            parse_config_str("version = 1\n", Path::new("m.toml"), Path::new("s.toml"))
                .expect("default parses");
        assert!(default_cfg.valve.cedar_abac);
        assert!(default_cfg.valve.line2_scope);
        assert!(default_cfg.valve.taint_blocking);
        assert!(default_cfg.valve.pending_approval);
        assert!(default_cfg.valve.budget_guard);
        assert!(!default_cfg.valve.chain_brake);
        assert!(!default_cfg.valve.quiet_hours);
        assert!(default_cfg.valve.proactive_cap);

        let custom_cfg = parse_config_str(
            concat!(
                "version = 1\n",
                "[soul]\n",
                "timezone = \"Asia/Jakarta\"\n",
                "[valve]\n",
                "cedar_abac = false\n",
                "line2_scope = false\n",
                "taint_blocking = false\n",
                "pending_approval = false\n",
                "budget_guard = false\n",
                "chain_brake = true\n",
                "quiet_hours = true\n",
                "proactive_cap = false\n",
                "[[person]]\n",
                "actor_id = \"per_owner\"\n",
                "owner = true\n",
            ),
            Path::new("m.toml"),
            Path::new("s.toml"),
        )
        .expect("custom toggles parse");

        let vc = build_valve_config(&custom_cfg);
        assert!(!vc.cedar_enabled);
        assert!(!vc.line2_enabled);
        assert!(!vc.taint_blocking_enabled);
        assert!(!vc.pending_approval_enabled);
        assert!(!vc.budget_guard_enabled);
        assert!(vc.chain_brake_enabled);
        assert!(vc.quiet_hours_enabled);
        assert!(!vc.proactive_cap_enabled);

        let owner = ActorId::new("per_owner");
        let snap = build_valve_snapshot(&custom_cfg, &owner, Time::from_millis(1_000));
        assert_eq!(snap.owner_actor_id, Some(owner.clone()));
        assert_eq!(
            snap.recipient_timezones.get(&owner).map(String::as_str),
            Some("Asia/Jakarta")
        );

        let bad_type = parse_config_str(
            "version = 1\n[valve]\nquiet_hours = \"yes\"\n",
            Path::new("m.toml"),
            Path::new("s.toml"),
        );
        assert!(bad_type.is_err());
    }
}
