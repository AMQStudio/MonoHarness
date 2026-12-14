//! `monoharness-web`: secure localhost-only Axum HTTP + SSE server exposing
//! the gateway owner to the embedded WebUI SPA (`web/dist`, via rust-embed).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use monoharness_gateway::{AttachmentMasterKey, AttachmentStore, GatewayOwner};
use serde_json::Value;

pub mod artifacts;
pub mod assets;
pub mod auth;
pub mod routes;
pub mod server;
pub mod sse;

pub use auth::AuthState;
pub use server::{WebConfig, WebServerHandle, build_app, start};

/// Shared application state handed to every handler.
#[derive(Clone)]
pub struct AppState {
    pub owner: Arc<GatewayOwner>,
    pub auth: Arc<AuthState>,
    pub data_dir: PathBuf,
    pub dev_proxy: Option<String>,
    pub artifacts: Arc<Mutex<artifacts::ArtifactStore>>,
    pub sessions: Arc<Mutex<artifacts::SessionsMeta>>,
    /// Scope-keyed attachment custody store (scope `web`).
    pub attachments: Arc<Mutex<AttachmentStore>>,
    /// handle -> {filename, mime_type, size_bytes, kind} for web uploads.
    pub attachment_meta: Arc<Mutex<BTreeMap<String, Value>>>,
}

impl AppState {
    /// Opens the local stores under the gateway data dir and bundles state.
    ///
    /// # Panics
    /// Panics only if the OS RNG is unavailable (token generation) — the
    /// attachment custody store falls back to an ephemeral master key, so web
    /// uploads never outlive this boot (by design: staging for chat turns).
    pub fn new(
        owner: Arc<GatewayOwner>,
        auth: Arc<AuthState>,
        data_dir: PathBuf,
        dev_proxy: Option<String>,
    ) -> Self {
        let master = AttachmentMasterKey::generate_ephemeral()
            .unwrap_or_else(|_| AttachmentMasterKey::from_secret_str("monoharness-web-ephemeral"));
        let store = AttachmentStore::open(&data_dir, master)
            .expect("attachment custody store must open under the gateway data dir");
        Self {
            owner,
            auth,
            data_dir: data_dir.clone(),
            dev_proxy,
            artifacts: Arc::new(Mutex::new(artifacts::ArtifactStore::open(&data_dir))),
            sessions: Arc::new(Mutex::new(artifacts::SessionsMeta::open(&data_dir))),
            attachments: Arc::new(Mutex::new(store)),
            attachment_meta: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }
}
