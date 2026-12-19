//! Work around a turn's tool results: session titles, binary deliverables, working-memory tasks, spilled tool output, safe detail projection and plugin UI labels.
use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_background_session_titler(
    owner: Arc<GatewayOwner>,
    turns: Arc<ActiveTurnRegistry>,
    sessions: Arc<std::sync::Mutex<crate::artifacts::SessionsMeta>>,
    turn_id: String,
    soul_id: String,
    place: String,
    user_prompt: String,
    assistant_text: Option<String>,
) {
    tokio::spawn(async move {
        let owner_bg = Arc::clone(&owner);
        let sid = soul_id.clone();
        let prompt = user_prompt.clone();
        let reply = assistant_text.clone();
        let generated = tokio::task::spawn_blocking(move || {
            owner_bg.generate_short_title(&sid, &prompt, reply.as_deref())
        })
        .await
        .ok()
        .flatten();
        let Some(title) = generated else {
            return;
        };
        // A slow title from an earlier turn must not overwrite a newer topic.
        if turns
            .traces_for_place(&place)
            .last()
            .is_some_and(|t| t.turn_id != turn_id)
        {
            return;
        }
        let applied = sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_auto_title(&place, &title);
        if applied {
            turns.publish(
                &turn_id,
                TurnEvent::SessionTitle {
                    place: place.clone(),
                    title: title.clone(),
                },
                now_ms(&owner),
            );
            turns.emit_global(json!({
                "type": "session_title",
                "place": place,
                "title": title,
            }));
        }
    });
}

pub(super) fn auto_register_binary_deliverables(
    owner: &Arc<GatewayOwner>,
    soul_id: &str,
    place: &str,
    attachments: &[Value],
) {
    if place == CONCIERGE_PLACE || !owner.has_live_capability("artifact.write", Some(soul_id)) {
        return;
    }
    let deliverables: Vec<(String, String)> = attachments
        .iter()
        .filter_map(|att| {
            let path = att
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let presentation = att
                .get("presentation")
                .and_then(Value::as_str)
                .unwrap_or("");
            // Durable paths can be of any type. Explicitly inline previews
            // and existing artifact references never create another record.
            if presentation == "inline" || att.get("artifact_id").is_some_and(Value::is_string) {
                return None;
            }
            let title = att
                .get("filename")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path))
                .to_owned();
            Some((path.to_owned(), title))
        })
        .collect();
    if deliverables.is_empty() {
        return;
    }
    let owner_bg = Arc::clone(owner);
    let sid = soul_id.to_owned();
    let pl = place.to_owned();
    tokio::spawn(async move {
        for (path, title) in deliverables {
            let payload = json!({
                "title": title,
                "source_path": path,
                "origin": "auto",
                "place": pl,
                "soul_id": sid,
            });
            let _ = owner_bg
                .invoke_body_capability("artifact.write", payload, Some(&sid))
                .await;
        }
    });
}

pub(super) fn parse_value_json(v: &Value) -> Option<Value> {
    match v {
        Value::Object(_) | Value::Array(_) => Some(v.clone()),
        Value::String(s) => serde_json::from_str::<Value>(s.trim()).ok(),
        _ => None,
    }
}

pub(super) fn extract_tasks_from_working_memory_payload(
    payload: Option<&Value>,
) -> Option<Vec<WorkingTask>> {
    let parsed = payload.and_then(parse_value_json)?;
    let steps = parsed
        .get("plan_steps")
        .or_else(|| parsed.get("plan"))
        .or_else(|| parsed.get("steps"))
        .and_then(Value::as_array)?;
    let mut out = Vec::new();
    for (idx, step) in steps.iter().enumerate() {
        let (title, raw_status, id, detail) = if let Some(text) = step.as_str() {
            let trimmed = text.trim();
            let (status, rest) = if let Some(rest) = trimmed.strip_prefix("[x]") {
                ("done", rest)
            } else if let Some(rest) = trimmed.strip_prefix("[>]") {
                ("in_progress", rest)
            } else if let Some(rest) = trimmed.strip_prefix("[!]") {
                ("blocked", rest)
            } else if let Some(rest) = trimmed.strip_prefix("[ ]") {
                ("pending", rest)
            } else {
                ("pending", trimmed)
            };
            (rest.trim(), status, None, None)
        } else {
            let title = step
                .get("step")
                .or_else(|| step.get("label"))
                .or_else(|| step.get("title"))
                .or_else(|| step.get("description"))
                .or_else(|| step.get("task"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let raw_status = step
                .get("status")
                .or_else(|| step.get("state"))
                .and_then(Value::as_str)
                .unwrap_or("pending");
            let id = step
                .get("id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let detail = step
                .get("detail")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            (title, raw_status, id, detail)
        };
        if title.is_empty() {
            continue;
        }
        let status = match raw_status {
            "failed" | "skipped" => WorkingTaskStatus::Failed,
            other => match monoharness_core::PlanStepStatus::from_str_ci(other) {
                Some(monoharness_core::PlanStepStatus::InProgress) => WorkingTaskStatus::InProgress,
                Some(monoharness_core::PlanStepStatus::Done) => WorkingTaskStatus::Completed,
                Some(monoharness_core::PlanStepStatus::Blocked) => WorkingTaskStatus::Blocked,
                _ => WorkingTaskStatus::Pending,
            },
        };
        out.push(WorkingTask {
            id: id.unwrap_or_else(|| format!("step-{}", idx + 1)),
            title: title.to_owned(),
            status,
            detail,
            bg_job_id: None,
        });
    }
    (!out.is_empty()).then_some(out)
}

pub(super) fn maybe_spill_tool_result(
    working: &mut crate::working_context::WorkingContext,
    data_dir: &std::path::Path,
    turn_id: &str,
    action_id: &str,
    cap_id: &str,
    raw: Option<Value>,
) -> Option<Value> {
    let val = raw?;
    match &val {
        Value::String(s) if s.len() > 8192 => {
            let res = working.spill_tool_output(data_dir, turn_id, action_id, cap_id, s, None);
            Some(Value::String(res.text))
        }
        Value::Object(_) | Value::Array(_) => {
            let serialized = val.to_string();
            if serialized.len() > 8192 {
                let res = working.spill_tool_output(
                    data_dir,
                    turn_id,
                    action_id,
                    cap_id,
                    &serialized,
                    None,
                );
                Some(Value::String(res.text))
            } else {
                Some(val)
            }
        }
        _ => Some(val),
    }
}

pub(super) fn project_safe_detail(
    raw: Option<Value>,
    mask: impl Fn(&str) -> String,
) -> Option<Value> {
    let value = raw?;
    let parsed = match parse_value_json(&value) {
        Some(parsed) => parsed,
        None => {
            let Value::String(text) = &value else {
                return None;
            };
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return None;
            }
            let preview: String = trimmed.chars().take(400).collect();
            return Some(json!({ "summary": preview }));
        }
    };
    let mut safe = serde_json::Map::new();
    let insert_field = |target: &mut serde_json::Map<String, Value>, field: &str, v: &Value| {
        let display = match v {
            Value::String(s) => json!(mask(s).chars().take(1000).collect::<String>()),
            Value::Bool(_) | Value::Number(_) => v.clone(),
            _ => return,
        };
        target.entry(field.to_owned()).or_insert(display);
    };
    for field in [
        "path",
        "filename",
        "title",
        "kind",
        "status",
        "exit_code",
        "duration_ms",
        "size_bytes",
        "count",
        "job_id",
        "mime_type",
        "query",
        "command",
        "stdout",
        "stderr",
        "summary",
        "error",
        "source_path",
        "cwd",
        "hash",
        "offset_bytes",
        "limit_bytes",
        "offset_line",
        "limit_lines",
        "head",
        "tail",
        "slug",
        "name",
        "description",
        "source",
        "scope",
        "content",
        "plugin_id",
        "enabled",
    ] {
        if let Some(v) = parsed.get(field) {
            insert_field(&mut safe, field, v);
        }
    }
    // `skill.read` returns `{ok, skill:{slug,name,description,content,...}}`;
    // flatten the skill object so the expanded tool card shows what was read
    // instead of an empty payload.
    if let Some(skill) = parsed.get("skill").and_then(Value::as_object) {
        for field in [
            "slug",
            "name",
            "description",
            "source",
            "scope",
            "content",
            "plugin_id",
            "enabled",
        ] {
            if let Some(v) = skill.get(field) {
                insert_field(&mut safe, field, v);
            }
        }
    }
    (!safe.is_empty()).then_some(Value::Object(safe))
}

pub(super) fn build_cap_ui_meta_map(state: &AppState) -> HashMap<String, CapUiEntry> {
    let mut out = HashMap::new();
    let listed = state.owner.plugins_list();
    if let Some(arr) = listed.get("plugins").and_then(Value::as_array) {
        for p in arr {
            let Some(plugin_id) = p.get("id").and_then(Value::as_str) else {
                continue;
            };
            let visual = crate::plugin_ui::resolve_plugin_visual_in_state(state, plugin_id);
            for (cap_id, meta) in &visual.capability_meta {
                out.insert(
                    cap_id.clone(),
                    CapUiEntry {
                        plugin_id: plugin_id.to_owned(),
                        activity_label_i18n: (!meta.activity_label_i18n.is_empty())
                            .then(|| meta.activity_label_i18n.clone()),
                        completed_label_i18n: (!meta.completed_label_i18n.is_empty())
                            .then(|| meta.completed_label_i18n.clone()),
                    },
                );
            }
            if let Some(caps) = p.get("capabilities").and_then(Value::as_array) {
                for c in caps {
                    let Some(cap_id) = c.as_str() else {
                        continue;
                    };
                    out.entry(cap_id.to_owned()).or_insert_with(|| CapUiEntry {
                        plugin_id: plugin_id.to_owned(),
                        activity_label_i18n: None,
                        completed_label_i18n: None,
                    });
                }
            }
        }
    }
    for (cap_id, activity_en, activity_id, completed_en, completed_id) in [
        (
            "skill.read",
            "Reading skill",
            "Membaca skill",
            "Read skill",
            "Membaca skill",
        ),
        (
            "artifact.read",
            "Reading artifact",
            "Membaca artefak",
            "Read artifact",
            "Membaca artefak",
        ),
        (
            "system.interaction_request",
            "Asking for input",
            "Menanyakan klarifikasi",
            "Asked for input",
            "Menanyakan klarifikasi",
        ),
        (
            "system.soul_manage",
            "Managing assistant",
            "Mengelola asisten",
            "Managed assistant",
            "Mengelola asisten",
        ),
        (
            "system.schedule_manage",
            "Managing schedule",
            "Mengelola jadwal",
            "Managed schedule",
            "Mengelola jadwal",
        ),
        (
            "system.status_diagnose",
            "Diagnosing status",
            "Mendiagnosis status",
            "Diagnosed status",
            "Mendiagnosis status",
        ),
        (
            "system.config_inspect",
            "Inspecting settings",
            "Memeriksa pengaturan",
            "Inspected settings",
            "Memeriksa pengaturan",
        ),
        (
            "system.config_set",
            "Updating settings",
            "Memperbarui pengaturan",
            "Updated settings",
            "Memperbarui pengaturan",
        ),
    ] {
        out.entry(cap_id.to_owned()).or_insert_with(|| {
            let mut activity = BTreeMap::new();
            activity.insert("en".to_owned(), activity_en.to_owned());
            activity.insert("id".to_owned(), activity_id.to_owned());
            let mut completed = BTreeMap::new();
            completed.insert("en".to_owned(), completed_en.to_owned());
            completed.insert("id".to_owned(), completed_id.to_owned());
            CapUiEntry {
                plugin_id: "gateway".to_owned(),
                activity_label_i18n: Some(activity),
                completed_label_i18n: Some(completed),
            }
        });
    }
    out
}
