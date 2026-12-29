//! Localhost Axum HTTP + SSE server exposing the gateway owner to the embedded WebUI SPA.
//! May call `gateway`, `core`, `protocol`, `reason`, `valve`. Invariant: loopback origins only.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use monoharness_gateway::{
    AttachmentCustodyError, AttachmentMasterKey, AttachmentStore, GatewayOwner,
};
use serde_json::Value;

mod app_chat;
pub mod artifacts;
pub mod assets;
pub mod auth;
mod chat_log;
pub mod embed_server;
pub mod hosted;
pub mod plugin_ui;
pub mod routes;
pub mod server;
pub mod sse;
pub mod turn_fold;
pub mod turn_registry;
pub mod web_body;
pub mod working_context;

pub use auth::{AuthState, OwnerAuth};
pub use hosted::{HostedAuth, TenantPolicyState};
pub use server::{WebConfig, WebServerHandle, build_app, start};

/// Shared application state handed to every handler.
#[derive(Clone)]
pub struct AppState {
    pub owner: Arc<GatewayOwner>,
    pub auth: Arc<AuthState>,
    /// Local owner credentials (`web_auth.json`) + login rate limiter.
    pub owner_auth: Arc<OwnerAuth>,
    /// Plugin install/source roots scanned for `[contributes.ui]` contributions and
    /// assets (env-overridable at construction; interior-mutable for tests).
    pub plugin_roots: Arc<Mutex<Vec<PathBuf>>>,
    pub data_dir: PathBuf,
    pub dev_proxy: Option<String>,
    /// Resolved runtime source for WebUI SPA static assets.
    pub web_assets: assets::WebAssetSource,
    pub sessions: Arc<Mutex<artifacts::SessionsMeta>>,
    /// What the list of chats shows, kept up to date from the logs.
    pub(crate) chats: Arc<tokio::sync::Mutex<chat_log::ChatIndex>>,
    /// Hidden plugin UI contribution keys (`"<plugin>:<surface>:<id>"`)
    /// persisted to `web_plugin_ui.json`; applied at the contributions
    /// handler choke point so hidden menus never reach any surface.
    pub(crate) plugin_ui_hidden: Arc<Mutex<Vec<String>>>,
    /// Scope-keyed attachment custody store (scope `web`).
    pub(crate) attachments: Arc<Mutex<AttachmentStore>>,
    /// handle -> {filename, mime_type, size_bytes, kind} for web uploads.
    pub(crate) attachment_meta: Arc<Mutex<BTreeMap<String, Value>>>,
    /// Backend-owned active turn registry for disconnect resilience and SSE re-attach.
    pub turns: Arc<turn_registry::ActiveTurnRegistry>,
    /// Channel `(place, message_id)` pairs currently being classified by the director.
    pub(crate) pending_routes: Arc<Mutex<std::collections::HashSet<(String, String)>>>,
    /// Per-`(place, soul_id)` routed messages waiting to wake a channel turn.
    pub(crate) pending_wakes: Arc<routes::ChannelWakeQueue>,
    /// Approvals observed as expired or settled/unknown by the runtime so they
    /// are never re-surfaced by `GET /api/approvals`.
    pub(crate) stale_approvals: Arc<Mutex<std::collections::HashSet<String>>>,
    /// Hosted-mode verifier material; `Some` only when the data dir carries
    /// an explicit `hosted_auth.json` with `"mode": "hosted"`.
    pub hosted: Option<Arc<HostedAuth>>,
    /// Tenant-policy state (hot-reloaded). In standalone mode this stays
    /// permanently `Missing` and is never consulted for enforcement.
    pub tenant_policy: Arc<TenantPolicyState>,
    /// Broadcasts `true` when the HTTP server begins shutting down so open SSE
    /// streams terminate immediately instead of holding connections open.
    pub shutdown: tokio::sync::watch::Sender<bool>,
}

impl AppState {
    /// Opens the local stores under the gateway data dir and bundles state.
    ///
    /// Reuses the gateway's custody store for this data dir when its attachment
    /// seam has one (the `monoharness web` boot wires it first), so uploads are
    /// encrypted under the persisted master key and resolvable by gateway
    /// tools (`blob/get`, promotion). Falls back to a freshly opened store
    /// with an ephemeral master key only when no seam store is wired (tests).
    ///
    /// # Panics
    /// Panics only if the OS RNG is unavailable (token generation), the
    /// fallback custody store cannot open under the gateway data dir, or
    /// an explicitly present hosted-auth trust file is invalid (hosted
    /// mode must fail closed at startup, never downgrade to standalone).
    pub fn new(
        owner: Arc<GatewayOwner>,
        auth: Arc<AuthState>,
        data_dir: PathBuf,
        dev_proxy: Option<String>,
    ) -> Self {
        let store = owner
            .handle()
            .attachment_store_for_root(&data_dir)
            .unwrap_or_else(|| {
                open_fallback_store(&data_dir, AttachmentMasterKey::generate_ephemeral)
            });
        // Virtual in-process body declaring `chat.speak` and `chat.send_media` for `web:*`
        // places: without it Core refuses web replies when no TUI body is connected.
        web_body::register_web_body_with_attachments(Arc::clone(&owner), Some(Arc::clone(&store)));
        let hosted = hosted::load_hosted_auth(&data_dir)
            .expect("hosted auth configuration invalid; refusing to downgrade to standalone");
        let tenant_policy =
            TenantPolicyState::new(&data_dir, hosted.as_ref().map_or("", |h| h.tenant_id()));
        if hosted.is_some() {
            tenant_policy.spawn_watcher();
        }
        Self {
            owner,
            auth,
            hosted,
            tenant_policy,
            owner_auth: Arc::new(OwnerAuth::load(&data_dir)),
            plugin_roots: Arc::new(Mutex::new(plugin_ui::default_plugin_roots())),
            data_dir: data_dir.clone(),
            dev_proxy,
            web_assets: assets::discover_asset_source(),
            sessions: Arc::new(Mutex::new(artifacts::SessionsMeta::open(&data_dir))),
            chats: Arc::default(),
            plugin_ui_hidden: Arc::new(Mutex::new(plugin_ui::load_hidden_keys(&data_dir))),
            attachments: store,
            attachment_meta: Arc::new(Mutex::new(BTreeMap::new())),
            turns: Arc::new(turn_registry::ActiveTurnRegistry::with_data_dir(&data_dir)),
            pending_routes: Arc::new(Mutex::new(std::collections::HashSet::new())),
            pending_wakes: Arc::new(routes::ChannelWakeQueue::default()),
            stale_approvals: Arc::new(Mutex::new(std::collections::HashSet::new())),
            shutdown: tokio::sync::watch::channel(false).0,
        }
    }
}

/// Open custody without a gateway store. A predictable key would expose every upload.
fn open_fallback_store(
    data_dir: &Path,
    generate_key: fn() -> Result<AttachmentMasterKey, AttachmentCustodyError>,
) -> Arc<Mutex<AttachmentStore>> {
    let master = generate_key()
        .expect("OS RNG unavailable; refusing to protect attachments with a predictable key");
    let store = AttachmentStore::open(data_dir, master)
        .expect("attachment custody store must open under the gateway data dir");
    Arc::new(Mutex::new(store))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "OS RNG unavailable")]
    fn attachment_key_fails_closed_when_the_os_rng_fails() {
        let dir = tempfile::tempdir().unwrap();
        open_fallback_store(dir.path(), || {
            Err(AttachmentCustodyError::EntropyFailure(
                "no entropy".to_owned(),
            ))
        });
    }
}
