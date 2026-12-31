//! Slash commands sent from an adapter (`/help`, `/whoami`, `/link`): answered by the gateway
//! with zero model calls, filtered by the sender's permissions, for every admitted sender
//! including guests who may not wake the agent.

use std::collections::BTreeSet;

use monoharness_protocol::{ActorId, CapabilityDescriptor, CapabilityId, Percept, PlaceId};
use monoharness_valve::{RbacConfig, agent_converse_permitted};
use serde_json::Value;

use crate::commands::{CommandOutcome, CommandRegistry, SlashData};
use crate::config::PolicySections;

/// Facts the command handler needs, refreshed whenever `[[person]]`, RBAC or `[valve]` change.
#[derive(Debug, Clone, Default)]
pub struct CommandContext {
    pub owner: Option<ActorId>,
    pub rbac: Option<RbacConfig>,
    /// Actors of `[[person]]` entries (everyone else is a guest).
    pub registered: BTreeSet<ActorId>,
    pub answer_everyone: bool,
    pub soul_name: String,
    pub soul_language: String,
    pub soul_timezone: String,
}

/// Live runtime snapshot supplied for zero-LLM `/status` and `/context` replies.
#[derive(Debug, Clone, Default)]
pub struct CommandRuntimeSnapshot {
    /// Active promises snapshot (owner-task refreshed) for `/promises`.
    pub promises: Vec<crate::runtime::PromiseListItem>,
    /// Snapshot time (epoch ms).
    pub now_ms: u64,
    pub provider_id: String,
    pub model_id: String,
    pub model_context_window: Option<u64>,
    pub daily_tokens_used: u64,
    pub daily_token_limit: Option<u64>,
    pub connected_bodies: Vec<String>,
    pub last_wake: Option<crate::provider::LastWakeContextStats>,
}

impl CommandContext {
    /// Builds the context from a parsed configuration.
    #[must_use]
    pub fn from_config(cfg: PolicySections<'_>) -> Self {
        let owner = cfg
            .persons
            .iter()
            .find(|p| p.is_owner)
            .map_or_else(|| ActorId::new("per_owner"), |p| p.actor_id.clone());
        Self {
            owner: Some(owner),
            rbac: cfg.rbac.clone(),
            registered: cfg.persons.iter().map(|p| p.actor_id.clone()).collect(),
            answer_everyone: cfg.valve.answer_everyone,
            soul_name: cfg.soul.name.clone(),
            soul_language: cfg.soul.language.clone(),
            soul_timezone: cfg.soul.timezone.clone(),
        }
    }

    fn is_registered(&self, actor: &ActorId) -> bool {
        self.owner.as_ref() == Some(actor) || self.registered.contains(actor)
    }

    /// `true` when an unregistered body account claims an id the gateway reserves for the owner,
    /// a registered person (`per_*`) or an internal actor (`soul`, `core`). Such an account is a
    /// guest and must never be trusted under the id it claims.
    #[must_use]
    pub fn is_reserved_actor(&self, actor: &ActorId) -> bool {
        let id = actor.as_str();
        matches!(id, "owner" | "person" | "soul" | "core")
            || id.starts_with("per_")
            || self.is_registered(actor)
    }
}

/// The text of a percept payload: `{"text": ...}` JSON or plain UTF-8; `None` for media etc.
#[must_use]
pub fn percept_text(percept: &Percept) -> Option<String> {
    let bytes = percept.payload.as_bytes();
    match serde_json::from_slice::<Value>(bytes) {
        Ok(Value::Object(map)) => map.get("text").and_then(Value::as_str).map(str::to_owned),
        Ok(Value::String(s)) => Some(s),
        Ok(_) => None,
        Err(_) => String::from_utf8(bytes.to_vec()).ok(),
    }
}

fn command_name(text: &str) -> String {
    text.trim()
        .trim_start_matches('/')
        .split_whitespace()
        .next()
        .unwrap_or("")
        .split('@')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn whoami(
    ctx: &CommandContext,
    actor: &ActorId,
    display_actor: &ActorId,
    place: &PlaceId,
) -> String {
    let is_owner = ctx.owner.as_ref() == Some(actor);
    let registered = ctx.is_registered(actor);
    let role = if is_owner {
        "owner".to_owned()
    } else {
        let roles: Vec<String> = ctx
            .rbac
            .as_ref()
            .map(|r| {
                r.effective_roles(actor)
                    .into_iter()
                    .map(|d| d.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        if roles.is_empty() {
            if registered {
                "member".to_owned()
            } else {
                "guest".to_owned()
            }
        } else {
            roles.join(", ")
        }
    };
    let may = agent_converse_permitted(
        ctx.rbac.as_ref(),
        ctx.owner.as_ref(),
        actor,
        Some(place),
        registered,
        ctx.answer_everyone,
    );
    let use_agent_str = if may {
        "yes"
    } else if !registered && !ctx.answer_everyone {
        "no (guest access disabled)"
    } else {
        "no (agent.converse not granted)"
    };
    format!(
        "account: {}\nrole: {role}\nregistered: {}\nuse the agent: {use_agent_str}",
        display_actor.as_str(),
        if registered { "yes" } else { "no (guest)" },
    )
}

fn denied_text(ctx: &CommandContext) -> String {
    let lang = if ctx.soul_language.trim().is_empty() {
        crate::notices::DEFAULT_SOUL_LANGUAGE
    } else {
        ctx.soul_language.as_str()
    };
    if lang.trim().to_ascii_lowercase().starts_with("id") {
        "Perintah ini hanya bisa dipakai oleh pemilik atau peran yang diizinkan.".to_owned()
    } else {
        "This command can only be used by the owner or an allowed role.".to_owned()
    }
}

fn link_text(ctx: &CommandContext, actor: &ActorId) -> String {
    let lang = if ctx.soul_language.trim().is_empty() {
        crate::notices::DEFAULT_SOUL_LANGUAGE
    } else {
        ctx.soul_language.as_str()
    };
    let is_id = lang.trim().to_ascii_lowercase().starts_with("id");
    if ctx.is_registered(actor) {
        if is_id {
            "Akun ini sudah terdaftar. Kalau kamu pemilik Mono ini, buka aplikasinya dan bilang ke Mono untuk mengubah atau melepasnya."
                .to_owned()
        } else {
            "This account is already registered. If you are the owner of this Mono, open the app and tell Mono to change or unlink it."
                .to_owned()
        }
    } else if is_id {
        "Kalau kamu pemilik Mono ini, buka aplikasinya dan bilang ke Mono bahwa akun ini milikmu."
            .to_owned()
    } else {
        "If you are the owner of this Mono, open the app and tell Mono that this account is yours."
            .to_owned()
    }
}

fn status_text(
    ctx: &CommandContext,
    actor: &ActorId,
    runtime: Option<&CommandRuntimeSnapshot>,
) -> String {
    let is_owner = ctx.owner.as_ref() == Some(actor);
    let soul_name = if ctx.soul_name.trim().is_empty() {
        crate::config::DEFAULT_SOUL_NAME
    } else {
        ctx.soul_name.as_str()
    };
    let lang = if ctx.soul_language.trim().is_empty() {
        crate::notices::DEFAULT_SOUL_LANGUAGE
    } else {
        ctx.soul_language.as_str()
    };
    if is_owner {
        let rt = runtime.cloned().unwrap_or_default();
        crate::notices::render_owner_status(
            lang,
            soul_name,
            &rt.provider_id,
            &rt.model_id,
            rt.model_context_window,
            rt.daily_tokens_used,
            rt.daily_token_limit,
            &ctx.soul_timezone,
            &rt.connected_bodies,
        )
    } else {
        let registered = ctx.is_registered(actor);
        let role = ctx
            .rbac
            .as_ref()
            .and_then(|r| r.effective_roles(actor).first().map(|d| d.name.clone()))
            .unwrap_or_else(|| {
                if registered {
                    "member".to_owned()
                } else {
                    "guest".to_owned()
                }
            });
        crate::notices::render_non_owner_status(lang, soul_name, &role)
    }
}

fn usage_parity_text(runtime: Option<&CommandRuntimeSnapshot>) -> String {
    match runtime {
        Some(rt) if rt.daily_token_limit.is_some_and(|l| l > 0) => format!(
            "Usage today: {} / {} tokens",
            rt.daily_tokens_used,
            rt.daily_token_limit.unwrap_or(0)
        ),
        Some(_) => "Usage today: no daily token limit set.".to_owned(),
        None => "usage unavailable".to_owned(),
    }
}

fn model_text(runtime: Option<&CommandRuntimeSnapshot>) -> String {
    match runtime {
        Some(rt) if !rt.provider_id.is_empty() => {
            format!("Provider: {}\nModel: {}", rt.provider_id, rt.model_id)
        }
        _ => "No provider configured.".to_owned(),
    }
}

fn plugins_text(runtime: Option<&CommandRuntimeSnapshot>) -> String {
    match runtime {
        Some(rt) if !rt.connected_bodies.is_empty() => {
            format!(
                "Connected plugins/bodies: {}",
                rt.connected_bodies.join(", ")
            )
        }
        _ => "No plugins/bodies connected.".to_owned(),
    }
}

fn doctor_text(runtime: Option<&CommandRuntimeSnapshot>) -> String {
    match runtime {
        Some(rt) => format!(
            "Mono doctor (gateway): provider {} \u{00B7} model {} \u{00B7} bodies connected: {} \u{00B7} usage {} / {} tokens. Full checks: run /doctor in the Mono TUI.",
            if rt.provider_id.is_empty() {
                "none"
            } else {
                &rt.provider_id
            },
            if rt.model_id.is_empty() {
                "none"
            } else {
                &rt.model_id
            },
            rt.connected_bodies.len(),
            rt.daily_tokens_used,
            rt.daily_token_limit
                .map_or_else(|| "unlimited".to_owned(), |l| l.to_string()),
        ),
        None => "doctor unavailable".to_owned(),
    }
}

fn context_text(ctx: &CommandContext, runtime: Option<&CommandRuntimeSnapshot>) -> String {
    let lang = if ctx.soul_language.trim().is_empty() {
        crate::notices::DEFAULT_SOUL_LANGUAGE
    } else {
        ctx.soul_language.as_str()
    };
    let stats = runtime.and_then(|rt| rt.last_wake.as_ref());
    crate::notices::render_owner_context(lang, stats)
}

/// Handles `text` as a slash command from `percept.actor`. `Some(reply)` means the gateway
/// answers and the message never reaches the core; `None` leaves the message to the normal flow
/// (not a command, an unknown command or one a plugin owns).
#[must_use]
pub fn answer(
    registry: &CommandRegistry,
    ctx: &CommandContext,
    percept: &Percept,
    text: &str,
    capabilities: &[CapabilityId],
) -> Option<String> {
    if !text.trim_start().starts_with('/') {
        return None;
    }
    let owner = ctx
        .owner
        .clone()
        .unwrap_or_else(|| ActorId::new("per_owner"));
    let outcome = registry.try_handle_slash_command(
        text,
        &percept.actor,
        &owner,
        Some(&percept.place),
        ctx.rbac.as_ref(),
        capabilities,
    )?;
    format_outcome(ctx, percept, None, text, outcome, None)
}

/// Runtime-telemetry-aware variant powering zero-LLM `/status` and owner-only `/context`.
///
/// Permissions and roles are always evaluated against `percept.actor` (canonical actor id);
/// `display_actor` is used only for the `account:` line shown by `/whoami`.
#[must_use]
pub fn answer_with_runtime(
    registry: &CommandRegistry,
    ctx: &CommandContext,
    percept: &Percept,
    display_actor: Option<&ActorId>,
    text: &str,
    capabilities: &[CapabilityDescriptor],
    runtime: Option<&CommandRuntimeSnapshot>,
) -> Option<String> {
    if !text.trim_start().starts_with('/') {
        return None;
    }
    let owner = ctx
        .owner
        .clone()
        .unwrap_or_else(|| ActorId::new("per_owner"));
    let data = SlashData {
        promises: runtime.map(|r| r.promises.clone()),
        now_ms: runtime.map_or(0, |r| r.now_ms),
        ..SlashData::default()
    };
    let outcome = registry.try_handle_slash_command_descriptors_data(
        text,
        &percept.actor,
        &owner,
        Some(&percept.place),
        ctx.rbac.as_ref(),
        capabilities,
        &data,
    )?;
    format_outcome(ctx, percept, display_actor, text, outcome, runtime)
}

fn format_outcome(
    ctx: &CommandContext,
    percept: &Percept,
    display_actor: Option<&ActorId>,
    text: &str,
    outcome: CommandOutcome,
    runtime: Option<&CommandRuntimeSnapshot>,
) -> Option<String> {
    match outcome {
        CommandOutcome::Handled {
            reply_text,
            actions: _,
        } => Some(match command_name(text).as_str() {
            "whoami" => whoami(
                ctx,
                &percept.actor,
                display_actor.unwrap_or(&percept.actor),
                &percept.place,
            ),
            "link" => link_text(ctx, &percept.actor),
            "status" => status_text(ctx, &percept.actor, runtime),
            "context" => context_text(ctx, runtime),
            "doctor" => doctor_text(runtime),
            "usage" => usage_parity_text(runtime),
            "plugins" => plugins_text(runtime),
            "model" => model_text(runtime),
            _ => reply_text,
        }),
        CommandOutcome::Denied { .. } => Some(denied_text(ctx)),
        CommandOutcome::ForwardToPlugin { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_text_is_bilingual_and_omits_commands_or_missing_pages() {
        for lang in ["en", "id"] {
            let mut ctx = CommandContext {
                owner: Some(ActorId::new("per_owner")),
                soul_language: lang.to_owned(),
                ..Default::default()
            };
            for actor in [ActorId::new("guest_1"), ActorId::new("per_owner")] {
                let text = link_text(&ctx, &actor);
                assert!(!text.contains("/people"), "must not name /people: {text}");
                assert!(
                    !text.contains("monoharness link"),
                    "must not name CLI command: {text}"
                );
                assert!(
                    !text.contains('`'),
                    "must not include command backticks: {text}"
                );
                if lang == "id" {
                    assert!(text.contains("Mono"), "id text must mention Mono: {text}");
                    assert!(
                        text.contains("aplikasinya"),
                        "id text must mention aplikasinya: {text}"
                    );
                    assert!(
                        text.contains("Kalau kamu pemilik Mono ini"),
                        "id text must address potential customers: {text}"
                    );
                } else {
                    assert!(text.contains("Mono"), "en text must mention Mono: {text}");
                    assert!(text.contains("app"), "en text must mention app: {text}");
                    assert!(
                        text.contains("If you are the owner of this Mono"),
                        "en text must address potential customers: {text}"
                    );
                }
            }
            ctx.registered.insert(ActorId::new("per_helper"));
            let reg_text = link_text(&ctx, &ActorId::new("per_helper"));
            assert!(!reg_text.contains("/people"));
        }
    }
}
