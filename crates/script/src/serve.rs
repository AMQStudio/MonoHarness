//! Serves one plugin file over stdio (`monoharness.body.v1`).

use std::path::{Path, PathBuf};

use monoharness_workspace::waist2_io::{
    ActionCancelParams, ActionCancelResult, ActionExecuteParams, ActionExecuteResult,
    ApprovalResolveParams, ApprovalResolveResult, BodyDiscoverParams, BodyDiscoverResult,
    BodyHandler, BodyId, CURRENT_PROTOCOL_VERSION, CapabilityDescriptor, CapabilityFlags,
    CapabilityId, CapabilityKind, PersistentBodyRuntime, PlaceId, ReceiptOutcome,
    TerminationReason, Time, Waist2Error, capability_schema_hash, load_state_dir_from_env,
    make_terminal_receipt, sort_capabilities,
};
use serde_json::{Value, json};

use crate::engine::{self, Rights};
use crate::look::{LOGIN, text};

struct Script {
    file: PathBuf,
    looked: Value,
    state: PathBuf,
}

impl Script {
    fn id(&self) -> &str {
        text(&self.looked, "id")
    }

    fn place(&self) -> PlaceId {
        PlaceId::new(format!("{}:app", self.id()))
    }

    fn tools(&self) -> impl Iterator<Item = &Value> {
        self.looked["tools"].as_array().into_iter().flatten()
    }

    fn rights(&self, may_change: bool) -> Rights {
        let of = |key: &str| self.looked[key].as_array().into_iter().flatten();
        let mut secrets: Vec<(String, String)> = of("secrets")
            .map(|key| {
                let value = std::env::var(text(key, "env")).unwrap_or_default();
                (text(key, "name").to_owned(), value.trim().to_owned())
            })
            .collect();
        if self.looked["login"].is_object() {
            let token = crate::login::token(&self.looked, &self.state);
            secrets.push((LOGIN.to_owned(), token.unwrap_or_default()));
        }
        let hosts = of("hosts").filter_map(Value::as_str);
        Rights {
            hosts: hosts.map(str::to_owned).collect(),
            may_change,
            secrets,
            store: self.state.join("store.json"),
        }
    }
}

impl BodyHandler for Script {
    fn discover(&mut self, params: BodyDiscoverParams) -> Result<BodyDiscoverResult, Waist2Error> {
        let mut capabilities: Vec<CapabilityDescriptor> = (self.tools())
            .map(|tool| CapabilityDescriptor {
                id: CapabilityId::new(format!("{}.{}", self.id(), text(tool, "name"))),
                description: text(tool, "about").to_owned(),
                places: vec![self.place()],
                flags: CapabilityFlags {
                    kind: Some(match text(tool, "kind") {
                        "read" => CapabilityKind::Read,
                        "network" => CapabilityKind::Network,
                        _ => CapabilityKind::Write,
                    }),
                    ..CapabilityFlags::default()
                },
                typical_latency_ms: 800,
                capability_schema_hash: capability_schema_hash(tool),
                sensed_effect: None,
                parameters: Some(tool["input"].clone()),
            })
            .collect();
        sort_capabilities(&mut capabilities);
        let body_id = params.body_id;
        Ok(BodyDiscoverResult {
            body_id: body_id.unwrap_or_else(|| BodyId::new(format!("body-{}", self.id()))),
            protocol_version: CURRENT_PROTOCOL_VERSION,
            capabilities,
            places: vec![self.place()],
        })
    }

    fn execute(&mut self, p: ActionExecuteParams) -> Result<ActionExecuteResult, Waist2Error> {
        let asked = p.capability_id.as_str().split_once('.');
        let tool = asked
            .filter(|(id, _)| *id == self.id())
            .and_then(|(_, name)| self.tools().find(|tool| text(tool, "name") == name));
        let Some(tool) = tool else {
            return Err(Waist2Error::unknown_capability(&p.capability_id));
        };
        let input = serde_json::from_slice(p.payload.as_bytes()).unwrap_or_else(|_| json!({}));
        let rights = self.rights(text(tool, "kind") == "write");
        let (outcome, code, detail) =
            match engine::call(&self.file, rights, text(tool, "name"), &input) {
                Ok(value) => (ReceiptOutcome::Done, None, value.to_string()),
                Err(e) => (ReceiptOutcome::Failed, Some("PLUGIN_ERROR".to_owned()), e),
            };
        let receipt = make_terminal_receipt(
            p.action_id,
            p.capability_id,
            outcome,
            code,
            Some(detail),
            Some(TerminationReason::Normal),
            Some(1.0),
            Some(1),
            p.h_act,
            Time::from_millis(engine::now_ms()),
        );
        Ok(ActionExecuteResult {
            accepted: true,
            receipt: Some(receipt),
        })
    }

    fn cancel(&mut self, _: ActionCancelParams) -> Result<ActionCancelResult, Waist2Error> {
        Ok(ActionCancelResult {
            cancelled: false,
            receipt: None,
        })
    }

    fn resolve_approval(
        &mut self,
        _: ApprovalResolveParams,
    ) -> Result<ApprovalResolveResult, Waist2Error> {
        Ok(ApprovalResolveResult { applied: false })
    }
}

/// Answers over stdio until the gateway closes it.
pub fn run(file: &Path, looked: Value) {
    let state = load_state_dir_from_env().unwrap_or_else(|| PathBuf::from("."));
    let mut script = Script {
        file: file.to_owned(),
        looked,
        state: state.clone(),
    };
    let mut runtime = PersistentBodyRuntime::new(Some(state));
    for line in std::io::stdin().lines().map_while(Result::ok) {
        if let Some(answer) = runtime.dispatch_line(&line, &mut script) {
            let mut out = std::io::stdout().lock();
            let said = std::io::Write::write_all(&mut out, format!("{answer}\n").as_bytes());
            if said.and_then(|()| std::io::Write::flush(&mut out)).is_err() {
                return;
            }
        }
    }
}
