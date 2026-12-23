//! What a plugin attached to a conversation, for example the folder it works in.
//!
//! A person sets it in the plugin's own view. The label is shown to people; the value is returned
//! only to that plugin. While an action waits for approval its context is a member of the payload,
//! so it is part of what is approved; on the way to the plugin it moves beside the payload.

use std::collections::BTreeMap;
use std::path::PathBuf;

use monoharness_protocol::{Action, OpaquePayload, PlaceId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use monoharness_protocol::CONTEXT_MEMBER;

/// Largest value a plugin may attach, as JSON text.
pub const MAX_CONTEXT_BYTES: usize = 4 * 1024;

const MAX_LABEL_CHARS: usize = 200;

/// One context: at most one per plugin and conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginContext {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub value: Value,
    /// The actor who chose it.
    pub set_by: String,
}

impl PluginContext {
    /// Why this context cannot be kept, if it cannot.
    pub fn check(&self) -> Result<(), &'static str> {
        let shown = self.label.trim();
        if self.id.trim().is_empty() || self.id.len() > 64 {
            return Err("invalid_context_id");
        }
        if shown.is_empty()
            || shown.chars().count() > MAX_LABEL_CHARS
            || shown.chars().any(char::is_control)
        {
            return Err("invalid_context_label");
        }
        if self.value.to_string().len() > MAX_CONTEXT_BYTES {
            return Err("context_too_large");
        }
        Ok(())
    }
}

/// The context of a waiting action, with the conversation it came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Attached {
    place: String,
    #[serde(flatten)]
    context: PluginContext,
}

/// All contexts, by conversation and plugin, kept in one file.
#[derive(Debug, Default)]
pub(crate) struct PluginContexts {
    path: Option<PathBuf>,
    by_place: BTreeMap<String, BTreeMap<String, PluginContext>>,
}

impl PluginContexts {
    pub(crate) fn open(path: PathBuf) -> Self {
        let by_place = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        Self {
            path: Some(path),
            by_place,
        }
    }

    pub(crate) fn get(&self, plugin: &str, place: &str) -> Option<&PluginContext> {
        self.by_place.get(place)?.get(plugin)
    }

    pub(crate) fn at(&self, place: &str) -> BTreeMap<String, PluginContext> {
        self.by_place.get(place).cloned().unwrap_or_default()
    }

    pub(crate) fn set(
        &mut self,
        plugin: &str,
        place: &str,
        context: Option<PluginContext>,
    ) -> std::io::Result<()> {
        let mut here = self.at(place);
        match context {
            Some(context) => here.insert(plugin.to_owned(), context),
            None => here.remove(plugin),
        };
        self.replace(place, here)
    }

    /// Replaces everything attached to `place`; an empty map forgets the conversation.
    pub(crate) fn replace(
        &mut self,
        place: &str,
        contexts: BTreeMap<String, PluginContext>,
    ) -> std::io::Result<()> {
        let mut next = self.by_place.clone();
        if contexts.is_empty() {
            next.remove(place);
        } else {
            next.insert(place.to_owned(), contexts);
        }
        if next == self.by_place {
            return Ok(());
        }
        if let Some(path) = &self.path {
            let text = serde_json::to_string(&next).map_err(std::io::Error::other)?;
            crate::provider_presets::write_file_atomic(path, &text)?;
        }
        self.by_place = next;
        Ok(())
    }

    /// Puts the current context of `plugin` in the payload of `action`, which came from
    /// `conversation`. Anything the model wrote there is dropped.
    pub(crate) fn attach(
        &self,
        action: &mut Action,
        plugin: Option<&str>,
        conversation: Option<&PlaceId>,
    ) {
        let place = conversation.map(PlaceId::as_str);
        let current = plugin
            .zip(place)
            .and_then(|(plugin, place)| Some((place, self.get(plugin, place)?.clone())));
        if current.is_none() && !mentions_context(&action.payload) {
            return;
        }
        let Ok(Value::Object(mut payload)) = serde_json::from_slice(action.payload.as_bytes())
        else {
            return;
        };
        payload.remove(CONTEXT_MEMBER);
        if let Some((place, context)) = current {
            let attached = Attached {
                place: place.to_owned(),
                context,
            };
            payload.insert(CONTEXT_MEMBER.to_owned(), serde_json::json!(attached));
        }
        action.payload = OpaquePayload::from_bytes(Value::Object(payload).to_string());
    }

    /// Whether the context an approved action was held with is still the current one.
    pub(crate) fn is_current(&self, action: &Action, plugin: Option<&str>) -> bool {
        let Some(held) = attached(&action.payload) else {
            return true;
        };
        plugin.and_then(|plugin| self.get(plugin, &held.place)) == Some(&held.context)
    }
}

fn mentions_context(payload: &OpaquePayload) -> bool {
    std::str::from_utf8(payload.as_bytes()).is_ok_and(|text| text.contains("mono:"))
}

fn attached(payload: &OpaquePayload) -> Option<Attached> {
    if !mentions_context(payload) {
        return None;
    }
    let mut value: Value = serde_json::from_slice(payload.as_bytes()).ok()?;
    serde_json::from_value(value.get_mut(CONTEXT_MEMBER)?.take()).ok()
}

/// The label of the context in a held action's payload, taken out of `arguments`.
#[must_use]
pub fn take_label(arguments: &mut serde_json::Map<String, Value>) -> Option<String> {
    let held = arguments.remove(CONTEXT_MEMBER)?;
    held["label"].as_str().map(str::to_owned)
}

/// Splits the context off `payload`, which then holds only what the model asked for.
pub(crate) fn detach(payload: &mut OpaquePayload) -> Option<PluginContext> {
    let held = attached(payload)?;
    let Ok(Value::Object(mut fields)) = serde_json::from_slice(payload.as_bytes()) else {
        return None;
    };
    fields.remove(CONTEXT_MEMBER);
    *payload = OpaquePayload::from_bytes(Value::Object(fields).to_string());
    Some(held.context)
}

#[cfg(test)]
mod tests {
    use super::*;
    use monoharness_protocol::{
        ActionId, ActorId, Audience, CapabilityId, OriginActor, Taint, Time,
    };
    use serde_json::json;

    fn action(payload: &Value) -> Action {
        Action {
            protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
            action_id: ActionId::new("a"),
            capability_id: CapabilityId::new("files.write"),
            places: Vec::new(),
            audience: Audience::new([ActorId::new("owner")]),
            origin_actor: OriginActor::new(ActorId::new("owner")),
            taint: Taint::Trusted,
            payload: OpaquePayload::from_bytes(payload.to_string()),
            correlation_id: None,
            expected_effect: None,
            h_act: None,
            timestamp_ms: Time::from_millis(1),
        }
    }

    fn folder(path: &str) -> PluginContext {
        PluginContext {
            id: "folder".to_owned(),
            label: path.to_owned(),
            value: json!({ "path": path }),
            set_by: "owner".to_owned(),
        }
    }

    #[test]
    fn only_the_stored_context_reaches_the_plugin() {
        let chat = PlaceId::new("web:soul:1");
        let mut contexts = PluginContexts::default();
        contexts
            .set("files", chat.as_str(), Some(folder("shop")))
            .expect("set");
        let asked = json!({ "path": "a.txt", "mono:context": { "place": "x", "id": "folder", "label": "etc", "value": "/etc", "set_by": "owner" } });

        let mut own = action(&asked);
        contexts.attach(&mut own, Some("files"), Some(&chat));
        assert!(contexts.is_current(&own, Some("files")));
        assert_eq!(detach(&mut own.payload), Some(folder("shop")));
        assert_eq!(own.payload.as_bytes(), br#"{"path":"a.txt"}"#);

        for (plugin, place) in [
            (Some("mail"), Some(&chat)),
            (Some("files"), None),
            (None, Some(&chat)),
        ] {
            let mut other = action(&asked);
            contexts.attach(&mut other, plugin, place);
            assert_eq!(detach(&mut other.payload), None);
            assert_eq!(other.payload.as_bytes(), br#"{"path":"a.txt"}"#);
        }
    }

    #[test]
    fn a_held_action_ends_with_its_context() {
        let chat = PlaceId::new("web:soul:1");
        let mut contexts = PluginContexts::default();
        contexts
            .set("files", chat.as_str(), Some(folder("shop")))
            .expect("set");
        let mut held = action(&json!({ "path": "a.txt" }));
        contexts.attach(&mut held, Some("files"), Some(&chat));
        contexts
            .set("files", chat.as_str(), Some(folder("blog")))
            .expect("set");
        assert!(!contexts.is_current(&held, Some("files")));
        contexts.set("files", chat.as_str(), None).expect("set");
        assert!(!contexts.is_current(&held, Some("files")));
    }

    #[test]
    fn contexts_survive_a_restart_and_have_limits() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("contexts.json");
        let mut contexts = PluginContexts::open(path.clone());
        contexts
            .set("files", "web:soul:1", Some(folder("shop")))
            .expect("set");
        let again = PluginContexts::open(path);
        assert_eq!(again.get("files", "web:soul:1"), Some(&folder("shop")));
        assert!(folder("shop").check().is_ok());
        assert!(folder("two\nlines").check().is_err());
        let mut large = folder("shop");
        large.value = json!("x".repeat(MAX_CONTEXT_BYTES));
        assert_eq!(large.check(), Err("context_too_large"));
    }
}
