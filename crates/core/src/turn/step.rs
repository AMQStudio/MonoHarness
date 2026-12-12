//! Sans-IO cognitive loop turn dispatcher delegating to `inbound`, `receipts`, `actions`, and `wake`.

use monoharness_protocol::Time;

use crate::ports::{Doors, Store};
use crate::{Core, CoreError, Effect, Input};

use super::context_emit::handle_classify_result;

pub(crate) fn execute_turn<S: Store>(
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
        Input::ModelResult { request_id, acts } => {
            super::actions::handle_model_result_input(core, request_id, acts, now, doors)
        }
        Input::ClassifyResult {
            request_id,
            verdict,
        } => handle_classify_result(core, request_id, &verdict.label, now, doors),
        Input::ModelFailure { request_id, reason } => {
            super::wake::handle_model_failure_input(core, request_id, reason, now)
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
