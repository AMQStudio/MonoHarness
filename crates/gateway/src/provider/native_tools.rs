//! Native tool definitions sent to providers that take tool calls.
use super::*;
use monoharness_protocol::{CapabilityDescriptor, CapabilityKind};
use monoharness_reason::NativeToolDef;

/// Explicit JSON Schema for built-in tools whose payload shape the generic
/// `{payload: string}` schema does not describe well enough for the model.
pub(super) fn native_tool_parameters_for(capability_id: &str) -> serde_json::Value {
    declared_parameters(capability_id).unwrap_or_else(monoharness_reason::native_tool_parameters)
}

/// The arguments of a built-in tool, where they are written down here.
pub(crate) fn declared_parameters(capability_id: &str) -> Option<serde_json::Value> {
    Some(match capability_id {
        "system.interaction_request" => serde_json::json!({
            "type": "object",
            "additionalProperties": true,
            "properties": {
                "kind": {
                    "type": "string",
                    "enum": ["form", "secret_input", "qr_or_code", "oauth_link", "live_status"],
                    "description": "'form' is a question with choices or free text."
                },
                "title": { "type": "string", "description": "Short." },
                "prompt": { "type": "string", "description": "The question shown to the user." },
                "key": { "type": "string", "description": "Required for 'secret_input': its name, such as SERVICE_API_KEY." },
                "plugin_id": { "type": "string", "description": "The plugin that uses the secret." },
                "fields": {
                    "type": "array",
                    "description": "Required for 'form'. options are the choices.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "key": { "type": "string" },
                            "label": { "type": "string" },
                            "description": { "type": "string" },
                            "options": { "type": "array", "items": { "type": "string" } },
                            "default_value": { "type": "string" },
                            "required": { "type": "boolean" }
                        },
                        "required": ["key", "label"]
                    }
                },
                "options": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "For a 'form' with one choice, instead of fields."
                }
            },
            "required": ["kind"]
        }),
        "receipt.read" => serde_json::json!({
            "type": "object",
            "additionalProperties": true,
            "properties": {
                "hash": { "type": "string", "description": "The id that stands in a shortened result as [artifact:blake3:<id> …]. For everything else use the tool that has it." },
                "offset_bytes": { "type": "integer", "minimum": 0, "description": "Byte offset to start reading from (cat-style)." },
                "limit_bytes": { "type": "integer", "minimum": 1, "description": "Maximum bytes to return." },
                "offset_line": { "type": "integer", "minimum": 1, "description": "1-based line offset to start reading from." },
                "limit_lines": { "type": "integer", "minimum": 1, "description": "Maximum lines to return." },
                "query": { "type": "string", "description": "Case-insensitive substring/pattern grep; returns matching lines with line numbers." },
                "pattern": { "type": "string", "description": "Alias of query." },
                "head": { "type": "integer", "minimum": 1, "description": "Return the first N lines." },
                "tail": { "type": "integer", "minimum": 1, "description": "Return the last N lines." }
            },
            "required": ["hash"]
        }),
        "task.start" => serde_json::json!({
            "type": "object",
            "properties": {
                "title": { "type": "string", "description": "A few words for the user, in their language." },
                "goal": { "type": "string" },
                "context": { "type": "string", "description": "What the task must know. It does not see this conversation." },
                "tools": { "type": "array", "items": { "type": "string" }, "description": "Only these tools; all of yours when left out." }
            },
            "required": ["title", "goal"]
        }),
        "task.report" => serde_json::json!({
            "type": "object",
            "properties": {
                "status": { "type": "string", "enum": ["completed", "incomplete", "failed"] },
                "result": { "type": "string" },
                "artifacts": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "kind": { "type": "string" },
                            "path": { "type": "string" }
                        },
                        "required": ["id"]
                    }
                },
                "decisions": { "type": "array", "items": { "type": "string" } },
                "remaining_work_or_risks": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["status", "result"]
        }),
        "chat.speak" => serde_json::json!({
            "type": "object",
            "properties": {
                "payload": { "type": "string", "description": "The reply text shown to the user." }
            },
            "required": []
        }),
        _ => return None,
    })
}

pub(super) fn native_tool_description_for(capability_id: &str, fallback: &str) -> String {
    match capability_id {
        "system.interaction_request" => format!(
            "{fallback} Use kind='form' with a non-empty fields array for a question card with options. The turn pauses until the user answers or dismisses."
        ),
        _ => fallback.to_owned(),
    }
}

/// Schema of one tool: its payload shape plus the act fields the runtime cannot fill in.
fn tool_parameters(desc: &CapabilityDescriptor, addressed: bool) -> serde_json::Value {
    let capability_id = desc.id.as_str();
    let mut schema = match &desc.parameters {
        // Speaking has one shape for every place, whatever its plugin declares.
        Some(own) if own["type"] == "object" && capability_id != "chat.speak" => {
            let mut own = own.clone();
            if !own["properties"].is_object() {
                own["properties"] = serde_json::json!({});
            }
            // Providers refuse rules at the top; the door holds a call to them.
            if let Some(own) = own.as_object_mut() {
                own.retain(|key, _| !["allOf", "anyOf", "oneOf", "not"].contains(&key.as_str()));
            }
            own
        }
        _ => native_tool_parameters_for(capability_id),
    };
    let Some(properties) = schema["properties"].as_object_mut() else {
        return schema;
    };
    if capability_id == "chat.speak" {
        properties.insert(
            "places".to_owned(),
            serde_json::json!({
                "type": "array",
                "items": { "type": "string" },
                "maxItems": 1,
                "description": "The chat it is written in, by its id from chats_read. Left out: this chat."
            }),
        );
        properties.insert(
            "people".to_owned(),
            serde_json::json!({
                "type": "array",
                "items": { "type": "string" },
                "description": "Actor ids addressed; empty for the whole room."
            }),
        );
        // Speaking unasked has to clear the speaking bar.
        if !addressed {
            properties.insert(
                "motivation".to_owned(),
                serde_json::json!({ "type": "integer", "minimum": 1, "maximum": 5 }),
            );
            properties.insert(
                "confidence_0_20".to_owned(),
                serde_json::json!({ "type": "integer", "minimum": 0, "maximum": 20 }),
            );
        }
    }
    if desc.flags.kind != Some(CapabilityKind::Read) {
        properties.insert("human_prompt".to_owned(), human_prompt_schema());
    }
    schema
}

fn human_prompt_schema() -> serde_json::Value {
    serde_json::json!({
        "type": ["string", "null"],
        "description": "One short permission question, in the user's language, saying what you are about to do."
    })
}

/// The tools of one model request.
#[derive(Debug, Default)]
pub(super) struct NativeToolSet {
    /// Sent to the provider, sorted by capability id.
    pub direct: Vec<NativeToolDef>,
    /// Listed by name in the prompt; kept to read calls of them.
    pub on_demand: Vec<NativeToolDef>,
}

/// Builds the native function tools of this wake's disclosed capabilities, plus `tool.describe`
/// and `tool.call` when any capability is only listed by name.
pub(super) fn build_native_tool_defs(plan: &ContextPlan) -> NativeToolSet {
    let default_place = plan
        .place
        .as_ref()
        .or_else(|| {
            plan.visible_scope
                .as_ref()
                .and_then(|s| s.target_place.as_ref())
        })
        .map(|p| p.as_str().to_owned());
    let def = |desc: &CapabilityDescriptor| {
        let capability_id = desc.id.as_str().to_owned();
        NativeToolDef {
            name: monoharness_reason::native_tool_name(&capability_id),
            description: native_tool_description_for(&capability_id, &desc.description),
            parameters: tool_parameters(desc, plan.turn_allocated),
            places: desc.places.iter().map(|p| p.as_str().to_owned()).collect(),
            default_place: default_place.clone(),
            capability_id,
        }
    };
    let disclosed = monoharness_reason::disclose_tools(&plan.sections);
    let mut tools = NativeToolSet {
        direct: disclosed.direct.into_iter().map(def).collect(),
        on_demand: disclosed.on_demand.into_iter().map(def).collect(),
    };
    if !tools.on_demand.is_empty() {
        let searchable = tools.on_demand.len() > monoharness_reason::SEARCHABLE_INDEX_LEN;
        tools
            .direct
            .extend(on_demand_tools(searchable, default_place));
        tools
            .direct
            .sort_by(|a, b| a.capability_id.cmp(&b.capability_id));
    }
    tools
}

/// The two tools through which capabilities listed by name are read and run.
fn on_demand_tools(searchable: bool, default_place: Option<String>) -> [NativeToolDef; 2] {
    let tool =
        |capability_id: &str, description: &str, parameters: serde_json::Value| NativeToolDef {
            name: monoharness_reason::native_tool_name(capability_id),
            capability_id: capability_id.to_owned(),
            description: description.to_owned(),
            parameters,
            places: Vec::new(),
            default_place: default_place.clone(),
        };
    let mut describe = serde_json::json!({
        "type": "object",
        "properties": { "ids": { "type": "array", "items": { "type": "string" } } },
        "required": ["ids"]
    });
    if searchable {
        describe["properties"]["query"] =
            serde_json::json!({ "type": "string", "description": "Words to search the list for." });
        describe["required"] = serde_json::json!([]);
    }
    [
        tool(
            monoharness_reason::TOOL_CALL,
            "Run a capability listed in ON_DEMAND_CAPABILITIES.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "payload": { "type": "string", "description": "Arguments as a JSON object string." },
                    "human_prompt": human_prompt_schema()
                },
                "required": ["id"]
            }),
        ),
        tool(
            monoharness_reason::TOOL_DESCRIBE,
            "Full description and payload format of capabilities listed in ON_DEMAND_CAPABILITIES.",
            describe,
        ),
    ]
}
