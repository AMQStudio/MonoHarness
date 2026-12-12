//! Gateway slash-command registry and RBAC-filtered `/help` execution (zero LLM calls).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use monoharness_protocol::{ActorId, BodyId, CapabilityDescriptor, CapabilityId, PlaceId};
use monoharness_valve::{RbacConfig, RoleTier};
use serde::{Deserialize, Serialize};

use crate::runtime::PromiseListItem;
use crate::sync_util::UnpoisonedMutexExt;

/// Specification for a built-in or plugin-declared slash command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSpec {
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub usage: Option<String>,
    #[serde(default = "default_command_permission")]
    pub permission: String,
    #[serde(default)]
    pub base_tier: Option<RoleTier>,
    #[serde(default)]
    pub owner_plugin: Option<BodyId>,
}

fn default_command_permission() -> String {
    String::new()
}

/// One structured action attached to a handled reply (opaque id).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandAction {
    /// Opaque pending-action id (never a raw command line).
    pub id: String,
    /// Button label for capable surfaces.
    pub label: String,
}

/// Structured result of a slash command: fallback text plus actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutput {
    /// Plain-text rendering for every surface.
    pub text: String,
    /// Structured actions (buttons where the surface supports them).
    #[serde(default)]
    pub actions: Vec<CommandAction>,
}

/// Data snapshot for data-backed commands (`/promises`, parity texts).
/// `promises: None` means unavailable on this surface.
#[derive(Debug, Clone, Default)]
pub struct SlashData {
    /// Active promises snapshot (scope filtering happens at render).
    pub promises: Option<Vec<PromiseListItem>>,
    /// Snapshot time (epoch ms) for due grouping and action TTLs.
    pub now_ms: u64,
    /// Pre-rendered `/status` text (admin path; percept path overrides).
    pub status_text: String,
    /// Pre-rendered `/doctor` text.
    pub doctor_text: String,
    /// Pre-rendered `/usage` text.
    pub usage_text: String,
    /// Pre-rendered `/plugins` text.
    pub plugins_text: String,
    /// Pre-rendered `/model` text.
    pub model_text: String,
}

/// Pending-action TTL (10 minutes).
pub const PENDING_ACTION_TTL_MS: u64 = 600_000;

/// Screen-only TUI commands: remotely they get one plain TUI line,
/// never silence and never "unknown".
const TUI_ONLY_COMMANDS: &[&str] = &[
    "exit",
    "quit",
    "q",
    "lab",
    "settings",
    "log",
    "approvals",
    "people",
    "policy",
    "activity",
    "events",
    "reload",
    "retry",
    "chats",
    "resume",
    "effort",
    "setup",
    "provider",
    "valve",
    "clear",
    "attach",
    "detach",
    "copy",
    "new",
    "rename",
    "delete",
    "as",
    "group",
    "dm",
    "brain",
];

#[derive(Debug, Clone)]
struct PendingAction {
    actor: ActorId,
    command: String,
    detail: String,
    created_ms: u64,
    consumed: bool,
}

#[derive(Debug, Default)]
struct PendingActions {
    map: BTreeMap<String, PendingAction>,
    next: u64,
}

/// Deterministic outcome of handling an inbound slash command in Gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandOutcome {
    Handled {
        reply_text: String,
        actions: Vec<CommandAction>,
    },
    Denied {
        reason: String,
    },
    ForwardToPlugin {
        body_id: BodyId,
        command: String,
        args: String,
    },
}

/// Gateway command registry indexing built-in commands and plugin commands from `discover._meta.commands`.
#[derive(Debug, Clone)]
pub struct CommandRegistry {
    commands: BTreeMap<String, CommandSpec>,
    pending: Arc<Mutex<PendingActions>>,
}

impl Default for CommandRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandRegistry {
    /// Creates a [`CommandRegistry`] pre-populated with built-in Gateway commands.
    #[must_use]
    pub fn new() -> Self {
        let mut reg = Self {
            commands: BTreeMap::new(),
            pending: Arc::new(Mutex::new(PendingActions::default())),
        };
        for spec in [
            CommandSpec {
                name: "help".to_owned(),
                summary: "List available commands and capabilities".to_owned(),
                usage: Some("/help".to_owned()),
                permission: "command.help".to_owned(),
                base_tier: Some(RoleTier::Guest),
                owner_plugin: None,
            },
            CommandSpec {
                name: "whoami".to_owned(),
                summary: "Show resolved actor identity and RBAC tier".to_owned(),
                usage: Some("/whoami".to_owned()),
                permission: "identity.whoami".to_owned(),
                base_tier: Some(RoleTier::Guest),
                owner_plugin: None,
            },
            CommandSpec {
                name: "link".to_owned(),
                summary: "Show how to link this account to a person".to_owned(),
                usage: Some("/link".to_owned()),
                permission: "command.link".to_owned(),
                base_tier: Some(RoleTier::Guest),
                owner_plugin: None,
            },
            CommandSpec {
                name: "roles".to_owned(),
                summary: "Inspect configured RBAC roles and caller bindings".to_owned(),
                usage: Some("/roles".to_owned()),
                permission: "roles.inspect".to_owned(),
                base_tier: Some(RoleTier::Admin),
                owner_plugin: None,
            },
            CommandSpec {
                name: "status".to_owned(),
                summary: "Show runtime status (RBAC-scoped)".to_owned(),
                usage: Some("/status".to_owned()),
                permission: "command.status".to_owned(),
                base_tier: Some(RoleTier::Guest),
                owner_plugin: None,
            },
            CommandSpec {
                name: "promises".to_owned(),
                summary: "List your promises (grouped, paginated)".to_owned(),
                usage: Some("/promises [page]".to_owned()),
                permission: "command.promises".to_owned(),
                base_tier: Some(RoleTier::Guest),
                owner_plugin: None,
            },
            CommandSpec {
                name: "doctor".to_owned(),
                summary: "Gateway-side doctor summary as text".to_owned(),
                usage: Some("/doctor".to_owned()),
                permission: "command.doctor".to_owned(),
                base_tier: Some(RoleTier::Admin),
                owner_plugin: None,
            },
            CommandSpec {
                name: "usage".to_owned(),
                summary: "Show today's usage and budget".to_owned(),
                usage: Some("/usage".to_owned()),
                permission: "command.usage".to_owned(),
                base_tier: Some(RoleTier::Guest),
                owner_plugin: None,
            },
            CommandSpec {
                name: "plugins".to_owned(),
                summary: "List configured/connected plugins".to_owned(),
                usage: Some("/plugins".to_owned()),
                permission: "command.plugins".to_owned(),
                base_tier: Some(RoleTier::Guest),
                owner_plugin: None,
            },
            CommandSpec {
                name: "model".to_owned(),
                summary: "Show the current provider and model".to_owned(),
                usage: Some("/model".to_owned()),
                permission: "command.model".to_owned(),
                base_tier: Some(RoleTier::Guest),
                owner_plugin: None,
            },
            CommandSpec {
                name: "context".to_owned(),
                summary: "Inspect last wake context budget and cache digest (owner only)"
                    .to_owned(),
                usage: Some("/context".to_owned()),
                permission: "command.context".to_owned(),
                base_tier: None,
                owner_plugin: None,
            },
        ] {
            reg.commands.insert(spec.name.clone(), spec);
        }
        reg
    }

    /// Registers plugin-declared commands (from `body/discover` `_meta.commands`) owned by `body_id`.
    ///
    /// Built-in commands cannot be overwritten by plugins.
    pub fn register_plugin_commands(&mut self, body_id: &BodyId, commands: Vec<CommandSpec>) {
        for mut spec in commands {
            let normalized = normalize_command_name(&spec.name);
            if normalized.is_empty() {
                continue;
            }
            if let Some(existing) = self.commands.get(&normalized)
                && existing.owner_plugin.is_none()
            {
                // Never allow plugins to shadow built-in Gateway commands.
                continue;
            }
            spec.name = normalized.clone();
            if spec.permission.trim().is_empty() {
                spec.permission = format!("command.{normalized}");
            }
            spec.owner_plugin = Some(body_id.clone());
            self.commands.insert(normalized, spec);
        }
    }

    /// Unregisters all commands owned by `body_id` (e.g. on body disconnect).
    pub fn unregister_plugin_commands(&mut self, body_id: &BodyId) {
        self.commands
            .retain(|_, spec| spec.owner_plugin.as_ref() != Some(body_id));
    }

    /// Looks up a registered command by name (with or without leading `/`).
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&CommandSpec> {
        let normalized = normalize_command_name(name);
        self.commands.get(&normalized)
    }

    /// Returns all registered commands in deterministic alphabetical order.
    #[must_use]
    pub fn all_commands(&self) -> Vec<&CommandSpec> {
        self.commands.values().collect()
    }

    /// Evaluates whether `actor` is permitted to see and run `spec` at `place` under `rbac`.
    #[must_use]
    pub fn is_command_permitted(
        &self,
        spec: &CommandSpec,
        actor: &ActorId,
        owner: &ActorId,
        place: Option<&PlaceId>,
        rbac: Option<&RbacConfig>,
    ) -> bool {
        match rbac {
            None => actor == owner || spec.base_tier.is_some(),
            Some(cfg) => {
                if cfg.permission_bases.contains_key(&spec.permission) {
                    cfg.is_permitted(actor, owner, place, &spec.permission)
                } else {
                    let mut effective = cfg.clone();
                    effective
                        .permission_bases
                        .insert(spec.permission.clone(), spec.base_tier);
                    effective.is_permitted(actor, owner, place, &spec.permission)
                }
            }
        }
    }

    /// Renders RBAC-filtered `/help` output listing only permitted commands and capabilities.
    #[must_use]
    pub fn render_help(
        &self,
        actor: &ActorId,
        owner: &ActorId,
        place: Option<&PlaceId>,
        rbac: Option<&RbacConfig>,
        capabilities: &[CapabilityId],
    ) -> String {
        let mut seen = BTreeSet::new();
        let permitted_caps: Vec<&str> = capabilities
            .iter()
            .filter(|cap| seen.insert(cap.as_str()))
            .filter(|cap| match rbac {
                None => true,
                Some(cfg) => cfg.is_permitted(actor, owner, place, cap.as_str()),
            })
            .map(CapabilityId::as_str)
            .collect();
        self.format_help(actor, owner, place, rbac, &permitted_caps)
    }

    /// Renders RBAC-filtered `/help` output from full [`CapabilityDescriptor`]s,
    /// deduplicating by capability id and excluding `identity_changing` capabilities for non-owners.
    #[must_use]
    pub fn render_help_descriptors(
        &self,
        actor: &ActorId,
        owner: &ActorId,
        place: Option<&PlaceId>,
        rbac: Option<&RbacConfig>,
        capabilities: &[CapabilityDescriptor],
    ) -> String {
        let mut merged: BTreeMap<&str, bool> = BTreeMap::new();
        for cap in capabilities {
            merged
                .entry(cap.id.as_str())
                .and_modify(|id_chg| *id_chg |= cap.flags.identity_changing)
                .or_insert(cap.flags.identity_changing);
        }
        let permitted_caps: Vec<&str> = merged
            .into_iter()
            .filter(|(id, id_chg)| {
                if *id_chg && actor != owner {
                    return false;
                }
                match rbac {
                    None => true,
                    Some(cfg) => cfg.is_permitted(actor, owner, place, id),
                }
            })
            .map(|(id, _)| id)
            .collect();
        self.format_help(actor, owner, place, rbac, &permitted_caps)
    }

    fn format_help(
        &self,
        actor: &ActorId,
        owner: &ActorId,
        place: Option<&PlaceId>,
        rbac: Option<&RbacConfig>,
        permitted_caps: &[&str],
    ) -> String {
        let permitted_cmds: Vec<&CommandSpec> = self
            .commands
            .values()
            .filter(|spec| self.is_command_permitted(spec, actor, owner, place, rbac))
            .collect();

        let mut lines = Vec::new();
        lines.push("Available commands:".to_owned());
        for cmd in &permitted_cmds {
            let usage = cmd
                .usage
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .map_or_else(|| format!("/{}", cmd.name), ToOwned::to_owned);
            if cmd.summary.trim().is_empty() {
                lines.push(format!("  {usage}"));
            } else {
                lines.push(format!("  {usage} — {}", cmd.summary));
            }
        }

        if !permitted_caps.is_empty() {
            lines.push(String::new());
            lines.push(format!(
                "Permitted capabilities ({}): {}",
                permitted_caps.len(),
                permitted_caps.join(", ")
            ));
        }

        lines.join("\n")
    }

    /// Attempts to handle a slash command directly in Gateway without invoking any LLM.
    ///
    /// Returns `None` when `text` is not a slash command or does not match a registered command.
    #[must_use]
    pub fn try_handle_slash_command(
        &self,
        text: &str,
        actor: &ActorId,
        owner: &ActorId,
        place: Option<&PlaceId>,
        rbac: Option<&RbacConfig>,
        capabilities: &[CapabilityId],
    ) -> Option<CommandOutcome> {
        self.try_handle_slash_command_data(
            text,
            actor,
            owner,
            place,
            rbac,
            capabilities,
            &SlashData::default(),
        )
    }

    /// Data-backed variant: `/promises` and parity texts read `data`.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn try_handle_slash_command_data(
        &self,
        text: &str,
        actor: &ActorId,
        owner: &ActorId,
        place: Option<&PlaceId>,
        rbac: Option<&RbacConfig>,
        capabilities: &[CapabilityId],
        data: &SlashData,
    ) -> Option<CommandOutcome> {
        self.try_handle_slash_command_inner(text, actor, owner, place, rbac, data, || {
            self.render_help(actor, owner, place, rbac, capabilities)
        })
    }

    /// Descriptor-aware variant of [`Self::try_handle_slash_command`] that filters
    /// `identity_changing` capabilities from non-owner `/help` output.
    #[must_use]
    pub fn try_handle_slash_command_with_descriptors(
        &self,
        text: &str,
        actor: &ActorId,
        owner: &ActorId,
        place: Option<&PlaceId>,
        rbac: Option<&RbacConfig>,
        capabilities: &[CapabilityDescriptor],
    ) -> Option<CommandOutcome> {
        self.try_handle_slash_command_descriptors_data(
            text,
            actor,
            owner,
            place,
            rbac,
            capabilities,
            &SlashData::default(),
        )
    }

    /// Descriptor-aware data-backed variant.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn try_handle_slash_command_descriptors_data(
        &self,
        text: &str,
        actor: &ActorId,
        owner: &ActorId,
        place: Option<&PlaceId>,
        rbac: Option<&RbacConfig>,
        capabilities: &[CapabilityDescriptor],
        data: &SlashData,
    ) -> Option<CommandOutcome> {
        self.try_handle_slash_command_inner(text, actor, owner, place, rbac, data, || {
            self.render_help_descriptors(actor, owner, place, rbac, capabilities)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn try_handle_slash_command_inner(
        &self,
        text: &str,
        actor: &ActorId,
        owner: &ActorId,
        place: Option<&PlaceId>,
        rbac: Option<&RbacConfig>,
        data: &SlashData,
        render_help: impl FnOnce() -> String,
    ) -> Option<CommandOutcome> {
        let (cmd_name, args) = parse_slash_command(text)?;
        // Parity C: screen-only TUI commands never fall through silently.
        if cmd_name == "reset" && actor != owner {
            return Some(CommandOutcome::Denied {
                reason: "Refused: /reset is owner-only and runs in the Mono TUI.".to_owned(),
            });
        }
        if cmd_name == "reset" || TUI_ONLY_COMMANDS.contains(&cmd_name.as_str()) {
            return Some(CommandOutcome::Handled {
                reply_text: format!(
                    "This command lives in the Mono TUI — open Mono and run /{cmd_name} there."
                ),
                actions: Vec::new(),
            });
        }
        let spec = self.commands.get(&cmd_name)?;

        if !self.is_command_permitted(spec, actor, owner, place, rbac) {
            return Some(CommandOutcome::Denied {
                reason: format!("permission denied for '/{}'", spec.name),
            });
        }

        if let Some(body_id) = &spec.owner_plugin {
            return Some(CommandOutcome::ForwardToPlugin {
                body_id: body_id.clone(),
                command: spec.name.clone(),
                args,
            });
        }

        if spec.name == "promises" {
            return Some(self.promises_outcome(actor, owner, &args, data));
        }
        let reply_text = match spec.name.as_str() {
            "help" => render_help(),
            "whoami" => render_whoami(actor, owner, rbac),
            "roles" => render_roles(actor, owner, rbac),
            "status" => data_text(&data.status_text, "status unavailable"),
            "doctor" => data_text(&data.doctor_text, "doctor unavailable"),
            "usage" => data_text(&data.usage_text, "usage unavailable"),
            "plugins" => data_text(&data.plugins_text, "plugins unavailable"),
            "model" => data_text(&data.model_text, "model unavailable"),
            _ => format!("Executed /{}", spec.name),
        };

        Some(CommandOutcome::Handled {
            reply_text,
            actions: Vec::new(),
        })
    }

    /// Registers a pending structured action (opaque id, TTL-bound).
    pub fn register_action(
        &self,
        actor: &ActorId,
        command: &str,
        detail: &str,
        label: &str,
        now_ms: u64,
    ) -> CommandAction {
        let mut guard = self.pending.lock_unpoisoned("pending actions lock");
        guard.next += 1;
        let id = format!("act-{}", guard.next);
        guard.map.insert(
            id.clone(),
            PendingAction {
                actor: actor.clone(),
                command: command.to_owned(),
                detail: detail.to_owned(),
                created_ms: now_ms,
                consumed: false,
            },
        );
        CommandAction {
            id,
            label: label.to_owned(),
        }
    }

    /// Re-validates and executes a pending action callback. Fails closed:
    /// unknown/expired/consumed/foreign ids and RBAC denials never execute.
    #[must_use]
    pub fn handle_action(
        &self,
        action_id: &str,
        actor: &ActorId,
        owner: &ActorId,
        place: Option<&PlaceId>,
        rbac: Option<&RbacConfig>,
        data: &SlashData,
    ) -> CommandOutcome {
        let resolved = {
            let mut guard = self.pending.lock_unpoisoned("pending actions lock");
            let Some(entry) = guard.map.get_mut(action_id) else {
                return CommandOutcome::Denied {
                    reason: "unknown or expired action".to_owned(),
                };
            };
            if entry.consumed {
                return CommandOutcome::Denied {
                    reason: "action already used".to_owned(),
                };
            }
            if data.now_ms.saturating_sub(entry.created_ms) > PENDING_ACTION_TTL_MS {
                entry.consumed = true;
                return CommandOutcome::Denied {
                    reason: "action expired".to_owned(),
                };
            }
            if &entry.actor != actor {
                entry.consumed = true;
                return CommandOutcome::Denied {
                    reason: "action belongs to another actor".to_owned(),
                };
            }
            entry.consumed = true;
            (entry.command.clone(), entry.detail.clone())
        };
        let (command, detail) = resolved;
        if let Some(spec) = self.commands.get(&command)
            && !self.is_command_permitted(spec, actor, owner, place, rbac)
        {
            return CommandOutcome::Denied {
                reason: format!("permission denied for '/{command}'"),
            };
        }
        match command.as_str() {
            "promises" => self.promises_outcome(actor, owner, &detail, data),
            _ => CommandOutcome::Denied {
                reason: format!("unsupported action command '{command}'"),
            },
        }
    }

    fn promises_outcome(
        &self,
        actor: &ActorId,
        owner: &ActorId,
        args: &str,
        data: &SlashData,
    ) -> CommandOutcome {
        let Some(items) = &data.promises else {
            return CommandOutcome::Handled {
                reply_text: "Promises are unavailable on this surface.".to_owned(),
                actions: Vec::new(),
            };
        };
        let output = render_promises_page(items, actor, owner, data.now_ms, args);
        let mut actions = Vec::new();
        if output.prev_page.is_some() || output.next_page.is_some() {
            if let Some(prev) = output.prev_page {
                actions.push(self.register_action(
                    actor,
                    "promises",
                    &prev.to_string(),
                    "Prev",
                    data.now_ms,
                ));
            }
            if let Some(next) = output.next_page {
                actions.push(self.register_action(
                    actor,
                    "promises",
                    &next.to_string(),
                    "Next",
                    data.now_ms,
                ));
            }
        }
        CommandOutcome::Handled {
            reply_text: output.text,
            actions,
        }
    }
}

fn data_text(text: &str, fallback: &str) -> String {
    if text.trim().is_empty() {
        fallback.to_owned()
    } else {
        text.to_owned()
    }
}

struct PromisesPage {
    text: String,
    prev_page: Option<usize>,
    next_page: Option<usize>,
}

/// Renders one page of scope-filtered promises: owner sees all, other
/// actors only promises naming them. Groups: Overdue / Due today /
/// Upcoming; 20 rows per page.
fn render_promises_page(
    items: &[PromiseListItem],
    actor: &ActorId,
    owner: &ActorId,
    now_ms: u64,
    args: &str,
) -> PromisesPage {
    const PAGE_SIZE: usize = 20;
    const DAY_MS: u64 = 86_400_000;
    let is_owner = actor == owner;
    let mut visible: Vec<&PromiseListItem> = items
        .iter()
        .filter(|i| is_owner || i.people.iter().any(|p| p == actor.as_str()))
        .collect();
    visible.sort_by_key(|i| i.due_ms);
    let group_of = |i: &PromiseListItem| -> usize {
        if i.overdue {
            0
        } else if i.due_ms / DAY_MS == now_ms / DAY_MS {
            1
        } else {
            2
        }
    };
    visible.sort_by_key(|i| (group_of(i), i.due_ms));
    let total_pages = visible.len().div_ceil(PAGE_SIZE).max(1);
    let page: usize = args.trim().parse().unwrap_or(0).min(total_pages - 1);
    let start = page * PAGE_SIZE;
    let rows: Vec<&PromiseListItem> = visible
        .iter()
        .skip(start)
        .take(PAGE_SIZE)
        .copied()
        .collect();
    let headers = ["Overdue", "Due today", "Upcoming"];
    let mut lines = vec![format!("Promises (page {}/{}):", page + 1, total_pages)];
    let mut current_group: Option<usize> = None;
    for item in &rows {
        let g = group_of(item);
        if current_group != Some(g) {
            lines.push(headers[g].to_owned());
            current_group = Some(g);
        }
        let hh = (item.due_ms / 3_600_000) % 24;
        let mm = (item.due_ms / 60_000) % 60;
        lines.push(format!("- {} · due {:02}:{:02}", item.condition, hh, mm));
    }
    if rows.is_empty() {
        lines.push("No promises.".to_owned());
    }
    let remaining = visible.len().saturating_sub(start + rows.len());
    if remaining > 0 {
        lines.push(format!("…and {remaining} more — /promises {}", page + 1));
    }
    PromisesPage {
        text: lines.join("\n"),
        prev_page: (page > 0).then(|| page - 1),
        next_page: (page + 1 < total_pages).then_some(page + 1),
    }
}

fn normalize_command_name(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('/')
        .split('@')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

fn parse_slash_command(text: &str) -> Option<(String, String)> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix('/')?;
    if rest.is_empty() {
        return None;
    }
    let mut parts = rest.splitn(2, char::is_whitespace);
    let raw_cmd = parts.next()?.trim();
    if raw_cmd.is_empty() {
        return None;
    }
    let cmd_name = normalize_command_name(raw_cmd);
    if cmd_name.is_empty() {
        return None;
    }
    let args = parts.next().map(str::trim).unwrap_or("").to_owned();
    Some((cmd_name, args))
}

fn render_whoami(actor: &ActorId, owner: &ActorId, rbac: Option<&RbacConfig>) -> String {
    let is_owner = actor == owner;
    match rbac {
        None => format!(
            "actor: {}\nowner: {}",
            actor.as_str(),
            if is_owner { "yes" } else { "no" }
        ),
        Some(cfg) => {
            let tier = cfg.effective_tier(actor, owner);
            let roles: Vec<&str> = cfg
                .effective_roles(actor)
                .into_iter()
                .map(|r| r.name.as_str())
                .collect();
            let roles_str = if roles.is_empty() {
                "none".to_owned()
            } else {
                roles.join(", ")
            };
            format!(
                "actor: {}\nowner: {}\ntier: {}\nroles: {}",
                actor.as_str(),
                if is_owner { "yes" } else { "no" },
                tier.as_str(),
                roles_str
            )
        }
    }
}

fn render_roles(actor: &ActorId, owner: &ActorId, rbac: Option<&RbacConfig>) -> String {
    let Some(cfg) = rbac else {
        return "RBAC is not configured.".to_owned();
    };
    let mut lines = Vec::new();
    lines.push(format!(
        "Caller '{}' effective tier: {}",
        actor.as_str(),
        cfg.effective_tier(actor, owner).as_str()
    ));
    if let Some(fb) = &cfg.fallback_role {
        lines.push(format!("Fallback role: {fb}"));
    }
    if cfg.roles.is_empty() {
        lines.push("Configured roles: (none)".to_owned());
    } else {
        lines.push("Configured roles:".to_owned());
        for role in cfg.roles.values() {
            lines.push(format!("  - {} (base={})", role.name, role.base.as_str()));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(
        id: &str,
        due_ms: u64,
        overdue: bool,
        people: &[&str],
        condition: &str,
    ) -> PromiseListItem {
        PromiseListItem {
            id: id.to_owned(),
            due_ms,
            expiry_ms: due_ms + 3_600_000,
            overdue,
            due_woken: overdue,
            places: vec!["room-1".to_owned()],
            people: people.iter().map(|p| (*p).to_owned()).collect(),
            condition: condition.to_owned(),
        }
    }

    fn data(items: Vec<PromiseListItem>, now_ms: u64) -> SlashData {
        SlashData {
            promises: Some(items),
            now_ms,
            ..SlashData::default()
        }
    }

    const NOW: u64 = 1_728_036_000_000;

    #[test]
    fn promises_scope_filtering_owner_and_guest() {
        let reg = CommandRegistry::new();
        let owner = ActorId::new("per_owner");
        let guest = ActorId::new("guest-1");
        let items = vec![
            item("1", NOW - 1_000, true, &["per_owner"], "owner overdue"),
            item("2", NOW + 3_600_000, false, &["guest-1"], "guest today"),
            item("3", NOW + 90_000_000, false, &["someone-else"], "not yours"),
        ];
        let d = data(items, NOW);
        let out = reg
            .try_handle_slash_command_data("/promises", &owner, &owner, None, None, &[], &d)
            .expect("handled");
        let CommandOutcome::Handled { reply_text, .. } = out else {
            panic!("expected handled");
        };
        assert!(reply_text.contains("Overdue"), "{reply_text}");
        assert!(reply_text.contains("owner overdue"), "{reply_text}");
        assert!(
            reply_text.contains("not yours"),
            "owner sees all: {reply_text}"
        );

        let out = reg
            .try_handle_slash_command_data("/promises", &guest, &owner, None, None, &[], &d)
            .expect("handled");
        let CommandOutcome::Handled { reply_text, .. } = out else {
            panic!("expected handled");
        };
        assert!(reply_text.contains("guest today"), "{reply_text}");
        assert!(
            !reply_text.contains("owner overdue"),
            "guest must not leak: {reply_text}"
        );
        assert!(
            !reply_text.contains("not yours"),
            "guest must not leak: {reply_text}"
        );
    }

    #[test]
    fn promises_pagination_actions_round_trip_and_consume_once() {
        let reg = CommandRegistry::new();
        let owner = ActorId::new("per_owner");
        let items: Vec<PromiseListItem> = (0..25)
            .map(|i| {
                item(
                    &format!("p{i}"),
                    NOW + i * 60_000,
                    false,
                    &["per_owner"],
                    &format!("task-{i}"),
                )
            })
            .collect();
        let d = data(items, NOW);
        let out = reg
            .try_handle_slash_command_data("/promises", &owner, &owner, None, None, &[], &d)
            .expect("handled");
        let CommandOutcome::Handled {
            reply_text,
            actions,
        } = out
        else {
            panic!("expected handled");
        };
        assert!(reply_text.contains("task-0"), "{reply_text}");
        assert!(!reply_text.contains("task-20"), "page 1 only: {reply_text}");
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].label, "Next");

        let page2 = reg.handle_action(&actions[0].id, &owner, &owner, None, None, &d);
        let CommandOutcome::Handled {
            reply_text,
            actions,
        } = page2
        else {
            panic!("expected handled page 2");
        };
        assert!(reply_text.contains("task-24"), "{reply_text}");
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].label, "Prev");

        // Double-press of the consumed Next action is denied.
        let again_id = "act-1";
        let again = reg.handle_action(again_id, &owner, &owner, None, None, &d);
        assert!(
            matches!(again, CommandOutcome::Denied { .. }),
            "second press must be denied: {again:?}"
        );
    }

    #[test]
    fn action_callback_foreign_and_expired_denied() {
        let reg = CommandRegistry::new();
        let owner = ActorId::new("per_owner");
        let guest = ActorId::new("guest-1");
        let d = data(vec![], NOW);
        let foreign = reg.register_action(&owner, "promises", "0", "Next", NOW);
        let denied = reg.handle_action(&foreign.id, &guest, &owner, None, None, &d);
        assert!(
            matches!(&denied, CommandOutcome::Denied { reason } if reason.contains("another actor")),
            "{denied:?}"
        );
        let stale = reg.register_action(&owner, "promises", "0", "Next", NOW);
        let mut later = d.clone();
        later.now_ms = NOW + PENDING_ACTION_TTL_MS + 1;
        let denied = reg.handle_action(&stale.id, &owner, &owner, None, None, &later);
        assert!(
            matches!(&denied, CommandOutcome::Denied { reason } if reason.contains("expired")),
            "{denied:?}"
        );
        let unknown = reg.handle_action("act-9999", &owner, &owner, None, None, &d);
        assert!(matches!(unknown, CommandOutcome::Denied { .. }));
    }

    #[test]
    fn tui_only_fallback_and_reset_deny() {
        let reg = CommandRegistry::new();
        let owner = ActorId::new("per_owner");
        let guest = ActorId::new("guest-1");
        let out = reg
            .try_handle_slash_command("/settings", &guest, &owner, None, None, &[])
            .expect("handled");
        let CommandOutcome::Handled { reply_text, .. } = out else {
            panic!("expected handled");
        };
        assert!(reply_text.contains("Mono TUI"), "{reply_text}");

        let denied = reg
            .try_handle_slash_command("/reset", &guest, &owner, None, None, &[])
            .expect("denied outcome");
        assert!(
            matches!(&denied, CommandOutcome::Denied { reason } if reason.contains("Refused")),
            "{denied:?}"
        );
        let out = reg
            .try_handle_slash_command("/reset", &owner, &owner, None, None, &[])
            .expect("handled");
        assert!(matches!(out, CommandOutcome::Handled { .. }));
    }

    #[test]
    fn parity_texts_come_from_data() {
        let reg = CommandRegistry::new();
        let owner = ActorId::new("per_owner");
        let d = SlashData {
            doctor_text: "doctor-text".to_owned(),
            usage_text: "usage-text".to_owned(),
            plugins_text: "plugins-text".to_owned(),
            model_text: "model-text".to_owned(),
            status_text: "status-text".to_owned(),
            ..SlashData::default()
        };
        for (cmd, expect) in [
            ("/doctor", "doctor-text"),
            ("/usage", "usage-text"),
            ("/plugins", "plugins-text"),
            ("/model", "model-text"),
            ("/status", "status-text"),
        ] {
            let out = reg
                .try_handle_slash_command_data(cmd, &owner, &owner, None, None, &[], &d)
                .expect("handled");
            let CommandOutcome::Handled { reply_text, .. } = out else {
                panic!("expected handled for {cmd}");
            };
            assert_eq!(reply_text, expect, "{cmd}");
        }
    }
}
