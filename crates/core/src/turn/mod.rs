//! Sans-IO cognitive loop turn execution, record-first enforcement, and crash recovery.

pub(crate) mod actions;
pub(crate) mod context_emit;
mod destination;
pub(crate) mod inbound;
mod known_address;
pub(crate) mod logical;
pub(crate) mod open;
pub(crate) mod receipts;
pub(crate) mod restart;
pub(crate) mod sleep_and_beliefs;
pub(crate) mod step;
pub(crate) mod wake;
mod workers;

pub(crate) use context_emit::is_core_run_read;
pub(crate) use context_emit::refresh_waiting_plan;
pub use context_emit::{core_tool_flags, door_refusal_detail};
pub(crate) use logical::newest_words;
pub use logical::{UNREAD_MESSAGE, build_fallback_task_report};
pub(crate) use open::{open_core, run_startup_recovery, take_snapshot};
pub use restart::{has_unfinished_work, recorded_percept};
pub use sleep_and_beliefs::{ensure_night_sleep_monitor, ingest_task_report_lessons};
pub(crate) use sleep_and_beliefs::{
    execute_hard_forget_in_core, record_belief_event, record_cited_outcome_events, run_sleep_if_due,
};
pub use step::TurnExitReason;
pub(crate) use step::execute_turn;
pub(crate) use workers::turn_report;
