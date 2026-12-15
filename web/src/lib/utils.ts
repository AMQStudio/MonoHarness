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
