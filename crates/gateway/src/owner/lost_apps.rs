//! Tells the owner when a connected app stopped working by itself.

use tokio::sync::broadcast::error::RecvError;

use super::GatewayOwner;
use crate::souls::DEFAULT_SOUL_ID;
use crate::supervisor::LostPlugin;

impl GatewayOwner {
    /// Writes into the owner's chat about every connected app that is lost, until the gateway ends.
    pub async fn tell_about_lost_apps(&self) {
        let mut lost = self.handle().router().lost_plugins();
        loop {
            match lost.recv().await {
                Ok(app) => self.tell_about_lost_app(&app).await,
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            }
        }
    }

    async fn tell_about_lost_app(&self, lost: &LostPlugin) {
        let soul = lost.soul_id.as_deref().unwrap_or(DEFAULT_SOUL_ID);
        let config = self.config_snapshot();
        let named = (self.effective_plugins().into_iter())
            .find(|p| p.id == lost.plugin_id)
            .and_then(|p| p.display_name);
        let dirs = crate::plugins::default_plugin_candidate_dirs(self.data_dir(), &lost.plugin_id);
        let app =
            crate::resolve_plugin_display_name(&lost.plugin_id, None, named.as_deref(), &dirs);
        let said = crate::runtime::SeedSessionMessage {
            role: "assistant".to_owned(),
            text: crate::notices::render_lost_app(&config.soul.language, &app, lost.must_be_set_up),
            timestamp_ms: self.handle().clock().now().as_millis(),
            untrusted: false,
            source: None,
        };
        let place = format!("web:{soul}");
        if let Err(err) = self.session_seed_messages(soul, &place, vec![said]).await {
            eprintln!("the owner was not told that {app} is lost: {}", err.message);
        }
    }
}
