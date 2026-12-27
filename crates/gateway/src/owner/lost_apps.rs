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
        let app = self.plugin_name(&lost.plugin_id);
        self.tell_owner(soul, |language| {
            crate::notices::render_lost_app(language, &app, lost.must_be_set_up)
        })
        .await;
    }

    /// Writes into the chat of the owner with the assistant `soul`, in the owner's language.
    pub(crate) async fn tell_owner(&self, soul: &str, notice: impl FnOnce(&str) -> String) {
        let text = notice(&self.config_snapshot().soul.language);
        let said = crate::runtime::SeedSessionMessage {
            role: "assistant".to_owned(),
            text,
            timestamp_ms: self.handle().clock().now().as_millis(),
            untrusted: false,
            source: None,
        };
        let place = format!("web:{soul}");
        if let Err(err) = self.session_seed_messages(soul, &place, vec![said]).await {
            eprintln!(
                "a notice did not reach the chat of the owner: {}",
                err.message
            );
        }
    }
}
