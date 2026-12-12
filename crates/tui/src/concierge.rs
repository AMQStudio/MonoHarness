//! State-aware concierge hints (Amendment 12): arrival chips on the
//! greeting hero + idle lull hints mid-chat. Deterministic and
//! TUI-local — zero gateway/model calls for generic offers.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// Idle time before a lull hint may appear (3 min).
pub const LULL_IDLE_MS: u64 = 180_000;
/// Minimum gap between two lull hints of one type in one chat (15 min).
pub const LULL_PER_CHAT_TYPE_MS: u64 = 900_000;
/// Maximum lull hints per rolling session hour.
pub const LULL_SESSION_CAP: usize = 3;
/// Rolling window for [`LULL_SESSION_CAP`].
pub const LULL_SESSION_WINDOW_MS: u64 = 3_600_000;
/// Typing-over ignores after which a hint type retires for 30 days.
pub const IGNORE_RETIRE_THRESHOLD: u32 = 3;
/// How long a retired hint type stays hidden (30 days, persisted).
pub const RETIRE_MS: u64 = 30 * 86_400_000;
/// Maximum arrival chips shown at once.
pub const MAX_CHIPS: usize = 3;

/// How proactive concierge hints may be.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ConciergeLevel {
    /// # Off
    /// No chips and no lull hints (the greeting hero still shows)
    Off,
    /// # Arrival
    /// Suggestion chips on the new-chat hero only
    #[default]
    Arrival,
    /// # Lulls
    /// Arrival chips plus idle lull hints mid-chat
    Lulls,
}

impl ConciergeLevel {
    /// Display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Arrival => "Arrival",
            Self::Lulls => "Lulls",
        }
    }

    /// Cycles to the next level.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Off => Self::Arrival,
            Self::Arrival => Self::Lulls,
            Self::Lulls => Self::Off,
        }
    }

    /// Whether arrival chips may render.
    #[must_use]
    pub const fn shows_chips(self) -> bool {
        !matches!(self, Self::Off)
    }

    /// Whether lull hints may render.
    #[must_use]
    pub const fn shows_lulls(self) -> bool {
        matches!(self, Self::Lulls)
    }
}

/// What activating a chip does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChipAction {
    /// Open the approvals surface.
    Approvals,
    /// Open the setup wizard.
    Setup,
    /// Switch to the given chat id.
    OpenChat(String),
    /// Open the plugins settings tab.
    Plugins,
    /// Prefill the composer with the starter text.
    Prefill(String),
}

/// One arrival suggestion chip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chip {
    /// Chip caption (also the prefill text for starter chips).
    pub label: String,
    /// Activation behavior.
    pub action: ChipAction,
}

/// Starter prompts filling unused chip slots (date-hash rotated).
pub const STARTER_POOL: &[&str] = &[
    "Bantu saya mulai hari ini",
    "Ada yang bisa saya layani?",
    "Mau mulai dari mana hari ini?",
    "Ada yang ingin kamu bereskan dulu?",
];

/// Picks the starter prompt for `slot` on the given day seed.
#[must_use]
pub fn starter_for(seed: u64, slot: usize) -> &'static str {
    let idx = (seed.wrapping_add(slot as u64 * 7)) as usize % STARTER_POOL.len();
    STARTER_POOL[idx]
}

/// Chooses up to [`MAX_CHIPS`] arrival chips by priority rules:
/// pending approval, unfinished setup, promise due today (mapped chat),
/// no plugin running, then starter prompts fill the remaining slots.
#[must_use]
pub fn chips_for(
    level: ConciergeLevel,
    pending_approval: bool,
    setup_incomplete: bool,
    due_today_chat: Option<&str>,
    any_plugin_running: bool,
    seed: u64,
) -> Vec<Chip> {
    if !level.shows_chips() {
        return Vec::new();
    }
    let mut chips: Vec<Chip> = Vec::new();
    if pending_approval {
        chips.push(Chip {
            label: "Ada persetujuan menunggu".to_owned(),
            action: ChipAction::Approvals,
        });
    }
    if setup_incomplete {
        chips.push(Chip {
            label: "Lanjutkan setup".to_owned(),
            action: ChipAction::Setup,
        });
    }
    if let Some(chat_id) = due_today_chat {
        chips.push(Chip {
            label: "Lihat janji hari ini".to_owned(),
            action: ChipAction::OpenChat(chat_id.to_owned()),
        });
    }
    if !any_plugin_running {
        chips.push(Chip {
            label: "Aktifkan plugin".to_owned(),
            action: ChipAction::Plugins,
        });
    }
    let mut slot = 0usize;
    while chips.len() < MAX_CHIPS {
        let text = starter_for(seed, slot);
        slot += 1;
        if !chips.iter().any(|c| c.label == text) {
            chips.push(Chip {
                label: text.to_owned(),
                action: ChipAction::Prefill(text.to_owned()),
            });
        }
    }
    chips.truncate(MAX_CHIPS);
    chips
}

/// Whether `due_ms` falls on the same local day as `now_ms`.
#[must_use]
pub fn is_due_today(due_ms: u64, now_ms: u64, offset_minutes: i32) -> bool {
    const DAY_MS: i64 = 86_400_000;
    let off = i64::from(offset_minutes) * 60_000;
    (due_ms as i64 + off).div_euclid(DAY_MS) == (now_ms as i64 + off).div_euclid(DAY_MS)
}

/// Lull hint kind (budget/suppression key).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LullKind {
    /// Generic offer while idle.
    Generic,
    /// Offer tied to a future promise in this chat.
    Promise,
}

impl LullKind {
    /// Stable type id (budget keys, persisted retirement map).
    #[must_use]
    pub const fn type_id(self) -> &'static str {
        match self {
            Self::Generic => "lull_generic",
            Self::Promise => "lull_promise",
        }
    }
}

/// Generic lull pool (date-hash rotated).
pub const LULL_GENERIC_POOL: &[&str] = &[
    "Ada yang bisa saya layani?",
    "Mau lanjutkan yang tadi?",
    "Pelan-pelan saja, saya di sini.",
];

/// Promise lull pool (date-hash rotated).
pub const LULL_PROMISE_POOL: &[&str] = &[
    "Mau saya ingatkan soal janji tadi?",
    "Ada janji yang mau kamu cek?",
];

/// Picks the lull text for `kind` on the given day seed.
#[must_use]
pub fn lull_text(kind: LullKind, seed: u64) -> &'static str {
    let pool = match kind {
        LullKind::Generic => LULL_GENERIC_POOL,
        LullKind::Promise => LULL_PROMISE_POOL,
    };
    pool[(seed as usize) % pool.len()]
}

/// A currently showing lull hint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LullHint {
    /// Chat the hint belongs to.
    pub chat_id: String,
    /// Hint kind (budget key).
    pub kind: LullKind,
    /// Caption text.
    pub text: String,
}

/// Session-local lull budgets and suppression counters. The 30-day
/// retirement map lives in persisted conv prefs and is passed in.
#[derive(Debug, Clone, Default)]
pub struct ConciergeBudgets {
    last_shown: BTreeMap<(String, &'static str), u64>,
    session_shown: Vec<u64>,
    dismissed_types: BTreeSet<&'static str>,
    ignores: BTreeMap<&'static str, u32>,
}

impl ConciergeBudgets {
    /// Whether `kind` is retired (session dismiss or persisted 30-day).
    #[must_use]
    pub fn is_retired(
        &self,
        kind: LullKind,
        now_ms: u64,
        retired_until: &BTreeMap<String, u64>,
    ) -> bool {
        let id = kind.type_id();
        self.dismissed_types.contains(id)
            || retired_until.get(id).is_some_and(|until| *until > now_ms)
    }

    /// Whether a lull hint of `kind` may show in `chat_id` now.
    #[must_use]
    pub fn can_show(
        &self,
        chat_id: &str,
        kind: LullKind,
        now_ms: u64,
        retired_until: &BTreeMap<String, u64>,
    ) -> bool {
        if self.is_retired(kind, now_ms, retired_until) {
            return false;
        }
        if let Some(last) = self.last_shown.get(&(chat_id.to_owned(), kind.type_id()))
            && now_ms.saturating_sub(*last) < LULL_PER_CHAT_TYPE_MS
        {
            return false;
        }
        let recent = self
            .session_shown
            .iter()
            .filter(|t| now_ms.saturating_sub(**t) < LULL_SESSION_WINDOW_MS)
            .count();
        recent < LULL_SESSION_CAP
    }

    /// Records that a hint was shown (starts its per-chat budget clock).
    pub fn record_shown(&mut self, chat_id: &str, kind: LullKind, now_ms: u64) {
        self.last_shown
            .insert((chat_id.to_owned(), kind.type_id()), now_ms);
        self.session_shown.push(now_ms);
    }

    /// Dismisses a hint type for the rest of the session.
    pub fn dismiss(&mut self, kind: LullKind) {
        self.dismissed_types.insert(kind.type_id());
    }

    /// Counts a typing-over ignore; at the threshold the type retires
    /// for 30 days in `retired_until`. Returns whether it just retired.
    pub fn ignore(
        &mut self,
        kind: LullKind,
        retired_until: &mut BTreeMap<String, u64>,
        now_ms: u64,
    ) -> bool {
        let id = kind.type_id();
        let count = self.ignores.entry(id).or_insert(0);
        *count += 1;
        if *count >= IGNORE_RETIRE_THRESHOLD {
            retired_until.insert(id.to_owned(), now_ms + RETIRE_MS);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_gating() {
        assert!(!ConciergeLevel::Off.shows_chips());
        assert!(ConciergeLevel::Arrival.shows_chips());
        assert!(!ConciergeLevel::Arrival.shows_lulls());
        assert!(ConciergeLevel::Lulls.shows_chips());
        assert!(ConciergeLevel::Lulls.shows_lulls());
        assert_eq!(ConciergeLevel::default(), ConciergeLevel::Arrival);
    }

    #[test]
    fn chip_rules_priority_and_cap() {
        let chips = chips_for(ConciergeLevel::Arrival, true, true, Some("c1"), false, 42);
        assert_eq!(chips.len(), MAX_CHIPS);
        assert_eq!(chips[0].action, ChipAction::Approvals);
        assert_eq!(chips[1].action, ChipAction::Setup);
        assert_eq!(chips[2].action, ChipAction::OpenChat("c1".to_owned()));

        let starters = chips_for(ConciergeLevel::Arrival, false, false, None, true, 7);
        assert_eq!(starters.len(), MAX_CHIPS);
        assert!(
            starters
                .iter()
                .all(|c| matches!(c.action, ChipAction::Prefill(_)))
        );
        assert!(
            starters
                .iter()
                .all(|c| STARTER_POOL.contains(&c.label.as_str()))
        );

        assert!(chips_for(ConciergeLevel::Off, true, true, Some("c1"), false, 1).is_empty());
    }

    #[test]
    fn lull_budgets_and_retirement() {
        let mut budgets = ConciergeBudgets::default();
        let retired: BTreeMap<String, u64> = BTreeMap::new();
        assert!(budgets.can_show("chat-a", LullKind::Generic, 1_000_000, &retired));
        budgets.record_shown("chat-a", LullKind::Generic, 1_000_000);
        assert!(
            !budgets.can_show("chat-a", LullKind::Generic, 1_000_001, &retired),
            "15-min per-chat/type budget"
        );
        assert!(budgets.can_show("chat-b", LullKind::Generic, 1_000_001, &retired));
        let after_gap = 1_000_000 + LULL_PER_CHAT_TYPE_MS;
        assert!(budgets.can_show("chat-a", LullKind::Generic, after_gap, &retired));

        budgets.dismiss(LullKind::Promise);
        assert!(budgets.is_retired(LullKind::Promise, after_gap, &retired));
        assert!(!budgets.can_show("chat-b", LullKind::Promise, after_gap, &retired));

        let mut retired_persisted: BTreeMap<String, u64> = BTreeMap::new();
        assert!(!budgets.ignore(LullKind::Generic, &mut retired_persisted, after_gap));
        assert!(!budgets.ignore(LullKind::Generic, &mut retired_persisted, after_gap));
        assert!(budgets.ignore(LullKind::Generic, &mut retired_persisted, after_gap));
        assert!(budgets.is_retired(LullKind::Generic, after_gap, &retired_persisted));
        assert_eq!(
            retired_persisted["lull_generic"],
            after_gap + RETIRE_MS,
            "30-day retirement persisted"
        );
    }

    #[test]
    fn session_cap_three_per_hour() {
        let mut budgets = ConciergeBudgets::default();
        let retired: BTreeMap<String, u64> = BTreeMap::new();
        for i in 0..LULL_SESSION_CAP {
            let t = 2_000_000 + i as u64;
            let chat = format!("c{i}");
            assert!(budgets.can_show(&chat, LullKind::Generic, t, &retired));
            budgets.record_shown(&chat, LullKind::Generic, t);
        }
        assert!(!budgets.can_show("c9", LullKind::Generic, 2_100_000, &retired));
        let later = 2_000_000 + LULL_SESSION_WINDOW_MS;
        assert!(budgets.can_show("c9", LullKind::Generic, later, &retired));
    }

    #[test]
    fn due_today_uses_offset_day() {
        const DAY_START: u64 = 1_728_000_000_000;
        let now = DAY_START + 10 * 3_600_000;
        assert!(is_due_today(DAY_START + 15 * 3_600_000, now, 0));
        assert!(!is_due_today(DAY_START - 1_000, now, 0));
        assert!(!is_due_today(DAY_START + 86_400_000, now, 0));
        // UTC-11 puts "now" on the previous local day, due next local day.
        assert!(is_due_today(DAY_START + 11 * 3_600_000, now, 0));
        assert!(!is_due_today(DAY_START + 11 * 3_600_000, now, -660));
    }
}
