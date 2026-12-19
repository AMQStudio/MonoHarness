//! Native tool definitions sent to providers that take tool calls.
use super::*;

/// Explicit JSON Schema for built-in tools whose payload shape the generic
/// `{payload: string}` schema does not describe well enough for the model.
pub(super) fn native_tool_parameters_for(capability_id: &str) -> serde_json::Value {
    match capability_id {
        "system.interaction_request" => serde_json::json!({
            "type": "object",
            "additionalProperties": true,
            "properties": {
                "kind": {
                    "type": "string",
                    "enum": ["form", "secret_input", "qr_or_code", "oauth_link", "live_status"],
                    "description": "Interaction kind. Use 'form' for a question card with choices or free text ('question' is accepted as an alias for 'form')."
                },
                "title": { "type": "string", "description": "Short card title." },
                "prompt": { "type": "string", "description": "The question shown to the user." },
                "fields": {
                    "type": "array",
                    "description": "Required for kind='form': one or more fields. Each field has key, label, optional description, optional options (choices), optional default_value, optional required.",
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
                    "description": "Shorthand for a single choice field when kind='form' (alias: choices)."
                },
                "payload": {
                    "type": "string",
                    "description": "Optional JSON-encoded arguments string (alternative to top-level args)."
                },
                "places": { "type": "array", "items": { "type": "string" } },
                "people": { "type": "array", "items": { "type": "string" } },
                "human_prompt": { "type": ["string", "null"] },
                "motivation": { "type": "integer", "minimum": 1, "maximum": 5 },
                "confidence_0_20": { "type": "integer", "minimum": 0, "maximum": 20 },
                "used_ids": { "type": "array", "items": { "type": "integer" } }
            },
            "required": ["kind"]
        }),
        "artifact.read" => serde_json::json!({
            "type": "object",
            "additionalProperties": true,
            "properties": {
                "hash": { "type": "string", "description": "Artifact hash id from a spilled tool result." },
                "offset_bytes": { "type": "integer", "minimum": 0, "description": "Byte offset to start reading from (cat-style)." },
                "limit_bytes": { "type": "integer", "minimum": 1, "description": "Maximum bytes to return." },
                "offset_line": { "type": "integer", "minimum": 1, "description": "1-based line offset to start reading from." },
                "limit_lines": { "type": "integer", "minimum": 1, "description": "Maximum lines to return." },
                "query": { "type": "string", "description": "Case-insensitive substring/pattern grep; returns matching lines with line numbers." },
                "pattern": { "type": "string", "description": "Alias of query." },
                "head": { "type": "integer", "minimum": 1, "description": "Return the first N lines." },
                "tail": { "type": "integer", "minimum": 1, "description": "Return the last N lines." },
                "payload": {
                    "type": "string",
                    "description": "Optional JSON-encoded arguments string (alternative to top-level args)."
                },
                "places": { "type": "array", "items": { "type": "string" } },
                "people": { "type": "array", "items": { "type": "string" } },
                "human_prompt": { "type": ["string", "null"] },
                "motivation": { "type": "integer", "minimum": 1, "maximum": 5 },
                "confidence_0_20": { "type": "integer", "minimum": 0, "maximum": 20 },
                "used_ids": { "type": "array", "items": { "type": "integer" } }
            },
            "required": ["hash"]
        }),
        _ => monoharness_reason::native_tool_parameters(),
    }
}

pub(super) fn native_tool_description_for(capability_id: &str, fallback: &str) -> String {
    match capability_id {
        "system.interaction_request" => format!(
            "{fallback} Ask the user a structured question and wait for their answer. Use kind='form' with a non-empty fields array for a question card with options. Example arguments: {{\"kind\":\"form\",\"title\":\"Pilih format\",\"prompt\":\"Mau dibuatkan apa?\",\"fields\":[{{\"key\":\"format\",\"label\":\"Format\",\"options\":[\"laporan\",\"ringkasan\",\"ide\"],\"required\":true}}]}}. The turn pauses until the user answers or dismisses."
        ),
        "artifact.read" => format!(
            "{fallback} Read a spilled artifact like cat/grep: pass hash plus offset_bytes/limit_bytes or offset_line/limit_lines to page through a slice, query/pattern to grep matching lines, or head/tail for the first/last lines. The result includes a next cursor when more content remains."
        ),
        _ => fallback.to_owned(),
    }
}

/// Builds native function-tool definitions from this wake's selected capabilities.
/// Gateway-internal capabilities the model must never see are excluded;
/// duplicates across static/dynamic selections collapse by capability id.
pub(super) fn build_native_tool_defs(plan: &ContextPlan) -> Vec<monoharness_reason::NativeToolDef> {
    let default_place = plan
        .place
        .as_ref()
        .or_else(|| {
            plan.visible_scope
                .as_ref()
                .and_then(|s| s.target_place.as_ref())
        })
        .map(|p| p.as_str().to_owned());
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut defs = Vec::new();
    for desc in plan
        .sections
        .static_core_caps
        .iter()
        .chain(plan.sections.dynamic_caps.iter())
    {
        if desc.flags.gateway_internal {
            continue;
        }
        let capability_id = desc.id.as_str().to_owned();
        if !seen.insert(capability_id.clone()) {
            continue;
        }
        defs.push(monoharness_reason::NativeToolDef {
            name: monoharness_reason::native_tool_name(&capability_id),
            description: native_tool_description_for(&capability_id, &desc.description),
            parameters: native_tool_parameters_for(&capability_id),
            capability_id,
            places: desc.places.iter().map(|p| p.as_str().to_owned()).collect(),
            default_place: default_place.clone(),
        });
    }
    defs
}
