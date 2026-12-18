use super::{Result, entries, lab};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hypothesis {
    id: String,
    claim: String,
    system: String,
    status: String,
    reason: Option<String>,
    tasks: Vec<String>,
    seeds: Vec<u64>,
    profile: String,
    variants: BTreeMap<String, Variant>,
    success: Vec<Criterion>,
    judge: Option<Judge>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Judge {
    enabled: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Variant {
    config: BTreeMap<String, toml::Value>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Criterion {
    metric: String,
    kind: String,
    margin: Option<f64>,
    threshold: Option<f64>,
}

fn unique<T: Ord>(items: &[T]) -> bool {
    !items.is_empty() && items.iter().collect::<BTreeSet<_>>().len() == items.len()
}

fn parse(src: &str, tasks: &BTreeSet<&str>) -> Result<String> {
    let h: Hypothesis = toml::from_str(src)?;
    let blocked = h.status == "blocked";
    if !matches!(
        h.status.as_str(),
        "proposed" | "blocked" | "running" | "accepted" | "rejected" | "inconclusive"
    ) || (blocked && h.reason.as_deref().is_none_or(|s| s.trim().is_empty()))
        || h.claim.trim().is_empty()
        || h.system.trim().is_empty()
        || h.id.trim().is_empty()
        || !unique(&h.tasks)
        || !unique(&h.seeds)
        || h.tasks.iter().any(|id| !tasks.contains(id.as_str()))
        || h.judge.is_some_and(|j| j.enabled)
        || h.profile.trim().is_empty()
        || h.variants.len() != 2
        || !h.variants.contains_key("A")
        || !h.variants.contains_key("B")
        || h.success.is_empty()
    {
        return Err("invalid offline hypothesis".into());
    }
    crate::ensure_not_sealed_path(h.profile.as_ref())?;
    // Read the inventory at compile time without linking gateway into lab.
    let inventory = include_str!("../../../gateway/src/config_keys.rs")
        .split_once("pub const CONFIG_KEYS: &[&str] = &[")
        .and_then(|(_, s)| s.split_once("];"))
        .ok_or("missing CONFIG_KEYS")?
        .0;
    for variant in h.variants.values() {
        if !blocked && variant.config.is_empty() {
            return Err("empty variant".into());
        }
        for key in variant.config.keys() {
            if !inventory
                .lines()
                .any(|line| line.trim() == format!("{key:?},"))
            {
                return Err(format!("unknown config key {key}").into());
            }
        }
    }
    for criterion in h.success {
        let bound = match (
            criterion.kind.as_str(),
            criterion.margin,
            criterion.threshold,
        ) {
            ("relative_reduction", None, Some(x)) | ("non_inferiority", Some(x), None) => x,
            _ => return Err("invalid success criterion".into()),
        };
        if criterion.metric.trim().is_empty() || !(0.0..=1.0).contains(&bound) {
            return Err("invalid criterion metric or bound".into());
        }
    }
    Ok(h.id)
}

pub fn validate(tasks: &BTreeSet<&str>) -> Result<()> {
    let mut ids = BTreeSet::new();
    for path in entries(&lab().join("hypotheses"))? {
        if path.extension().is_some_and(|ext| ext == "toml") {
            let id = parse(&std::fs::read_to_string(&path)?, tasks)
                .map_err(|err| format!("{}: {err}", path.display()))?;
            if !ids.insert(id) {
                return Err("duplicate hypothesis id".into());
            }
        }
    }
    if ids.is_empty() {
        return Err("empty hypothesis registry".into());
    }
    println!("Validated {} hypotheses", ids.len());
    Ok(())
}
#[test]
fn hypothesis_rejects_unknown_config_key() {
    let src = include_str!("../../../../lab/hypotheses/H-001-effort-medium-vs-max.toml");
    let tasks = BTreeSet::from(["T1", "T2", "T3"]);
    assert!(parse(src, &tasks).is_ok());
    assert!(
        parse(
            &src.replace("model.reasoning_effort", "foo.invalid"),
            &tasks
        )
        .unwrap_err()
        .to_string()
        .contains("unknown config key")
    );
}
