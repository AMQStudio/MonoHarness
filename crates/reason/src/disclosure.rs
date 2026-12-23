//! Which capabilities a model with native tools is given in full and which it is told by name.

use monoharness_core::ContextSections;
use monoharness_protocol::CapabilityDescriptor;
use serde_json::{Map, Value};

/// Capabilities sent as native tools at most; the rest (last by id) are listed by name.
pub const MAX_DIRECT_TOOLS: usize = 24;
/// Above this many listed capabilities, `tool.describe` also searches by free text.
pub const SEARCHABLE_INDEX_LEN: usize = 100;
/// Returns the full description of capabilities listed by name. The core runs it.
pub const TOOL_DESCRIBE: &str = "tool.describe";
/// Runs a capability listed by name. It is replaced by that capability when the model's reply is
/// decoded, so nothing past the decoder ever sees it.
pub const TOOL_CALL: &str = "tool.call";

const SHORT_DESCRIPTION_CHARS: usize = 100;

/// The disclosed capabilities of one wake, each list sorted by id.
#[derive(Debug, Clone, Default)]
pub struct ToolDisclosure<'a> {
    pub direct: Vec<&'a CapabilityDescriptor>,
    pub on_demand: Vec<&'a CapabilityDescriptor>,
}

/// Splits the capabilities of `sections` into direct tools and the by-name index. Gateway-internal
/// ones are left out; every other one stays reachable through one of the two lists.
#[must_use]
pub fn disclose_tools(sections: &ContextSections) -> ToolDisclosure<'_> {
    let mut all: Vec<&CapabilityDescriptor> = sections
        .static_core_caps
        .iter()
        .chain(sections.dynamic_caps.iter())
        .filter(|c| !c.flags.gateway_internal)
        .collect();
    all.sort_by(|a, b| a.id.cmp(&b.id));
    all.dedup_by(|a, b| a.id == b.id);
    let (mut on_demand, mut direct): (Vec<_>, Vec<_>) =
        all.into_iter().partition(|c| c.flags.on_demand);
    if direct.len() > MAX_DIRECT_TOOLS {
        on_demand.extend(direct.split_off(MAX_DIRECT_TOOLS));
        on_demand.sort_by(|a, b| a.id.cmp(&b.id));
    }
    ToolDisclosure { direct, on_demand }
}

/// The first sentence of a capability description, cut at a word boundary when long.
#[must_use]
pub fn short_description(description: &str) -> String {
    let line = description.lines().next().unwrap_or_default().trim();
    let sentence = line.split_once(". ").map_or(line, |(first, _)| first);
    let sentence = sentence.trim_end_matches('.');
    let Some((end, _)) = sentence.char_indices().nth(SHORT_DESCRIPTION_CHARS) else {
        return sentence.to_owned();
    };
    let cut = &sentence[..end];
    let cut = cut.rsplit_once(' ').map_or(cut, |(head, _)| head);
    format!("{cut}…")
}

/// The capability and arguments a `tool.call` stands for; `None` when `capability_id` is another
/// capability or no target is named.
pub(crate) fn unwrap_tool_call(capability_id: &str, args: &Value) -> Option<(String, Value)> {
    if capability_id != TOOL_CALL && capability_id != crate::model::native_tool_name(TOOL_CALL) {
        return None;
    }
    let mut rest: Map<String, Value> = args.as_object()?.clone();
    let target = rest.remove("id")?.as_str()?.trim().to_owned();
    (!target.is_empty() && target != TOOL_CALL).then_some((target, Value::Object(rest)))
}
