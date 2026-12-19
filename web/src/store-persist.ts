// Browser persistence for store settings: theme, locale, sidebar, setup flag and the active soul/place selection.
import type { LocaleSetting, ThemeSetting } from "./api/types";

export function storedTheme(): ThemeSetting {
  try {
    const v = localStorage.getItem("mono_theme");
    if (v === "light" || v === "dark" || v === "system") return v;
  } catch { /* noop */ }
  return "system";
}
export function storedLocale(): LocaleSetting {
  try {
    const v = localStorage.getItem("mono_locale");
    if (v === "auto" || v === "en" || v === "id") return v;
  } catch { /* noop */ }
  return "auto";
}

// Sidebar width bounds/default are literals here (288 mirrors GOLDEN.sidebarWidthPx in
// kit/tokens.ts): the kit imports this store, so importing tokens back would cycle.
export const SIDEBAR_MIN_WIDTH = 220;
export const SIDEBAR_MAX_WIDTH = 420;
const SIDEBAR_DEFAULT_WIDTH = 288;

export function storedSidebarWidth(): number {
  try {
    const v = Number.parseInt(localStorage.getItem("mono_sidebar_width") ?? "", 10);
    if (Number.isFinite(v)) return Math.min(SIDEBAR_MAX_WIDTH, Math.max(SIDEBAR_MIN_WIDTH, v));
  } catch { /* noop */ }
  return SIDEBAR_DEFAULT_WIDTH;
}

export function storedSidebarCollapsed(): boolean {
  try {
    return localStorage.getItem("mono_sidebar_collapsed") === "1";
  } catch {
    return false;
  }
}

export function isSetupSkipped(): boolean {
  try {
    return localStorage.getItem("mono_setup_skipped") === "1";
  } catch {
    return false;
  }
}

function urlSelectionParam(name: "soul" | "place"): string | null {
  try {
    if (typeof window === "undefined") return null;
    const params = new URLSearchParams(window.location.search);
    const v = params.get(name);
    return v && v.trim() ? v.trim() : null;
  } catch {
    return null;
  }
}

export function storedActiveSoulId(): string | null {
  const fromUrl = urlSelectionParam("soul");
  if (fromUrl) return fromUrl;
  try {
    const v = sessionStorage.getItem("mono_active_soul_id");
    return v && v.trim() ? v : null;
  } catch {
    return null;
  }
}

export function storedActivePlace(soulId?: string | null): string | null {
  const fromUrl = urlSelectionParam("place");
  if (fromUrl) return fromUrl;
  try {
    if (soulId) {
      if (sessionStorage.getItem(`mono_active_draft:${soulId}`) === "1") return null;
      const bySoul = sessionStorage.getItem(`mono_active_place:${soulId}`);
      if (bySoul && bySoul.trim()) return bySoul;
    }
    const v = sessionStorage.getItem("mono_active_place");
    return v && v.trim() ? v : null;
  } catch {
    return null;
  }
}

export function persistActiveSelection(soulId: string | null, place: string | null, isDraft = false): void {
  try {
    // Active chat/soul selection is strictly per-tab (sessionStorage), never shared across tabs.
    localStorage.removeItem("mono_active_soul_id");
    localStorage.removeItem("mono_active_place");
    if (soulId) sessionStorage.setItem("mono_active_soul_id", soulId);
    else sessionStorage.removeItem("mono_active_soul_id");
    if (place) {
      sessionStorage.setItem("mono_active_place", place);
      if (soulId) {
        sessionStorage.setItem(`mono_active_place:${soulId}`, place);
        sessionStorage.removeItem(`mono_active_draft:${soulId}`);
      }
    } else {
      sessionStorage.removeItem("mono_active_place");
      if (soulId) {
        sessionStorage.removeItem(`mono_active_place:${soulId}`);
        if (isDraft) sessionStorage.setItem(`mono_active_draft:${soulId}`, "1");
        else sessionStorage.removeItem(`mono_active_draft:${soulId}`);
      }
    }
  } catch { /* noop */ }
}

export function applyTheme(theme: ThemeSetting): void {
  if (typeof document === "undefined") return;
  const prefersDark =
    typeof window !== "undefined" && window.matchMedia?.("(prefers-color-scheme: dark)").matches;
  const dark = theme === "dark" || (theme === "system" && prefersDark);
  document.documentElement.classList.toggle("dark", dark);
}

export function storedPinnedPlaces(): Record<string, string[]> {
  try {
    const raw = localStorage.getItem("mono_pinned_places");
    if (!raw) return {};
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== "object") return {};
    const out: Record<string, string[]> = {};
    for (const [k, v] of Object.entries(parsed as Record<string, unknown>)) {
      if (Array.isArray(v)) out[k] = v.filter((x): x is string => typeof x === "string");
    }
    return out;
  } catch {
    return {};
  }
}

export function persistPinnedPlaces(pinned: Record<string, string[]>): void {
  try {
    localStorage.setItem("mono_pinned_places", JSON.stringify(pinned));
  } catch { /* noop */ }
}
