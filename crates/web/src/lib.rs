//! `monoharness-web`: secure localhost-only Axum HTTP + SSE server exposing
//! the gateway owner to the embedded WebUI SPA (`web/dist`, via rust-embed).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use monoharness_gateway::{
    AttachmentMasterKey, AttachmentStore, GatewayOwner, attachment_store_for_root,
};
use serde_json::Value;

pub mod artifacts;
pub mod assets;
pub mod auth;
pub mod plugin_ui;
pub mod routes;
pub mod server;
pub mod sse;
pub mod turn_registry;
pub mod web_body;

pub use auth::{AuthState, OwnerAuth};
pub use server::{WebConfig, WebServerHandle, build_app, start};

/// Shared application state handed to every handler.
#[derive(Clone)]
pub struct AppState {
    pub owner: Arc<GatewayOwner>,
    pub auth: Arc<AuthState>,
    /// Local owner credentials (`web_auth.json`) + login rate limiter.
    pub owner_auth: Arc<OwnerAuth>,
    /// Plugin install/source roots scanned for `[ui]` contributions and
    /// assets (env-overridable at construction; interior-mutable for tests).
    pub plugin_roots: Arc<Mutex<Vec<PathBuf>>>,
    pub data_dir: PathBuf,
    pub dev_proxy: Option<String>,
    pub sessions: Arc<Mutex<artifacts::SessionsMeta>>,
    /// Hidden plugin UI contribution keys (`"<plugin>:<surface>:<id>"`)
    /// persisted to `web_plugin_ui.json`; applied at the contributions
    /// handler choke point so hidden menus never reach any surface.
    pub plugin_ui_hidden: Arc<Mutex<Vec<String>>>,
    /// Scope-keyed attachment custody store (scope `web`).
    pub attachments: Arc<Mutex<AttachmentStore>>,
    /// handle -> {filename, mime_type, size_bytes, kind} for web uploads.
    pub attachment_meta: Arc<Mutex<BTreeMap<String, Value>>>,
    /// Backend-owned active turn registry for disconnect resilience and SSE re-attach.
    pub turns: Arc<turn_registry::ActiveTurnRegistry>,
    /// Tracks providers for which automatic initial model discovery has been attempted.
    pub provider_discovery_attempted: Arc<Mutex<std::collections::BTreeSet<String>>>,
    /// Approvals observed as expired or settled/unknown by the runtime so they
    /// are never re-surfaced by `GET /api/approvals`.
    pub stale_approvals: Arc<Mutex<std::collections::HashSet<String>>>,
}

impl AppState {
    /// Opens the local stores under the gateway data dir and bundles state.
    ///
    /// Reuses the gateway-registered custody store for this data dir when one
    /// exists (the `monoharness web` boot registers it first), so uploads are
    /// encrypted under the persisted master key and resolvable by gateway
    /// tools (`blob/get`, promotion). Falls back to a freshly opened store
    /// with an ephemeral master key only when no seam was registered (tests).
    ///
    /// # Panics
    /// Panics only if the OS RNG is unavailable (token generation) or the
    /// fallback custody store cannot open under the gateway data dir.
    pub fn new(
        owner: Arc<GatewayOwner>,
        auth: Arc<AuthState>,
        data_dir: PathBuf,
        dev_proxy: Option<String>,
    ) -> Self {
        // Virtual in-process body declaring `chat.speak` for `web:*`
        // places: without it Core refuses every web reply as an
        // undisclosed capability when no TUI body is connected.
        web_body::register_web_body(Arc::clone(&owner));
        let store = attachment_store_for_root(&data_dir).unwrap_or_else(|| {
            let master = AttachmentMasterKey::generate_ephemeral().unwrap_or_else(|_| {
                AttachmentMasterKey::from_secret_str("monoharness-web-ephemeral")
            });
            Arc::new(Mutex::new(AttachmentStore::open(&data_dir, master).expect(
                "attachment custody store must open under the gateway data dir",
            )))
        });
        Self {
            owner,
            auth,
            owner_auth: Arc::new(OwnerAuth::load(&data_dir)),
            plugin_roots: Arc::new(Mutex::new(plugin_ui::default_plugin_roots())),
            data_dir: data_dir.clone(),
            dev_proxy,
            sessions: Arc::new(Mutex::new(artifacts::SessionsMeta::open(&data_dir))),
            plugin_ui_hidden: Arc::new(Mutex::new(plugin_ui::load_hidden_keys(&data_dir))),
            attachments: store,
            attachment_meta: Arc::new(Mutex::new(BTreeMap::new())),
            turns: Arc::new(turn_registry::ActiveTurnRegistry::with_data_dir(&data_dir)),
            provider_discovery_attempted: Arc::new(Mutex::new(std::collections::BTreeSet::new())),
            stale_approvals: Arc::new(Mutex::new(std::collections::HashSet::new())),
        }
    }
}
