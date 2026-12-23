//! The `tool.describe` act: the full description of capabilities the model was shown by name.
use super::*;

use crate::context::{bm25_like_score, normalize_tokens};

const SEARCH_RESULTS: usize = 5;

/// Describes the requested `ids` (or the best matches for `query`) among the capabilities
/// disclosed to the wake that asked; anything else is reported as not available.
pub(super) fn execute_tool_describe_act<S: Store>(
    core: &mut Core<S>,
    causing_thought: &EventRecord,
    action_rec: &EventRecord,
    action: &Action,
    primary_place: &PlaceId,
    now: Time,
    doors: &mut dyn Doors,
) -> Result<Option<Effect>, CoreError> {
    let disclosed = causing_thought
        .caused_by
        .iter()
        .find_map(|id| core.state().active_wake_snapshots.get(id))
        .map(|snapshot| &snapshot.disclosed_capabilities);
    let listed: Vec<CapabilityDescriptor> = core
        .state()
        .effective_capability_catalog()
        .into_iter()
        .filter(|c| c.active && !c.descriptor.flags.gateway_internal)
        .map(|c| c.descriptor)
        .chain([receipt_read_descriptor()])
        .filter(|d| disclosed.is_some_and(|set| set.contains(&d.id)))
        .collect();

    let args = crate::mini_json::parse(&String::from_utf8_lossy(action.payload.as_bytes()));
    let arg = |key: &str| args.as_ref().and_then(|v| v.get(key));
    let mut ids: Vec<&str> = match arg("ids") {
        Some(value) => match value.as_array() {
            Some(items) => items.iter().filter_map(|v| v.as_str()).collect(),
            None => value.as_str().into_iter().collect(),
        },
        None => Vec::new(),
    };
    if let Some(query) = arg("query").and_then(|v| v.as_str()) {
        let terms = normalize_tokens(&[query.to_owned()]);
        let mut scored: Vec<(f64, &str)> = listed
            .iter()
            .map(|d| {
                (
                    bm25_like_score(&terms, d.id.as_str(), &d.description),
                    d.id.as_str(),
                )
            })
            .filter(|(score, _)| *score > 0.0)
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        ids.extend(scored.into_iter().take(SEARCH_RESULTS).map(|(_, id)| id));
    }

    let mut lines = Vec::with_capacity(ids.len());
    let mut found = 0_u64;
    for wanted in ids {
        // Models also write an id the way its native tool is named.
        match listed
            .iter()
            .find(|d| d.id.as_str() == wanted || d.id.as_str().replace('.', "_") == wanted)
        {
            Some(descriptor) => {
                found += 1;
                lines.push(format!(
                    "{}: {}",
                    descriptor.id.as_str(),
                    descriptor.description
                ));
            }
            None => lines.push(format!("{wanted}: not available")),
        }
    }
    let text = lines.join("\n");
    let result = if found == 0 {
        Err((
            "capability_not_found",
            format!("no available capability matches the request\n{text}"),
        ))
    } else {
        Ok((text, found))
    };
    finish_core_read(core, action_rec, action, primary_place, result, now, doors)
}
