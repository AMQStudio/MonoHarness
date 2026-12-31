//! What plugins attached to a conversation, such as the folder it works in.

use super::*;
use monoharness_gateway::plugin_context::PluginContext;
use serde::Deserialize;

/// `GET /api/sessions/{place}/contexts`: what people see of the contexts of one conversation.
pub async fn session_contexts_handler(
    State(s): State<AppState>,
    Path(place): Path<String>,
) -> Response {
    let list: Vec<Value> = s
        .owner
        .handle()
        .router()
        .contexts_at(&place)
        .into_iter()
        .map(|(plugin, context)| {
            json!({ "plugin_id": plugin, "id": context.id, "label": context.label })
        })
        .collect();
    ok_json(json!({ "contexts": list }))
}

#[derive(Deserialize)]
pub struct ContextQuery {
    place: String,
}

/// `GET /api/plugins/{id}/context?place=…`: the whole context, for the plugin's own view.
pub async fn plugin_context_get_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<ContextQuery>,
) -> Response {
    let context = s
        .owner
        .handle()
        .router()
        .contexts_at(&q.place)
        .remove(&id)
        .map(|c| json!({ "id": c.id, "label": c.label, "value": c.value }));
    ok_json(json!({ "context": context }))
}

#[derive(Deserialize)]
pub struct ContextChange {
    place: String,
    context: Option<ContextFields>,
    /// What the assistant is told about a request that ends with this change.
    #[serde(default)]
    note: Option<String>,
}

#[derive(Deserialize)]
struct ContextFields {
    id: String,
    label: String,
    #[serde(default)]
    value: Value,
}

/// `PUT /api/plugins/{id}/context`: a person sets or removes the context in the plugin's view.
/// A request of the plugin that still waits in this conversation was asked under the old one, so
/// it ends without running.
pub async fn plugin_context_put_handler(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<ContextChange>,
) -> Response {
    let Some(soul) = resolve_soul_for_task_place(&s.owner, &body.place).await else {
        return err_json(StatusCode::NOT_FOUND, "soul_not_found");
    };
    if body.context.is_some() && !s.owner.plugin_on(&soul, &id) {
        return err_json(StatusCode::NOT_FOUND, "plugin_not_found");
    }
    let context = body.context.map(|c| PluginContext {
        id: c.id,
        label: c.label.trim().to_owned(),
        value: c.value,
        set_by: s.owner.owner_actor().as_str().to_owned(),
    });
    if let Some(Err(code)) = context.as_ref().map(PluginContext::check) {
        return err_json(StatusCode::BAD_REQUEST, code);
    }
    let router = s.owner.handle().router();
    if router.contexts_at(&body.place).get(&id) == context.as_ref() {
        return ok_json(json!({ "ok": true, "ended": [] }));
    }
    if let Err(e) = router.set_context(&id, &body.place, context) {
        return admin_err(&AdminError::server(e.to_string()));
    }
    let waiting = match all_pending_approvals(&s).await {
        Ok(entries) => entries,
        Err(e) => return admin_err(&e),
    };
    let mut ended = Vec::new();
    for entry in waiting {
        let own = router.plugin_of(&entry.capability_id).as_deref() == Some(id.as_str());
        if !own || s.turns.chat_waiting_for(&entry.action_id).as_ref() != Some(&body.place) {
            continue;
        }
        let denial = json!({ "approved": false, "reason": body.note });
        approval_resolve_handler(
            State(s.clone()),
            Path(entry.action_id.clone()),
            Json(denial),
        )
        .await;
        ended.push(entry.action_id);
    }
    ok_json(json!({ "ok": true, "ended": ended }))
}
