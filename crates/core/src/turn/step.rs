//! Sans-IO cognitive loop turn dispatcher delegating to `inbound`, `receipts`, `actions`, and `wake`.

use monoharness_protocol::Time;
use serde::{Deserialize, Serialize};

use crate::ports::{Doors, Store};
use crate::{Core, CoreError, Effect, Input};

use super::context_emit::handle_classify_result;

/// Structured outcome describing why a reasoning turn or multi-step loop terminated.
///
/// Adapted from OpenCode's step/finish classifications (`packages/core/src/session/runner/step.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnExitReason {
    Stop,
    ToolCalls,
    AwaitingApproval,
    DoomLoop,
    MaxSteps,
    Abort,
    Timeout,
    Budget,
    Error,
}

impl TurnExitReason {
    /// Canonical lowercase wire identifier emitted over SSE and stored on traces.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::ToolCalls => "tool_calls",
            Self::AwaitingApproval => "approved",
            Self::DoomLoop => "doom_loop",
            Self::MaxSteps => "max_steps",
            Self::Abort => "abort",
            Self::Timeout => "timeout",
            Self::Budget => "budget",
            Self::Error => "error",
        }
    }
}

pub(crate) fn execute_turn<S: Store>(
    core: &mut Core<S>,
    input: Input,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    let mut effects = handle_input(core, input, now, doors)?;
    effects.extend(super::workers::advance(core, now, doors)?);
    Ok(effects)
}

fn handle_input<S: Store>(
    core: &mut Core<S>,
    input: Input,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Vec<Effect>, CoreError> {
    match input {
        Input::Percept(percept) => super::inbound::handle_percept_input(core, percept, now, doors),
        Input::Receipt(receipt) => super::receipts::handle_receipt_input(core, receipt, now, doors),
        Input::CancelAction {
            action_id,
            termination_reason,
            reason_code,
            detail,
        } => super::receipts::handle_cancel_action_input(
            core,
            action_id,
            termination_reason,
            reason_code,
            detail,
            now,
            doors,
        ),
        Input::CancelTurn { correlation_id } => {
            super::logical::cancel_turn(core, &correlation_id, now, doors)
        }
        Input::AskForReport { task } => super::workers::ask_for_report(core, &task, now),
        Input::RecordTurnView {
            correlation_id,
            view,
        } => super::logical::record_view(core, &correlation_id, &view, now),
        Input::ResumeTurns { approved } => {
            super::restart::resume_turns(core, &approved, now, doors)
        }
        Input::ModelResult { request_id, acts } => {
            super::actions::handle_model_result_input(core, request_id, acts, now, doors)
        }
        Input::ClassifyResult {
            request_id,
            verdict,
        } => handle_classify_result(core, request_id, &verdict.label, now, doors),
        Input::ModelFailure { request_id, reason } => {
            super::wake::handle_model_failure_input(core, request_id, reason, now, doors)
        }
        Input::Identity(signed) => super::inbound::handle_identity_input(core, signed, now),
        Input::BodyState(body_state) => {
            super::inbound::handle_body_state_input(core, body_state, now, doors)
        }
        Input::ActorFacts(actor_facts) => {
            super::inbound::handle_actor_facts_input(core, actor_facts, now)
        }
        Input::Tick => super::wake::handle_tick_input(core, now, doors),
    }
}
