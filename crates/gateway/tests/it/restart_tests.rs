//! What a new process does about the actions that the previous one was running.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use monoharness_core::{EventDetail, EventKind, EventRecord, Input, OUTCOME_LOST_IN_RESTART};
use monoharness_gateway::GatewayHandle;
use monoharness_protocol::{ActionId, ReceiptOutcome, StateQueryStatus, Waist2Method};
use monoharness_reason::{
    MessagePart, ModelCallFailure, ModelCallSuccess, ModelProvider, ModelRequest,
    ScriptedModelProvider, ScriptedReply,
};
use serde_json::json;
use tempfile::TempDir;

use crate::fixtures::act_reply;
use crate::gateway_tests::mpsc_tx_handle::BodyControl;
use crate::soul_isolation_tests::{
    boot_live_valve_on_disk, boot_on_disk, chat_percept, test_dir, wait_for_outcomes,
};
use crate::stop_tests::{
    connect_silent_body, connect_silent_body_with, done, next_request, start_turn, work_reply,
};

const SOULS: [&str; 2] = ["soul", "bot-a"];
const TURN: &str = "turn-1700000500000-1";

fn place(soul: &str) -> String {
    format!("work:{soul}")
}

/// Starts one action per soul and returns the files as they are while the actions run, which is
/// what a killed process leaves behind.
async fn killed_while_working() -> (TempDir, Vec<ActionId>) {
    let dir = test_dir();
    let replies = SOULS.map(|soul| ScriptedReply::text(work_reply(&place(soul))));
    let provider = Arc::new(ScriptedModelProvider::from_replies(replies));
    let (rt, owner) = boot_on_disk(dir.path(), provider).await;
    let handle = rt.handle();
    owner
        .souls_create(&json!({"soul_id": "bot-a", "idempotency_key": "restart-1"}))
        .expect("create bot-a");
    let places = SOULS.map(place);
    let (mut seen, _frames) =
        connect_silent_body(&handle, &places.each_ref().map(String::as_str), None).await;
    let mut actions = Vec::new();
    for soul in SOULS {
        start_turn(&handle, soul, TURN, "do the work", 1_700_000_500_000).await;
        let id = wait_for_outcomes(dir.path(), &handle, soul, &place(soul), &[]).await;
        assert_eq!(
            next_request(&mut seen).await,
            Some((Waist2Method::ActionExecute, id.as_str().to_owned()))
        );
        actions.push(id);
    }
    let left = test_dir();
    copy_dir(dir.path(), left.path());
    (left, actions)
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("create");
    for entry in std::fs::read_dir(from).expect("read dir").flatten() {
        let target = to.join(entry.file_name());
        let kind = entry.file_type().expect("file type");
        if kind.is_dir() {
            copy_dir(&entry.path(), &target);
        } else if kind.is_file() {
            std::fs::copy(entry.path(), target).expect("copy");
        }
    }
}

/// A message that is sent before the work goes on joins the turn it finds, and its sender has to
/// see that turn. Only the main assistant is open right after a start.
#[tokio::test(flavor = "multi_thread")]
async fn the_open_turn_of_a_closed_assistant_is_found_after_a_start() {
    let (dir, _) = killed_while_working().await;
    let (rt, owner) = boot_on_disk(dir.path(), Arc::new(ScriptedModelProvider::new())).await;
    for soul in SOULS {
        let chat = format!("web:{soul}:{TURN}");
        let open = owner.open_turn_at(soul, &chat).await.expect("read");
        let open = open.map(|turn| turn.turn_id);
        assert_eq!(open.as_deref(), Some(TURN), "{soul}");
    }
    rt.shutdown().await;
}

/// Reason codes of the receipts of `action`.
async fn reasons(handle: &GatewayHandle, soul: &str, action: &ActionId) -> Vec<Option<String>> {
    let events = handle.read_events_for_soul(Some(soul)).await;
    events
        .expect("events")
        .into_iter()
        .filter_map(|e| match e.detail {
            Some(EventDetail::Receipt {
                action_id,
                reason_code,
                ..
            }) if &action_id == action => Some(reason_code),
            _ => None,
        })
        .collect()
}

/// The next process asks the body once per action and records what it answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_settles_open_actions_with_what_the_body_knows() {
    let (left, actions) = killed_while_working().await;
    let (rt, owner) = boot_on_disk(left.path(), Arc::new(ScriptedModelProvider::new())).await;
    let handle = rt.handle();
    let places = SOULS.map(place);
    let (mut seen, _frames) = connect_silent_body(
        &handle,
        &places.each_ref().map(String::as_str),
        Some(|id| StateQueryStatus::Terminal {
            receipt: done(&id, 1_700_000_501_000),
        }),
    )
    .await;
    let resumed = owner.resume_turns().await;
    assert_eq!(
        resumed
            .iter()
            .map(|t| (t.soul_id.as_str(), t.turn_id.as_str(), t.prompt.as_str()))
            .collect::<Vec<_>>(),
        SOULS.map(|soul| (soul, TURN, "do the work"))
    );
    for (soul, action) in SOULS.iter().zip(&actions) {
        let done = [ReceiptOutcome::Done];
        let id = wait_for_outcomes(left.path(), &handle, soul, &place(soul), &done).await;
        assert_eq!(&id, action);
    }
    let mut asked = Vec::new();
    while let Ok(request) = seen.try_recv() {
        asked.push(request.0);
    }
    assert_eq!(asked, [Waist2Method::StateQuery, Waist2Method::StateQuery]);
}

/// A body that still runs the action reports the result itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_settles_open_actions_that_still_run_with_their_own_receipt() {
    let (left, actions) = killed_while_working().await;
    let (rt, owner) = boot_on_disk(left.path(), Arc::new(ScriptedModelProvider::new())).await;
    let handle = rt.handle();
    let places = SOULS.map(place);
    let (mut seen, frames) = connect_silent_body(
        &handle,
        &places.each_ref().map(String::as_str),
        Some(|_| StateQueryStatus::InFlight { progress: None }),
    )
    .await;
    owner.resume_turns().await;
    for _ in SOULS {
        let request = next_request(&mut seen).await.expect("asked");
        assert_eq!(request.0, Waist2Method::StateQuery);
    }
    for (n, action) in actions.iter().enumerate() {
        BodyControl::send_receipt(&frames, 9_001 + n as i64, done(action, 1_700_000_502_000));
    }
    for soul in SOULS {
        let done = [ReceiptOutcome::Done];
        wait_for_outcomes(left.path(), &handle, soul, &place(soul), &done).await;
    }
}

/// Nobody can tell: the body has no memory of the action, or it never comes back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_settles_open_actions_as_unknown_when_nobody_can_tell() {
    for body_returns in [true, false] {
        let (left, actions) = killed_while_working().await;
        let (rt, owner) = boot_on_disk(left.path(), Arc::new(ScriptedModelProvider::new())).await;
        let handle = rt.handle();
        let places = SOULS.map(place);
        let _body = if body_returns {
            let places = places.each_ref().map(String::as_str);
            Some(connect_silent_body(&handle, &places, Some(|_| StateQueryStatus::Unknown)).await)
        } else {
            None
        };
        owner.resume_turns().await;
        if !body_returns {
            // The limit for an answer.
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        for (soul, action) in SOULS.iter().zip(&actions) {
            let unknown = [ReceiptOutcome::Unknown];
            wait_for_outcomes(left.path(), &handle, soul, &place(soul), &unknown).await;
            assert_eq!(
                reasons(&handle, soul, action).await,
                [Some(OUTCOME_LOST_IN_RESTART.to_owned())]
            );
        }
    }
}

/// The process was killed after it handed an answer to the app of a chat. What the app never took
/// reached nobody, so the question waits for its answer again; what the app began is not said twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_that_the_app_never_took_is_owed_again() {
    const CHAT: &str = "wa:dm:1";
    let dir = test_dir();
    let answer = act_reply("chat.speak", CHAT, "Buka jam 9.");
    let provider = Arc::new(ScriptedModelProvider::from_replies([answer]));
    let (rt, _owner) = boot_on_disk(dir.path(), provider).await;
    let handle = rt.handle();
    let (mut seen, _frames) = connect_silent_body_with(&handle, "chat.speak", &[CHAT], None).await;
    let asks = chat_percept(
        CHAT,
        "per_owner",
        &["per_owner", "soul"],
        "soul",
        "jam berapa buka?",
        1_700_000_500_000,
    );
    handle
        .submit_and_wait(Input::Percept(Box::new(asks)))
        .await
        .expect("question");
    let (method, _) = next_request(&mut seen).await.expect("handed over");
    assert_eq!(method, Waist2Method::ActionExecute);
    wait_for_outcomes(dir.path(), &handle, "soul", CHAT, &[]).await;

    let never_took: fn(ActionId) -> StateQueryStatus = |_| StateQueryStatus::Unknown;
    let began: fn(ActionId) -> StateQueryStatus = |_| StateQueryStatus::InFlight { progress: None };
    for (knows, outcome) in [
        (never_took, ReceiptOutcome::Failed),
        (began, ReceiptOutcome::Unknown),
    ] {
        let left = test_dir();
        copy_dir(dir.path(), left.path());
        let (rt, owner) = boot_on_disk(left.path(), Arc::new(ScriptedModelProvider::new())).await;
        let handle = rt.handle();
        let _app = connect_silent_body_with(&handle, "chat.speak", &[CHAT], Some(knows)).await;
        owner.resume_turns().await;
        if outcome == ReceiptOutcome::Unknown {
            // The limit for an answer.
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        wait_for_outcomes(left.path(), &handle, "soul", CHAT, &[outcome]).await;
        rt.shutdown().await;
        let owed = std::fs::read_to_string(left.path().join("owed_answers.json"));
        let waits = owed.is_ok_and(|owed| owed.contains(CHAT));
        assert_eq!(waits, outcome == ReceiptOutcome::Failed, "{outcome:?}");
    }
}

/// Keeps the prompts it is asked, and never answers with an action.
#[derive(Default)]
struct Listening(Mutex<Vec<String>>);

impl ModelProvider for Listening {
    fn provider_name(&self) -> &str {
        "listening"
    }
    fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
        let prompt = request
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .filter_map(|part| match part {
                MessagePart::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        self.0.lock().expect("prompts").push(prompt);
        ScriptedModelProvider::from_replies([ScriptedReply::text(json!({"acts": []}).to_string())])
            .invoke(request)
    }
}

/// The body counts what it is told to do. After a restart with an unknown outcome the model is
/// asked what to do; the action itself is not sent again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_never_repeats_an_action() {
    // `killed_while_working` saw each action executed once.
    let (left, _) = killed_while_working().await;
    let model = Arc::new(Listening::default());
    let (rt, owner) = boot_on_disk(left.path(), Arc::clone(&model) as _).await;
    let handle = rt.handle();
    let places = SOULS.map(place);
    let (mut seen, _frames) = connect_silent_body(
        &handle,
        &places.each_ref().map(String::as_str),
        Some(|_| StateQueryStatus::Unknown),
    )
    .await;
    owner.resume_turns().await;
    assert!(owner.resume_turns().await.is_empty(), "only once per start");
    for _ in 0..200 {
        if model.0.lock().expect("prompts").len() >= SOULS.len() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let prompts = model.0.lock().expect("prompts").clone();
    assert!(
        prompts.len() >= SOULS.len(),
        "each turn goes on: {}",
        prompts.len()
    );
    for prompt in &prompts {
        assert!(
            prompt.contains("the process restarted during this turn"),
            "{prompt}"
        );
    }
    let mut executed = 0;
    while let Ok((method, _)) = seen.try_recv() {
        executed += usize::from(method == Waist2Method::ActionExecute);
    }
    assert_eq!(executed, 0, "an action was sent again");
}

/// A request that waits for the owner's approval still waits after a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_keeps_an_action_that_waits_for_approval() {
    let dir = test_dir();
    let waiting = async |handle: &GatewayHandle| {
        for _ in 0..200 {
            let ids = handle.live_pending_approval_ids().await.expect("manager");
            if !ids.is_empty() {
                return ids;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("nothing waits for approval");
    };
    let provider = || Arc::new(crate::soul_isolation_tests::ActOnMarkerProvider);
    let (rt, _owner) = boot_live_valve_on_disk(dir.path(), provider()).await;
    let handle = rt.handle();
    start_turn(&handle, "soul", TURN, "APPROVE_A please", 1_700_000_300_000).await;
    let held = waiting(&handle).await;
    let left = test_dir();
    copy_dir(dir.path(), left.path());

    let (rt, owner) = boot_live_valve_on_disk(left.path(), provider()).await;
    let handle = rt.handle();
    let resumed = owner.resume_turns().await;
    let shown: Vec<_> = resumed.iter().map(|t| t.turn_id.as_str()).collect();
    assert_eq!(shown, [TURN], "the chat shows that it still waits");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(waiting(&handle).await, held);
    let events = handle.read_events().await.expect("events");
    let wakes = |e: &&EventRecord| matches!(e.kind, EventKind::WakeStarted);
    assert_eq!(
        events.iter().filter(wakes).count(),
        1,
        "the turn only waits"
    );
    let settled = events.iter().any(|e| {
        matches!(&e.detail, Some(EventDetail::Receipt { action_id, outcome, .. })
            if held.contains(&action_id.as_str().to_owned()) && *outcome != ReceiptOutcome::Held)
    });
    assert!(!settled, "the held action got a result");
}

/// Starts a Telegram/WhatsApp-style turn (no client turn id / `correlation_id`) and copies the
/// disk state while the model call is still in flight or after it has already answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_repeats_interrupted_channel_model_call_once_and_not_when_answered() {
    use monoharness_protocol::{ActorId, Audience, OpaquePayload, Percept, PlaceId, Time};
    use tokio::sync::Notify;

    struct HoldingProvider {
        calls: std::sync::atomic::AtomicUsize,
        entered: Arc<Notify>,
        gate: Arc<Notify>,
    }
    impl ModelProvider for HoldingProvider {
        fn provider_name(&self) -> &str {
            "holding"
        }
        fn invoke(&self, request: &ModelRequest) -> Result<ModelCallSuccess, ModelCallFailure> {
            let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 {
                self.entered.notify_one();
                let rt = tokio::runtime::Handle::current();
                // A test that failed before it opened the gate must end, not wait here.
                let _ = rt.block_on(async {
                    tokio::time::timeout(Duration::from_secs(20), self.gate.notified()).await
                });
            }
            let _ = request;
            ScriptedModelProvider::from_replies([ScriptedReply::text(
                json!({"acts": []}).to_string(),
            )])
            .invoke(request)
        }
    }

    let tg_place = "tg:dm:4242";
    let dir = test_dir();
    let entered = Arc::new(Notify::new());
    let gate = Arc::new(Notify::new());
    let provider = Arc::new(HoldingProvider {
        calls: std::sync::atomic::AtomicUsize::new(0),
        entered: Arc::clone(&entered),
        gate: Arc::clone(&gate),
    });
    let (rt, _owner) = boot_on_disk(dir.path(), provider).await;
    let handle = rt.handle();
    let _body = connect_silent_body(&handle, &[tg_place], None).await;
    let mut percept = Percept::minimal(
        ActorId::new("per_owner"),
        PlaceId::new(tg_place),
        Audience::new([ActorId::new("per_owner"), ActorId::new("soul")]),
        Time::from_millis(1_700_000_600_000),
        OpaquePayload::from_bytes(b"hello from telegram"),
    );
    percept.addressees = vec![ActorId::new("soul")];
    handle
        .submit_and_wait(monoharness_core::Input::Percept(Box::new(percept)))
        .await
        .expect("submit tg percept");
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("model call started");

    // Snapshot while the channel model call is interrupted mid-flight.
    let interrupted = test_dir();
    copy_dir(dir.path(), interrupted.path());
    gate.notify_one();
    rt.shutdown().await;

    // 1. Interrupted channel turn repeats its model call ONCE after restart.
    let model = Arc::new(Listening::default());
    let (rt2, owner2) = boot_on_disk(interrupted.path(), Arc::clone(&model) as _).await;
    let handle2 = rt2.handle();
    let _body2 = connect_silent_body(&handle2, &[tg_place], None).await;
    owner2.resume_turns().await;
    for _ in 0..200 {
        if !model.0.lock().expect("prompts").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let prompts = model.0.lock().expect("prompts").clone();
    assert_eq!(
        prompts.len(),
        1,
        "interrupted channel model call must repeat once after restart"
    );
    assert!(
        prompts[0].contains("the process restarted during this turn"),
        "{}",
        prompts[0]
    );
    rt2.shutdown().await;

    // 2. Now that the turn has answered, a further restart must NOT answer twice.
    let model3 = Arc::new(Listening::default());
    let (rt3, owner3) = boot_on_disk(interrupted.path(), Arc::clone(&model3) as _).await;
    let handle3 = rt3.handle();
    let _body3 = connect_silent_body(&handle3, &[tg_place], None).await;
    owner3.resume_turns().await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        model3.0.lock().expect("prompts").is_empty(),
        "answered channel turn must not answer twice after restart"
    );
    rt3.shutdown().await;
}
