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

/// Default local quiet-hours start (`22:00`).
pub const QUIET_START_HOUR: u8 = 22;
/// Default local quiet-hours end (`07:00`).
pub const QUIET_END_HOUR: u8 = 7;
/// Default proactive notification daily cap per recipient (`8/day`).
pub const PROACTIVE_DAILY_CAP: u32 = 8;
/// Three local digest delivery hours outside `22:00..07:00` (`08:00`, `13:00`, `19:00`).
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
    q_start_hour: u8,
    q_end_hour: u8,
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
    let in_quiet_hours = is_hour_in_quiet_window(hour, q_start_hour, q_end_hour);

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

/// Evaluates whether local `hour` (`0..=23`) falls within `[q_start, q_end)` (wrapping midnight).
#[must_use]
pub const fn is_hour_in_quiet_window(hour: u8, q_start_hour: u8, q_end_hour: u8) -> bool {
    if q_start_hour == q_end_hour {
        return false;
    }
    if q_start_hour > q_end_hour {
        hour >= q_start_hour || hour < q_end_hour
    } else {
        hour >= q_start_hour && hour < q_end_hour
    }
}

/// Computes the next local `3x/day` digest slot timestamp strictly after `t_now`.
pub fn next_digest_slot_ms(
    t_now: Time,
    tz_name: &str,
    digest_hours_local: [u8; 3],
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

    for day_offset in 0..=1 {
        if day_offset == 1 {
            day = day
                .tomorrow()
                .map_err(|e| QuietHoursError::InvalidTimestamp(e.to_string()))?;
        }
        for &slot_hour in &digest_hours_local {
            let slot_dt = day.at(i8::try_from(slot_hour).unwrap_or(8), 0, 0, 0);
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

    /// Records one proactive notification sent to `recipient` on `local_date`.
    pub fn record_sent(&mut self, recipient: &ActorId, local_date: LocalDateKey) {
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
pub fn evaluate_proactive_notification(
    recipient: &ActorId,
    tz_name: &str,
    t_now: Time,
    tracker: &ProactiveCapTracker,
    snapshot_sent_today: u32,
    config: &ValveConfig,
) -> ProactiveEvaluation {
    let Ok(local) = evaluate_recipient_local_time(
        t_now,
        tz_name,
        config.quiet_start_hour,
        config.quiet_end_hour,
    ) else {
        return ProactiveEvaluation::RefuseInvalidTz;
    };

    let sent_today = tracker
        .count_for(recipient, local.date)
        .max(snapshot_sent_today);
    if config.proactive_cap_enabled && sent_today >= config.proactive_daily_cap {
        let scheduled_at_ms =
            next_digest_slot_ms(t_now, tz_name, config.digest_hours_local).unwrap_or(t_now);
        return ProactiveEvaluation::HoldDigest {
            reason: ValveReasonTag::DailyCapReached,
            scheduled_at_ms,
        };
    }

    if config.quiet_hours_enabled && local.in_quiet_hours {
        let scheduled_at_ms =
            next_digest_slot_ms(t_now, tz_name, config.digest_hours_local).unwrap_or(t_now);
        return ProactiveEvaluation::HoldDigest {
            reason: ValveReasonTag::QuietHoursDigest,
            scheduled_at_ms,
        };
    }

    ProactiveEvaluation::AllowImmediate {
        local_date: local.date,
    }
}
