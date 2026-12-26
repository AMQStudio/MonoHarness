// Browser persistence for store settings: theme, locale, sidebar, setup flag and the active soul/place selection.
import type { LocaleSetting, ThemeSetting } from "./api/types";
import { PHONE } from "./lib/useMedia";
import type { PaneWidths } from "./store-types";

export function isPhoneViewport(): boolean {
  return typeof window !== "undefined" && typeof window.matchMedia === "function" && window.matchMedia(PHONE).matches;
}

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

export function storedSidebarCollapsed(): boolean {
  try {
    return localStorage.getItem("mono_sidebar_collapsed") === "1";
  } catch {
    return false;
  }
}

const PANE_WIDTHS_KEY = "mono_pane_widths";

export function storedPaneWidths(): PaneWidths {
  const width = (v: unknown) => (typeof v === "number" && Number.isFinite(v) && v > 0 ? v : null);
  try {
    const v = JSON.parse(localStorage.getItem(PANE_WIDTHS_KEY) ?? "{}") as Partial<PaneWidths>;
    return { sidebar: width(v.sidebar), panel: width(v.panel) };
  } catch {
    return { sidebar: null, panel: null };
  }
}

export function storePaneWidths(widths: PaneWidths): void {
  try { localStorage.setItem(PANE_WIDTHS_KEY, JSON.stringify(widths)); } catch { /* noop */ }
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

/** The conversation this tab was in: the link names it; on phones without a link the list opens first. */
export function storedActivePlace(): string | null {
  const fromUrl = urlSelectionParam("place");
  if (fromUrl) return fromUrl;
  if (isPhoneViewport()) return null;
  try { return sessionStorage.getItem("mono_active_place"); } catch { return null; }
}

export function persistActivePlace(place: string): void {
  try { sessionStorage.setItem("mono_active_place", place); } catch { /* noop */ }
}

export function applyTheme(theme: ThemeSetting): void {
  if (typeof document === "undefined") return;
  const prefersDark =
    typeof window !== "undefined" && window.matchMedia?.("(prefers-color-scheme: dark)").matches;
  const dark = theme === "dark" || (theme === "system" && prefersDark);
  document.documentElement.classList.toggle("dark", dark);
  const meta = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]');
  if (meta) meta.setAttribute("content", dark ? "#000000" : "#efeeea");
}

export function storedPinnedPlaces(): string[] {
  try {
    const raw: unknown = JSON.parse(localStorage.getItem("mono_pinned_places") ?? "[]");
    return Array.isArray(raw) ? raw.filter((x): x is string => typeof x === "string") : [];
  } catch {
    return [];
  }
}

export function persistPinnedPlaces(pinned: string[]): void {
  try { localStorage.setItem("mono_pinned_places", JSON.stringify(pinned)); } catch { /* noop */ }
}

const DRAFTS_KEY = "mono_drafts";

export function storedDrafts(): Record<string, string> {
  try {
    const raw: unknown = JSON.parse(localStorage.getItem(DRAFTS_KEY) ?? "{}");
    return Object.fromEntries(Object.entries(raw ?? {}).filter((e): e is [string, string] => typeof e[1] === "string"));
  } catch {
    return {};
  }
}

export function persistDrafts(drafts: Record<string, string>) {
  try {
    localStorage.setItem(DRAFTS_KEY, JSON.stringify(drafts));
  } catch { /* storage can be full or switched off */ }
}

/** What this tab and browser keep of the account that signs out: its open chat, places in it, and drafts. */
export function forgetInBrowser() {
  try {
    localStorage.removeItem(DRAFTS_KEY);
    for (const key of Object.keys(sessionStorage)) if (key.startsWith("mono_")) sessionStorage.removeItem(key);
  } catch { /* noop */ }
}
