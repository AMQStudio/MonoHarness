/**
 * Keeps the address in step with the view: `place` (open chat), `soul` (assistant of a new chat),
 * `settings` + `scope` (open settings section) and `panel` (open side panel tab). Other parameters
 * are left alone. Opening something adds a history entry; closing it goes back when the entry
 * below is the same view without it.
 */
import { BOT_SETTINGS_TABS, GLOBAL_SETTINGS_TABS, useStore, type SettingsTab } from "../store";
import type { State } from "../store-types";

const KEYS = ["place", "soul", "settings", "scope", "panel"] as const;
type View = Partial<Record<(typeof KEYS)[number], string>>;

function viewOfState(s: State): View {
  const soul = s.souls.find((x) => x.id === s.activeSoulId);
  return {
    ...(s.activePlace ? { place: s.activePlace } : soul && !soul.is_default ? { soul: soul.id } : {}),
    ...(s.settingsOpen ? { settings: s.settingsTab, ...(s.settingsScope === "global" ? {} : { scope: s.settingsScope }) } : {}),
    ...(s.panel ? { panel: s.panel } : {}),
  };
}

function viewOfUrl(): View {
  const params = new URLSearchParams(window.location.search);
  return Object.fromEntries(KEYS.flatMap((k) => (params.get(k) ? [[k, params.get(k)]] : [])));
}

function urlOf(view: View): string {
  const params = new URLSearchParams(window.location.search);
  for (const k of KEYS) {
    if (view[k]) params.set(k, view[k]);
    else params.delete(k);
  }
  const query = params.toString();
  return `${window.location.pathname}${query ? `?${query}` : ""}${window.location.hash}`;
}

function openOverlays(view: View): void {
  const s = useStore.getState();
  const tab = [...GLOBAL_SETTINGS_TABS, ...BOT_SETTINGS_TABS].find((x) => x === view.settings) as SettingsTab | undefined;
  if (tab) s.setSettings(true, view.scope ?? "global", tab);
  else if (s.settingsOpen) s.setSettings(false);
  if ((view.panel ?? null) !== s.panel) s.openPanel(view.panel ?? null);
}

function openChat(view: View): void {
  const s = useStore.getState();
  if (view.place && view.place !== s.activePlace) {
    const owner = s.souls.find((x) => s.sessionsBySoul[x.id]?.some((c) => c.place === view.place));
    if (owner) void s.selectSession(view.place, owner.id);
  } else if (!view.place && s.activePlace) {
    s.startDraftSession(view.soul ?? s.souls.find((x) => x.is_default)?.id);
  }
}

/** Starts the sync; returns the function that ends it. */
export function syncUrlState(): () => void {
  let started = false;
  let applying = false;
  let goingBack = false;

  const sync = (s: State) => {
    if (applying || goingBack || !s.bootReady || s.initialLoading || s.souls.length === 0) return;
    const next = viewOfState(s);
    const url = urlOf(next);
    const here = urlOf(viewOfUrl());
    const first = !started;
    started = true;
    if (url === here) return;
    const now = viewOfUrl();
    const below = (window.history.state as { below?: string } | null)?.below;
    const closes = (now.settings && !next.settings) || (now.panel && !next.panel);
    if (!first && closes && below === url) {
      goingBack = true;
      window.history.back();
      return;
    }
    const opens = (!now.settings && next.settings) || (!now.panel && next.panel) || (now.place && now.place !== next.place);
    if (first || !opens) window.history.replaceState(window.history.state, "", url);
    else window.history.pushState({ ...window.history.state, below: here }, "", url);
  };

  const onPop = () => {
    if (goingBack) {
      goingBack = false;
      sync(useStore.getState());
      return;
    }
    applying = true;
    const view = viewOfUrl();
    openChat(view);
    openOverlays(view);
    applying = false;
  };

  openOverlays(viewOfUrl());
  const stop = useStore.subscribe(sync);
  sync(useStore.getState());
  window.addEventListener("popstate", onPop);
  return () => {
    stop();
    window.removeEventListener("popstate", onPop);
  };
}
