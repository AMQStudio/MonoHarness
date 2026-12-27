//! Configurable, individually toggleable rules and operational modes for `Valve`.

use serde::{Deserialize, Serialize};

use crate::approvals::{
    APPROVAL_TTL_CHAT_S, APPROVAL_TTL_EMBODIED_S, DEDUP_COOLDOWN_S, MAX_PENDING_QUEUE,
    MAX_PROMPTS_PER_HOUR,
};
use crate::quiet_hours::{DIGEST_HOURS_LOCAL, PROACTIVE_DAILY_CAP, QuietWindow};
use crate::rbac::RbacConfig;
use crate::roles::{PHYSICAL_PRESENCE_TTL_S, PHYSICAL_ROOM_RADIUS_M, ROOM_PRESENCE_TTL_S};

/// Default duration (minutes) the assistant leaves a connected-app chat to the owner after the
/// owner replies or explicitly takes over.
pub const DEFAULT_OWNER_TAKEOVER_MINUTES: u32 = 15;

const fn default_true() -> bool {
    true
}

const fn default_owner_takeover_minutes() -> u32 {
    DEFAULT_OWNER_TAKEOVER_MINUTES
}

/// Default consecutive automated-turn brake threshold per place (`C-14`).
pub const DEFAULT_MAX_CONSECUTIVE_AUTOMATED_TURNS: u32 = 4;

/// Default maximum transitive A2A delegation hop count (`C-14`).
pub const DEFAULT_MAX_A2A_HOPS: u8 = 3;

/// Operational mode recorded in `ValveSelfSnapshot` and `door_verdict` logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValveMode {
    Enforcing,
    Partial,
    Off,
}

impl ValveMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enforcing => "enforcing",
            Self::Partial => "partial",
            Self::Off => "off",
        }
    }
}

/// Identifiers for individually toggleable Valve rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValveRuleToggle {
    CedarAbac,
    AttestedRoles,
    Line2Scope,
    BudgetGuard,
    ChainBrake,
    MemoryWriteGuard,
    PendingApproval,
    TaintBlocking,
    QuietHours,
    ProactiveCap,
    PeerLoopBrake,
    Rbac,
}

impl ValveRuleToggle {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CedarAbac => "cedar_abac",
            Self::AttestedRoles => "attested_roles",
            Self::Line2Scope => "line2_scope",
            Self::BudgetGuard => "budget_guard",
            Self::ChainBrake => "chain_brake",
            Self::MemoryWriteGuard => "memory_write_guard",
            Self::PendingApproval => "pending_approval",
            Self::TaintBlocking => "taint_blocking",
            Self::QuietHours => "quiet_hours",
            Self::ProactiveCap => "proactive_cap",
            Self::PeerLoopBrake => "peer_loop_brake",
            Self::Rbac => "rbac",
        }
    }
}

/// Complete Valve configuration with per-rule toggles and bounded numeric limits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ValveConfig {
    pub mode: ValveMode,
    pub cedar_enabled: bool,
    pub attested_roles_enabled: bool,
    pub line2_enabled: bool,
    pub budget_guard_enabled: bool,
    pub chain_brake_enabled: bool,
    pub memory_write_guard_enabled: bool,
    pub pending_approval_enabled: bool,
    pub taint_blocking_enabled: bool,
    pub quiet_hours_enabled: bool,
    pub proactive_cap_enabled: bool,
    pub peer_loop_brake_enabled: bool,

    pub room_presence_ttl_s: u64,
    pub physical_presence_ttl_s: u64,
    pub physical_room_radius_m: f64,

    pub daily_token_budget: Option<u64>,
    pub max_chain_wakes: u32,
    pub proactive_daily_cap: u32,
    pub max_consecutive_automated_turns: u32,
    pub max_a2a_hops: u8,

    // Approval lifecycle & sliding caps
    pub approval_ttl_chat_s: u64,
    pub approval_ttl_embodied_s: u64,
    pub max_prompts_per_hour: usize,
    pub max_pending_queue: usize,
    pub dedup_cooldown_s: u64,

    // Quiet hours & digests
    pub quiet_window: QuietWindow,
    pub digest_hours_local: [u8; 3],

    // Generic RBAC narrowing
    #[serde(default = "default_true")]
    pub rbac_enabled: bool,
    #[serde(default)]
    pub rbac: Option<RbacConfig>,

    /// Whether people who are not registered are answered too. Off, their messages are kept and
    /// wake nobody.
    #[serde(default)]
    pub answer_everyone: bool,
    /// People and chats that are never answered: a phone number, an id, or the name they write
    /// under. Their messages are kept.
    #[serde(default)]
    pub never_answer: Vec<String>,
    /// People and chats that are answered though not everybody is, named the same way.
    /// `never_answer` comes first.
    #[serde(default)]
    pub always_answer: Vec<String>,
    /// Minutes the assistant steps back when the owner replies or takes over a connected-app chat.
    #[serde(default = "default_owner_takeover_minutes")]
    pub owner_takeover_minutes: u32,
}

impl Default for ValveConfig {
    fn default() -> Self {
        Self {
            mode: ValveMode::Enforcing,
            cedar_enabled: true,
            attested_roles_enabled: true,
            line2_enabled: true,
            budget_guard_enabled: true,
            chain_brake_enabled: false,
            memory_write_guard_enabled: true,
            pending_approval_enabled: true,
            taint_blocking_enabled: true,
            quiet_hours_enabled: false,
            proactive_cap_enabled: true,
            peer_loop_brake_enabled: true,
            room_presence_ttl_s: ROOM_PRESENCE_TTL_S,
            physical_presence_ttl_s: PHYSICAL_PRESENCE_TTL_S,
            physical_room_radius_m: PHYSICAL_ROOM_RADIUS_M,
            daily_token_budget: None,
            max_chain_wakes: 8,
            proactive_daily_cap: PROACTIVE_DAILY_CAP,
            max_consecutive_automated_turns: DEFAULT_MAX_CONSECUTIVE_AUTOMATED_TURNS,
            max_a2a_hops: DEFAULT_MAX_A2A_HOPS,
            approval_ttl_chat_s: APPROVAL_TTL_CHAT_S,
            approval_ttl_embodied_s: APPROVAL_TTL_EMBODIED_S,
            max_prompts_per_hour: MAX_PROMPTS_PER_HOUR,
            max_pending_queue: MAX_PENDING_QUEUE,
            dedup_cooldown_s: DEDUP_COOLDOWN_S,
            quiet_window: QuietWindow::default(),
            digest_hours_local: DIGEST_HOURS_LOCAL,
            rbac_enabled: true,
            rbac: None,
            answer_everyone: false,
            never_answer: Vec::new(),
            always_answer: Vec::new(),
            owner_takeover_minutes: DEFAULT_OWNER_TAKEOVER_MINUTES,
        }
    }
}

impl ValveConfig {
    /// Whether anybody is answered whom the owner did not add as a person.
    #[must_use]
    pub fn answers_others(&self) -> bool {
        self.answer_everyone || !self.always_answer.is_empty()
    }

    /// Returns a configuration with `ValveMode::Off` and all rule toggles disabled.
    #[must_use]
    pub fn off() -> Self {
        Self {
            mode: ValveMode::Off,
            cedar_enabled: false,
            attested_roles_enabled: false,
            line2_enabled: false,
            budget_guard_enabled: false,
            chain_brake_enabled: false,
            memory_write_guard_enabled: false,
            pending_approval_enabled: false,
            taint_blocking_enabled: false,
            quiet_hours_enabled: false,
            proactive_cap_enabled: false,
            peer_loop_brake_enabled: false,
            rbac_enabled: false,
            ..Self::default()
        }
    }

    /// Returns `true` if `mode != ValveMode::Off` and the specified rule is enabled.
    #[must_use]
    pub const fn is_rule_active(&self, rule: ValveRuleToggle) -> bool {
        if matches!(self.mode, ValveMode::Off) {
            return false;
        }
        match rule {
            ValveRuleToggle::CedarAbac => self.cedar_enabled,
            ValveRuleToggle::AttestedRoles => self.attested_roles_enabled,
            ValveRuleToggle::Line2Scope => self.line2_enabled,
            ValveRuleToggle::BudgetGuard => self.budget_guard_enabled,
            ValveRuleToggle::ChainBrake => self.chain_brake_enabled,
            ValveRuleToggle::MemoryWriteGuard => self.memory_write_guard_enabled,
            ValveRuleToggle::PendingApproval => self.pending_approval_enabled,
            ValveRuleToggle::TaintBlocking => self.taint_blocking_enabled,
            ValveRuleToggle::QuietHours => self.quiet_hours_enabled,
            ValveRuleToggle::ProactiveCap => self.proactive_cap_enabled,
            ValveRuleToggle::PeerLoopBrake => self.peer_loop_brake_enabled,
            ValveRuleToggle::Rbac => self.rbac_enabled,
        }
    }

    /// Returns `true` if any enforcement rule is enabled.
    #[must_use]
    pub const fn any_rule_enabled(&self) -> bool {
        self.cedar_enabled
            || self.line2_enabled
            || self.budget_guard_enabled
            || self.chain_brake_enabled
            || self.memory_write_guard_enabled
            || self.pending_approval_enabled
            || self.taint_blocking_enabled
            || self.quiet_hours_enabled
            || self.proactive_cap_enabled
            || self.peer_loop_brake_enabled
            || (self.rbac_enabled && self.rbac.is_some())
    }

    /// Returns the effective mode label (`"off"` when `ValveMode::Off` or no rules are enabled).
    #[must_use]
    pub const fn effective_mode_label(&self) -> &'static str {
        if matches!(self.mode, ValveMode::Off) || !self.any_rule_enabled() {
            "off"
        } else {
            self.mode.as_str()
        }
    }

    /// Sets an individual rule toggle, returning the previous value.
    pub fn set_rule(&mut self, rule: ValveRuleToggle, enabled: bool) -> bool {
        let slot = match rule {
            ValveRuleToggle::CedarAbac => &mut self.cedar_enabled,
            ValveRuleToggle::AttestedRoles => &mut self.attested_roles_enabled,
            ValveRuleToggle::Line2Scope => &mut self.line2_enabled,
            ValveRuleToggle::BudgetGuard => &mut self.budget_guard_enabled,
            ValveRuleToggle::ChainBrake => &mut self.chain_brake_enabled,
            ValveRuleToggle::MemoryWriteGuard => &mut self.memory_write_guard_enabled,
            ValveRuleToggle::PendingApproval => &mut self.pending_approval_enabled,
            ValveRuleToggle::TaintBlocking => &mut self.taint_blocking_enabled,
            ValveRuleToggle::QuietHours => &mut self.quiet_hours_enabled,
            ValveRuleToggle::ProactiveCap => &mut self.proactive_cap_enabled,
            ValveRuleToggle::PeerLoopBrake => &mut self.peer_loop_brake_enabled,
            ValveRuleToggle::Rbac => &mut self.rbac_enabled,
        };
        let prev = *slot;
        *slot = enabled;
        prev
    }
}
