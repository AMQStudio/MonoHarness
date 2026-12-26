//! Assistant-timezone DST-safe quiet hours (`22:00..07:00`), proactive daily cap (`C_daily = 8`),
//! and `3x/day` digest slot scheduling (`R-46`). Held messages are stored in Core's commitment
//! book rather than a separate queue.

use core::fmt;
use std::collections::BTreeMap;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use monoharness_protocol::{
    ActionId, ActorId, Audience, CapabilityId, EventId, OpaquePayload, PlaceId, Time,
};
use serde::{Deserialize, Serialize};

use crate::config::ValveConfig;
use crate::reason_tags::ValveReasonTag;

/// The part of a day, in local minutes after midnight, in which nobody is disturbed: `[start, end)`,
/// also across midnight. Equal ends leave no quiet time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuietWindow {
    pub start: u16,
    pub end: u16,
}

impl Default for QuietWindow {
    /// `22:00..07:00`.
    fn default() -> Self {
        Self {
            start: 22 * 60,
            end: 7 * 60,
        }
    }
}

impl QuietWindow {
    /// Whether the local time `minute` (after midnight) is quiet.
    #[must_use]
    pub const fn contains(self, minute: u16) -> bool {
        if self.start <= self.end {
            minute >= self.start && minute < self.end
        } else {
            minute >= self.start || minute < self.end
        }
    }
}

/// Default proactive notification daily cap per recipient (`8/day`).
pub const PROACTIVE_DAILY_CAP: u32 = 8;
/// The three local hours at which held messages are delivered (`08:00`, `13:00`, `19:00`).
pub const DIGEST_HOURS_LOCAL: [u8; 3] = [8, 13, 19];

/// Errors evaluating local timezone or DST transitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuietHoursError {
    InvalidTimestamp(String),
    InvalidTimezone { tz: String, detail: String },
}

impl fmt::Display for QuietHoursError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTimestamp(e) => write!(f, "invalid timestamp: {e}"),
            Self::InvalidTimezone { tz, detail } => write!(f, "invalid timezone '{tz}': {detail}"),
        }
    }
}

impl std::error::Error for QuietHoursError {}

/// Local date key `(year, month, day)` in the configured IANA timezone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LocalDateKey {
    pub year: i16,
    pub month: i8,
    pub day: i8,
}

/// Resolved local wall-clock view for DST-safe quiet-hours evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalTimeView {
    pub date: LocalDateKey,
    pub hour: u8,
    pub minute: u8,
    pub timezone: String,
    pub in_quiet_hours: bool,
}

/// Evaluates `t_now` in the IANA timezone `tz_name` using `jiff` (never a fixed offset).
pub fn evaluate_recipient_local_time(
    t_now: Time,
    tz_name: &str,
    quiet: QuietWindow,
) -> Result<LocalTimeView, QuietHoursError> {
    let tz = TimeZone::get(tz_name).map_err(|e| QuietHoursError::InvalidTimezone {
        tz: tz_name.to_owned(),
        detail: e.to_string(),
    })?;
    let ms = i64::try_from(t_now.as_millis())
        .map_err(|e| QuietHoursError::InvalidTimestamp(e.to_string()))?;
    let ts = Timestamp::from_millisecond(ms)
        .map_err(|e| QuietHoursError::InvalidTimestamp(e.to_string()))?;
    let zoned = ts.to_zoned(tz);
    let hour = u8::try_from(zoned.hour()).unwrap_or(0);
    let minute = u8::try_from(zoned.minute()).unwrap_or(0);
    let in_quiet_hours = quiet.contains(u16::from(hour) * 60 + u16::from(minute));

    Ok(LocalTimeView {
        date: LocalDateKey {
            year: zoned.year(),
            month: zoned.month(),
            day: zoned.day(),
        },
        hour,
        minute,
        timezone: tz_name.to_owned(),
        in_quiet_hours,
    })
}

/// Computes the next local digest time strictly after `t_now`. A digest does not disturb the quiet
/// time either: slots inside it are left out, and when that leaves none, it comes at its end.
pub fn next_digest_slot_ms(
    t_now: Time,
    tz_name: &str,
    digest_hours_local: [u8; 3],
    quiet: Option<QuietWindow>,
) -> Result<Time, QuietHoursError> {
    let tz = TimeZone::get(tz_name).map_err(|e| QuietHoursError::InvalidTimezone {
        tz: tz_name.to_owned(),
        detail: e.to_string(),
    })?;
    let ms = i64::try_from(t_now.as_millis())
        .map_err(|e| QuietHoursError::InvalidTimestamp(e.to_string()))?;
    let ts = Timestamp::from_millisecond(ms)
        .map_err(|e| QuietHoursError::InvalidTimestamp(e.to_string()))?;
    let zoned = ts.to_zoned(tz.clone());
    let mut day = zoned.date();
    let mut slots: Vec<u16> = (digest_hours_local.iter())
        .map(|&hour| u16::from(hour) * 60)
        .filter(|&minute| !quiet.is_some_and(|quiet| quiet.contains(minute)))
        .collect();
    if let (true, Some(quiet)) = (slots.is_empty(), quiet) {
        slots.push(quiet.end);
    }

    for day_offset in 0..=1 {
        if day_offset == 1 {
            day = day
                .tomorrow()
                .map_err(|e| QuietHoursError::InvalidTimestamp(e.to_string()))?;
        }
        for &slot in &slots {
            let [hour, minute] = [slot / 60, slot % 60].map(|part| i8::try_from(part).unwrap_or(0));
            let slot_dt = day.at(hour, minute, 0, 0);
            let slot_zoned = slot_dt
                .to_zoned(tz.clone())
                .map_err(|e| QuietHoursError::InvalidTimestamp(e.to_string()))?;
            let slot_ms = slot_zoned.timestamp().as_millisecond();
            if slot_ms > ms {
                return u64::try_from(slot_ms)
                    .map(Time::from_millis)
                    .map_err(|e| QuietHoursError::InvalidTimestamp(e.to_string()));
            }
        }
    }

    Err(QuietHoursError::InvalidTimestamp(
        "failed to resolve next digest slot".to_owned(),
    ))
}

/// Proactive notification held by Guardrails for delivery in Core's commitment book at
/// `scheduled_at_ms`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldDigestSchedule {
    pub action_id: ActionId,
    pub place: PlaceId,
    pub audience: Audience,
    pub capability_id: CapabilityId,
    pub payload: OpaquePayload,
    pub scheduled_at_ms: Time,
    pub reason: ValveReasonTag,
    pub caused_by: Vec<EventId>,
}

/// Tracks immediate proactive notification counts per `(recipient, local_date)`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProactiveCapTracker {
    counts: BTreeMap<(ActorId, LocalDateKey), u32>,
}

impl ProactiveCapTracker {
    /// Creates an empty tracker.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of proactive notifications sent to `recipient` on `local_date`.
    #[must_use]
    pub fn count_for(&self, recipient: &ActorId, local_date: LocalDateKey) -> u32 {
        self.counts
            .get(&(recipient.clone(), local_date))
            .copied()
            .unwrap_or(0)
    }

    /// Records one proactive notification sent to `recipient` on `local_date`; earlier days are
    /// forgotten.
    pub fn record_sent(&mut self, recipient: &ActorId, local_date: LocalDateKey) {
        self.counts.retain(|(_, date), _| *date >= local_date);
        let entry = self
            .counts
            .entry((recipient.clone(), local_date))
            .or_insert(0);
        *entry = entry.saturating_add(1);
    }
}

/// Outcome of evaluating a proactive notification against quiet hours and daily cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProactiveEvaluation {
    AllowImmediate {
        local_date: LocalDateKey,
    },
    HoldDigest {
        reason: ValveReasonTag,
        scheduled_at_ms: Time,
    },
    RefuseInvalidTz,
}

/// Evaluates local quiet hours, `C_daily` proactive cap, and `3x/day` digest scheduling.
///
/// A message to several people is held as soon as one of them has had enough for today.
pub fn evaluate_proactive_notification(
    recipients: &[ActorId],
    tz_name: &str,
    t_now: Time,
    tracker: &ProactiveCapTracker,
    snapshot_sent_today: u32,
    config: &ValveConfig,
) -> ProactiveEvaluation {
    let Ok(local) = evaluate_recipient_local_time(t_now, tz_name, config.quiet_window) else {
        return ProactiveEvaluation::RefuseInvalidTz;
    };

    let sent_today = (recipients.iter())
        .map(|recipient| tracker.count_for(recipient, local.date))
        .fold(snapshot_sent_today, u32::max);
    let quiet = config.quiet_hours_enabled.then_some(config.quiet_window);
    if config.proactive_cap_enabled && sent_today >= config.proactive_daily_cap {
        let scheduled_at_ms =
            next_digest_slot_ms(t_now, tz_name, config.digest_hours_local, quiet).unwrap_or(t_now);
        return ProactiveEvaluation::HoldDigest {
            reason: ValveReasonTag::DailyCapReached,
            scheduled_at_ms,
        };
    }

    if config.quiet_hours_enabled && local.in_quiet_hours {
        let scheduled_at_ms =
            next_digest_slot_ms(t_now, tz_name, config.digest_hours_local, quiet).unwrap_or(t_now);
        return ProactiveEvaluation::HoldDigest {
            reason: ValveReasonTag::QuietHoursDigest,
            scheduled_at_ms,
        };
    }

    ProactiveEvaluation::AllowImmediate {
        local_date: local.date,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Local minutes after midnight in Jakarta (UTC+7) on 1 Jan 1970.
    fn jakarta(day: u64, hour: u64, minute: u64) -> Time {
        Time::from_millis(((day * 24 + hour + 17) * 60 + minute) * 60_000)
    }

    fn digest(at: Time, quiet: Option<QuietWindow>) -> Time {
        next_digest_slot_ms(at, "Asia/Jakarta", DIGEST_HOURS_LOCAL, quiet).expect("a time")
    }

    #[test]
    fn quiet_time_counts_minutes_and_crosses_midnight() {
        let night = QuietWindow {
            start: 21 * 60 + 30,
            end: 6 * 60 + 15,
        };
        for (hour, minute, quiet) in [
            (21, 29, false),
            (21, 30, true),
            (6, 14, true),
            (6, 15, false),
        ] {
            assert_eq!(night.contains(hour * 60 + minute), quiet, "{hour}:{minute}");
        }
        assert!(!QuietWindow { start: 60, end: 60 }.contains(60));
    }

    #[test]
    fn a_digest_never_comes_in_the_quiet_time() {
        let until = |start, end| Some(QuietWindow { start, end });
        // Until 09:30: the slot at eight is left out.
        assert_eq!(
            digest(jakarta(1, 2, 0), until(22 * 60, 9 * 60 + 30)),
            jakarta(1, 13, 0)
        );
        assert_eq!(digest(jakarta(1, 2, 0), None), jakarta(1, 8, 0));
        // From 07:00 to 20:15 no slot is left: it comes when the quiet time ends.
        assert_eq!(
            digest(jakarta(1, 9, 0), until(7 * 60, 20 * 60 + 15)),
            jakarta(1, 20, 15)
        );
        assert_eq!(
            digest(jakarta(1, 21, 0), until(7 * 60, 20 * 60 + 15)),
            jakarta(2, 20, 15)
        );
    }
}
