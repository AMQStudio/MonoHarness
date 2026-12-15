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
