//! `/promises`: grouped promise list over the `promises.list` RPC (Amendment 14).

use crossterm::event::{KeyCode, KeyEvent};
use serde_json::{Value, json};

use super::{GovRequest, GovTag, Nav, Row, Tone, ViewModel};
use crate::locale::UiStrings;
use crate::state::AppAction;

/// Maximum rows shown in the Recently resolved group.
pub const RECENT_RESOLVED_CAP: usize = 10;

/// Promise group in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PromiseGroup {
    Overdue,
    DueToday,
    Upcoming,
    RecentlyResolved,
}

impl PromiseGroup {
    fn header(self, strings: &UiStrings) -> &str {
        match self {
            Self::Overdue => &strings.promises_overdue,
            Self::DueToday => &strings.promises_due_today,
            Self::Upcoming => &strings.promises_upcoming,
            Self::RecentlyResolved => &strings.promises_recently_resolved,
        }
    }

    fn glyph(self, item: &PromiseItem) -> &'static str {
        match self {
            Self::Overdue => "●",
            Self::DueToday => "◷",
            Self::Upcoming => "○",
            Self::RecentlyResolved => {
                if item.resolved == "broken" {
                    "✕"
                } else {
                    "✓"
                }
            }
        }
    }

    fn tone(self, item: &PromiseItem) -> Tone {
        match self {
            Self::Overdue => Tone::Bad,
            Self::DueToday => Tone::Warn,
            Self::Upcoming => Tone::Normal,
            Self::RecentlyResolved => {
                if item.resolved == "broken" {
                    Tone::Bad
                } else if item.resolved == "kept" {
                    Tone::Good
                } else {
                    Tone::Dim
                }
            }
        }
    }
}

/// One parsed `promises.list` row.
#[derive(Debug, Clone, Default)]
pub struct PromiseItem {
    pub id: String,
    pub condition: String,
    pub counterpart: String,
    pub due_ms: u64,
    pub overdue: bool,
    /// `""` while active; otherwise the RPC state text (e.g. kept/broken).
    pub resolved: String,
    pub places: Vec<String>,
}

/// One display row: a group header or an item index into the items vec.
#[derive(Debug, Clone, Copy)]
pub struct GroupedRow {
    pub group: Option<PromiseGroup>,
    pub item: Option<usize>,
}

/// Local-day equality for epoch ms at a UTC offset (minutes).
#[must_use]
pub fn is_same_local_day(a_ms: u64, b_ms: u64, offset_minutes: i32) -> bool {
    const DAY_MS: i64 = 86_400_000;
    let off = i64::from(offset_minutes) * 60_000;
    (a_ms as i64 + off).div_euclid(DAY_MS) == (b_ms as i64 + off).div_euclid(DAY_MS)
}

/// `HH:MM` local clock label at a UTC offset (minutes).
#[must_use]
pub fn clock_hm(ms: u64, offset_minutes: i32) -> String {
    const DAY_MS: i64 = 86_400_000;
    let tod = (ms as i64 + i64::from(offset_minutes) * 60_000).rem_euclid(DAY_MS);
    format!("{:02}:{:02}", tod / 3_600_000, tod / 60_000 % 60)
}

/// Group of one item at `now_ms`.
#[must_use]
pub fn group_of(item: &PromiseItem, now_ms: u64, offset_minutes: i32) -> PromiseGroup {
    if !item.resolved.is_empty() {
        PromiseGroup::RecentlyResolved
    } else if item.overdue {
        PromiseGroup::Overdue
    } else if is_same_local_day(item.due_ms, now_ms, offset_minutes) {
        PromiseGroup::DueToday
    } else {
        PromiseGroup::Upcoming
    }
}

/// Localized relative due label (`overdue`, `HH:MM`, `tomorrow`,
/// `{n} days left`). Resolved items show their state text.
#[must_use]
pub fn relative_label(
    item: &PromiseItem,
    now_ms: u64,
    offset_minutes: i32,
    strings: &UiStrings,
) -> String {
    if !item.resolved.is_empty() {
        return item.resolved.clone();
    }
    if item.due_ms < now_ms {
        return strings.due_overdue_word.clone();
    }
    const DAY_MS: i64 = 86_400_000;
    let off = i64::from(offset_minutes) * 60_000;
    let day_due = (item.due_ms as i64 + off).div_euclid(DAY_MS);
    let day_now = (now_ms as i64 + off).div_euclid(DAY_MS);
    match day_due - day_now {
        0 => clock_hm(item.due_ms, offset_minutes),
        1 => strings.due_tomorrow_word.clone(),
        n => strings.due_days_left(n),
    }
}

/// Grouped display rows: headers + items per group (due ascending,
/// recently resolved most-recent-first capped at [`RECENT_RESOLVED_CAP`]).
#[must_use]
pub fn grouped_rows(items: &[PromiseItem], now_ms: u64, offset_minutes: i32) -> Vec<GroupedRow> {
    let mut by_group: std::collections::BTreeMap<PromiseGroup, Vec<usize>> =
        std::collections::BTreeMap::new();
    for (idx, item) in items.iter().enumerate() {
        by_group
            .entry(group_of(item, now_ms, offset_minutes))
            .or_default()
            .push(idx);
    }
    let mut out = Vec::new();
    for (group, mut idxs) in by_group {
        if group == PromiseGroup::RecentlyResolved {
            idxs.sort_by(|a, b| items[*b].due_ms.cmp(&items[*a].due_ms));
            idxs.truncate(RECENT_RESOLVED_CAP);
        } else {
            idxs.sort_by_key(|i| items[*i].due_ms);
        }
        out.push(GroupedRow {
            group: Some(group),
            item: None,
        });
        for idx in idxs {
            out.push(GroupedRow {
                group: None,
                item: Some(idx),
            });
        }
    }
    out
}

/// `/promises` panel request (owner-only RPC).
#[must_use]
pub fn request() -> GovRequest {
    GovRequest::new(GovTag::Promises, "promises.list", &json!({}))
}

/// State of the `/promises` panel.
#[derive(Debug, Clone)]
pub struct PromisesView {
    pub items: Vec<PromiseItem>,
    pub nav: Nav,
    /// Owner actor id for counterpart derivation (set by state on open).
    pub owner_actor: String,
    pub utc_offset_minutes: i32,
    pub strings: std::sync::Arc<UiStrings>,
}

impl Default for PromisesView {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            nav: Nav::default(),
            owner_actor: String::new(),
            utc_offset_minutes: 0,
            strings: crate::locale::strings(&crate::locale::UiLocale::en(), None),
        }
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

impl PromisesView {
    /// Parses a `promises.list` response, deriving each counterpart as
    /// the first listed person other than the owner actor.
    pub fn set(&mut self, v: &Value, now_ms: u64) {
        let mut items = Vec::new();
        if let Some(arr) = v.get("promises").and_then(Value::as_array) {
            for raw in arr {
                let people: Vec<String> = raw
                    .get("people")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let counterpart = people
                    .iter()
                    .find(|p| p.as_str() != self.owner_actor.as_str())
                    .or_else(|| people.first())
                    .cloned()
                    .unwrap_or_default();
                items.push(PromiseItem {
                    id: raw
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    condition: raw
                        .get("condition")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    counterpart,
                    due_ms: raw.get("due_ms").and_then(Value::as_u64).unwrap_or(0),
                    overdue: raw.get("overdue").and_then(Value::as_bool).unwrap_or(false),
                    resolved: raw
                        .get("state")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    places: raw
                        .get("places")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default(),
                });
            }
        }
        self.items = items;
        let total = grouped_rows(&self.items, now_ms, self.utc_offset_minutes).len();
        self.nav.clamp(total);
    }

    /// Selects rendered row `row_idx` and ensures it stays visible.
    pub fn select_row(&mut self, row_idx: usize, visible: usize, now_ms: u64) {
        let total = grouped_rows(&self.items, now_ms, self.utc_offset_minutes).len();
        if total == 0 {
            self.nav = Nav::default();
            return;
        }
        self.nav.selected = row_idx.min(total - 1);
        self.nav.offset = crate::core::viewport::scroll_offset_for_row(
            self.nav.selected,
            self.nav.offset,
            visible.max(1),
            total,
        );
    }

    pub fn handle_key(&mut self, key: KeyEvent, visible: usize, now_ms: u64) -> Vec<AppAction> {
        let grouped = grouped_rows(&self.items, now_ms, self.utc_offset_minutes);
        if key.code == KeyCode::Enter {
            if let Some(idx) = grouped.get(self.nav.selected).and_then(|row| row.item)
                && let Some(item) = self.items.get(idx)
            {
                return vec![AppAction::OpenPromiseChat(item.id.clone())];
            }
            return Vec::new();
        }
        self.nav.handle_key(key, grouped.len(), visible);
        Vec::new()
    }

    #[must_use]
    pub fn view(&self, now_ms: u64) -> ViewModel {
        let grouped = grouped_rows(&self.items, now_ms, self.utc_offset_minutes);
        let mut rows = Vec::new();
        for row in &grouped {
            match (row.group, row.item) {
                (Some(group), None) => {
                    rows.push(Row::new(
                        format!("  {}", group.header(&self.strings)),
                        Tone::Head,
                    ));
                }
                (None, Some(idx)) => {
                    let item = &self.items[idx];
                    let group = group_of(item, now_ms, self.utc_offset_minutes);
                    let relative =
                        relative_label(item, now_ms, self.utc_offset_minutes, &self.strings);
                    let absolute = clock_hm(item.due_ms, self.utc_offset_minutes);
                    let counterpart = if item.counterpart.is_empty() {
                        "-".to_owned()
                    } else {
                        item.counterpart.clone()
                    };
                    rows.push(Row::new(
                        format!(
                            "  {} {} · {} · {} {}",
                            group.glyph(item),
                            truncate_chars(&item.condition, 48),
                            truncate_chars(&counterpart, 20),
                            relative,
                            absolute,
                        ),
                        group.tone(item),
                    ));
                }
                _ => {}
            }
        }
        ViewModel {
            title: self.strings.promises_title.clone(),
            header: String::new(),
            rows,
            selected: Some(self.nav.selected),
            offset: self.nav.offset,
            footer: self.strings.promises_footer.clone(),
            empty: self.strings.promises_empty.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locale::{UiLocale, strings};

    const DAY_START: u64 = 1_728_000_000_000;
    const NOW: u64 = DAY_START + 10 * 3_600_000;

    fn item(due_ms: u64, overdue: bool, resolved: &str, condition: &str) -> PromiseItem {
        PromiseItem {
            id: condition.to_owned(),
            condition: condition.to_owned(),
            counterpart: "per_bob".to_owned(),
            due_ms,
            overdue,
            resolved: resolved.to_owned(),
            places: vec!["room-1".to_owned()],
        }
    }

    #[test]
    fn grouping_boundaries_and_resolved_cap() {
        let mut items = vec![
            item(NOW - 1_000, true, "", "overdue-one"),
            item(DAY_START + 15 * 3_600_000, false, "", "today-one"),
            item(
                DAY_START + 86_400_000 + 3_600_000,
                false,
                "",
                "tomorrow-one",
            ),
            item(DAY_START + 3 * 86_400_000, false, "", "later-one"),
            item(NOW - 5_000, true, "kept", "resolved-kept"),
            item(NOW - 4_000, true, "broken", "resolved-broken"),
        ];
        for i in 0..12 {
            items.push(item(
                NOW - 10_000 + i * 100,
                true,
                "kept",
                &format!("extra-{i:02}"),
            ));
        }
        let grouped = grouped_rows(&items, NOW, 0);
        let headers: Vec<PromiseGroup> = grouped.iter().filter_map(|r| r.group).collect();
        assert_eq!(
            headers,
            [
                PromiseGroup::Overdue,
                PromiseGroup::DueToday,
                PromiseGroup::Upcoming,
                PromiseGroup::RecentlyResolved
            ]
        );
        let resolved_count = grouped
            .iter()
            .filter(|r| r.item.is_some_and(|idx| !items[idx].resolved.is_empty()))
            .count();
        assert_eq!(resolved_count, RECENT_RESOLVED_CAP, "resolved group capped");
        // Upcoming order is due ascending.
        let upcoming: Vec<&str> = grouped
            .iter()
            .filter_map(|r| r.item)
            .map(|idx| items[idx].condition.as_str())
            .filter(|c| *c == "tomorrow-one" || *c == "later-one")
            .collect();
        assert_eq!(upcoming, ["tomorrow-one", "later-one"]);
    }

    #[test]
    fn relative_labels_en_and_id() {
        let en = strings(&UiLocale::en(), None);
        let en: &UiStrings = &en;
        let id = strings(&UiLocale::id(), None);
        let id: &UiStrings = &id;
        let overdue = item(NOW - 1, true, "", "x");
        assert_eq!(relative_label(&overdue, NOW, 0, en), "overdue");
        assert_eq!(relative_label(&overdue, NOW, 0, id), "terlambat");
        let today = item(DAY_START + 15 * 3_600_000, false, "", "x");
        assert_eq!(relative_label(&today, NOW, 0, en), "15:00");
        assert_eq!(relative_label(&today, NOW, 60, en), "16:00");
        let tomorrow = item(DAY_START + 86_400_000 + 3_600_000, false, "", "x");
        assert_eq!(relative_label(&tomorrow, NOW, 0, en), "tomorrow");
        assert_eq!(relative_label(&tomorrow, NOW, 0, id), "besok");
        let later = item(DAY_START + 3 * 86_400_000, false, "", "x");
        assert_eq!(relative_label(&later, NOW, 0, en), "3 days left");
        assert_eq!(relative_label(&later, NOW, 0, id), "3 hari lagi");
        let kept = item(NOW - 1_000, true, "kept", "x");
        assert_eq!(relative_label(&kept, NOW, 0, en), "kept");
    }

    #[test]
    fn parse_derives_counterpart_and_resolved_state() {
        let v = json!({
            "promises": [{
                "id": "9", "condition": "kirim laporan", "due_ms": NOW,
                "overdue": false, "due_woken": false,
                "places": ["room-1"], "people": ["per_owner", "per_bob"],
                "state": "kept"
            }]
        });
        let mut view = PromisesView {
            owner_actor: "per_owner".to_owned(),
            ..PromisesView::default()
        };
        view.set(&v, NOW);
        assert_eq!(view.items.len(), 1);
        assert_eq!(view.items[0].counterpart, "per_bob");
        assert_eq!(view.items[0].resolved, "kept");
        assert_eq!(view.items[0].places, vec!["room-1".to_owned()]);
        let vm = view.view(NOW);
        assert_eq!(vm.title, "Promises");
        assert!(vm.rows.iter().any(|r| r.text.contains("Recently resolved")));
        assert!(vm.rows.iter().any(|r| r.text.contains("kirim laporan")));
    }
}
