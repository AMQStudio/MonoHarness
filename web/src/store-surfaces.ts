// Plugin contribution surfaces and the client-side filter that hides switched-off contributions.
import { contributionVisibilityKey, type ContributionSurface, type PluginContributions, type PluginInfo } from "./api/types";

/** All contribution surfaces (hide/show toggler + client-side filter). */
export const CONTRIBUTION_SURFACES: ContributionSurface[] = [
  "sidebar_views", "right_panels", "status_bar", "settings_sections", "commands",
];

/**
 * Whether the artifacts surface is being provided by the workspace plugin
 * (enabled workspace plugin, or a workspace right-panel contribution).
 * Artifacts are a workspace capability under ALL-IS-PLUGIN: entry points
 * show gracefully only when the plugin provides them.
 */
export function workspaceSurfaceAvailable(
  plugins: PluginInfo[],
  contributions: PluginContributions | null,
  workspaceArtifactsEnabled?: boolean | null,
): boolean {
  if (workspaceArtifactsEnabled === false) return false;
  if (workspaceArtifactsEnabled === true) return true;
  return (
    plugins.some((p) => p.enabled && p.id.toLowerCase().includes("workspace")) ||
    (contributions?.right_panels ?? []).some((c) => c.plugin_id.toLowerCase().includes("workspace"))
  );
}

/** Client-side mirror of the server visibility filter (instant feedback;
 * the server remains authoritative at the contributions choke point). */
export function filterHiddenContributions(
  contributions: PluginContributions,
  hidden: string[],
): PluginContributions {
  if (hidden.length === 0) return contributions;
  const hiddenSet = new Set(hidden);
  const out: PluginContributions = { sidebar_views: [], right_panels: [], status_bar: [], settings_sections: [], commands: [] };
  for (const surface of CONTRIBUTION_SURFACES) {
    out[surface] = contributions[surface].filter(
      (c) => !hiddenSet.has(contributionVisibilityKey(c.plugin_id, surface, c.id)),
    );
  }
  return out;
}
