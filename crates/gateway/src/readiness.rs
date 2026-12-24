//! Adapter readiness: can this plugin start at all?
//!
//! A plugin MAY provide a `status --json` subcommand printing
//! `{"ready": bool, "needs": [..], "detail": ".."}` where every `needs` item is `pairing` or
//! `secret:<ENV_NAME>`. Plugins without it are judged by the secrets their arguments name
//! (`--token-env NAME`, `--*-env=NAME`). The gateway stays platform-neutral: it only runs the
//! check and reads the result; it never learns what "pairing" means.

use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::config::{BodyTransportConfig, PluginConfig, PluginKind};
use crate::plugins::{PluginEnvContext, build_plugin_env};

/// How long a readiness check may run before the argument-based fallback is used.
pub const READINESS_TIMEOUT: Duration = Duration::from_secs(5);

/// A declarative setup step advertised by any self-describing plugin (`status --json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSetupStep {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// Step kind: `"secret_input"`, `"subprocess_stream"`, `"form"`, `"oauth_link"`, `"confirm"`.
    pub kind: String,
    /// Secret environment variable key (for `kind == "secret_input"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_env: Option<String>,
    /// Subcommand arguments passed to the plugin binary (for `kind == "subprocess_stream"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command_args: Vec<String>,
    /// Optional parameter schema collected before running the step (e.g. phone number, host IP).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params_schema: Option<serde_json::Value>,
}

impl PluginSetupStep {
    /// The first value that the step takes: what a person can give instead of scanning.
    #[must_use]
    pub fn asks(&self) -> Option<crate::interactions::InteractionField> {
        let properties = self.params_schema.as_ref()?["properties"].as_object()?;
        let (key, about) = properties.iter().next()?;
        let text = |name: &str| about[name].as_str().unwrap_or_default().to_owned();
        Some(crate::interactions::InteractionField {
            key: key.clone(),
            label: text("title"),
            description: text("description"),
            options: Vec::new(),
            default_value: None,
            required: false,
        })
    }
}

/// Result of a readiness check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Readiness {
    pub ready: bool,
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default)]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub setup_steps: Vec<PluginSetupStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_schema: Option<serde_json::Value>,
}

impl Readiness {
    pub(crate) fn ok() -> Self {
        Self {
            ready: true,
            needs: Vec::new(),
            detail: String::new(),
            setup_steps: Vec::new(),
            config_schema: None,
        }
    }

    /// Human text of what is missing: `needs pairing`, `needs NAME`.
    #[must_use]
    pub fn reason(&self) -> String {
        describe_needs(&self.needs)
    }

    /// Returns plugin-declared `setup_steps`, or generically derives them from legacy `needs`
    /// (`secret:<ENV>` / `env:<ENV>` / `pairing`) with zero plugin-name hardcoding.
    #[must_use]
    pub fn effective_setup_steps(&self, plugin_id: &str) -> Vec<PluginSetupStep> {
        if !self.setup_steps.is_empty() {
            return self.setup_steps.clone();
        }
        let mut out = Vec::new();
        for need in &self.needs {
            if let Some(env_key) = need
                .strip_prefix("secret:")
                .or_else(|| need.strip_prefix("env:"))
            {
                out.push(PluginSetupStep {
                    id: format!("secret_{}", env_key.to_ascii_lowercase()),
                    title: format!("Configure {env_key} for {plugin_id}"),
                    description: format!(
                        "Enter secret '{env_key}' (stored masked in secrets.toml 0600)"
                    ),
                    kind: "secret_input".to_owned(),
                    secret_env: Some(env_key.to_owned()),
                    command_args: Vec::new(),
                    params_schema: None,
                });
            } else if need == "pairing" {
                out.push(PluginSetupStep {
                    id: "pair".to_owned(),
                    title: format!("Link device for {plugin_id}"),
                    description: format!("Complete interactive device linking for '{plugin_id}'"),
                    kind: "subprocess_stream".to_owned(),
                    secret_env: None,
                    command_args: vec!["pair".to_owned(), "--json".to_owned()],
                    params_schema: None,
                });
            }
        }
        out
    }
}

/// `needs pairing`, `needs NAME`, or both joined with `, `.
#[must_use]
pub fn describe_needs(needs: &[String]) -> String {
    let parts: Vec<String> = needs
        .iter()
        .map(|n| n.strip_prefix("secret:").unwrap_or(n).to_owned())
        .collect();
    if parts.is_empty() {
        "not ready".to_owned()
    } else {
        format!("needs {}", parts.join(", "))
    }
}

/// Environment variable names an adapter's arguments say it reads secrets from.
#[must_use]
pub fn env_names_from_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut iter = args.iter().peekable();
    while let Some(a) = iter.next() {
        if let Some((flag, value)) = a.split_once('=') {
            if flag.starts_with("--") && flag.ends_with("-env") && !value.is_empty() {
                out.push(value.to_owned());
            }
        } else if a.starts_with("--")
            && a.ends_with("-env")
            && let Some(v) = iter.peek()
            && !v.starts_with('-')
        {
            out.push((*v).clone());
        }
    }
    out
}

fn fallback(config: &PluginConfig, env_ctx: &PluginEnvContext) -> Readiness {
    let BodyTransportConfig::Stdio { args, .. } = &config.transport else {
        return Readiness::ok();
    };
    let provided = build_plugin_env(&config.id, env_ctx);
    let mut needs = Vec::new();
    for name in env_names_from_args(args) {
        let set = std::env::var(&name).is_ok_and(|v| !v.trim().is_empty())
            || provided
                .iter()
                .any(|(k, v)| *k == name && !v.trim().is_empty());
        if !set {
            needs.push(format!("secret:{name}"));
        }
    }
    Readiness {
        ready: needs.is_empty(),
        detail: String::new(),
        needs,
        setup_steps: Vec::new(),
        config_schema: None,
    }
}

/// Probes any stdio plugin (adapter or capability) for its self-described `status --json`
/// readiness, `setup_steps`, and optional `config_schema`, falling back cleanly when unsupported.
pub async fn probe_plugin_setup(config: &PluginConfig, env_ctx: &PluginEnvContext) -> Readiness {
    let BodyTransportConfig::Stdio { command, args } = &config.transport else {
        return Readiness::ok();
    };
    match run_status(config, command, args, env_ctx).await {
        Some(r) => r,
        None => fallback(config, env_ctx),
    }
}

/// Whether the plugin has what it needs to start. An adapter is asked with `status --json`; a
/// capability plugin starts when it is first used, so only what it declares is checked. Other
/// transports are considered ready.
pub async fn check_readiness(config: &PluginConfig, env_ctx: &PluginEnvContext) -> Readiness {
    let BodyTransportConfig::Stdio { command, args } = &config.transport else {
        return Readiness::ok();
    };
    let told = match config.kind {
        PluginKind::Adapter => run_status(config, command, args, env_ctx).await,
        PluginKind::Capability => None,
    };
    told.unwrap_or_else(|| fallback(config, env_ctx))
}

async fn run_status(
    config: &PluginConfig,
    command: &str,
    args: &[String],
    env_ctx: &PluginEnvContext,
) -> Option<Readiness> {
    let mut cmd = Command::new(command);
    cmd.arg("status")
        .arg("--json")
        .args(args)
        .envs(build_plugin_env(&config.id, env_ctx))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let run = async {
        let mut buf = Vec::new();
        stdout.read_to_end(&mut buf).await.ok()?;
        let status = child.wait().await.ok()?;
        Some((status.success(), buf))
    };
    let (success, buf) = tokio::time::timeout(READINESS_TIMEOUT, run).await.ok()??;
    if !success {
        return None;
    }
    let text = String::from_utf8_lossy(&buf);
    let line = text
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with('{'))?;
    serde_json::from_str::<Readiness>(line.trim()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn capability_plugin_with_missing_required_secret_is_not_ready() {
        let cfg = PluginConfig {
            id: "search-cap".to_owned(),
            display_name: None,
            kind: PluginKind::Capability,
            enabled: true,
            transport: BodyTransportConfig::Stdio {
                command: "/nonexistent/plugin-bin".to_owned(),
                args: vec!["--api-key-env".to_owned(), "MISSING_CAP_API_KEY".to_owned()],
            },
            dependencies: Vec::new(),
            optional_dependencies: Vec::new(),
            sandbox: false,
            managed: false,
            runtime_managed_lifecycle: false,
            builtin: false,
        };
        let env_ctx = PluginEnvContext::default();
        let res = check_readiness(&cfg, &env_ctx).await;
        assert!(
            !res.ready,
            "capability plugin missing required key must not be ready"
        );
        assert_eq!(res.needs, vec!["secret:MISSING_CAP_API_KEY".to_owned()]);
    }
}
