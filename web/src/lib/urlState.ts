/**
 * Keeps the browser address in step with the view: `place` (open conversation),
 * `settings` + `item` (open settings section, and the one thing open in it), `panel` (open side
 * panel tab) and `page` (a page in place of the chat, or `settings` for the phone settings menu).
 * Other parameters are left alone. Opening something adds a history entry; closing it goes back
 * when the entry below is the same view without it.
 */
import { SETTINGS_SECTIONS, useStore } from "../store";
import { isPhoneViewport } from "../store-persist";
import type { State } from "../store-types";

const KEYS = ["place", "settings", "item", "panel", "page"] as const;
type View = Partial<Record<(typeof KEYS)[number], string>>;
type HistoryState = { below?: string; monoLayers?: number[] } | null;

let layerSeq = 0;
const backLayers: { id: number; onBack: () => void }[] = [];
let backCtrl: { popLayer: () => void } | null = null;

/** Registers an overlay (such as a phone dialog) so the browser Back button closes it first. */
export function pushBackLayer(onBack: () => void): () => void {
  if (!backCtrl || !isPhoneViewport()) return () => undefined;
  const id = ++layerSeq;
  backLayers.push({ id, onBack });
  const prev = (window.history.state as HistoryState) ?? {};
  const monoLayers = [...(prev.monoLayers ?? []), id];
  window.history.pushState({ ...prev, monoLayers }, "", window.location.href);
  return () => {
    const idx = backLayers.findIndex((x) => x.id === id);
    if (idx >= 0) backLayers.splice(idx, 1);
    const cur = (window.history.state as HistoryState)?.monoLayers ?? [];
    if (cur.at(-1) === id && backCtrl) backCtrl.popLayer();
  };
}

function viewOfState(s: State): View {
  return {
    ...(s.activePlace ? { place: s.activePlace } : {}),
    ...(s.settingsOpen && s.settingsMenu
      ? { page: "settings" }
      : s.settingsOpen
        ? { settings: s.settingsSection, ...(s.settingsItem ? { item: s.settingsItem } : {}) }
        : {}),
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
  if (view.page === "settings") {
    if (!s.settingsOpen || !s.settingsMenu) s.openSettingsMenu();
  } else {
    const section = SETTINGS_SECTIONS.find((x) => x === view.settings);
    if (section) s.setSettings(true, section, view.item);
    else if (s.settingsOpen) s.setSettings(false);
  }
  if ((view.page === "scheduled") !== (s.scheduledPage !== null)) s.openScheduled(view.page === "scheduled" ? {} : null);
  if ((view.panel ?? null) !== s.panel) s.openPanel(view.panel ?? null);
}

function openChat(view: View): void {
  const s = useStore.getState();
  if (view.place && view.place !== s.activePlace) {
    if (s.conversations.some((c) => c.place === view.place)) void s.selectSession(view.place, true);
  } else if (!view.place && s.activePlace && isPhoneViewport()) {
    useStore.setState({ activePlace: null, panel: null, pluginPreview: null, changes: null, contexts: [], loadingSessionPlace: null, error: null });
  }
}

/** Starts the sync; returns the function that ends it. */
export function syncUrlState(): () => void {
  let started = false;
  let applying = false;
  let goingBack = false;

  backCtrl = {
    popLayer: () => {
      goingBack = true;
      window.history.back();
    },
  };

  const sync = (s: State) => {
    if (applying || goingBack || !s.bootReady || s.initialLoading || s.souls.length === 0) return;
    const next = viewOfState(s);
    const url = urlOf(next);
    const here = urlOf(viewOfUrl());
    const first = !started;
    started = true;
    if (url === here) return;
    const now = viewOfUrl();
    const state = (window.history.state as HistoryState) ?? {};
    const { monoLayers, ...baseState } = state;
    const hadLayers = Boolean(monoLayers?.length);
    const below = baseState.below;
    const isPhone = isPhoneViewport();

    const closes =
      (now.panel && !next.panel) ||
      (now.item && !next.item && now.settings === next.settings) ||
      (isPhone
        ? (Boolean(now.settings && now.settings !== "plugins" && next.page === "settings")) ||
          Boolean(now.place && !next.place && !next.page && !next.settings)
        : Boolean((now.settings && !next.settings) || (now.page && !next.page)));
    if (!first && !hadLayers && closes && below === url) {
      goingBack = true;
      window.history.back();
      return;
    }

    const tabChanged =
      (now.page ?? "") !== (next.page ?? "") ||
      (isPhone && (now.settings === "plugins") !== (next.settings === "plugins") && !next.panel && !now.panel && !next.item && !now.item);
    const opens =
      (isPhone && !now.place && next.place) ||
      (now.place && now.place !== next.place) ||
      (next.settings && (now.settings !== next.settings || now.item !== next.item)) ||
      (!now.panel && next.panel) ||
      tabChanged;
    if (first || hadLayers || !opens) {
      window.history.replaceState(baseState, "", url);
    } else {
      window.history.pushState({ ...baseState, below: here }, "", url);
    }
  };

  const onPop = () => {
    if (goingBack) {
      goingBack = false;
      sync(useStore.getState());
      return;
    }
    const activeIds = new Set((window.history.state as HistoryState)?.monoLayers ?? []);
    const popped: (() => void)[] = [];
    while (backLayers.length > 0 && !activeIds.has(backLayers[backLayers.length - 1].id)) {
      const top = backLayers.pop();
      if (top) popped.push(top.onBack);
    }
    if (popped.length > 0) {
      for (const fn of popped) fn();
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
    backCtrl = null;
    backLayers.length = 0;
  };
}
