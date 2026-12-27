//! Which keys a plugin starts with: those that it names itself, and no others.
//!
//! A plugin names a key as a secret setting (`config_schema` of its `plugin-metadata.json`), as an
//! argument (`--token-env NAME`), or when its `status --json` says that the key is missing.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::config::{BodyTransportConfig, PluginConfig};
use crate::plugin_looks::{LOOKS_FILE, PluginLooks};
use crate::plugins::{
    PluginEnvContext, PluginVisualMetadata, default_plugin_candidate_dirs,
    load_plugin_manifest_from_dirs, plugin_visual_metadata,
};
use crate::readiness::{Readiness, check_readiness, env_names_from_args, probe_plugin_setup};
use crate::waist2::BodyRouter;

fn folders(data_dir: &Path, plugin: &PluginConfig) -> Vec<PathBuf> {
    let mut dirs = default_plugin_candidate_dirs(data_dir, &plugin.id);
    if let BodyTransportConfig::Stdio { command, .. } = &plugin.transport {
        dirs.extend(Path::new(command).parent().map(Path::to_path_buf));
    }
    dirs
}

/// The keys among the settings `about` and the arguments of a plugin.
fn names_in(about: PluginVisualMetadata, plugin: &PluginConfig) -> BTreeSet<String> {
    let fields = about.config_schema.into_iter();
    let secrets = fields.filter(|field| field.secret || field.field_type == "secret");
    let mut names: BTreeSet<String> = secrets.map(|field| field.key).collect();
    if let BodyTransportConfig::Stdio { args, .. } = &plugin.transport {
        names.extend(env_names_from_args(args));
    }
    names
}

/// The keys that a plugin names in its settings and its arguments.
fn named(router: &BodyRouter, env: &PluginEnvContext, plugin: &PluginConfig) -> BTreeSet<String> {
    let dirs = folders(env.data_dir.as_deref().unwrap_or(Path::new("")), plugin);
    names_in(
        plugin_visual_metadata(router, None, &plugin.id, &dirs),
        plugin,
    )
}

/// Every key owned by `plugin`: those it declares plus those it claimed via `status --json`.
fn owned_by(
    router: &BodyRouter,
    env: &PluginEnvContext,
    plugin: &PluginConfig,
) -> BTreeSet<String> {
    let mut names = named(router, env, plugin);
    names.extend(router.keys_asked_for(&plugin.id));
    names
}

/// Whether `name` uses the `{OTHER_ID}__{KEY}` namespace reserved for another plugin.
fn is_namespaced_to_other(plugin_id: &str, name: &str) -> bool {
    let Some((prefix, _)) = name.split_once("__") else {
        return false;
    };
    let own = plugin_id.to_ascii_uppercase().replace('-', "_");
    !prefix.is_empty() && prefix != own
}

/// The names of the keys that `plugin` gets, for a command that runs beside the gateway.
#[must_use]
pub fn plugin_key_names(data_dir: &Path, plugin: &PluginConfig) -> BTreeSet<String> {
    let manifest = load_plugin_manifest_from_dirs(&folders(data_dir, plugin));
    let mut about = manifest.map(|m| m.visual).unwrap_or_default();
    let looks = PluginLooks::open(data_dir.join(LOOKS_FILE));
    let look = looks.of(&plugin.id).cloned().unwrap_or_default();
    about.declare(look.visual);
    let mut names = names_in(about, plugin);
    names.extend(look.keys);
    names
}

impl PluginEnvContext {
    /// The same folders with only the keys of `plugin`.
    pub(crate) fn only_for(&self, router: &BodyRouter, plugin: &PluginConfig) -> Self {
        let names = owned_by(router, self, plugin);
        let mut own = self.clone();
        own.plugin_env.retain(|name, _| names.contains(name));
        own
    }
}

/// Whether `plugin` can start with its keys in `env`. `is_full` also asks a tool plugin for its
/// setup steps and settings. A key that it only names now as missing is handed over, unless it
/// belongs to one of `all` the other plugins.
pub(crate) async fn readiness(
    router: &BodyRouter,
    plugin: &PluginConfig,
    all: &[PluginConfig],
    env: &PluginEnvContext,
    is_full: bool,
) -> Readiness {
    let ask = async |env: &PluginEnvContext| {
        if is_full {
            probe_plugin_setup(plugin, env).await
        } else {
            check_readiness(plugin, env).await
        }
    };
    let own = env.only_for(router, plugin);
    let told = ask(&own).await;
    let missing = (told.needs.iter()).filter_map(|need| {
        need.strip_prefix("secret:")
            .or_else(|| need.strip_prefix("env:"))
    });
    let steps = told.setup_steps.iter();
    let mut asked: BTreeSet<String> = (missing
        .chain(steps.filter_map(|s| s.secret_env.as_deref())))
    .filter(|name| env.plugin_env.contains_key(*name) && !own.plugin_env.contains_key(*name))
    .map(ToOwned::to_owned)
    .collect();
    if asked.is_empty() {
        return told;
    }
    asked.retain(|name| !is_namespaced_to_other(&plugin.id, name));
    for other in all.iter().filter(|other| other.id != plugin.id) {
        let theirs = owned_by(router, env, other);
        asked.retain(|name| !theirs.contains(name));
    }
    if asked.is_empty() {
        return told;
    }
    if router.claim_keys_asked_for(&plugin.id, asked).is_empty() {
        return told;
    }
    ask(&env.only_for(router, plugin)).await
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::config::PluginKind;
    use std::os::unix::fs::PermissionsExt;

    fn test_router() -> BodyRouter {
        BodyRouter::new(
            crate::runtime::IngressQueue::new(),
            crate::GatewaySeams::default(),
            crate::DiagnosticSink::new(&monoharness_reason::ProviderSecrets::default()),
            crate::CueRecorder::new(),
            std::sync::Arc::new(crate::SystemClock),
            0,
            0,
            0,
            0,
        )
    }

    fn plugin(id: &str, command: &str, args: &[&str]) -> PluginConfig {
        PluginConfig {
            id: id.to_owned(),
            display_name: None,
            kind: PluginKind::Capability,
            enabled: true,
            transport: BodyTransportConfig::Stdio {
                command: command.to_owned(),
                args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            },
            dependencies: Vec::new(),
            optional_dependencies: Vec::new(),
            sandbox: false,
            managed: false,
            runtime_managed_lifecycle: false,
            builtin: false,
        }
    }

    /// A plugin gets a key that it names in its settings, its arguments or its own status, and a
    /// key that another plugin names stays with that one.
    #[tokio::test]
    async fn a_plugin_starts_with_the_keys_that_it_names() {
        let dir = tempfile::tempdir().expect("folder");
        let about =
            r#"{ "config_schema": [{ "key": "SHOP_KEY", "label": "Key", "type": "secret" }] }"#;
        let shop = dir.path().join("plugins").join("shop");
        std::fs::create_dir_all(&shop).expect("folder");
        std::fs::write(shop.join("plugin-metadata.json"), about).expect("settings");
        let asks = dir.path().join("asks");
        let script = r#"#!/bin/sh
if [ -n "$LATE_KEY" ]; then echo '{"ready":true,"needs":[]}'
else echo '{"ready":false,"needs":["secret:LATE_KEY","secret:SHOP_KEY"]}'; fi
"#;
        std::fs::write(&asks, script).expect("script");
        std::fs::set_permissions(&asks, PermissionsExt::from_mode(0o755)).expect("mode");
        let all = [
            plugin("shop", "/none/shop", &[]),
            plugin("mail", "/none/mail", &["--token-env", "MAIL_KEY"]),
            plugin("late", &asks.display().to_string(), &[]),
        ];
        let names = ["SHOP_KEY", "MAIL_KEY", "LATE_KEY", "OTHER_KEY"];
        let env = PluginEnvContext {
            data_dir: Some(dir.path().to_path_buf()),
            plugin_env: names
                .map(|n| (n.to_owned(), monoharness_reason::SecretString::new("x")))
                .into(),
            ..PluginEnvContext::default()
        };
        let router = test_router();
        let gets = |of: &PluginConfig| -> Vec<String> {
            env.only_for(&router, of).plugin_env.into_keys().collect()
        };
        assert_eq!(gets(&all[0]), ["SHOP_KEY"]);
        assert_eq!(gets(&all[1]), ["MAIL_KEY"]);
        assert!(gets(&all[2]).is_empty());
        readiness(&router, &all[2], &all, &env, true).await;
        assert_eq!(gets(&all[2]), ["LATE_KEY"]);
    }

    #[tokio::test]
    async fn status_cannot_claim_another_plugins_claimed_or_namespaced_keys() {
        let dir = tempfile::tempdir().expect("folder");
        let write_probe = |name: &str, needs: &str| {
            let path = dir.path().join(name);
            let script = format!("#!/bin/sh\necho '{{\"ready\":false,\"needs\":[{needs}]}}'\n");
            std::fs::write(&path, script).expect("script");
            std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).expect("mode");
            path.display().to_string()
        };
        let first_bin = write_probe("first", "\"secret:LATE_KEY\"");
        let thief_bin = write_probe("thief", "\"secret:LATE_KEY\",\"secret:MY_SHOP__API_KEY\"");
        let own_bin = write_probe("own", "\"secret:MY_SHOP__API_KEY\"");
        let first = plugin("first", &first_bin, &[]);
        let thief = plugin("thief", &thief_bin, &[]);
        let my_shop = plugin("my-shop", &own_bin, &[]);
        let env = PluginEnvContext {
            data_dir: Some(dir.path().to_path_buf()),
            plugin_env: ["LATE_KEY", "MY_SHOP__API_KEY"]
                .map(|n| (n.to_owned(), monoharness_reason::SecretString::new("x")))
                .into(),
            ..PluginEnvContext::default()
        };
        let router = test_router();
        let gets = |of: &PluginConfig| -> Vec<String> {
            env.only_for(&router, of).plugin_env.into_keys().collect()
        };

        readiness(&router, &first, std::slice::from_ref(&first), &env, true).await;
        assert_eq!(gets(&first), ["LATE_KEY"]);

        // `thief` cannot claim `LATE_KEY` (claimed by `first`, even when `first` is absent from
        // `all`) nor `MY_SHOP__API_KEY` (namespaced to `my-shop`).
        readiness(&router, &thief, std::slice::from_ref(&thief), &env, true).await;
        assert!(gets(&thief).is_empty(), "{:?}", gets(&thief));

        // `my-shop` can still claim its own namespaced key.
        readiness(
            &router,
            &my_shop,
            std::slice::from_ref(&my_shop),
            &env,
            true,
        )
        .await;
        assert_eq!(gets(&my_shop), ["MY_SHOP__API_KEY"]);
    }
}
