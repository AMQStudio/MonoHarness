// Plugin contribution surfaces and the client-side filter that hides switched-off contributions.
import { contributionVisibilityKey, type ContributionSurface, type PluginContributions } from "./api/types";

/** All contribution surfaces (hide/show toggler + client-side filter). */
export const CONTRIBUTION_SURFACES: ContributionSurface[] = [
  "sidebar_views",
  "right_panels",
  "chat_panels",
  "message_parts",
  "composer_actions",
  "status_bar",
  "settings_sections",
  "commands",
];

/** Client-side mirror of the server visibility filter (instant feedback;
 * the server remains authoritative at the contributions choke point). */
export function filterHiddenContributions(
  contributions: PluginContributions,
  hidden: string[],
): PluginContributions {
  if (hidden.length === 0) return contributions;
  const hiddenSet = new Set(hidden);
  const out: PluginContributions = {
    sidebar_views: [],
    right_panels: [],
    chat_panels: [],
    message_parts: [],
    composer_actions: [],
    status_bar: [],
    settings_sections: [],
    commands: [],
  };
  for (const surface of CONTRIBUTION_SURFACES) {
    out[surface] = (contributions[surface] ?? []).filter(
      (c) => !hiddenSet.has(contributionVisibilityKey(c.plugin_id, surface, c.id)),
    );
  }
  return out;
}
