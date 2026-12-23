/**
 * Keeps the address in step with the view: `place` (open chat), `soul` (assistant of a new chat),
 * `settings` + `item` (open settings section, and the one thing open in it) `panel` (open side panel tab) and `page` (a page in place of the chat). Other parameters
 * are left alone. Opening something adds a history entry; closing it goes back when the entry
 * below is the same view without it.
 */
import { SETTINGS_SECTIONS, useStore } from "../store";
import type { State } from "../store-types";

const KEYS = ["place", "soul", "settings", "item", "panel", "page"] as const;
type View = Partial<Record<(typeof KEYS)[number], string>>;

function viewOfState(s: State): View {
  const soul = s.souls.find((x) => x.id === s.activeSoulId);
  return {
    ...(s.activePlace ? { place: s.activePlace } : soul && !soul.is_default ? { soul: soul.id } : {}),
    ...(s.settingsOpen ? { settings: s.settingsSection, ...(s.settingsItem ? { item: s.settingsItem } : {}) } : {}),
    ...(s.panel ? { panel: s.panel } : {}),
    ...(s.scheduledPage ? { page: "scheduled" } : {}),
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
  const section = SETTINGS_SECTIONS.find((x) => x === view.settings);
  if (section) s.setSettings(true, section, view.item);
  else if (s.settingsOpen) s.setSettings(false);
  if ((view.page === "scheduled") !== (s.scheduledPage !== null)) s.openScheduled(view.page === "scheduled" ? {} : null);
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
    const closes = (now.settings && !next.settings) || (now.panel && !next.panel) || (now.page && !next.page);
    if (!first && closes && below === url) {
      goingBack = true;
      window.history.back();
      return;
    }
    const opens = (next.settings && (now.settings !== next.settings || now.item !== next.item)) || (!now.panel && next.panel) || (!now.page && next.page) || (now.place && now.place !== next.place);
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
