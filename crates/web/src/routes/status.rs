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
    let mut payload = json!({
        "owner_registered": readiness.owner_registered,
        "provider_configured": readiness.provider_configured,
        "needs_setup": readiness.needs_setup,
    });
    // The path and content of the file are the host's own business on a hosted account.
    if reject_if_hosted(&s).is_none()
        && let Ok(list) = s.owner.providers_list()
        && let Some(err) = list.get("registry_error").and_then(Value::as_str)
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert("registry_error".to_owned(), json!(err));
    }
    ok_json(payload)
}

/// Setup of model accounts belongs to the host app in hosted mode.
fn reject_if_hosted(s: &AppState) -> Option<Response> {
    s.hosted.is_some().then(|| {
        err_code_json(
            StatusCode::FORBIDDEN,
            "hosted_mode",
            "model accounts are managed by the host app",
        )
    })
}

/// `GET /api/setup/detect`: access that already exists on this computer (never key material).
pub async fn setup_detect_handler(State(s): State<AppState>) -> Response {
    if let Some(resp) = reject_if_hosted(&s) {
        return resp;
    }
    match s.owner.setup_detect().await {
        Ok(v) => ok_json(v),
        Err(e) => admin_err(&e),
    }
}

/// `POST /api/setup/connect` `{provider_id | base_url, api_key?, model_id?}`: test an account,
/// then save it and select a model. A failed test answers `422` with a typed `code` and saves
/// nothing.
pub async fn setup_connect_handler(
    State(s): State<AppState>,
    Json(body): Json<ConnectRequest>,
) -> Response {
    if let Some(resp) = reject_if_hosted(&s) {
        return resp;
    }
    match s.owner.provider_connect(&body).await {
        Ok(v) => ok_json(v),
        Err(ConnectError::Admin(e)) => admin_err(&e),
        Err(ConnectError::Test {
            reason,
            detail,
            models,
        }) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "code": reason, "error": detail, "models": models })),
        )
            .into_response(),
    }
}
