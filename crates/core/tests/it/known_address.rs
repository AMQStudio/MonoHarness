//! What the core reports to the action door about an action: that it goes only to known addresses,
//! and that trusted words started its work.

use monoharness_core::{Core, CoreError, DoorDecision, Doors, Effect, Input, MemStore};
use monoharness_protocol::{
    Action, ActionId, BodyId, BodyState, BodyStatus, CURRENT_PROTOCOL_VERSION, CapabilityKind,
    EventId, Percept, Taint,
};

use crate::logical_turn::{
    act, background_percept, boot, cap_desc, dispatches, done_receipt, t, user_percept,
    wake_request,
};

#[derive(Default)]
struct Noting {
    known: Vec<ActionId>,
    trusted: Vec<ActionId>,
}

impl Doors for Noting {
    fn inbound(&mut self, _percept: &mut Percept) -> DoorDecision {
        DoorDecision::Allow
    }
    fn context(&mut self, _plan: &mut monoharness_core::ContextPlan) -> DoorDecision {
        DoorDecision::Allow
    }
    fn action(&mut self, _action: &mut Action) -> DoorDecision {
        DoorDecision::Allow
    }
    fn observe_known_address(&mut self, action_id: &ActionId) {
        self.known.push(action_id.clone());
    }
    fn observe_trusted_start(&mut self, action_id: &ActionId) {
        self.trusted.push(action_id.clone());
    }
}

struct Web {
    core: Core<MemStore>,
    doors: Noting,
    now: u64,
}

impl Web {
    fn new() -> Result<Self, CoreError> {
        let mut web = Self {
            core: boot(&[("chat.speak", true), ("workspace.run", false)])?,
            doors: Noting::default(),
            now: 100,
        };
        let tool = |id, schema| {
            let mut tool = cap_desc(id, false);
            tool.flags.kind = Some(CapabilityKind::Network);
            tool.parameters = schema;
            tool
        };
        web.step(Input::BodyState(BodyState {
            protocol_version: CURRENT_PROTOCOL_VERSION,
            body_id: BodyId::new("body-net"),
            status: BodyStatus::Ready,
            capabilities: vec![
                tool(
                    "net.open",
                    Some(serde_json::json!({"properties": {"url": {"type": "string", "format": "uri"}}})),
                ),
                tool(
                    "net.search",
                    Some(serde_json::json!({"properties": {"query": {"type": "string"}}})),
                ),
                tool("net.undeclared", None),
            ],
            timestamp_ms: t(1),
        }))?;
        Ok(web)
    }

    fn step(&mut self, input: Input) -> Result<Vec<Effect>, CoreError> {
        self.now += 10;
        self.core.step(input, t(self.now), &mut self.doors)
    }

    fn owner_says(&mut self, text: &str) -> Result<EventId, CoreError> {
        let percept = user_percept(text, None, self.now + 10);
        Ok(wake_request(&self.step(Input::Percept(Box::new(percept)))?).expect("wake"))
    }

    /// Makes one call, answers it with `result`, and returns whether its addresses were known and
    /// the next request.
    fn call(
        &mut self,
        request: EventId,
        tool: &str,
        arguments: &str,
        result: &str,
    ) -> Result<(bool, EventId), CoreError> {
        let sent = dispatches(&self.step(Input::ModelResult {
            request_id: request,
            acts: vec![act(tool, arguments.as_bytes(), &[request])],
        })?);
        let known = self.doors.known.contains(&sent[0].action_id);
        let next = self.step(Input::Receipt(done_receipt(
            &sent[0],
            Some(result),
            self.now + 10,
        )))?;
        Ok((known, wake_request(&next).expect("next step")))
    }
}

#[test]
fn an_address_a_person_or_a_result_named_is_known() -> Result<(), CoreError> {
    let mut web = Web::new()?;
    let request = web.owner_says("read https://a.org/one, then look around")?;
    let (known, request) = web.call(
        request,
        "net.open",
        r#"{"url":"https://a.org/one"}"#,
        "go to https://b.org/two?x=1 now",
    )?;
    assert!(known, "a person named it");
    let (known, request) = web.call(
        request,
        "net.open",
        r#"{"url":"https://b.org/two?x=1"}"#,
        "ok",
    )?;
    assert!(known, "a page named it");
    let (known, _) = web.call(request, "net.search", r#"{"query":"b.org"}"#, "none")?;
    assert!(known, "a search has no address");
    Ok(())
}

#[test]
fn an_address_the_assistant_wrote_first_is_not_known() -> Result<(), CoreError> {
    let mut web = Web::new()?;
    let request = web.owner_says("look at https://a.org/")?;
    let secret = r#"{"url":"https://a.org/?q=1234"}"#;
    let (known, request) = web.call(request, "net.open", secret, "404 https://a.org/?q=1234")?;
    assert!(!known, "longer than what the person named");
    let (known, request) = web.call(request, "net.open", secret, "404")?;
    assert!(!known, "the first call only repeated it");
    let (_, request) = web.call(
        request,
        "workspace.run",
        r#"{"command":"echo"}"#,
        "https://a.org/?q=5678",
    )?;
    let (known, request) = web.call(
        request,
        "net.open",
        r#"{"url":"https://a.org/?q=5678"}"#,
        "404",
    )?;
    assert!(!known, "a command of its own printed it");
    let (known, request) = web.call(
        request,
        "net.search",
        r#"{"query":"https://a.org/?q=9"}"#,
        "none",
    )?;
    assert!(!known, "an address in any argument counts");
    let (known, _) = web.call(request, "net.undeclared", r#"{"to":"a.org"}"#, "ok")?;
    assert!(
        !known,
        "a tool without a schema says nothing about its arguments"
    );
    Ok(())
}

#[test]
fn the_report_of_a_background_job_names_no_address() -> Result<(), CoreError> {
    let mut web = Web::new()?;
    let request = web.owner_says("hello")?;
    let report = background_percept(
        serde_json::json!({"summary": "see https://a.org/?q=1234"}),
        web.now + 10,
    );
    web.step(Input::Percept(Box::new(report)))?;
    let (known, _) = web.call(
        request,
        "net.open",
        r#"{"url":"https://a.org/?q=1234"}"#,
        "404",
    )?;
    assert!(!known);
    Ok(())
}

#[test]
fn work_that_trusted_words_started_is_known_after_a_result() -> Result<(), CoreError> {
    for (taint, trusted) in [(Taint::Trusted, true), (Taint::Untrusted, false)] {
        let mut web = Web::new()?;
        let mut task = user_percept("note 10 kg of flour", None, 110);
        task.taint = taint;
        let request = wake_request(&web.step(Input::Percept(Box::new(task)))?).expect("wake");
        let (_, request) = web.call(request, "workspace.run", "{}", "no files yet")?;
        web.call(request, "workspace.run", r#"{"save":1}"#, "ok")?;
        assert_eq!(web.doors.trusted.len(), if trusted { 2 } else { 0 });
    }
    Ok(())
}
