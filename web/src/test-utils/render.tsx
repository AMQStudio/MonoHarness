/** Rendering helpers shared by component tests: one way to mount UI with the app's providers. */
import { render } from "@testing-library/react";
import { MotionConfig } from "motion/react";
import type { ReactNode } from "react";
import { MonoClientProvider } from "../kit/MonoClientProvider";
import { useStore } from "../store";
import type { UiMessage } from "../api/types";

type StoreState = ReturnType<typeof useStore.getState>;

/** Applies `state` to the store (when given), then renders `ui` inside the app providers. */
export function renderWithStore(ui: ReactNode, state?: Partial<StoreState>) {
  if (state) useStore.setState(state);
  return render(
    <MotionConfig reducedMotion="user">
      <MonoClientProvider>{ui}</MonoClientProvider>
    </MotionConfig>,
  );
}

/** A signed-in owner on soul "soul", session "web:recent", showing `messages`. */
export function chatStoreState(messages: UiMessage[]): Partial<StoreState> {
  return {
    souls: [{ id: "soul", name: "Mono", instructions: "", is_default: true, timezone: "Asia/Jakarta", effort: "max" }],
    sessionsBySoul: { soul: [{ place: "web:recent", soul_id: "soul", title: "Recent thread", last_activity_ms: 5000 }] },
    activeSoulId: "soul",
    activePlace: "web:recent",
    loadingSessionPlace: null,
    initialLoading: false,
    messages,
    models: [{ alias: "muse-ember-1.1", display_name: "Muse Ember 1.1", supports_reasoning: true, efforts: ["low", "medium", "high"], floating: false, retired: false, current: true }],
    plugins: [{ id: "workspace", name: "Workspace", status: "running", enabled: true }],
    pendingAttachments: [],
    streamingByPlace: {},
    isStreaming: false,
    settingsOpen: false,
    resolvedLocale: "en",
    localeSetting: "en",
    composerModel: "",
    composerEffort: "medium",
    composerEffortTouched: false,
    auth: { registered: true, authenticated: true, username: "Owner" },
    status: { version: "0.1.0", csrf_token: "tok", default_soul_id: "soul", needs_setup: false, gateway_online: true, pending_approvals: 0 },
    approvals: [],
    toasts: [],
  };
}

/** `window.matchMedia` of a 390 px wide window. */
export const phoneMatchMedia = ((query: string) => ({
  matches: Number(/max-width: (\d+)px/.exec(query)?.[1] ?? 0) >= 390,
  media: query,
  onchange: null,
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  dispatchEvent: () => false,
})) as unknown as typeof window.matchMedia;
