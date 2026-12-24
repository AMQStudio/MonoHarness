import { Calendar, ChartColumn, Code, Database, File, FileCode, Folder, Globe, Image, Layers, Link, List, Mail, Map, MessageSquare, Paperclip, Puzzle, Search, Table, Terminal, Users, type LucideIcon } from "lucide-react";
import { useState } from "react";
import { cn } from "../lib/utils";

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

/** The symbols a plugin may name for one of its pages (`icon = "folder"`). */
const SYMBOLS: Record<string, LucideIcon> = {
  calendar: Calendar, chart: ChartColumn, code: Code, database: Database, "file-code": FileCode, file: File, folder: Folder,
  globe: Globe, image: Image, layers: Layers, link: Link, list: List, mail: Mail, map: Map, message: MessageSquare,
  paperclip: Paperclip, search: Search, table: Table, terminal: Terminal, users: Users,
};

export interface PluginIconProps {
  id: string;
  /** A symbol of the page itself; it comes before the logo of the plugin. */
  symbol?: string;
  name?: string;
  displayName?: string;
  iconUrl?: string;
  iconSvg?: string;
  size?: number;
  className?: string;
}

/**
 * Sanitizes an inline `<svg>...</svg>` string into a safe `image/svg+xml`
 * data URI, rejecting scripts, event handlers, foreignObject, and unsafe URIs.
 */
export function sanitizeSvgToDataUri(rawSvg?: string): string | null {
  if (!rawSvg) return null;
  const trimmed = rawSvg.trim();
  if (!trimmed || trimmed.length > 16384) return null;
  if (!/^<svg[\s>]/i.test(trimmed) || !/<\/svg>\s*$/i.test(trimmed)) return null;
  const lower = trimmed.toLowerCase();
  if (
    lower.includes("<script") ||
    lower.includes("<foreignobject") ||
    lower.includes("javascript:") ||
    lower.includes("data:text/html") ||
    /\son[a-z]+\s*=/.test(lower)
  ) {
    return null;
  }
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(trimmed)}`;
}

/**
 * Renders a plugin's custom logo (inline sanitized `iconSvg`, or `<img src={iconUrl} />`
 * with `onError` fallback) or a crisp rounded monogram/puzzle badge when absent or failed.
 */
export function PluginIcon({
  id,
  symbol,
  name,
  displayName,
  iconUrl,
  iconSvg,
  size = 16,
  className,
}: PluginIconProps) {
  const [failedUrls, setFailedUrls] = useState<string[]>([]);
  const label = getPluginDisplayName({ id, name, display_name: displayName });
  const svgDataUri = sanitizeSvgToDataUri(iconSvg);
  const trimmedUrl = iconUrl?.trim();
  const fallbackUrl = trimmedUrl && !failedUrls.includes(trimmedUrl) ? trimmedUrl : null;

  const Symbol = symbol ? SYMBOLS[symbol] : undefined;
  if (Symbol) return <Symbol aria-hidden="true" style={{ width: size, height: size }} className={cn("shrink-0", className)} />;

  // A logo with colours of its own is shown as it is.
  if (svgDataUri && !iconSvg?.includes("currentColor")) {
    return <img src={svgDataUri} alt="" aria-hidden="true" data-testid="plugin-icon-img" data-icon-src={svgDataUri} style={{ width: size, height: size }} className={cn("shrink-0", className)} />;
  }

  if (svgDataUri) {
    // Render inline SVG icons via CSS mask + bg-current so stroke="currentColor"
    // inherits theme foreground contrast in both Light and Dark modes.
    return (
      <span
        role="img"
        aria-hidden="true"
        data-testid="plugin-icon-img"
        data-icon-src={svgDataUri}
        style={{
          width: size,
          height: size,
          WebkitMaskImage: `url("${svgDataUri}")`,
          maskImage: `url("${svgDataUri}")`,
          WebkitMaskRepeat: "no-repeat",
          maskRepeat: "no-repeat",
          WebkitMaskPosition: "center",
          maskPosition: "center",
          WebkitMaskSize: "contain",
          maskSize: "contain",
        }}
        className={cn("inline-block shrink-0 bg-current text-fg", className)}
      />
    );
  }

  if (fallbackUrl) {
    return (
      <img
        src={fallbackUrl}
        alt=""
        width={size}
        height={size}
        aria-hidden="true"
        data-testid="plugin-icon-img"
        onError={() => setFailedUrls((prev) => (prev.includes(fallbackUrl) ? prev : [...prev, fallbackUrl]))}
        style={{ width: size, height: size }}
        className={cn("shrink-0 rounded-[4px] object-contain dark:brightness-95", className)}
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
        size <= 16 ? "text-2xs" : "text-2xs",
        className,
      )}
      aria-hidden="true"
    >
      {initial || <Puzzle className={size <= 16 ? "size-3" : "size-3.5"} aria-hidden="true" />}
    </span>
  );
}
