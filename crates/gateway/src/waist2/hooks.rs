//! What plugins declare about actions: hooks that may stop one, and the kind of each capability.

use std::collections::BTreeMap;

use monoharness_protocol::{
    Action, BodyId, HookDecideParams, HookDecideResult, HookDecision, HookEvent, Waist2Headers,
    Waist2Method,
};
use tokio::task::JoinSet;

use super::{BodyConnection, BodyRouter};
use crate::logging::LogLevel;
use crate::plugins::{HookOnFailure, PluginContributes, PluginHookSpec};
use crate::sync_util::UnpoisonedMutexExt;

/// A plugin instance: its id and, when it runs for one soul only, that soul.
pub(crate) type PluginInstance = (String, Option<String>);

/// Hooks of one plugin instance. They stay declared while the plugin is down, so its
/// `on_failure` choice still counts then.
#[derive(Debug, Default)]
pub(crate) struct DeclaredHooks {
    hooks: Vec<PluginHookSpec>,
    body_id: Option<BodyId>,
}

pub(crate) type ActionHooks = BTreeMap<PluginInstance, DeclaredHooks>;

/// One question to one plugin about one action.
struct HookQuestion {
    plugin_id: String,
    hook: PluginHookSpec,
    plugin: Option<BodyConnection>,
}

impl BodyRouter {
    /// Registers the hooks of a plugin that is about to start.
    pub(crate) fn declare_hooks(&self, instance: PluginInstance, hooks: Vec<PluginHookSpec>) {
        let mut state = self.inner.lock_unpoisoned("router lock");
        if hooks.is_empty() {
            state.action_hooks.remove(&instance);
        } else {
            let body_id = None;
            state
                .action_hooks
                .insert(instance, DeclaredHooks { hooks, body_id });
        }
    }

    /// Notes that a plugin has all it needs, such as a linked phone, or had it once: from now on
    /// its assistant speaks with it alone, also while it is away.
    pub(crate) fn plugin_starts(&self, instance: PluginInstance) {
        let mut state = self.inner.lock_unpoisoned("router lock");
        state.switched_on.insert(instance);
    }

    /// Forgets a plugin that was stopped on purpose, with its hooks.
    pub(crate) fn withdraw_hooks(&self, instance: &PluginInstance) {
        let mut state = self.inner.lock_unpoisoned("router lock");
        state.switched_on.remove(instance);
        state.action_hooks.remove(instance);
    }

    /// Links a started plugin to the body it connected as, and adds the capability kinds and
    /// resources from its manifest to what the body advertised.
    pub(crate) fn plugin_connected(
        &self,
        instance: &PluginInstance,
        body_id: &BodyId,
        contributes: &PluginContributes,
    ) {
        let capabilities = &contributes.capabilities;
        let mut state = self.inner.lock_unpoisoned("router lock");
        if let Some(declared) = state.action_hooks.get_mut(instance) {
            declared.body_id = Some(body_id.clone());
        }
        if let Some(conn) = state.bodies.get_mut(body_id) {
            conn.resources = capabilities
                .iter()
                .filter_map(|(id, meta)| Some((id.clone(), meta.resource.clone()?)))
                .collect();
            for capability in &mut conn.capabilities {
                if let Some(meta) = capabilities.get(capability.id.as_str()) {
                    capability.flags.kind = capability.flags.kind.max(meta.kind);
                }
            }
            if let Some(service) = &self.seams.pre_queue_service {
                service.index_capabilities(body_id, &conn.capabilities);
            }
        }
        state
            .body_plugins
            .insert(body_id.clone(), instance.0.clone());
        let look = crate::plugin_looks::PluginLook {
            name: state.body_display_names.get(body_id).cloned(),
            visual: (state.body_visual_metadata.get(body_id).cloned()).unwrap_or_default(),
            app: (state.bodies.get(body_id).into_iter())
                .filter(|conn| {
                    conn.capabilities()
                        .iter()
                        .any(|c| c.id.as_str() == "chat.speak")
                })
                .flat_map(|conn| &conn.places)
                .filter_map(|place| Some(place.as_str().split_once(':')?.0))
                .find(|app| crate::concierge::chats::is_connected_app(&format!("{app}:")))
                .map(ToOwned::to_owned),
            ..Default::default()
        };
        state.looks.remember(&instance.0, look);
        state
            .context_defaults
            .insert(body_id.clone(), contributes.context.default_label.clone());
        state
            .manifest_capabilities
            .insert(body_id.clone(), capabilities.clone());
    }

    /// Asks every plugin with a hook on this capability, all at once. Returns why the action
    /// must not be sent, if one of them says so.
    pub(crate) async fn stopped_by_hook(
        &self,
        action: &Action,
        soul_id: Option<&str>,
    ) -> Option<String> {
        let questions: Vec<HookQuestion> = {
            let state = self.inner.lock_unpoisoned("router lock");
            state
                .action_hooks
                .iter()
                .filter(|((_, soul), _)| soul.is_none() || soul.as_deref() == soul_id)
                .flat_map(|((plugin_id, _), declared)| {
                    let plugin = declared
                        .body_id
                        .as_ref()
                        .and_then(|body_id| state.bodies.get(body_id));
                    declared
                        .hooks
                        .iter()
                        .filter(|hook| hook.capability_id == action.capability_id.as_str())
                        .map(move |hook| HookQuestion {
                            plugin_id: plugin_id.clone(),
                            hook: hook.clone(),
                            plugin: plugin.cloned(),
                        })
                })
                .collect()
        };
        let mut answers = JoinSet::new();
        for question in questions {
            let router = self.clone();
            let action = action.clone();
            answers.spawn(async move { router.ask_hook(question, &action).await });
        }
        answers.join_all().await.into_iter().flatten().next()
    }

    async fn ask_hook(&self, question: HookQuestion, action: &Action) -> Option<String> {
        let HookQuestion {
            plugin_id,
            hook,
            plugin,
        } = question;
        let answer = match plugin {
            Some(plugin) => plugin
                .call::<_, HookDecideResult>(
                    Waist2Method::HookDecide,
                    HookDecideParams {
                        headers: Waist2Headers::new(format!(
                            "hook-{plugin_id}-{}",
                            action.action_id
                        )),
                        event: HookEvent::BeforeAction,
                        capability_id: action.capability_id.clone(),
                        action_id: action.action_id.clone(),
                        payload: action.payload.clone(),
                    },
                    hook.timeout_ms,
                    self.clock.as_ref(),
                )
                .await
                .map_err(|err| err.to_string()),
            None => Err("it is not running".to_owned()),
        };
        match answer {
            Ok(result) if result.decision == HookDecision::Allow => None,
            Ok(result) => Some(
                result
                    .reason
                    .filter(|reason| !reason.trim().is_empty())
                    .unwrap_or_else(|| format!("plugin '{plugin_id}' does not allow this action")),
            ),
            Err(err) => {
                let stops = hook.on_failure == HookOnFailure::Deny;
                self.diagnostics.log(
                    self.clock.now(),
                    LogLevel::Warn,
                    "gateway.hook",
                    &format!(
                        "plugin '{plugin_id}' gave no answer about '{}' ({err}); the action {}",
                        action.capability_id,
                        if stops { "is refused" } else { "continues" }
                    ),
                );
                stops.then(|| {
                    format!("plugin '{plugin_id}' must agree to this action and gave no answer")
                })
            }
        }
    }
}
