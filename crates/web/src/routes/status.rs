//! Status, readiness and first-run setup routes.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReadinessStatus {
    owner_registered: bool,
    provider_configured: bool,
    needs_setup: bool,
}

fn readiness_status(state: &AppState) -> ReadinessStatus {
    let owner_registered = state.owner_auth.is_registered();
    let needs_setup = needs_setup(&state.owner);
    ReadinessStatus {
        owner_registered,
        provider_configured: !needs_setup,
        needs_setup,
    }
}

pub async fn status_handler(State(s): State<AppState>, headers: HeaderMap) -> Response {
    let pending = all_pending_approvals(&s).await.map_or(0, |v| v.len());
    // Never synthesize a usable CSRF token for unauthenticated callers:
    // the token is only present with a valid session (standalone) and
    // never in hosted mode, where no ambient browser credential exists.
    let csrf_token = if s.hosted.is_some() {
        String::new()
    } else {
        headers
            .get(header::COOKIE)
            .and_then(|v| session_cookie(v.to_str().ok()))
            .and_then(|id| s.auth.csrf_for_session(id))
            .unwrap_or_default()
    };
    let readiness = readiness_status(&s);
    let mut payload = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "api_version": 1,
        "kit_version_min": "0.1.0",
        "auth_mode": if s.hosted.is_some() { "hosted" } else { "standalone" },
        "capabilities": { "artifact_ownership": true },
        "csrf_token": csrf_token,
        "registered": readiness.owner_registered,
        "owner_registered": readiness.owner_registered,
        "provider_configured": readiness.provider_configured,
        "default_soul_id": default_soul_id(&s.owner),
        "needs_setup": readiness.needs_setup,
        "gateway_online": true,
        "pending_approvals": pending,
    });
    if let Some(hosted) = &s.hosted {
        let snap = s.tenant_policy.snapshot();
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("tenant_id".to_string(), json!(hosted.tenant_id()));
            obj.insert(
                "policy_state".to_string(),
                json!(match snap.kind {
                    crate::hosted::PolicyStateKind::Missing => "missing",
                    crate::hosted::PolicyStateKind::Ok => "ok",
                    crate::hosted::PolicyStateKind::Degraded => "degraded",
                }),
            );
            obj.insert(
                "policy_active_version".to_string(),
                json!(snap.active.as_ref().map(|p| p.policy_version)),
            );
            obj.insert("policy_digest".to_string(), json!(snap.digest));
        }
    }
    ok_json(payload)
}

/// Hosted tenant-policy enforcement at write points: every explicit
/// model reference in the request must be entitled. Standalone mode
/// is a no-op. Missing policy denies (deny-by-default).
pub(super) fn reject_if_model_not_entitled(s: &AppState, body: &Value) -> Option<Response> {
    s.hosted.as_ref()?;
    let mut refs = Vec::new();
    crate::hosted::collect_model_refs(body, &mut refs);
    refs.sort();
    refs.dedup();
    if refs.is_empty() {
        return None;
    }
    let snap = s.tenant_policy.snapshot();
    if snap.active.is_none() {
        return Some(err_code_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "policy_missing",
            "tenant policy is not loaded; model use is denied by default",
        ));
    }
    for (provider, model) in &refs {
        if !snap.allows_model(provider.as_deref(), model) {
            return Some(err_code_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                "policy_model_not_entitled",
                &format!("model '{model}' is not entitled for this tenant"),
            ));
        }
    }
    None
}

pub async fn setup_status_handler(State(s): State<AppState>) -> Response {
    let readiness = readiness_status(&s);
    ok_json(json!({
        "owner_registered": readiness.owner_registered,
        "provider_configured": readiness.provider_configured,
        "needs_setup": readiness.needs_setup,
    }))
}

pub async fn setup_complete_handler(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let provider = body
        .get("provider_id")
        .or_else(|| body.get("provider"))
        .and_then(Value::as_str);
    let api_key = body
        .get("api_key")
        .or_else(|| body.get("key"))
        .and_then(Value::as_str);
    if let (Some(p), Some(k)) = (provider, api_key)
        && !k.trim().is_empty()
        && let Err(e) = s.owner.secrets_set(p, k).await
    {
        return admin_err(&e);
    }
    // Wave 5 N7: onboarding may detect the key from the environment
    // (OPENROUTER_API_KEY) for display/test while the user never typed it.
    // Persist that env key into the secret store now so the chat runtime —
    // which reads secrets.toml — can use it without a manual re-save.
    if let Some(p) = provider
        && api_key.is_none_or(|k| k.trim().is_empty())
        && let Some(env_key) = s.owner.env_api_key_for(p)
    {
        let _ = s.owner.secrets_set(p, &env_key).await;
    }
    let mut patch = Map::new();
    let mut soul_patch = Map::new();
    if let Some(locale) = body.get("locale").and_then(Value::as_str)
        && matches!(locale, "en" | "id")
    {
        soul_patch.insert("language".to_owned(), json!(locale));
    }
    if let Some(name) = body.get("display_name").and_then(Value::as_str) {
        soul_patch.insert("name".to_owned(), json!(name));
    }
    if let Some(alias) = body.get("alias").and_then(Value::as_str)
        && !alias.trim().is_empty()
    {
        patch.insert("model".to_owned(), json!({ "alias": alias.trim() }));
    }
    if !soul_patch.is_empty() {
        patch.insert("soul".to_owned(), Value::Object(soul_patch));
    }
    if !patch.is_empty()
        && let Err(e) = s.owner.config_apply(&Value::Object(patch)).await
    {
        return admin_err(&e);
    }
    let _ = s.owner.config_reload().await;
    let readiness = readiness_status(&s);
    ok_json(json!({
        "ok": true,
        "owner_registered": readiness.owner_registered,
        "provider_configured": readiness.provider_configured,
        "needs_setup": readiness.needs_setup,
    }))
}
