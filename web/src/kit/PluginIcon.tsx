import { Puzzle } from "lucide-react";
import { useState } from "react";
import { cn } from "@/lib/utils";

// Acronym styling only — brand/product display names come from the plugin
// manifest/catalog (server-resolved), never a client-side brand map.
const WORD_OVERRIDES: Record<string, string> = {
  mcp: "MCP",
  ros2: "ROS2",
  a2a: "A2A",
  ai: "AI",
  api: "API",
  ui: "UI",
  oauth: "OAuth",
};

/**
 * Converts a raw plugin id or unformatted slug (e.g. `home-guard-prototype`)
 * into clean Title Case while preserving already-formatted display names.
 */
export function humanizePluginName(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) return "";
  // Preserve already-formatted names that contain spaces or uppercase letters
  // (e.g. "Home Guard Pro", "WhatsApp", "MCP Bridge").
  if (/[\sA-Z]/.test(trimmed)) {
    return trimmed;
  }
  const words = trimmed
    .split(/[-_]+/)
    .filter(Boolean)
    .map((part) => {
      const lower = part.toLowerCase();
      if (lower in WORD_OVERRIDES) return WORD_OVERRIDES[lower];
      return lower.charAt(0).toUpperCase() + lower.slice(1);
    });
  return words.join(" ") || trimmed;
}

/** Resolves the clean display name for a plugin or marketplace entry. */
export function getPluginDisplayName(plugin: {
  id: string;
  name?: string;
  display_name?: string;
}): string {
  const candidate = plugin.display_name?.trim() || plugin.name?.trim() || plugin.id;
  return humanizePluginName(candidate) || plugin.id;
}

export interface PluginIconProps {
  id: string;
  name?: string;
  displayName?: string;
  iconUrl?: string;
  size?: number;
  className?: string;
}

/**
 * Renders a plugin's custom logo (`<img src={iconUrl} />` with `onError`
 * fallback) or a crisp rounded monogram/puzzle badge when absent or failed.
 */
export function PluginIcon({
  id,
  name,
  displayName,
  iconUrl,
  size = 16,
  className,
}: PluginIconProps) {
  const [failedUrl, setFailedUrl] = useState<string | null>(null);
  const label = getPluginDisplayName({ id, name, display_name: displayName });
  const trimmedUrl = iconUrl?.trim();

  if (trimmedUrl && failedUrl !== trimmedUrl) {
    return (
      <img
        src={trimmedUrl}
        alt=""
        width={size}
        height={size}
        aria-hidden="true"
        data-testid="plugin-icon-img"
        onError={() => setFailedUrl(trimmedUrl)}
        style={{ width: size, height: size }}
        className={cn("shrink-0 rounded-[4px] object-contain", className)}
      />
    );
  }

  const initialMatch = label.match(/[A-Za-z0-9]/);
  const initial = initialMatch ? initialMatch[0].toUpperCase() : "";

  return (
    <span
      style={{ width: size, height: size }}
      data-testid="plugin-icon-fallback"
      className={cn(
        "inline-flex shrink-0 items-center justify-center rounded-[5px] border border-borderstrong bg-surface2 font-semibold leading-none text-fg2",
        size <= 16 ? "text-[10px]" : "text-[11px]",
        className,
      )}
      aria-hidden="true"
    >
      {initial || <Puzzle className={size <= 16 ? "size-3" : "size-3.5"} aria-hidden="true" />}
    </span>
  );
}
