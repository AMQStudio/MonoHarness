export function cn(...parts: Array<string | false | null | undefined>): string {
  return parts.filter(Boolean).join(" ");
}

/** Shared keyboard-focus ring for raw interactive elements (ui/button carries its own). */
export const focusRing =
  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-fg/50";

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "0 B";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

export function timeOfDay(date = new Date()): number {
  return date.getHours();
}

/** Platform shortcut hint for the mod key (`⌘` on Apple platforms, `Ctrl` elsewhere). */
export function modHintCombo(platform?: string): string {
  const p =
    platform ??
    (typeof navigator !== "undefined" ? (navigator.platform ?? "") : "");
  return /Mac|iPhone|iPad/.test(p) ? "⌘K" : "Ctrl+K";
}

/** Platform shortcut hint for mod+shift+comma (`⌘⇧,` on Apple platforms). */
export function modShiftHintCombo(platform?: string): string {
  const p =
    platform ??
    (typeof navigator !== "undefined" ? (navigator.platform ?? "") : "");
  return /Mac|iPhone|iPad/.test(p) ? "⌘⇧," : "Ctrl+Shift+,";
}

const FULL_EFFORT_SCALE = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
const LEGACY_EFFORT_SCALE = ["low", "medium", "high"];

/** Canonical wire value for a provider-reported reasoning effort label. */
function canonicalEffort(raw: string): string {
  const v = raw.trim().toLowerCase().replace(/[\s-]+/g, "_");
  if (v === "extra_high" || v === "extrahigh" || v === "x_high") return "xhigh";
  if (v === "none" || v === "no" || v === "disabled") return "off";
  return v;
}

/**
 * Reasoning-effort options for the selected model: the model's advertised
 * `supported_efforts` (plus `off`) when present, the legacy low/medium/high
 * when the model reports no reasoning support, else the full scale. The
 * current stored value is preserved as a leading option when unlisted.
 */
export function effortOptionsForModel(
  model: { supports_reasoning?: boolean; supported_efforts?: string[] } | null | undefined,
  current: string,
): string[] {
  let options: string[];
  const advertised = (model?.supported_efforts ?? [])
    .map(canonicalEffort)
    .filter((v) => v.length > 0 && v !== "off");
  if (advertised.length > 0) {
    options = ["off", ...new Set(advertised)];
  } else if (model?.supports_reasoning === false) {
    options = [...LEGACY_EFFORT_SCALE];
  } else {
    options = [...FULL_EFFORT_SCALE];
  }
  if (current && !options.includes(current)) {
    options = [current, ...options];
  }
  return options;
}

export function displaySessionTitle(
  session: { title?: string | null; place?: string | null } | null | undefined,
  fallback: string,
): string {
  if (!session) return fallback;
  const raw = session.title?.trim() ?? "";
  if (!raw || (session.place && raw === session.place) || /^(web|cli|tui):/i.test(raw)) {
    return fallback;
  }
  return raw;
}

export const MAX_ATTACHMENT_BYTES = 50 * 1024 * 1024;

export function sortSessionsRecentFirst<T extends { last_activity_ms?: number; updated_at?: string; created_at?: string }>(
  sessions: readonly T[],
): T[] {
  const ts = (s: T) => {
    if (typeof s.last_activity_ms === "number" && Number.isFinite(s.last_activity_ms)) return s.last_activity_ms;
    const u = s.updated_at ? Date.parse(s.updated_at) : Number.NaN;
    if (Number.isFinite(u)) return u;
    const c = s.created_at ? Date.parse(s.created_at) : Number.NaN;
    return Number.isFinite(c) ? c : 0;
  };
  return [...sessions].sort((a, b) => ts(b) - ts(a));
}

export function sortArtifactsPinnedFirst<
  T extends { pinned?: boolean; updated_at_ms?: number; updated_at?: string; created_at?: string },
>(artifacts: readonly T[]): T[] {
  const ts = (a: T) => {
    if (typeof a.updated_at_ms === "number" && Number.isFinite(a.updated_at_ms)) return a.updated_at_ms;
    const u = a.updated_at ? Date.parse(a.updated_at) : Number.NaN;
    if (Number.isFinite(u)) return u;
    const c = a.created_at ? Date.parse(a.created_at) : Number.NaN;
    return Number.isFinite(c) ? c : 0;
  };
  return [...artifacts].sort((a, b) => {
    const pinDiff = Number(Boolean(b.pinned)) - Number(Boolean(a.pinned));
    if (pinDiff !== 0) return pinDiff;
    return ts(b) - ts(a);
  });
}

export function trimSlashes(value: string): string {
  let start = 0;
  let end = value.length;
  while (start < end && value.charCodeAt(start) === 47) start += 1;
  while (end > start && value.charCodeAt(end - 1) === 47) end -= 1;
  return start === 0 && end === value.length ? value : value.slice(start, end);
}

function extractMermaidTitle(trimmed: string): string | null {
  const lines = trimmed.split("\n");
  for (const line of lines) {
    const lower = line.toLowerCase();
    const accIdx = lower.indexOf("acctitle");
    if (accIdx >= 0) {
      const after = line.slice(accIdx + 8).trimStart();
      if (after.startsWith(":")) {
        const val = after.slice(1).trim();
        if (val) return val.slice(0, 72);
      }
    }
  }
  for (const line of lines) {
    const stripped = line.trimStart();
    if (stripped.length > 5 && stripped.slice(0, 5).toLowerCase() === "title") {
      const rest = stripped.slice(5);
      if (rest.length > 0 && (rest[0] === " " || rest[0] === "\t")) {
        const val = rest.trim();
        if (val) return val.slice(0, 72);
      }
    }
  }
  return null;
}

export function extractDiagramTitle(code: string, kind: string, fallback: string): string {
  const trimmed = code.trim();
  if (!trimmed) return fallback;
  if (kind === "html" || /^\s*<!doctype|^\s*<html/i.test(trimmed)) {
    const titleMatch = trimmed.match(/<title[^>]*>([^<]+)<\/title>/i) ?? trimmed.match(/<h[1-3][^>]*>([^<]+)<\/h[1-3]>/i);
    if (titleMatch?.[1]?.trim()) return titleMatch[1].trim().slice(0, 72);
    return fallback;
  }
  if (kind === "mermaid") {
    const mermaidTitle = extractMermaidTitle(trimmed);
    if (mermaidTitle) return mermaidTitle;
    const firstLine = trimmed.split("\n")[0]?.trim() ?? "";
    if (firstLine) return `Diagram — ${firstLine.slice(0, 48)}`;
  }
  const mdHeading = trimmed.match(/^#{1,3}\s+(.+)/m);
  if (mdHeading?.[1]?.trim()) return mdHeading[1].trim().slice(0, 72);
  return fallback;
}
