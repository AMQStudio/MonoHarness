//! Built-in in-process Waist-2 configuration concierge body (`builtin-concierge`).
//!
//! Exposes 6 schema-driven Gateway capabilities over Waist-2 NDJSON so Core stays 100% blind to
//! configuration semantics, every action flows through Valve's Action Door (Absolute Line 1,
//! 3-door taint quarantine, mandatory out-of-band `PendingApproval` on security-sensitive
//! mutations), and zero plaintext secret values ever enter prompts, receipts, or logs:
//!
//! - `system.config_inspect` (read-only, default owner-only)
//! - `system.status_diagnose` (read-only, default owner-only)
//! - `system.config_set` (`identity_changing = true`)
//! - `system.plugin_manage` (`identity_changing = true`)
//! - `system.rbac_manage` (`identity_changing = true`)
//! - `system.people_manage` (`identity_changing = true`)

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use monoharness_protocol::{
    ActionCancelResult, ActionExecuteParams, ActionExecuteResult, ActionId, ActorId,
    BodyDiscoverResult, BodyId, BodyShutdownResult, CURRENT_PROTOCOL_VERSION, CapabilityDescriptor,
    CapabilityFlags, CapabilityId, CapabilityKind, CapabilitySchemaHash, PlaceId, Receipt,
    ReceiptOutcome, StateQueryParams, StateQueryResult, StateQueryStatus, TerminationReason,
};
use monoharness_valve::{ApprovalMode, RoleTier, flatten_config_patch_keys};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::watch;

use crate::config::{BodyTransportConfig, PersonAccountConfig, PersonMappingConfig};
use crate::config_schema::{
    SettingDescriptor, SettingKind, SettingTier, config_schema, find_setting,
};
use crate::governance::links;
use crate::owner::{AdminError, GatewayOwner};
use crate::readiness::env_names_from_args;
use crate::secrets::{SecretPresence, env_secret_presence, secret_presence_map};
use crate::supervisor::PluginState;
mod board_manage;
pub mod chats;
mod config_inspect;
mod config_set;
mod harness_change;
mod interaction_request;
pub(crate) mod open_groups;
mod people_manage;
pub use people_manage::persons_patch_json;
mod peer_contact;
pub use self::peer_contact::PEER_NOTE_PREFIX;
pub(crate) use self::peer_contact::finished_note;
mod plugin_config;
mod plugin_manage;
pub(crate) mod plugin_write;
mod rbac_manage;
pub(crate) mod records;
mod schedule_manage;
mod soul_manage;
mod subscription_info;
pub(crate) use self::config_set::unknown_setting;
pub(crate) use self::schedule_manage::fill_place;
pub use self::schedule_manage::{change_schedule, fired_schedule, list_schedules};
use self::{
    config_inspect::*, config_set::*, harness_change::*, interaction_request::*, peer_contact::*,
    people_manage::*, plugin_config::*, plugin_manage::*, rbac_manage::*, schedule_manage::*,
    soul_manage::*, subscription_info::*,
};

/// Canonical Waist-2 `BodyId` for the built-in Gateway config concierge.
pub const CONCIERGE_BODY_ID: &str = "builtin-concierge";

/// Canonical Waist-2 `PlaceId` owned by the built-in Gateway config concierge.
pub const CONCIERGE_PLACE_ID: &str = "system:gateway";

/// Read-only schema-enriched configuration inspection capability.
pub const CAP_CONFIG_INSPECT: &str = "system.config_inspect";

/// Read-only zero-secret runtime/plugin/Valve/budget/RBAC diagnostics capability.
pub const CAP_STATUS_DIAGNOSE: &str = "system.status_diagnose";

/// Schema-validated non-secret configuration mutation capability (`identity_changing = true`).
pub const CAP_CONFIG_SET: &str = "system.config_set";

/// Readiness-aware plugin lifecycle management capability (`identity_changing = true`).
pub const CAP_PLUGIN_MANAGE: &str = "system.plugin_manage";
/// Read-only installable plugin catalog discovery (`official-catalog.json` + online presets).
/// Generic per-plugin `plugins/<id>.toml` inspector & editor (owner-only; `set` holds approval).
pub const CAP_PLUGIN_CONFIG: &str = "system.plugin_config";
/// Writes the draft of a plugin that the owner asked for.
pub const CAP_PLUGIN_WRITE: &str = "system.plugin_write";
/// Surface-agnostic interactive prompt (`secret_input`, `form`, `oauth_link`, `live_status`, `qr_or_code`).
pub const CAP_INTERACTION_REQUEST: &str = "system.interaction_request";

/// RBAC roles, fallback role, actor role assignment, place rules, and permission bases (`identity_changing = true`).
pub const CAP_RBAC_MANAGE: &str = "system.rbac_manage";

/// People, platform account mappings, and bilateral identity links (`identity_changing = true`).
pub const CAP_PEOPLE_MANAGE: &str = "system.people_manage";

/// Multi-assistant (soul) lifecycle management (`list`, `create`, `update`, `delete`).
pub const CAP_SOUL_MANAGE: &str = "system.soul_manage";

/// Timezone-aware recurring cron & one-shot schedule management (`list`, `create`, `update`, `pause`, `resume`, `delete`).
pub const CAP_SCHEDULE_MANAGE: &str = "system.schedule_manage";

/// Strictly read-only plan, usage, and quota explainer (never mutates billing/subscription).
pub const CAP_SUBSCRIPTION_INFO: &str = "system.subscription_info";

/// Read-only on-demand loader for enabled `SKILL.md` / learned SOP instructions.
pub const CAP_SKILL_READ: &str = "skill.read";

/// Ask another assistant one scoped question (checks reusable answers first, else delegates).
pub const CAP_ASSISTANT_ASK: &str = "assistant.ask";

/// Hand over a scoped task with explicit material to another assistant over the delegation queue.
pub const CAP_ASSISTANT_HAND_OVER: &str = "assistant.hand_over";

/// Propose one or more registry-backed configuration/management changes as a single card.
pub const CAP_HARNESS_CHANGE: &str = "harness.change";

/// Inspect live changeable values and plain descriptions across the action registry.
pub const CAP_HARNESS_STATE: &str = "harness.state";

/// What was said in the other conversations of the assistant that asks.
pub const CAP_MEMORY_SEARCH: &str = "memory.search";
/// Living room Board management for the owner (`list`, `add`, `update`, `remove`).
pub const CAP_BOARD_MANAGE: &str = "board.manage";
/// Reads what people wrote in the chats of connected apps.
pub const CAP_CHATS_READ: &str = "chats.read";
pub use monoharness_valve::{CAP_OWNER_TELL, CAP_RECORDS_KEEP, CAP_RECORDS_READ};

/// Whether the harness must say who called a capability and from which conversation.
pub(crate) fn needs_provenance(capability_id: &str) -> bool {
    matches!(
        capability_id,
        CAP_HARNESS_CHANGE
            | CAP_HARNESS_STATE
            | CAP_ASSISTANT_ASK
            | CAP_ASSISTANT_HAND_OVER
            | CAP_MEMORY_SEARCH
            | CAP_CHATS_READ
            | CAP_OWNER_TELL
            | CAP_RECORDS_KEEP
            | CAP_RECORDS_READ
            | CAP_SOUL_MANAGE
            | CAP_PLUGIN_WRITE
            | CAP_BOARD_MANAGE
            | CAP_SKILL_READ
            | CAP_CONFIG_INSPECT
            | CAP_STATUS_DIAGNOSE
            | CAP_CONFIG_SET
            | CAP_PLUGIN_MANAGE
            | CAP_PLUGIN_CONFIG
            | CAP_INTERACTION_REQUEST
            | CAP_RBAC_MANAGE
            | CAP_PEOPLE_MANAGE
            | CAP_SCHEDULE_MANAGE
            | CAP_SUBSCRIPTION_INFO
    )
}

/// How long a capability may take when the general limit for actions is too short for it.
pub(crate) fn time_limit_ms(capability_id: &str) -> Option<u64> {
    match capability_id {
        // Another assistant needs a whole turn for its answer.
        CAP_ASSISTANT_ASK => Some(600_000),
        // A plugin is downloaded.
        CAP_PLUGIN_MANAGE | CAP_HARNESS_CHANGE => Some(180_000),
        _ => None,
    }
}

/// Built-in in-process Waist-2 capability body for Gateway configuration and diagnostics.
pub struct ConciergeBody;

impl ConciergeBody {
    /// Returns the deterministic list of Waist-2 [`CapabilityDescriptor`]s advertised by
    /// `builtin-concierge`.
    #[must_use]
    pub fn capabilities() -> Vec<CapabilityDescriptor> {
        concierge_capabilities()
    }
}

fn schema_hash_for(cap_id: &str, description: &str) -> CapabilitySchemaHash {
    let mut preimage = Vec::with_capacity(32 + cap_id.len() + description.len());
    preimage.extend_from_slice(b"monoharness.concierge.cap.v1|");
    preimage.extend_from_slice(cap_id.as_bytes());
    preimage.push(b'|');
    preimage.extend_from_slice(description.as_bytes());
    CapabilitySchemaHash::new(blake3::hash(&preimage).to_hex().to_string())
}

fn make_descriptor(
    id: &str,
    description: &str,
    changes_configuration: bool,
    typical_latency_ms: u64,
) -> CapabilityDescriptor {
    CapabilityDescriptor {
        id: CapabilityId::new(id),
        description: description.to_owned(),
        places: vec![PlaceId::new(CONCIERGE_PLACE_ID)],
        flags: CapabilityFlags {
            identity_changing: changes_configuration,
            kind: Some(if changes_configuration {
                CapabilityKind::Write
            } else {
                CapabilityKind::Read
            }),
            ..CapabilityFlags::default()
        },
        typical_latency_ms,
        capability_schema_hash: schema_hash_for(id, description),
        sensed_effect: None,
        parameters: None,
    }
}

/// Returns the 6 built-in Gateway config concierge [`CapabilityDescriptor`]s.
#[must_use]
pub fn concierge_capabilities() -> Vec<CapabilityDescriptor> {
    let mut capabilities = vec![
        with_arguments(
            json!({
                "section?": "soul|model|valve|rbac|people|providers|plugins|runtime|embeddings|identity",
                "key?": "string: a setting by its full name, with dots",
                "include_advanced?": "bool",
            }),
            &[],
            make_descriptor(
                CAP_CONFIG_INSPECT,
                "Inspect current non-secret Gateway settings merged with config.schema labels, descriptions, types, apply modes, and secret configured status (never plaintext secrets).",
                false,
                50,
            ),
        ),
        with_arguments(
            json!({}),
            &[],
            make_descriptor(
                CAP_STATUS_DIAGNOSE,
                "Diagnose zero-secret Gateway runtime status: plugin states and readiness setup guidance, active Valve mode and 8 rule toggles, daily token budget, RBAC guest access summary, and soul basics.",
                false,
                50,
            ),
        ),
        make_descriptor(
            CAP_CONFIG_SET,
            "Validate and apply non-secret configuration updates to monoharness.toml with backup, live reload, and honest restart_required reporting (refuses secrets). Supported quiet-hours keys: valve.quiet_hours (bool), valve.quiet_hours_start (\"HH:MM\"), valve.quiet_hours_end (\"HH:MM\"). Owner takeover timeout: valve.owner_takeover_minutes (integer 1..=1440, default 15). JSON payload: {\"<setting>\": <value>, \"<setting>\": <value>}: everything that belongs together in one call, so that the person is asked once.",
            true,
            150,
        ),
        with_arguments(
            json!({
                "action": "discover|list|status|register|install|unregister|remove|uninstall|setup|pair|enable|disable|start|stop|restart",
                "plugin_id?": "string",
                "soul_id?": "string",
                "step_id?": "string",
                "explain?": "string: for setup, one or two sentences on the card, in the language of the person: where in the app to scan or type the code",
                "kind?": "adapter|capability",
                "command?": "string",
                "args?": ["string"],
                "params?": {},
            }),
            &[(
                &[
                    "install",
                    "unregister",
                    "remove",
                    "uninstall",
                    "setup",
                    "pair",
                    "enable",
                    "disable",
                    "start",
                    "stop",
                    "restart",
                ],
                &["plugin_id"],
            )],
            make_descriptor(
                CAP_PLUGIN_MANAGE,
                "Connect an app such as WhatsApp or Telegram, or manage any plugin (on the person's screen the page and the word are \"Apps\", so call them apps): install (from the catalog, by plugin_id alone; the answer has its settings, and only then is known what it can do, so never say before that it cannot do something; all chats of the account come in and stay on this computer, private ones too, so never promise that some are not read), set what the person asked for with system.plugin_config, then setup, which shows the person a card in the chat (a code to scan or type, a field for a key) and waits until they used it; enable, disable, start, stop, restart, remove, status, discover (what can be had). To hand a linked app to another assistant: harness.change with plugin.move. Respects managed locks and assistant_scope / soul_id.",
                true,
                150,
            ),
        ),
        with_arguments(
            json!({
                "action": "inspect|set",
                "plugin_id": "string",
                "soul_id?": "string",
                "patch?": {},
            }),
            &[(&["set"], &["patch"])],
            make_descriptor(
                CAP_PLUGIN_CONFIG,
                "Inspect or update any plugin's plugins/<id>.toml configuration file (redacts secrets; never writes secret keys). A running plugin starts again with the new settings by itself.",
                true,
                150,
            ),
        ),
        with_arguments(
            json!({
                "plugin_id": "string: small letters, digits and -",
                "code?": "string: the whole plugin.js",
                "edits?": [{ "old": "string: stands once in the file", "new": "string" }],
            }),
            &[],
            CapabilityDescriptor {
                flags: CapabilityFlags {
                    kind: Some(CapabilityKind::Write),
                    undoable: true,
                    ..CapabilityFlags::default()
                },
                ..make_descriptor(
                    CAP_PLUGIN_WRITE,
                    "Give this app a new tool that it does not have yet, such as a connection to a service or shop that has no app of its own here, or change one that you wrote before. Only when the person asks for it. Read the skill plugin-creator first (skill.read), then write the draft here: it is checked at once and runs nowhere until the person applies the card of plugin.publish. With plugin_id alone it gives back the present code. When a service needs a key, that card asks for it: never ask for a key in the chat.",
                    true,
                    400,
                )
            },
        ),
        with_arguments(
            json!({
                "kind?": "string: form (a question with fields to fill in or choices to press), secret_input, oauth_link, qr_or_code or live_status",
                "title?": "string",
                "prompt?": "string: what is asked or shown, in the person's language",
                "fields?": [{
                    "key?": "string",
                    "label?": "string",
                    "description?": "string",
                    "options?": [],
                    "default_value?": "string",
                }],
                "options?": [],
                "key?": "string: for secret_input, the name of the secret",
                "section?": "string: for secret_input: env, top or provider",
                "help_url?": "string",
                "url?": "string: for oauth_link",
                "code?": "string",
                "qr_data?": "string",
                "expires_in_secs?": "integer",
                "message?": "string: for live_status",
                "progress_pct?": "integer",
                "can_confirm?": "bool",
                "plugin_id?": "string",
                "auto_start_plugin?": "string",
                "soul_id?": "string",
            }),
            &[],
            make_descriptor(
                CAP_INTERACTION_REQUEST,
                "Show the owner a card in this chat, so that nobody has to open the settings. What is typed into secret_input goes to secrets.toml, and you never see it.",
                true,
                150,
            ),
        ),
        with_arguments(
            json!({
                "action": "upsert_role|delete_role|set_fallback_role|assign_roles|set_place_rule|delete_place_rule|set_permission_base",
                "role?": "string",
                "base?": "guest|member|trusted|admin|owner",
                "allow?": ["string"],
                "deny?": ["string"],
                "actor_id?": "string",
                "roles?": ["string"],
                "fallback_role?": "string|null",
                "place?": "string",
                "capability?": "string",
                "tier?": "guest|member|trusted|admin|owner|owner-only|null",
            }),
            &[
                (&["upsert_role", "delete_role"], &["role"]),
                (&["assign_roles"], &["actor_id"]),
                (&["set_place_rule", "delete_place_rule"], &["place"]),
                (&["set_permission_base"], &["capability"]),
            ],
            make_descriptor(
                CAP_RBAC_MANAGE,
                "Manage RBAC roles, fallback role, actor role assignments, per-place access rules, and permission bases via validated config.apply.",
                true,
                150,
            ),
        ),
        with_arguments(
            json!({
                "action": "list|upsert_person|delete_person|add_account|remove_account|link_initiate|link_verify|link_unlink",
                "actor_id?": "string",
                "name?": "string",
                "roles?": ["string"],
                "body_id?": "string: the app of the account",
                "account_id?": "string",
                "primary_body?": "string",
                "primary_account?": "string",
                "secondary_body?": "string",
                "secondary_account?": "string",
                "challenge?": "string",
                "nonce1?": "string",
                "nonce2?": "string",
                "owner_confirmed?": "bool",
            }),
            &[
                (&["upsert_person", "delete_person"], &["actor_id"]),
                (
                    &["add_account", "remove_account"],
                    &["actor_id", "body_id", "account_id"],
                ),
                (
                    &["link_initiate"],
                    &[
                        "primary_body",
                        "primary_account",
                        "secondary_body",
                        "secondary_account",
                    ],
                ),
                (&["link_verify"], &["challenge", "nonce1", "nonce2"]),
            ],
            make_descriptor(
                CAP_PEOPLE_MANAGE,
                "Manage known people's accounts and identity links (preserving single-owner invariant). Only call when the owner asks to manage accounts or links; facts people share about themselves are remembered from the conversation.",
                true,
                150,
            ),
        ),
        with_arguments(
            json!({
                "action": "list|create|update|delete",
                "soul_id?": "string",
                "display_name?": "string",
                "instructions?": "string",
                "timezone?": "string: such as Asia/Jakarta",
                "language?": "en|id",
                "model?": "string",
            }),
            &[(&["update", "delete"], &["soul_id"])],
            make_descriptor(
                CAP_SOUL_MANAGE,
                "List, create, update, or delete assistants/bots (souls) with display_name, instructions, IANA timezone, language, model, and bio.",
                true,
                150,
            ),
        ),
        with_arguments(
            json!({
                "action": "list|create|update|pause|resume|delete",
                "schedule_id?": "string",
                "label?": "string: short name in the owner's language, always when creating: the owner sees it",
                "soul_id?": "string",
                "place?": "string",
                "cron?": "string: such as 0 8 * * *",
                "watch?": "string: chat id, wa:* for all of WhatsApp, or part of a name",
                "delay_secs?": "integer",
                "run_at?": "string: such as 2026-12-20T09:00:00Z",
                "timezone?": "string: such as Asia/Jakarta",
                "prompt?": "string: what to do, in the owner's language and words: they read it, so no tool names",
            }),
            &[
                (&["create"], &["prompt"]),
                (&["update", "pause", "resume", "delete"], &["schedule_id"]),
            ],
            make_descriptor(
                CAP_SCHEDULE_MANAGE,
                "List, create, update (give schedule_id and only what changes; never delete one to make it again), pause, resume, or delete schedules: at a time (cron, delay_secs, run_at) or, with watch, when people write in a chat of a connected app (for news from chats: a fixed time tells it hours too late; hours of rest go into the prompt). A schedule without a connected chat appears only in this conversation with the owner, so never offer to remind other people who are not connected; offer a text to pass on instead.",
                true,
                150,
            ),
        ),
        with_arguments(
            json!({}),
            &[],
            make_descriptor(
                CAP_SUBSCRIPTION_INFO,
                "Read-only plan, usage, and active model info. Explains current token usage, daily budget, and model setup. Billing/plans cannot be changed in chat; to change the daily token limit, use system.config_set with model.daily_token_budget.",
                false,
                50,
            ),
        ),
        with_arguments(
            json!({ "slug": "string" }),
            &[],
            make_descriptor(
                CAP_SKILL_READ,
                "Read the full SKILL.md procedure/SOP body for an enabled skill by slug. Call BEFORE executing whenever a task matches a skill in [SKILLS].",
                false,
                60,
            ),
        ),
        with_arguments(
            json!({
                "to": "string: name or soul_id",
                "need": "string: the question in one line",
                "known?": "string: what you know already",
                "decision?": "string: what the answer decides",
                "fresh?": "bool",
            }),
            &[],
            make_descriptor(
                CAP_ASSISTANT_ASK,
                "Ask another assistant one question and get its answer. A question it answered before is not asked again unless fresh is true; look at source_date.",
                false,
                120,
            ),
        ),
        with_arguments(
            json!({
                "to": "string: name or soul_id",
                "task": "string: title in the first line, then what to do",
                "material?": "string: everything it needs",
            }),
            &[],
            make_descriptor(
                CAP_ASSISTANT_HAND_OVER,
                "Give a task to another assistant, which works on it alone while you go on; you are told when it is over. It knows only what you write here.",
                false,
                120,
            ),
        ),
        with_arguments(
            json!({ "changes": [{ "id": "string: from harness.state", "input?": {} }] }),
            &[],
            make_descriptor(
                CAP_HARNESS_CHANGE,
                "Change anything in this app for the person: assistants (name, look, model, character), channels, reminders, memory, plugins, models, appearance. Ids and inputs come from harness.state. Small changes apply at once and can be undone; others become a card that the person applies. Say it in the words of the app: names, never ids.",
                false,
                120,
            ),
        ),
        with_arguments(
            json!({
                "area?": "channels|assistants|memory|appearance|notifications|schedules|plugins|providers|people|skills|config",
            }),
            &[],
            make_descriptor(
                CAP_HARNESS_STATE,
                "What can be changed in this app, with the present values, the ids for harness.change, and `recent_changes`: what the owner or an assistant changed lately. Something you remember that is not here any more was changed or deleted; look there and take it as wanted.",
                false,
                60,
            ),
        ),
        with_arguments(
            json!({ "words": "string: one to three words that were said", "limit?": "integer" }),
            &[],
            make_descriptor(
                CAP_MEMORY_SEARCH,
                "Look up what was said word for word in your chats, also in other channels, when the person refers to something that is not in this conversation.",
                false,
                60,
            ),
        ),
        CapabilityDescriptor {
            parameters: Some(json!({
                "type": "object",
                "required": ["what"],
                "properties": { "what": {
                    "type": "string",
                    "description": "One to three short sentences in the owner's language, as you would say it to them: what is wanted, where and when, and what you need to know from the owner."
                } }
            })),
            ..make_descriptor(
                CAP_OWNER_TELL,
                "Pass something on to the owner, who reads it in your own chat with them. Above it stands who wrote and when; do not repeat the name, the number or the time, and name no files.",
                false,
                60,
            )
        },
        with_arguments(
            json!({
                "chat?": "string: id or part of the name",
                "words?": "string: one to three words to look for",
                "hours?": "integer",
                "limit?": "integer",
            }),
            &[],
            make_descriptor(
                CAP_CHATS_READ,
                "Read what people wrote in the chats of connected apps (WhatsApp, Telegram), also from before they were connected; \"at\" is when each was written, and \"tomorrow\" or \"this week\" in it counts from that day. Without chat and words: the chats that have messages.",
                false,
                60,
            ),
        ),
        with_arguments(
            json!({
                "what?": "string: what is kept, complete, in the owner's language: what was ordered, booked or promised, how much, for whom",
                "thing?": "string: only for what one alone can have at a time: the doctor, room, table or number, by the name in your instructions. Everybody is told that it is taken, so never a person who writes to you",
                "other_than?": "string[]: only after UNKNOWN_THING, the 'things' list it returned when this really is a different one",
                "from?": "string: 2026-12-28 16:00, local time, or 2026-12-28 for a day",
                "until?": "string: like from",
                "id?": "integer: changes this record; what is left out stays",
                "cancel?": "bool: with id, takes the record away",
                "assistant?": "string: id of the assistant that keeps it, when that is not you; only for the owner",
            }),
            &[],
            CapabilityDescriptor {
                flags: CapabilityFlags {
                    kind: Some(CapabilityKind::Write),
                    undoable: true,
                    ..CapabilityFlags::default()
                },
                ..make_descriptor(
                    CAP_RECORDS_KEEP,
                    "Keep an order, an appointment or a promise of somebody who writes to you, so that it is known in every other chat, also after a restart. What you pass on with owner.tell is kept by itself. With thing it is refused when somebody else has that thing then, and a name not yet in use is refused with UNKNOWN_THING while other names exist so two spellings do not split one slot. Who it is for is noted by itself. The owner keeps here what blocks a thing for everybody, such as a day off.",
                    false,
                    60,
                )
            },
        ),
        with_arguments(
            json!({
                "words?": "string: one to three words to look for",
                "from?": "string: 2026-12-28 16:00, local time, or 2026-12-28 for a day",
                "until?": "string: like from",
            }),
            &[],
            make_descriptor(
                CAP_RECORDS_READ,
                "Look at what was kept while people were served: orders, appointments, and what they wanted passed on, such as complaints. For somebody who writes to you: what is kept for them, and what is taken and when. For the owner: all of it, with who, by all assistants you look after.",
                false,
                60,
            ),
        ),
        with_arguments(
            json!({
                "action": "list|add|update|remove",
                "id?": "string: item id (required for update and remove)",
                "kind?": "note|decision|reference (defaults to note on add)",
                "title?": "string: short title (required on add)",
                "body?": "string: optional details, reasoning, or link",
            }),
            &[(&["add"], &["title"]), (&["update", "remove"], &["id"])],
            CapabilityDescriptor {
                flags: CapabilityFlags {
                    kind: Some(CapabilityKind::Write),
                    undoable: true,
                    ..CapabilityFlags::default()
                },
                ..make_descriptor(
                    CAP_BOARD_MANAGE,
                    "Manage the owner's living room Board for this conversation: list, add, update, or remove persistent notes, decisions, and references (distinct from scheduled tasks).",
                    false,
                    40,
                )
            },
        ),
    ];
    // Administration is rare: listed by name, so it does not cost every message.
    for capability in &mut capabilities {
        capability.flags.on_demand = !matches!(
            capability.id.as_str(),
            CAP_SCHEDULE_MANAGE | CAP_INTERACTION_REQUEST | CAP_SKILL_READ | CAP_BOARD_MANAGE
        );
    }
    capabilities
}

/// Spawns the in-process `builtin-concierge` Waist-2 body over a `tokio::io::duplex` stream and
/// registers it onto `owner.handle().router()`.
///
/// The background body task exits cleanly either on `body/shutdown`, stream EOF, or when
/// `shutdown_rx` transitions to `true`.
pub(crate) fn spawn_concierge_body(
    owner: GatewayOwner,
    mut shutdown_rx: watch::Receiver<bool>,
    ready_tx: watch::Sender<bool>,
) {
    let (gw_stream, body_stream) = tokio::io::duplex(64 * 1024);
    let (gw_read, gw_write) = tokio::io::split(gw_stream);
    let (body_read, body_write) = tokio::io::split(body_stream);
    let body_write = std::sync::Arc::new(tokio::sync::Mutex::new(body_write));

    let router = owner.handle().router().clone();
    let sched_owner = owner.clone_without_guard();
    let sched_shutdown = shutdown_rx.clone();
    tokio::spawn(async move {
        run_schedule_pump(sched_owner, sched_shutdown).await;
    });
    let unaddressed = router.take_unaddressed();
    let groups = open_groups::run_open_groups(
        owner.clone_without_guard(),
        unaddressed,
        shutdown_rx.clone(),
    );
    tokio::spawn(groups);
    let body_owner = owner;

    // 1. In-process Waist-2 NDJSON server loop for `builtin-concierge`.
    tokio::spawn(async move {
        let mut reader = BufReader::new(body_read);
        let mut line = String::new();
        loop {
            line.clear();
            let read_res = tokio::select! {
                biased;
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    continue;
                }
                res = reader.read_line(&mut line) => res,
            };

            let Ok(n) = read_res else {
                break;
            };
            if n == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            let rpc_id = req.get("id").cloned();
            let Some(method) = req.get("method").and_then(Value::as_str) else {
                // Ignore JSON-RPC responses sent back to us.
                continue;
            };
            let params = req.get("params").cloned().unwrap_or(Value::Null);

            if method == "action/execute" {
                // Runs beside the others: an assistant that waits for another one holds up nobody.
                let (owner, out) = (
                    body_owner.clone_without_guard(),
                    std::sync::Arc::clone(&body_write),
                );
                tokio::spawn(async move {
                    let answer = execute_request(&owner, params).await;
                    let _ = answer_request(&out, rpc_id, answer).await;
                });
                continue;
            }
            let (response_payload, should_stop) = match method {
                "body/discover" => {
                    let mut val = serde_json::to_value(BodyDiscoverResult {
                        body_id: BodyId::new(CONCIERGE_BODY_ID),
                        protocol_version: CURRENT_PROTOCOL_VERSION,
                        capabilities: concierge_capabilities(),
                        places: vec![PlaceId::new(CONCIERGE_PLACE_ID)],
                    })
                    .expect("BodyDiscoverResult serializes");
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert(
                            "_meta".to_owned(),
                            json!({ "display_name": "System Concierge" }),
                        );
                    }
                    (Ok(val), false)
                }
                "action/cancel" => (
                    Ok(serde_json::to_value(ActionCancelResult {
                        cancelled: false,
                        receipt: None,
                    })
                    .expect("ActionCancelResult serializes")),
                    false,
                ),
                "state/query" => {
                    let action_id = serde_json::from_value::<StateQueryParams>(params)
                        .map(|p| p.action_id)
                        .unwrap_or_else(|_| ActionId::new("unknown"));
                    (
                        Ok(serde_json::to_value(StateQueryResult {
                            action_id,
                            status: StateQueryStatus::Unknown,
                        })
                        .expect("StateQueryResult serializes")),
                        false,
                    )
                }
                "body/heartbeat" => (Ok(json!({ "ok": true })), false),
                "body/shutdown" => (
                    Ok(serde_json::to_value(BodyShutdownResult { accepted: true })
                        .expect("BodyShutdownResult serializes")),
                    true,
                ),
                _ => (Err((-32601, format!("method not found: {method}"))), false),
            };

            if answer_request(&body_write, rpc_id, response_payload)
                .await
                .is_err()
            {
                break;
            }

            if should_stop {
                break;
            }
        }
    });

    // 2. Register the Gateway end of the duplex stream synchronously so routing, Tool RAG,
    //    and `Input::BodyState(Ready)` are immediately active before `GatewayOwner::new` returns.
    let discover = BodyDiscoverResult {
        body_id: BodyId::new(CONCIERGE_BODY_ID),
        protocol_version: CURRENT_PROTOCOL_VERSION,
        capabilities: concierge_capabilities(),
        places: vec![PlaceId::new(CONCIERGE_PLACE_ID)],
    };
    router.register_inprocess_ndjson_body(
        gw_read,
        gw_write,
        discover,
        Some("System Concierge".to_owned()),
    );
    let _ = ready_tx.send(true);
}

type RpcAnswer = Result<Value, (i32, String)>;

/// Writes the answer to one request; a request without an id gets none.
async fn answer_request(
    out: &tokio::sync::Mutex<tokio::io::WriteHalf<tokio::io::DuplexStream>>,
    id: Option<Value>,
    answer: RpcAnswer,
) -> std::io::Result<()> {
    let Some(id) = id else { return Ok(()) };
    let mut frame = match answer {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, message)) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        }),
    }
    .to_string();
    frame.push('\n');
    let mut out = out.lock().await;
    out.write_all(frame.as_bytes()).await?;
    out.flush().await
}

/// Runs one `action/execute` request.
async fn execute_request(owner: &GatewayOwner, params: Value) -> RpcAnswer {
    let call = serde_json::from_value::<ActionExecuteParams>(params)
        .map_err(|err| (-32602, format!("invalid action/execute params: {err}")))?;
    let prov = owner
        .handle()
        .router()
        .take_action_provenance(&call.action_id);
    let (outcome, reason_code, detail) =
        if needs_provenance(call.capability_id.as_str()) && prov.is_none() {
            refuse(
                "FORBIDDEN",
                json!({
                    "code": "FORBIDDEN",
                    "message": format!(
                        "{} requires verified caller provenance",
                        call.capability_id.as_str()
                    ),
                }),
            )
        } else {
            crate::changes::done_by(
                prov.as_ref().map(|p| p.soul_id.as_str()),
                execute_concierge_action_with_provenance(
                    owner,
                    call.capability_id.as_str(),
                    call.payload.as_bytes(),
                    prov.as_ref(),
                ),
            )
            .await
        };
    let receipt = Receipt {
        action_id: call.action_id,
        capability_id: call.capability_id,
        outcome,
        reason_code,
        detail: Some(detail.to_string()),
        termination_reason: Some(TerminationReason::Normal),
        progress: None,
        delivered_units: None,
        h_act: call.h_act,
        timestamp_ms: owner.handle().clock().now(),
    };
    Ok(serde_json::to_value(ActionExecuteResult {
        accepted: true,
        receipt: Some(receipt),
    })
    .expect("ActionExecuteResult serializes"))
}

/// Whether a call can say which people have which rights, by their phone numbers.
pub(crate) fn names_people(action: &monoharness_protocol::Action) -> bool {
    matches!(
        action.capability_id.as_str(),
        CAP_CONFIG_SET | CAP_HARNESS_CHANGE | CAP_PEOPLE_MANAGE
    )
}

/// Executes one built-in concierge capability against `owner`, returning `(ReceiptOutcome,
/// optional reason_code, structured JSON detail)`.
pub async fn execute_concierge_action(
    owner: &GatewayOwner,
    capability_id: &str,
    payload: &[u8],
) -> (ReceiptOutcome, Option<String>, Value) {
    execute_concierge_action_with_provenance(owner, capability_id, payload, None).await
}

async fn execute_concierge_action_with_provenance(
    owner: &GatewayOwner,
    capability_id: &str,
    payload: &[u8],
    prov: Option<&crate::waist2::ActionProvenance>,
) -> (ReceiptOutcome, Option<String>, Value) {
    match capability_id {
        CAP_HARNESS_CHANGE => handle_harness_change(owner, payload, prov).await,
        CAP_HARNESS_STATE => handle_harness_state(owner, payload).await,
        CAP_MEMORY_SEARCH => handle_memory_search(owner, payload, prov).await,
        CAP_CHATS_READ => chats::handle_chats_read(owner, payload, prov).await,
        CAP_OWNER_TELL => chats::handle_owner_tell(owner, payload, prov).await,
        CAP_RECORDS_KEEP => records::handle_records_keep(owner, payload, prov).await,
        CAP_RECORDS_READ => records::handle_records_read(owner, payload, prov).await,
        CAP_BOARD_MANAGE => board_manage::handle_board_manage(owner, payload, prov).await,
        CAP_CONFIG_INSPECT => handle_config_inspect(owner, payload),
        CAP_STATUS_DIAGNOSE => handle_status_diagnose(owner).await,
        CAP_CONFIG_SET => handle_config_set(owner, payload).await,
        CAP_PLUGIN_MANAGE => handle_plugin_manage(owner, payload).await,
        CAP_PLUGIN_CONFIG => handle_plugin_config(owner, payload).await,
        CAP_PLUGIN_WRITE => plugin_write::handle_plugin_write(owner, payload, prov).await,
        CAP_INTERACTION_REQUEST => handle_interaction_request(owner, payload),
        CAP_RBAC_MANAGE => handle_rbac_manage(owner, payload).await,
        CAP_PEOPLE_MANAGE => handle_people_manage(owner, payload).await,
        CAP_SOUL_MANAGE => handle_soul_manage(owner, payload, prov).await,
        CAP_SCHEDULE_MANAGE => {
            let taint = prov.map_or(monoharness_protocol::Taint::Trusted, |p| p.taint);
            handle_schedule_manage(owner, payload, taint).await
        }
        CAP_SUBSCRIPTION_INFO => handle_subscription_info(owner).await,
        CAP_SKILL_READ => handle_skill_read(owner, payload, prov).await,
        CAP_ASSISTANT_ASK | CAP_ASSISTANT_HAND_OVER => {
            let payload: Value = serde_json::from_slice(payload).unwrap_or(Value::Null);
            if capability_id == CAP_ASSISTANT_ASK {
                handle_assistant_ask(owner, &payload, prov).await
            } else {
                handle_assistant_hand_over(owner, &payload, prov).await
            }
        }
        other => refuse(
            "UNKNOWN_CAPABILITY",
            json!({
                "code": "UNKNOWN_CAPABILITY",
                "message": format!("unsupported concierge capability '{other}'"),
            }),
        ),
    }
}

fn done(detail: Value) -> (ReceiptOutcome, Option<String>, Value) {
    (ReceiptOutcome::Done, None, detail)
}

fn refuse(code: &str, detail: Value) -> (ReceiptOutcome, Option<String>, Value) {
    (ReceiptOutcome::Refused, Some(code.to_owned()), detail)
}

/// Refusal for a payload that is not the JSON object the capability expects.
fn invalid_params(msg: &str) -> (ReceiptOutcome, Option<String>, Value) {
    refuse(
        "INVALID_PARAMS",
        json!({ "code": "INVALID_PARAMS", "message": msg }),
    )
}

fn failed(code: &str, message: impl Into<String>) -> (ReceiptOutcome, Option<String>, Value) {
    let msg = message.into();
    (
        ReceiptOutcome::Failed,
        Some(code.to_owned()),
        json!({ "code": code, "message": msg }),
    )
}

fn parse_optional_json_object(payload: &[u8]) -> Result<Map<String, Value>, String> {
    if payload.iter().all(u8::is_ascii_whitespace) {
        return Ok(Map::new());
    }
    let val: Value =
        serde_json::from_slice(payload).map_err(|e| format!("invalid JSON payload: {e}"))?;
    match val {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(Map::new()),
        _ => Err("payload must be a JSON object".to_owned()),
    }
}

/// `descriptor` with its arguments, written in the short form of [`crate::arguments::schema_of`].
/// `needs` is what else must be there for each group of its actions.
fn with_arguments(
    short: Value,
    needs: &[(&[&str], &[&str])],
    descriptor: CapabilityDescriptor,
) -> CapabilityDescriptor {
    let schema = crate::arguments::schema_of(&short);
    CapabilityDescriptor {
        parameters: Some(crate::arguments::with_needs(schema, "action", needs)),
        ..descriptor
    }
}

type ConciergeOutcome = (ReceiptOutcome, Option<String>, Value);

fn parse_concierge_args(payload: &[u8]) -> Result<Map<String, Value>, ConciergeOutcome> {
    parse_optional_json_object(payload).map_err(|msg| {
        refuse(
            "INVALID_PARAMS",
            json!({ "code": "INVALID_PARAMS", "message": msg }),
        )
    })
}

fn extract_action_str(args: &Map<String, Value>) -> Option<&str> {
    args.get("action")
        .or_else(|| args.get("op"))
        .and_then(Value::as_str)
        .map(str::trim)
}

fn extract_plugin_id_arg(args: &Map<String, Value>) -> Option<&str> {
    args.get("plugin_id")
        .or_else(|| args.get("id"))
        .or_else(|| args.get("plugin"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

async fn apply_config_patch_result(
    owner: &GatewayOwner,
    action: &str,
    patch: &Value,
    extra: Value,
    err_code: &str,
) -> ConciergeOutcome {
    match owner.config_apply(patch).await {
        Ok(report) => done(json!({
            "ok": true,
            "action": action,
            "result": extra,
            "reloaded": {
                "valve": report.valve,
                "provider": report.provider,
                "plugins": report.plugins,
            },
            "restart_required": report.restart_required,
        })),
        Err(err) => refuse(
            err_code,
            json!({
                "code": err_code,
                "action": action,
                "message": err.message,
            }),
        ),
    }
}

fn parse_account_triple(args: &Map<String, Value>) -> Result<(&str, &str, &str), ConciergeOutcome> {
    let Some(actor_id) = req_non_empty_str(args, "actor_id") else {
        return Err(refuse(
            "MISSING_ACTOR_ID",
            json!({ "code": "MISSING_ACTOR_ID", "message": "non-empty 'actor_id' is required" }),
        ));
    };
    let Some(body_id) = req_non_empty_str(args, "body_id") else {
        return Err(refuse(
            "MISSING_BODY_ID",
            json!({ "code": "MISSING_BODY_ID", "message": "non-empty 'body_id' is required" }),
        ));
    };
    let Some(account_id) = req_non_empty_str(args, "account_id") else {
        return Err(refuse(
            "MISSING_ACCOUNT_ID",
            json!({ "code": "MISSING_ACCOUNT_ID", "message": "non-empty 'account_id' is required" }),
        ));
    };
    Ok((actor_id, body_id, account_id))
}

fn populate_soul_mutation_params(
    args: &Map<String, Value>,
    params: &mut Map<String, Value>,
    display_name: Option<&str>,
) {
    if let Some(dn) = display_name {
        params.insert("display_name".to_owned(), json!(dn));
    }
    for k in ["bio", "avatar_url"] {
        if let Some(v) = args.get(k) {
            params.insert(k.to_owned(), v.clone());
        }
    }
    let mut cfg_patch = args
        .get("config_patch")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut soul_sec = cfg_patch
        .get("soul")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for k in ["instructions", "timezone", "language"] {
        if let Some(v) = args.get(k) {
            soul_sec.insert(k.to_owned(), v.clone());
        }
    }
    if !soul_sec.is_empty() {
        cfg_patch.insert("soul".to_owned(), Value::Object(soul_sec));
    }
    if let Some(model) = args.get("model") {
        cfg_patch.insert("model".to_owned(), model.clone());
    }
    if !cfg_patch.is_empty() {
        params.insert("config_patch".to_owned(), Value::Object(cfg_patch));
    }
}

#[cfg(test)]
mod tests {
    use super::parse_schedule_run_at_ms;

    #[test]
    fn parse_schedule_run_at_ms_interprets_naive_local_datetime_in_soul_timezone() {
        let with_offset =
            parse_schedule_run_at_ms("2026-12-17T09:18:00+07:00", "Asia/Jakarta").expect("offset");
        let naive_local =
            parse_schedule_run_at_ms("2026-12-17T09:18:00", "Asia/Jakarta").expect("naive local");
        let utc_equiv = parse_schedule_run_at_ms("2026-12-17T02:18:00Z", "UTC").expect("utc equiv");
        assert_eq!(with_offset, utc_equiv);
        assert_eq!(naive_local, utc_equiv);
    }
}
