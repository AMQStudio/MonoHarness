import { create } from "zustand";
import { getMonoApiClient, type MonoApiClient } from "./kit/client";

/**
 * Kit boundary: the store talks to the backend only through the injected
 * MonoApiClient (see kit/MonoClientProvider). This proxy resolves the
 * active client per call, defaulting to the real same-origin client.
 */
const api: MonoApiClient = new Proxy({} as MonoApiClient, {
  get: (_target, prop) => Reflect.get(getMonoApiClient(), prop),
});
import type {
  ActiveTurn, Approval, Artifact, AttachmentInfo, AuthState, ChatEvent, Delegation, LocaleSetting,
  MarketplaceEntry, ModelPreference, ModelPreferencesMap, PluginContributions, PluginContribution, PluginInfo, ProviderInfo, Session, Soul,
  StatusResponse, ThemeSetting, UiMessage,
} from "./api/types";
import { contributionVisibilityKey, type ContributionSurface } from "./api/types";
import { detectLocale, DICTS } from "./i18n";
import { MAX_ATTACHMENT_BYTES, appendReasoningChunk, sortArtifactsPinnedFirst, sortSessionsRecentFirst } from "./lib/utils";

/** All contribution surfaces (hide/show toggler + client-side filter). */
export const CONTRIBUTION_SURFACES: ContributionSurface[] = [
  "sidebar_views", "right_panels", "status_bar", "settings_sections", "commands",
];

/**
 * Whether the artifacts surface is being provided by the workspace plugin
 * (enabled workspace plugin, or a workspace right-panel contribution).
 * Artifacts are a workspace capability under ALL-IS-PLUGIN: entry points
 * show gracefully only when the plugin provides them.
 */
export function workspaceSurfaceAvailable(
  plugins: PluginInfo[],
  contributions: PluginContributions | null,
  workspaceArtifactsEnabled?: boolean | null,
): boolean {
  if (workspaceArtifactsEnabled === false) return false;
  if (workspaceArtifactsEnabled === true) return true;
  return (
    plugins.some((p) => p.enabled && p.id.toLowerCase().includes("workspace")) ||
    (contributions?.right_panels ?? []).some((c) => c.plugin_id.toLowerCase().includes("workspace"))
  );
}

/** Client-side mirror of the server visibility filter (instant feedback;
 * the server remains authoritative at the contributions choke point). */
export function filterHiddenContributions(
  contributions: PluginContributions,
  hidden: string[],
): PluginContributions {
  if (hidden.length === 0) return contributions;
  const hiddenSet = new Set(hidden);
  const out: PluginContributions = { sidebar_views: [], right_panels: [], status_bar: [], settings_sections: [], commands: [] };
  for (const surface of CONTRIBUTION_SURFACES) {
    out[surface] = contributions[surface].filter(
      (c) => !hiddenSet.has(contributionVisibilityKey(c.plugin_id, surface, c.id)),
    );
  }
  return out;
}

export type SettingsTab =
  | "appearance" | "soul" | "model" | "valve" | "rbac" | "providers" | "plugins" | "runtime";

/** Exact TUI scope tabs (crates/tui/src/settings.rs `tabs_for_scope`). */
export const GLOBAL_SETTINGS_TABS: SettingsTab[] = ["appearance", "model", "providers", "plugins", "runtime"];
export const BOT_SETTINGS_TABS: SettingsTab[] = ["soul", "model", "valve", "rbac", "plugins"];
export type DrawerKind = "approvals" | "delegations" | null;
export type DeploymentMode = "local" | "managed";

export interface PendingAttachment {
  file: File;
  previewUrl?: string;
  handle?: string;
  attachment?: AttachmentInfo;
  uploading?: boolean;
  error?: string;
}

export interface Toast {
  id: string;
  kind: "ok" | "err" | "info";
  text: string;
}

interface State {
  theme: ThemeSetting;
  localeSetting: LocaleSetting;
  resolvedLocale: "en" | "id";
  deploymentMode: DeploymentMode;
  sidebarCollapsed: boolean;
  sidebarWidth: number;
  mobileSidebarOpen: boolean;
  status: StatusResponse | null;
  needsSetup: boolean | null;
  bootReady: boolean;
  initialLoading: boolean;
  loadingSessionPlace: string | null;
  loadedSessionPlace: string | null;
  auth: AuthState | null;
  setupWizardOpen: boolean;
  contributions: PluginContributions | null;
  /** All declared contributions incl. hidden ones (for the toggler UI). */
  allContributions: PluginContributions | null;
  /** Hidden plugin-UI contribution keys (`"<plugin>:<surface>:<id>"`). */
  hiddenPluginUi: string[];
  activePluginPanel: PluginContribution | null;
  settingsQuery: string;
  souls: Soul[];
  sessionsBySoul: Record<string, Session[]>;
  activeSoulId: string | null;
  activePlace: string | null;
  messages: UiMessage[];
  isStreaming: boolean;
  processingPlaces: Record<string, boolean>;
  unreadPlaces: Record<string, number>;
  promiseAlertsByPlace: Record<string, boolean>;
  approvals: Approval[];
  delegations: Delegation[];
  providers: ProviderInfo[];
  modelPreferences: ModelPreferencesMap;
  plugins: PluginInfo[];
  marketplace: MarketplaceEntry[];
  artifacts: Artifact[];
  workspaceArtifactsEnabled: boolean | null;
  selectedArtifact: Artifact | null;
  artifactOpen: boolean;
  previewWorkspaceFile: { path: string; name?: string; mime?: string } | null;
  settingsOpen: boolean;
  settingsScope: string; // "global" | soul id
  settingsTab: SettingsTab;
  drawer: DrawerKind;
  quickSearchOpen: boolean;
  newBotOpen: boolean;
  pendingAttachments: PendingAttachment[];
  pendingArtifactRefs: Pick<Artifact, "id" | "title" | "kind">[];
  composerModel: string;
  composerEffort: string;
  toasts: Toast[];
  error: string | null;

  init: () => Promise<void>;
  setTheme: (t: ThemeSetting) => void;
  setLocale: (l: LocaleSetting) => void;
  setDeploymentMode: (mode: DeploymentMode) => void;
  toggleSidebar: () => void;
  setSidebarWidth: (width: number) => void;
  setMobileSidebarOpen: (open: boolean) => void;
  loadSoulsAndSessions: () => Promise<void>;
  selectSoul: (soulId: string) => Promise<void>;
  selectSession: (place: string, soulId?: string) => Promise<void>;
  createSoul: (body: { name: string; instructions?: string; bio?: string; avatar_url?: string; model?: string; effort?: string; timezone?: string }) => Promise<Soul | null>;
  login: (username: string, password: string) => Promise<boolean>;
  register: (username: string, password: string) => Promise<boolean>;
  logout: () => Promise<void>;
  setSetupWizardOpen: (open: boolean) => void;
  loadContributions: () => Promise<void>;
  loadAllContributions: () => Promise<void>;
  setPluginUiVisibility: (hidden: string[]) => Promise<void>;
  togglePluginUiVisibility: (key: string) => Promise<void>;
  setActivePluginPanel: (c: PluginContribution | null) => void;
  setSettingsQuery: (q: string) => void;
  updateSoul: (id: string, body: Partial<Soul>) => Promise<void>;
  deleteSoul: (id: string) => Promise<void>;
  startDraftSession: (soulId?: string) => void;
  createSession: (soulId?: string) => Promise<Session | null>;
  renameSession: (place: string, title: string) => Promise<void>;
  deleteSession: (place: string, soulId: string, options?: { deleteFiles?: boolean }) => Promise<void>;
  sendMessage: (text: string, opts?: { attachments?: AttachmentInfo[] }) => Promise<void>;
  cancelStream: () => Promise<void>;
  regenerate: () => Promise<void>;
  addPendingFiles: (files: File[]) => void;
  retryPending: (index: number) => void;
  removePending: (index: number) => void;
  addPendingArtifactRef: (artifact: Pick<Artifact, "id" | "title" | "kind">) => void;
  removePendingArtifactRef: (id: string) => void;
  loadApprovals: () => Promise<void>;
  resolveApproval: (id: string, decision: "approved" | "denied") => Promise<void>;
  loadDelegations: () => Promise<void>;
  loadProviders: () => Promise<void>;
  loadModelPreferences: () => Promise<void>;
  updateModelPreference: (providerId: string, modelId: string, patch: ModelPreference) => Promise<void>;
  setProviderModels: (id: string, models: ProviderInfo["models"]) => void;
  loadPlugins: (soulId?: string) => Promise<void>;
  loadArtifacts: () => Promise<void>;
  openArtifact: (artifact: Artifact) => void;
  openArtifactById: (id: string) => Promise<void>;
  pinArtifact: (id: string, pinned: boolean) => Promise<void>;
  renameArtifact: (id: string, title: string) => Promise<void>;
  deleteArtifact: (id: string) => Promise<void>;
  createArtifactFromCode: (
    content: string,
    kind: string,
    title: string,
    options?: { open?: boolean; origin?: "auto" | "manual" },
  ) => Promise<Artifact | null>;
  setArtifactOpen: (open: boolean) => void;
  openWorkspaceFilePreview: (file: { path: string; name?: string; mime?: string }) => void;
  clearWorkspaceFilePreview: () => void;
  setSettings: (open: boolean, scope?: string, tab?: SettingsTab) => void;
  setDrawer: (d: DrawerKind) => void;
  setQuickSearchOpen: (open: boolean) => void;
  setNewBotOpen: (open: boolean) => void;
  setComposerModel: (m: string) => void;
  setComposerEffort: (e: string) => void;
  toast: (kind: Toast["kind"], text: string) => void;
  dismissToast: (id: string) => void;
  setNeedsSetup: (v: boolean) => void;
}

function placeBelongsToSoul(place: string, soulId: string, explicitSoulId?: string): boolean {
  if (explicitSoulId && explicitSoulId !== soulId) return false;
  if (!place.startsWith("web:")) return true;
  return (
    place === `web:${soulId}` ||
    place.startsWith(`web:${soulId}:`) ||
    place.startsWith(`web:${soulId}-`)
  );
}

let activeAbortController: AbortController | null = null;
let userCancelledStream = false;
const recentlyFinishedStreamAt = new Map<string, number>();

async function consumeChatStream(
  place: string,
  assistantId: string,
  streamFactory: (signal: AbortSignal) => AsyncGenerator<ChatEvent>,
  set: (partial: Partial<State> | ((s: State) => Partial<State>)) => void,
  get: () => State,
  startedMs = Date.now(),
) {
  const controller = new AbortController();
  activeAbortController = controller;
  userCancelledStream = false;
  const patchAssistant = (patch: Partial<UiMessage> | ((m: UiMessage) => Partial<UiMessage>)) =>
    set((s) => ({
      messages: s.messages.map((m) => (m.id === assistantId ? { ...m, ...(typeof patch === "function" ? patch(m) : patch) } : m)),
    }));
  let receivedError: string | null = null;
  let receivedErrorCode = "";
  let sawContent = false;
  let sawSoulMutation = false;
  // Token pacer: coalesce bursty SSE delta/reasoning chunks into patches at
  // most every 50ms so long answers stream smoothly instead of in bursts.
  let bufferedText = "";
  let bufferedReasoning = "";
  let lastFlushMs = startedMs;
  let flushTimer: ReturnType<typeof setTimeout> | null = null;
  const flushText = () => {
    if (flushTimer) { clearTimeout(flushTimer); flushTimer = null; }
    if (!bufferedText && !bufferedReasoning) return;
    const textPart = bufferedText;
    const reasoningPart = bufferedReasoning;
    bufferedText = "";
    bufferedReasoning = "";
    patchAssistant((m) => ({
      ...(textPart ? { text: m.text + textPart } : {}),
      ...(reasoningPart ? { reasoning: appendReasoningChunk(m.reasoning ?? "", reasoningPart) } : {}),
    }));
  };
  const bufferText = (kind: "text" | "reasoning", value: string) => {
    if (kind === "text") bufferedText += value;
    else bufferedReasoning = appendReasoningChunk(bufferedReasoning, value);
    const now = Date.now();
    if (now - lastFlushMs >= 50) {
      lastFlushMs = now;
      flushText();
    } else if (!flushTimer) {
      flushTimer = setTimeout(() => {
        flushTimer = null;
        lastFlushMs = Date.now();
        flushText();
      }, Math.max(0, 50 - (now - lastFlushMs)));
    }
  };
  try {
    for await (const ev of streamFactory(controller.signal)) {
      if (ev.type === "delta") { sawContent = true; bufferText("text", ev.text); }
      else if (ev.type === "reasoning") { sawContent = true; bufferText("reasoning", ev.text); }
      else if (ev.type === "phase") {
        flushText();
        patchAssistant({
          phase: ev.phase,
          phase_tool: ev.tool_name,
          phase_attempt: ev.attempt,
          phase_detail: ev.detail,
        });
      }
      else if (ev.type === "approval_requested") {
        flushText();
        void get().loadApprovals();
      }
      else if (ev.type === "session_title") {
        const targetPlace = ev.place || place;
        set((s) => {
          const sessionsBySoul = { ...s.sessionsBySoul };
          for (const k of Object.keys(sessionsBySoul)) {
            sessionsBySoul[k] = sessionsBySoul[k].map((x) =>
              x.place === targetPlace ? { ...x, title: ev.title } : x,
            );
          }
          return { sessionsBySoul };
        });
      }
      else if (ev.type === "tool_call") { sawContent = true; flushText(); patchAssistant((m) => ({ phase: "tool_call", phase_tool: ev.tool_call.name, tool_calls: [...(m.tool_calls ?? []), ev.tool_call] })); }
      else if (ev.type === "tool_result") {
        sawContent = true;
        flushText();
        if (!ev.tool_call.is_error && ev.tool_call.name.includes("soul_manage")) {
          sawSoulMutation = true;
          void get().loadSoulsAndSessions();
        }
        patchAssistant((m) => ({
          tool_calls: (m.tool_calls ?? []).some((t) => t.id === ev.tool_call.id)
            ? (m.tool_calls ?? []).map((t) => (t.id === ev.tool_call.id ? { ...t, ...ev.tool_call } : t))
            : [...(m.tool_calls ?? []), ev.tool_call],
        }));
      }
      else if (ev.type === "artifact") {
        sawContent = true;
        flushText();
        set((s) => {
          const deduped = s.artifacts.filter(
            (a) => a.id !== ev.artifact.id && !(a.origin === "auto" && a.kind === ev.artifact.kind && a.content === ev.artifact.content),
          );
          const next = sortArtifactsPinnedFirst([ev.artifact, ...deduped]);
          return {
            artifacts: next,
            ...(ev.artifact.origin === "manual"
              ? { selectedArtifact: ev.artifact, artifactOpen: true, drawer: null }
              : {}),
          };
        });
      } else if (ev.type === "error") {
        flushText();
        const isTimeout = ev.code === "provider_timeout" || /timed? ?out/i.test(ev.message);
        const friendly = isTimeout ? DICTS[get().resolvedLocale].errorTimedOut : (ev.message || DICTS[get().resolvedLocale].errorGeneric);
        receivedError = friendly;
        receivedErrorCode = [ev.code ?? "", ev.upstream_status !== undefined ? String(ev.upstream_status) : ""].join(" ");
        patchAssistant({
          error: friendly,
          ...(ev.code ? { error_code: ev.code } : {}),
          ...(ev.upstream_status !== undefined ? { error_upstream_status: ev.upstream_status } : {}),
          ...(ev.detail ? { error_detail: ev.detail } : {}),
        });
        get().toast("err", friendly);
      } else if (ev.type === "done") {
        flushText();
        break;
      }
    }
  } catch (e) {
    if (!controller.signal.aborted || !userCancelledStream) {
      const raw = e instanceof Error ? e.message : "Stream failed";
      const friendly = DICTS[get().resolvedLocale].errorGeneric;
      receivedError = friendly;
      patchAssistant({ error: friendly, error_detail: raw });
      get().toast("err", friendly);
    }
  } finally {
    if (flushTimer) { clearTimeout(flushTimer); flushTimer = null; }
    const cancelledByUser = controller.signal.aborted && userCancelledStream;
    if (!cancelledByUser) flushText();
    const msg = get().messages.find((m) => m.id === assistantId);
    if (!cancelledByUser && !receivedError && msg && !msg.text.trim() && !(msg.tool_calls?.length) && !msg.error) {
      const fallback = DICTS[get().resolvedLocale].errorGeneric;
      patchAssistant({ error: fallback, error_code: "empty_reply", error_detail: "No response was received from the provider or tool loop." });
      get().toast("err", fallback);
    } else if (cancelledByUser && !receivedError && msg && !msg.text.trim() && !(msg.tool_calls?.length) && !msg.error) {
      patchAssistant({ error: DICTS[get().resolvedLocale].errorGeneric, error_code: "cancelled", error_detail: "Request was cancelled before a reply arrived." });
    }
    const finished = new Date();
    const finishedMs = finished.getTime();
    recentlyFinishedStreamAt.set(place, finishedMs);
    patchAssistant({
      pending: false,
      phase: undefined,
      finished_at: finished.toISOString(),
      duration_ms: Math.max(0, finishedMs - startedMs),
    });
    set((s) => {
      const sessionsBySoul = { ...s.sessionsBySoul };
      for (const k of Object.keys(sessionsBySoul)) {
        if (!placeBelongsToSoul(place, k)) continue;
        const list = sessionsBySoul[k];
        if (list.some((x) => x.place === place)) {
          sessionsBySoul[k] = sortSessionsRecentFirst(
            list.map((x) => (x.place === place ? { ...x, last_activity_ms: finishedMs } : x)),
          );
        }
      }
      const nextProcessing = { ...s.processingPlaces };
      delete nextProcessing[place];
      return {
        isStreaming: false,
        processingPlaces: nextProcessing,
        sessionsBySoul,
        ...(s.activePlace !== place && !cancelledByUser
          ? { unreadPlaces: { ...s.unreadPlaces, [place]: (s.unreadPlaces[place] ?? 0) + 1 } }
          : {}),
      };
    });
    if (activeAbortController === controller) {
      activeAbortController = null;
      userCancelledStream = false;
    }
    if (!cancelledByUser && sawSoulMutation) {
      void get().loadSoulsAndSessions();
    }
  }
  return { sawContent, errorDetail: [receivedError ?? "", receivedErrorCode].filter(Boolean).join(" ") };
}

async function streamAssistantTurn(
  place: string,
  assistantId: string,
  body: { text: string; attachments?: string[]; model?: string; effort?: string },
  set: (partial: Partial<State> | ((s: State) => Partial<State>)) => void,
  get: () => State,
) {
  return consumeChatStream(
    place,
    assistantId,
    (signal) => api.streamChat(place, body, signal),
    set,
    get,
  );
}

async function reattachActiveTurn(
  turn: ActiveTurn,
  set: (partial: Partial<State> | ((s: State) => Partial<State>)) => void,
  get: () => State,
) {
  if (typeof api.streamTurn !== "function" || get().isStreaming) return;
  const assistantId = `turn-${turn.turn_id}`;
  set((s) => {
    if (s.activePlace !== turn.place) return {};
    let lastUserIdx = -1;
    let lastAssistantIdx = -1;
    for (let i = 0; i < s.messages.length; i += 1) {
      if (s.messages[i].role === "user") lastUserIdx = i;
      else if (s.messages[i].role === "assistant") lastAssistantIdx = i;
    }
    const tailAssistant = lastAssistantIdx > lastUserIdx ? s.messages[lastAssistantIdx] : null;
    if (tailAssistant && !tailAssistant.pending && (tailAssistant.text.trim() || tailAssistant.error)) {
      return {};
    }
    const filtered = s.messages.filter((m) => m.id !== assistantId && !m.pending);
    return {
      messages: [
        ...filtered,
        {
          id: assistantId,
          role: "assistant",
          text: "",
          reasoning: "",
          tool_calls: [],
          pending: true,
          phase: turn.phase?.phase ?? "waiting_model",
          phase_tool: turn.phase?.tool_name,
          phase_attempt: turn.phase?.attempt,
          phase_detail: turn.phase?.detail,
          started_at: new Date(turn.started_at_ms || Date.now()).toISOString(),
        },
      ],
      isStreaming: true,
      processingPlaces: { ...s.processingPlaces, [turn.place]: true },
    };
  });
  await consumeChatStream(
    turn.place,
    assistantId,
    (signal) => api.streamTurn(turn.turn_id, signal),
    set,
    get,
    turn.started_at_ms || Date.now(),
  );
}
let toastCounter = 0;

function storedTheme(): ThemeSetting {
  try {
    const v = localStorage.getItem("mono_theme");
    if (v === "light" || v === "dark" || v === "system") return v;
  } catch { /* noop */ }
  return "system";
}
function storedLocale(): LocaleSetting {
  try {
    const v = localStorage.getItem("mono_locale");
    if (v === "auto" || v === "en" || v === "id") return v;
  } catch { /* noop */ }
  return "auto";
}

// Sidebar width bounds/default are literals here (288 mirrors GOLDEN.sidebarWidthPx in
// kit/tokens.ts): the kit imports this store, so importing tokens back would cycle.
const SIDEBAR_MIN_WIDTH = 220;
const SIDEBAR_MAX_WIDTH = 420;
const SIDEBAR_DEFAULT_WIDTH = 288;

function storedSidebarWidth(): number {
  try {
    const v = Number.parseInt(localStorage.getItem("mono_sidebar_width") ?? "", 10);
    if (Number.isFinite(v)) return Math.min(SIDEBAR_MAX_WIDTH, Math.max(SIDEBAR_MIN_WIDTH, v));
  } catch { /* noop */ }
  return SIDEBAR_DEFAULT_WIDTH;
}

function storedSidebarCollapsed(): boolean {
  try {
    return localStorage.getItem("mono_sidebar_collapsed") === "1";
  } catch {
    return false;
  }
}

function isSetupSkipped(): boolean {
  try {
    return localStorage.getItem("mono_setup_skipped") === "1";
  } catch {
    return false;
  }
}

function storedActiveSoulId(): string | null {
  try {
    const v = localStorage.getItem("mono_active_soul_id");
    return v && v.trim() ? v : null;
  } catch {
    return null;
  }
}

function storedActivePlace(): string | null {
  try {
    const v = localStorage.getItem("mono_active_place");
    return v && v.trim() ? v : null;
  } catch {
    return null;
  }
}

function persistActiveSelection(soulId: string | null, place: string | null): void {
  try {
    if (soulId) localStorage.setItem("mono_active_soul_id", soulId);
    else localStorage.removeItem("mono_active_soul_id");
    if (place) localStorage.setItem("mono_active_place", place);
    else localStorage.removeItem("mono_active_place");
  } catch { /* noop */ }
}

export function applyTheme(theme: ThemeSetting): void {
  if (typeof document === "undefined") return;
  const prefersDark =
    typeof window !== "undefined" && window.matchMedia?.("(prefers-color-scheme: dark)").matches;
  const dark = theme === "dark" || (theme === "system" && prefersDark);
  document.documentElement.classList.toggle("dark", dark);
}

export const useStore = create<State>((set, get) => ({
  theme: storedTheme(),
  localeSetting: storedLocale(),
  resolvedLocale: detectLocale(storedLocale()),
  deploymentMode: "local",
  sidebarCollapsed: storedSidebarCollapsed(),
  sidebarWidth: storedSidebarWidth(),
  mobileSidebarOpen: false,
  status: null,
  needsSetup: null,
  bootReady: false,
  initialLoading: false,
  loadingSessionPlace: null,
  loadedSessionPlace: null,
  auth: null,
  setupWizardOpen: false,
  contributions: null,
  allContributions: null,
  hiddenPluginUi: [],
  activePluginPanel: null,
  settingsQuery: "",
  souls: [],
  sessionsBySoul: {},
  activeSoulId: storedActiveSoulId(),
  activePlace: storedActivePlace(),
  messages: [],
  isStreaming: false,
  processingPlaces: {},
  unreadPlaces: {},
  promiseAlertsByPlace: {},
  approvals: [],
  delegations: [],
  providers: [],
  modelPreferences: {},
  plugins: [],
  marketplace: [],
  artifacts: [],
  workspaceArtifactsEnabled: null,
  selectedArtifact: null,
  artifactOpen: false,
  previewWorkspaceFile: null,
  settingsOpen: false,
  settingsScope: "global",
  settingsTab: "appearance",
  drawer: null,
  quickSearchOpen: false,
  newBotOpen: false,
  pendingAttachments: [],
  pendingArtifactRefs: [],
  composerModel: "",
  composerEffort: "medium",
  toasts: [],
  error: null,

  toast: (kind, text) => {
    const id = `toast-${++toastCounter}-${Date.now()}`;
    set((s) => ({ toasts: [...s.toasts, { id, kind, text }] }));
    setTimeout(() => get().dismissToast(id), 4000);
  },
  dismissToast: (id) => set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) })),

  setTheme: (theme) => {
    try { localStorage.setItem("mono_theme", theme); } catch { /* noop */ }
    applyTheme(theme);
    set({ theme });
  },
  setLocale: (localeSetting) => {
    try { localStorage.setItem("mono_locale", localeSetting); } catch { /* noop */ }
    set({ localeSetting, resolvedLocale: detectLocale(localeSetting) });
  },
  setDeploymentMode: (deploymentMode) => set({ deploymentMode }),
  toggleSidebar: () => set((s) => {
    const next = !s.sidebarCollapsed;
    try { localStorage.setItem("mono_sidebar_collapsed", next ? "1" : "0"); } catch { /* noop */ }
    return { sidebarCollapsed: next };
  }),
  setSidebarWidth: (width) => {
    const clamped = Math.min(SIDEBAR_MAX_WIDTH, Math.max(SIDEBAR_MIN_WIDTH, width));
    try { localStorage.setItem("mono_sidebar_width", String(clamped)); } catch { /* noop */ }
    set({ sidebarWidth: clamped });
  },
  setMobileSidebarOpen: (open) => set({ mobileSidebarOpen: open }),
  setNeedsSetup: (v) => set({ needsSetup: v }),

  setSetupWizardOpen: (setupWizardOpen) => set({ setupWizardOpen }),
  setSettingsQuery: (settingsQuery) => set({ settingsQuery }),
  setActivePluginPanel: (activePluginPanel) => set({ activePluginPanel }),
  loadContributions: async () => {
    try {
      const [raw, hidden] = await Promise.all([
        api.listPluginContributions(true),
        api.getPluginUiVisibility().catch(() => get().hiddenPluginUi),
      ]);
      set({
        allContributions: raw,
        hiddenPluginUi: hidden,
        contributions: filterHiddenContributions(raw, hidden),
      });
    } catch { /* noop */ }
  },
  loadAllContributions: async () => {
    try {
      const [raw, hidden] = await Promise.all([
        api.listPluginContributions(true),
        api.getPluginUiVisibility().catch(() => get().hiddenPluginUi),
      ]);
      set({
        allContributions: raw,
        hiddenPluginUi: hidden,
        contributions: filterHiddenContributions(raw, hidden),
      });
    } catch { /* noop */ }
  },
  setPluginUiVisibility: async (hidden) => {
    // Optimistic: reflect instantly, persist after.
    set((s) => ({
      hiddenPluginUi: hidden,
      contributions: s.allContributions ? filterHiddenContributions(s.allContributions, hidden) : s.contributions,
    }));
    try {
      const saved = await api.setPluginUiVisibility(hidden);
      set((s) => ({
        hiddenPluginUi: saved,
        contributions: s.allContributions ? filterHiddenContributions(s.allContributions, saved) : s.contributions,
      }));
    } catch (e) {
      get().toast("err", e instanceof Error ? e.message : "Visibility save failed");
    }
  },
  togglePluginUiVisibility: async (key) => {
    const current = get().hiddenPluginUi;
    const next = current.includes(key) ? current.filter((k) => k !== key) : [...current, key];
    await get().setPluginUiVisibility(next);
  },
  login: async (username, password) => {
    try {
      const res = await api.login(username, password);
      if (!res.ok) { get().toast("err", res.message ?? "Sign in failed"); return false; }
      set({ auth: { registered: true, authenticated: true, username: res.username ?? username, needs_setup: res.needs_setup ?? get().needsSetup ?? undefined } });
      await get().init();
      return true;
    } catch (e) { get().toast("err", e instanceof Error ? e.message : "Sign in failed"); return false; }
  },
  register: async (username, password) => {
    try {
      const res = await api.register(username, password);
      if (!res.ok) { get().toast("err", res.message ?? "Registration failed"); return false; }
      try { localStorage.removeItem("mono_setup_skipped"); } catch { /* noop */ }
      set({ auth: { registered: true, authenticated: true, username: res.username ?? username, needs_setup: res.needs_setup ?? true } });
      await get().init();
      return true;
    } catch (e) { get().toast("err", e instanceof Error ? e.message : "Registration failed"); return false; }
  },
  logout: async () => {
    await api.logout().catch(() => undefined);
    set({ auth: { registered: get().auth?.registered ?? true, authenticated: false, username: get().auth?.username } });
  },

  init: async () => {
    applyTheme(get().theme);
    set({ resolvedLocale: detectLocale(get().localeSetting) });
    // Built-in local owner auth gate. If the endpoint is unreachable
    // (offline preview / non-auth backend), keep the UI usable.
    const skipped = isSetupSkipped();
    try {
      const auth = await api.getAuthState();
      set({ auth });
      if (auth.needs_setup != null) set({ needsSetup: auth.needs_setup && !skipped });
      if (!auth.registered || !auth.authenticated) {
        set({ bootReady: true });
        return;
      }
    } catch { /* offline: proceed unauthenticated-preview */ }
    try {
      const status = await api.getStatus();
      if (!status.needs_setup) {
        try { localStorage.removeItem("mono_setup_skipped"); } catch { /* noop */ }
      }
      const effectiveNeedsSetup = status.needs_setup && !skipped;
      set({ status, needsSetup: effectiveNeedsSetup, error: null });
      if (effectiveNeedsSetup) {
        set({ bootReady: true });
        return;
      }
    } catch {
      // Backend offline: keep UI usable; user can enable VITE_MOCK_API=1 for preview.
      set({ status: null, needsSetup: false });
    }
    set({ bootReady: true, initialLoading: true });
    await get().loadSoulsAndSessions();
    set({ initialLoading: false });
    const [, , , , , , , activeTurnsRes] = await Promise.allSettled([
      get().loadApprovals(),
      get().loadDelegations(),
      get().loadProviders(),
      get().loadModelPreferences(),
      get().loadPlugins(),
      get().loadArtifacts(),
      get().loadContributions(),
      typeof api.getActiveTurns === "function" ? api.getActiveTurns() : Promise.resolve([] as ActiveTurn[]),
    ]);
    if (activeTurnsRes.status === "fulfilled") {
      const running = activeTurnsRes.value.filter((t) => t.status === "running");
      if (running.length > 0) {
        set((s) => {
          const nextProc = { ...s.processingPlaces };
          for (const t of running) nextProc[t.place] = true;
          return { processingPlaces: nextProc };
        });
        const activeTurn = running.find((t) => t.place === get().activePlace);
        if (activeTurn) {
          void reattachActiveTurn(activeTurn, set, get);
        }
      }
    }
    const unsubscribe = api.subscribeEvents((ev) => {
      const evType = typeof ev.type === "string" ? ev.type : "";
      if (evType.includes("approval") || evType.includes("status")) {
        void get().loadApprovals();
        void api.getStatus().then((s) => set({ status: s })).catch(() => undefined);
      }
      const evPlace = typeof ev.place === "string" ? ev.place : typeof ev.session_place === "string" ? ev.session_place : "";
      if (evPlace) {
        if (evType === "session_title" && typeof ev.title === "string" && ev.title) {
          set((s) => {
            const sessionsBySoul = { ...s.sessionsBySoul };
            for (const k of Object.keys(sessionsBySoul)) {
              if (!placeBelongsToSoul(evPlace, k)) continue;
              sessionsBySoul[k] = sessionsBySoul[k].map((x) => (x.place === evPlace ? { ...x, title: String(ev.title) } : x));
            }
            return { sessionsBySoul };
          });
        }
        const isTurnStart = evType === "turn.started" || evType === "turn_started" || evType === "chat.started";
        const isTurnDone = evType === "turn.completed" || evType === "chat.completed" || evType === "reply" || evType === "action";
        const isPromise = evType.includes("promise");
        if (isTurnStart) {
          const lastFinished = recentlyFinishedStreamAt.get(evPlace) ?? 0;
          if (Date.now() - lastFinished > 2000) {
            set((s) => ({ processingPlaces: { ...s.processingPlaces, [evPlace]: true } }));
          }
        } else if (isTurnDone || isPromise) {
          const nowMs = Date.now();
          set((s) => {
            const nextProc = { ...s.processingPlaces };
            delete nextProc[evPlace];
            const sessionsBySoul = { ...s.sessionsBySoul };
            for (const k of Object.keys(sessionsBySoul)) {
              if (!placeBelongsToSoul(evPlace, k)) continue;
              if (sessionsBySoul[k].some((x) => x.place === evPlace)) {
                sessionsBySoul[k] = sortSessionsRecentFirst(
                  sessionsBySoul[k].map((x) => (x.place === evPlace ? { ...x, last_activity_ms: nowMs } : x)),
                );
              }
            }
            return {
              processingPlaces: nextProc,
              sessionsBySoul,
              ...(s.activePlace !== evPlace
                ? {
                    unreadPlaces: { ...s.unreadPlaces, [evPlace]: (s.unreadPlaces[evPlace] ?? 0) + 1 },
                    ...(isPromise ? { promiseAlertsByPlace: { ...s.promiseAlertsByPlace, [evPlace]: true } } : {}),
                  }
                : {}),
            };
          });
          const lastFinished = recentlyFinishedStreamAt.get(evPlace) ?? 0;
          if (get().activePlace === evPlace && !get().isStreaming && nowMs - lastFinished > 2000) {
            void api.listMessages(evPlace).then((msgs) => {
              if (get().activePlace === evPlace && !get().isStreaming) set({ messages: msgs });
            }).catch(() => undefined);
          }
          if (isPromise && typeof ev.text === "string" && ev.text.trim()) {
            get().toast("info", ev.text.slice(0, 120));
          }
        }
      }
    });
    // Keep subscription alive for app lifetime; intentionally not unsubscribed.
    void unsubscribe;
  },

  loadSoulsAndSessions: async () => {
    try {
      const souls = await api.listSouls();
      const sessionsBySoul: Record<string, Session[]> = {};
      await Promise.all(
        souls.map(async (soul) => {
          try {
            const list = await api.listSessions(soul.id);
            sessionsBySoul[soul.id] = sortSessionsRecentFirst(
              list.filter((s) => placeBelongsToSoul(s.place, soul.id, s.soul_id)),
            );
          } catch { sessionsBySoul[soul.id] = []; }
        }),
      );
      const prevSoulId = get().activeSoulId;
      const activeSoulId =
        prevSoulId && souls.some((s) => s.id === prevSoulId)
          ? prevSoulId
          : (souls.find((s) => s.is_default)?.id ?? souls[0]?.id ?? null);
      const soulSessions = activeSoulId ? (sessionsBySoul[activeSoulId] ?? []) : [];
      const prevPlace = get().activePlace;
      const targetSession =
        (prevPlace ? soulSessions.find((s) => s.place === prevPlace) : undefined)
        ?? soulSessions[0];
      set({ souls, sessionsBySoul, activeSoulId, error: null });
      if (targetSession) {
        await get().selectSession(targetSession.place, activeSoulId ?? undefined);
      } else if (activeSoulId) {
        persistActiveSelection(activeSoulId, null);
        set({ activeSoulId, activePlace: null });
      }
    } catch (e) {
      set({ error: e instanceof Error ? e.message : "Failed to load souls" });
    }
  },

  selectSoul: async (soulId) => {
    set({ activeSoulId: soulId });
    const sessions = sortSessionsRecentFirst(get().sessionsBySoul[soulId] ?? []);
    const first = sessions[0];
    if (first) await get().selectSession(first.place, soulId);
    else {
      persistActiveSelection(soulId, null);
      set({ activePlace: null, loadingSessionPlace: null, loadedSessionPlace: null, messages: [], error: null });
    }
  },

  selectSession: async (place, soulId) => {
    const state = get();
    const resolvedSoulId = soulId ?? state.activeSoulId;
    const alreadyLoaded = state.messages.length > 0 || state.loadedSessionPlace === place;
    if (
      state.activePlace === place &&
      state.activeSoulId === resolvedSoulId &&
      !state.loadingSessionPlace &&
      !state.error &&
      alreadyLoaded
    ) {
      if (state.unreadPlaces[place] || state.promiseAlertsByPlace[place]) {
        set((s) => {
          const nextUnread = { ...s.unreadPlaces };
          delete nextUnread[place];
          const nextPromises = { ...s.promiseAlertsByPlace };
          delete nextPromises[place];
          return { unreadPlaces: nextUnread, promiseAlertsByPlace: nextPromises };
        });
      }
      return;
    }
    persistActiveSelection(resolvedSoulId, place);
    set((s) => {
      const nextUnread = { ...s.unreadPlaces };
      delete nextUnread[place];
      const nextPromises = { ...s.promiseAlertsByPlace };
      delete nextPromises[place];
      return {
        activePlace: place,
        activeSoulId: soulId ?? s.activeSoulId,
        loadingSessionPlace: place,
        loadedSessionPlace: s.loadedSessionPlace === place ? s.loadedSessionPlace : null,
        messages: [],
        error: null,
        unreadPlaces: nextUnread,
        promiseAlertsByPlace: nextPromises,
      };
    });
    try {
      const messages = await api.listMessages(place);
      if (get().activePlace === place) {
        set({ messages, loadingSessionPlace: null, loadedSessionPlace: place });
        if (get().processingPlaces[place] && !get().isStreaming && typeof api.getActiveTurns === "function") {
          void api.getActiveTurns().then((turns) => {
            const running = turns.find((t) => t.status === "running" && t.place === place);
            if (!running) {
              set((s) => {
                if (!s.processingPlaces[place]) return {};
                const nextProc = { ...s.processingPlaces };
                delete nextProc[place];
                return { processingPlaces: nextProc };
              });
              return;
            }
            if (get().activePlace === place && !get().isStreaming) {
              void reattachActiveTurn(running, set, get);
            }
          }).catch(() => undefined);
        }
      }
    } catch (e) {
      if (get().activePlace === place) {
        set({ loadingSessionPlace: null, error: e instanceof Error ? e.message : "Failed to load messages" });
      }
    }
  },

  createSoul: async (body) => {
    try {
      const soul = await api.createSoul(body);
      set((s) => ({ souls: [...s.souls, soul], sessionsBySoul: { ...s.sessionsBySoul, [soul.id]: [] } }));
      return soul;
    } catch (e) {
      get().toast("err", e instanceof Error ? e.message : "Create failed");
      return null;
    }
  },

  updateSoul: async (id, body) => {
    try {
      const updated = await api.updateSoul(id, body);
      set((s) => ({ souls: s.souls.map((x) => (x.id === id ? { ...x, ...updated } : x)) }));
    } catch (e) {
      get().toast("err", e instanceof Error ? e.message : "Update failed");
    }
  },

  deleteSoul: async (id) => {
    const soul = get().souls.find((s) => s.id === id);
    if (!soul || soul.is_default) return; // default soul is undeletable
    try {
      await api.deleteSoul(id);
      set((s) => {
        const sessionsBySoul = { ...s.sessionsBySoul };
        delete sessionsBySoul[id];
        const souls = s.souls.filter((x) => x.id !== id);
        const activeSoulId = s.activeSoulId === id ? (souls.find((x) => x.is_default)?.id ?? souls[0]?.id ?? null) : s.activeSoulId;
        const activePlace = s.activeSoulId === id ? null : s.activePlace;
        persistActiveSelection(activeSoulId, activePlace);
        return { souls, sessionsBySoul, activeSoulId, activePlace, messages: s.activeSoulId === id ? [] : s.messages };
      });
    } catch (e) {
      get().toast("err", e instanceof Error ? e.message : "Delete failed");
    }
  },

  startDraftSession: (soulId) => {
    const target = soulId ?? get().activeSoulId;
    if (!target) return;
    persistActiveSelection(target, null);
    set({
      activeSoulId: target,
      activePlace: null,
      loadingSessionPlace: null,
      loadedSessionPlace: null,
      messages: [],
      error: null,
      mobileSidebarOpen: false,
    });
  },

  createSession: async (soulId) => {
    const target = soulId ?? get().activeSoulId;
    if (!target) return null;
    try {
      const created = await api.createSession(target);
      const session: Session = { ...created, last_activity_ms: created.last_activity_ms ?? Date.now() };
      persistActiveSelection(target, session.place);
      set((s) => ({
        sessionsBySoul: { ...s.sessionsBySoul, [target]: sortSessionsRecentFirst([session, ...(s.sessionsBySoul[target] ?? [])]) },
        activeSoulId: target,
        activePlace: session.place,
        loadingSessionPlace: null,
        loadedSessionPlace: session.place,
        messages: [],
      }));
      return session;
    } catch (e) {
      get().toast("err", e instanceof Error ? e.message : "Create chat failed");
      return null;
    }
  },

  renameSession: async (place, title) => {
    try {
      await api.renameSession(place, title);
      set((s) => {
        const sessionsBySoul = { ...s.sessionsBySoul };
        for (const k of Object.keys(sessionsBySoul)) {
          sessionsBySoul[k] = sessionsBySoul[k].map((x) => (x.place === place ? { ...x, title } : x));
        }
        return { sessionsBySoul };
      });
    } catch { /* toast below */ get().toast("err", "Rename failed"); }
  },

  deleteSession: async (place, soulId, options) => {
    try {
      await api.deleteSession(place, options);
      set((s) => {
        const nextUnread = { ...s.unreadPlaces };
        delete nextUnread[place];
        const nextProc = { ...s.processingPlaces };
        delete nextProc[place];
        const nextProm = { ...s.promiseAlertsByPlace };
        delete nextProm[place];
        const nextPlace = s.activePlace === place ? null : s.activePlace;
        if (s.activePlace === place) persistActiveSelection(s.activeSoulId, null);
        return {
          sessionsBySoul: { ...s.sessionsBySoul, [soulId]: (s.sessionsBySoul[soulId] ?? []).filter((x) => x.place !== place) },
          activePlace: nextPlace,
          loadingSessionPlace: s.loadingSessionPlace === place ? null : s.loadingSessionPlace,
          loadedSessionPlace: s.activePlace === place ? null : s.loadedSessionPlace,
          messages: s.activePlace === place ? [] : s.messages,
          unreadPlaces: nextUnread,
          processingPlaces: nextProc,
          promiseAlertsByPlace: nextProm,
        };
      });
    } catch { get().toast("err", "Delete chat failed"); }
  },

  addPendingFiles: (files) => {
    const t = DICTS[get().resolvedLocale];
    const items: PendingAttachment[] = files.map((file) => {
      const tooLarge = file.size > MAX_ATTACHMENT_BYTES;
      return {
        file,
        previewUrl: !tooLarge && file.type.startsWith("image/") ? URL.createObjectURL(file) : undefined,
        uploading: !tooLarge,
        ...(tooLarge ? { error: t.fileTooLarge } : {}),
      };
    });
    set((s) => ({ pendingAttachments: [...s.pendingAttachments, ...items] }));
    for (const item of items) {
      if (item.error) {
        get().toast("err", item.error);
        continue;
      }
      void api.uploadAttachment(item.file).then(
        (info) => {
          set((s) => ({
            pendingAttachments: s.pendingAttachments.map((x) =>
              x === item ? { ...x, handle: info.handle, attachment: info, uploading: false, error: undefined } : x,
            ),
          }));
        },
        () => {
          const message = DICTS[get().resolvedLocale].uploadFailed;
          set((s) => ({
            pendingAttachments: s.pendingAttachments.map((x) =>
              x === item ? { ...x, error: message, uploading: false } : x,
            ),
          }));
          get().toast("err", message);
        },
      );
    }
  },
  retryPending: (index) => {
    const item = get().pendingAttachments[index];
    if (!item || item.uploading) return;
    if (item.file.size > MAX_ATTACHMENT_BYTES) {
      const msg = DICTS[get().resolvedLocale].fileTooLarge;
      set((s) => ({
        pendingAttachments: s.pendingAttachments.map((x, i) => (i === index ? { ...x, error: msg, uploading: false } : x)),
      }));
      get().toast("err", msg);
      return;
    }
    set((s) => ({
      pendingAttachments: s.pendingAttachments.map((x, i) => (i === index ? { ...x, error: undefined, uploading: true } : x)),
    }));
    void api.uploadAttachment(item.file).then(
      (info) => {
        set((s) => ({
          pendingAttachments: s.pendingAttachments.map((x) =>
            x.file === item.file ? { ...x, handle: info.handle, attachment: info, uploading: false, error: undefined } : x,
          ),
        }));
      },
      () => {
        const message = DICTS[get().resolvedLocale].uploadFailed;
        set((s) => ({
          pendingAttachments: s.pendingAttachments.map((x) =>
            x.file === item.file ? { ...x, error: message, uploading: false } : x,
          ),
        }));
        get().toast("err", message);
      },
    );
  },
  removePending: (index) =>
    set((s) => {
      const removed = s.pendingAttachments[index];
      if (removed?.previewUrl) URL.revokeObjectURL(removed.previewUrl);
      return { pendingAttachments: s.pendingAttachments.filter((_, i) => i !== index) };
    }),
  addPendingArtifactRef: (artifact) =>
    set((s) => {
      if (s.pendingArtifactRefs.some((a) => a.id === artifact.id)) return s;
      return { pendingArtifactRefs: [...s.pendingArtifactRefs, { id: artifact.id, title: artifact.title, kind: artifact.kind }] };
    }),
  removePendingArtifactRef: (id) =>
    set((s) => ({
      pendingArtifactRefs: s.pendingArtifactRefs.filter((a) => a.id !== id),
    })),

  sendMessage: async (text, opts) => {
    const trimmed = text.trim();
    if (!trimmed || get().isStreaming) return;
    // Attachments upload on add; never send while one is still uploading,
    // failed, or missing its handle (chips stay visible for retry/removal).
    const pending = get().pendingAttachments;
    if (pending.some((p) => p.uploading || p.error || !p.handle)) {
      if (pending.some((p) => p.error)) {
        get().toast("err", DICTS[get().resolvedLocale].uploadFailed);
      }
      return;
    }
    const targetSoulId = get().activeSoulId;
    let place = get().activePlace;
    if (place && targetSoulId && !placeBelongsToSoul(place, targetSoulId)) {
      place = null;
    }
    if (!place) {
      const session = await get().createSession(targetSoulId ?? undefined);
      if (!session) return;
      place = session.place;
    }
    const uploadedFromPending = pending.flatMap((p) => (p.attachment ? [p.attachment] : []));
    const reattached = (opts?.attachments ?? []).filter((a) => !uploadedFromPending.some((u) => u.handle === a.handle));
    const uploaded = [...reattached, ...uploadedFromPending];
    const artifactRefs = get().pendingArtifactRefs;
    set({ pendingAttachments: [], pendingArtifactRefs: [] });
    const userId = `user-${Date.now()}`;
    const assistantId = `assistant-${Date.now()}`;
    const userMsg: UiMessage = {
      id: userId,
      role: "user",
      text: trimmed,
      attachments: uploaded.length ? uploaded : undefined,
      artifact_ids: artifactRefs.length ? artifactRefs.map((r) => r.id) : undefined,
    };
    const assistantMsg: UiMessage = { id: assistantId, role: "assistant", text: "", reasoning: "", tool_calls: [], pending: true, started_at: new Date().toISOString() };
    set((s) => ({
      messages: [...s.messages, userMsg, assistantMsg],
      isStreaming: true,
      processingPlaces: { ...s.processingPlaces, [place]: true },
      error: null,
    }));

    const turnText = artifactRefs.length
      ? `${trimmed}\n${artifactRefs.map((r) => `[artifact:${r.id} (${r.title})]`).join("\n")}`
      : trimmed;
    const turnBody = {
      text: turnText,
      attachments: uploaded.map((a) => a.handle),
      model: get().composerModel || undefined,
      effort: get().composerEffort || undefined,
    };
    const turnResult = await streamAssistantTurn(place, assistantId, turnBody, set, get);
    // Transient 401 right after (re)start: before any content arrived, one
    // automatic retry after the runtime had a moment to finish booting.
    // Never after content (duplicate answers) and never for delivery_refused.
    if (
      !turnResult.sawContent &&
      turnResult.errorDetail.includes("401") &&
      !turnResult.errorDetail.includes("delivery_refused")
    ) {
      set((s) => ({
        messages: s.messages.map((m) =>
          m.id === assistantId
            ? { ...m, text: "", reasoning: "", tool_calls: [], error: undefined, error_code: undefined, error_upstream_status: undefined, error_detail: undefined, pending: true }
            : m,
        ),
        isStreaming: true,
      }));
      const { promise: retryDelay, resolve: resolveRetryDelay } = Promise.withResolvers<void>();
      setTimeout(resolveRetryDelay, 1500);
      await retryDelay;
      await streamAssistantTurn(place, assistantId, turnBody, set, get);
    }
  },

  cancelStream: async () => {
    userCancelledStream = true;
    activeAbortController?.abort();
    const place = get().activePlace;
    if (place) await api.cancelChat(place).catch(() => undefined);
    set((s) => {
      const nextProc = { ...s.processingPlaces };
      if (place) delete nextProc[place];
      return { isStreaming: false, processingPlaces: nextProc };
    });
  },

  regenerate: async () => {
    if (get().isStreaming) return;
    const msgs = get().messages;
    const lastUser = [...msgs].reverse().find((m) => m.role === "user");
    if (!lastUser) return;
    set((s) => {
      const idx = [...s.messages].reverse().findIndex((m) => m.role === "assistant");
      if (idx < 0) return {};
      const pos = s.messages.length - 1 - idx;
      return { messages: s.messages.filter((_, i) => i !== pos) };
    });
    const place = get().activePlace;
    if (!place) return;
    await api.cancelChat(place).catch(() => undefined);
    const assistantId = `assistant-${Date.now()}`;
    set((s) => ({
      messages: [...s.messages, { id: assistantId, role: "assistant", text: "", reasoning: "", tool_calls: [], pending: true, started_at: new Date().toISOString() }],
      isStreaming: true,
      error: null,
    }));
    await streamAssistantTurn(place, assistantId, {
      text: lastUser.text,
      model: get().composerModel || undefined,
      effort: get().composerEffort || undefined,
    }, set, get);
  },

  loadApprovals: async () => {
    try { const approvals = await api.listApprovals(); set({ approvals }); } catch { /* noop */ }
  },
  resolveApproval: async (id, decision) => {
    try {
      await api.resolveApproval(id, decision);
      set((s) => ({ approvals: s.approvals.map((a) => (a.id === id ? { ...a, status: decision } : a)) }));
      void get().loadApprovals();
      void api.getStatus().then((s) => set({ status: s })).catch(() => undefined);
    } catch (e) {
      const msg = e instanceof Error ? e.message : "Resolve failed";
      const code = (e as { code?: string } | null)?.code;
      if (
        code === "approval_stale" ||
        msg.includes("unknown_or_settled_action") ||
        msg.includes("expired_ttl") ||
        msg.includes("approval_not_found")
      ) {
        set((s) => ({ approvals: s.approvals.filter((a) => a.id !== id) }));
        get().toast("info", "This approval request has already expired or been resolved.");
        void get().loadApprovals();
        void api.getStatus().then((s) => set({ status: s })).catch(() => undefined);
        return;
      }
      get().toast("err", msg);
    }
  },
  loadDelegations: async () => {
    try { const delegations = await api.listDelegations(); set({ delegations }); } catch { /* noop */ }
  },
  loadProviders: async () => {
    try {
      const providers = await api.listProviders();
      set({ providers });
    } catch { /* noop */ }
  },
  loadModelPreferences: async () => {
    try {
      if (typeof api.getModelPreferences !== "function") return;
      const modelPreferences = await api.getModelPreferences();
      set({ modelPreferences });
    } catch { /* noop */ }
  },
  updateModelPreference: async (providerId, modelId, patch) => {
    const key = `${providerId}/${modelId}`;
    const prev = get().modelPreferences;
    const mergedEntry: ModelPreference = { ...(prev[key] ?? {}), ...patch };
    const nextPrefs: ModelPreferencesMap = { ...prev, [key]: mergedEntry };
    set((s) => ({
      modelPreferences: nextPrefs,
      providers: s.providers.map((p) =>
        p.id === providerId && p.models
          ? {
              ...p,
              models: p.models.map((m) =>
                m.id === modelId
                  ? {
                      ...m,
                      ...(mergedEntry.enabled_in_selector !== undefined
                        ? { enabled_in_selector: mergedEntry.enabled_in_selector }
                        : {}),
                      ...(mergedEntry.default_effort !== undefined
                        ? { default_effort: mergedEntry.default_effort }
                        : {}),
                    }
                  : m,
              ),
            }
          : p,
      ),
    }));
    try {
      if (typeof api.saveModelPreferences === "function") {
        await api.saveModelPreferences({ [key]: mergedEntry });
      }
    } catch (e) {
      set({ modelPreferences: prev });
      get().toast("err", e instanceof Error ? e.message : "Failed to save model preference");
    }
  },
  setProviderModels: (id, models) =>
    set((s) => ({
      providers: s.providers.map((p) => (p.id === id ? { ...p, models, model_count: models?.length ?? p.model_count } : p)),
    })),
  loadPlugins: async (soulId?: string) => {
    try {
      const [plugins, marketplace] = await Promise.all([api.listPlugins(soulId), api.listMarketplace()]);
      set({ plugins, marketplace });
      void get().loadArtifacts();
    } catch { /* noop */ }
  },
  loadArtifacts: async () => {
    try {
      const { artifacts, workspacePluginEnabled } = await api.listArtifactsState();
      set((s) => ({
        artifacts: sortArtifactsPinnedFirst(artifacts),
        workspaceArtifactsEnabled: workspacePluginEnabled,
        artifactOpen: workspacePluginEnabled ? s.artifactOpen : false,
        selectedArtifact: workspacePluginEnabled ? s.selectedArtifact : null,
      }));
    } catch { /* noop */ }
  },
  openArtifact: (artifact) =>
    set((s) => (s.workspaceArtifactsEnabled === false ? s : { selectedArtifact: artifact, artifactOpen: true, previewWorkspaceFile: null, drawer: null })),
  openArtifactById: async (id) => {
    try { const artifact = await api.getArtifact(id); get().openArtifact(artifact); }
    catch (e) { get().toast("err", e instanceof Error ? e.message : "Artifact failed"); }
  },
  pinArtifact: async (id, pinned) => {
    if (id.startsWith("ephemeral-")) return;
    try {
      const updated = await api.patchArtifact(id, { pinned });
      set((s) => ({
        artifacts: sortArtifactsPinnedFirst(s.artifacts.map((a) => (a.id === id ? { ...a, ...updated, pinned } : a))),
        selectedArtifact: s.selectedArtifact?.id === id ? { ...s.selectedArtifact, ...updated, pinned } : s.selectedArtifact,
      }));
    } catch (e) { get().toast("err", e instanceof Error ? e.message : "Update failed"); }
  },
  renameArtifact: async (id, title) => {
    if (id.startsWith("ephemeral-")) return;
    const trimmed = title.trim();
    if (!trimmed) return;
    try {
      const updated = await api.patchArtifact(id, { title: trimmed });
      set((s) => ({
        artifacts: sortArtifactsPinnedFirst(s.artifacts.map((a) => (a.id === id ? { ...a, ...updated, title: trimmed } : a))),
        selectedArtifact: s.selectedArtifact?.id === id ? { ...s.selectedArtifact, ...updated, title: trimmed } : s.selectedArtifact,
      }));
      get().toast("ok", DICTS[get().resolvedLocale].saved);
    } catch (e) { get().toast("err", e instanceof Error ? e.message : "Rename failed"); }
  },
  deleteArtifact: async (id) => {
    if (id.startsWith("ephemeral-")) {
      set((s) => ({
        selectedArtifact: s.selectedArtifact?.id === id ? null : s.selectedArtifact,
      }));
      return;
    }
    try {
      await api.deleteArtifact(id);
      set((s) => ({
        artifacts: s.artifacts.filter((a) => a.id !== id),
        selectedArtifact: s.selectedArtifact?.id === id ? null : s.selectedArtifact,
      }));
    } catch (e) { get().toast("err", e instanceof Error ? e.message : "Delete failed"); }
  },
  createArtifactFromCode: async (content, kind, title, options) => {
    const existing = get().artifacts.find((a) => a.kind === kind && a.content === content);
    if (existing) {
      if (options?.open !== false) get().openArtifact(existing);
      return existing;
    }
    try {
      const artifact = await api.createArtifact({
        title,
        kind,
        content,
        session_place: get().activePlace ?? undefined,
        origin: options?.origin ?? "manual",
      });
      set((s) => ({
        artifacts: sortArtifactsPinnedFirst([artifact, ...s.artifacts.filter((a) => a.id !== artifact.id)]),
        ...(options?.open === false ? {} : { selectedArtifact: artifact, artifactOpen: true, drawer: null }),
      }));
      return artifact;
    } catch (e) {
      if (options?.open !== false) {
        const status = (e as { status?: unknown } | null)?.status;
        const code = (e as { code?: unknown } | null)?.code;
        const msg = e instanceof Error ? e.message : "";
        const writesDisabled =
          status === 403 ||
          code === "artifact_writes_disabled" ||
          /artifact_writes_disabled|403/i.test(msg);
        if (writesDisabled) {
          const nowIso = new Date().toISOString();
          const ephemeral: Artifact = {
            id: `ephemeral-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
            title,
            kind,
            content,
            current_version: 1,
            versions: [{ version: 1, content, created_at: nowIso }],
            session_place: get().activePlace ?? undefined,
            created_at: nowIso,
            updated_at: nowIso,
            updated_at_ms: Date.now(),
            origin: options?.origin ?? "manual",
          };
          set({ selectedArtifact: ephemeral, artifactOpen: true, drawer: null });
          get().toast("info", DICTS[get().resolvedLocale].artifactPreviewOnly);
          return ephemeral;
        }
        get().toast("err", e instanceof Error ? e.message : "Artifact failed");
      }
      return null;
    }
  },
  setArtifactOpen: (open) =>
    set((s) => (open && s.workspaceArtifactsEnabled !== false
      ? { artifactOpen: true, selectedArtifact: null, previewWorkspaceFile: null, drawer: null }
      : { artifactOpen: false, previewWorkspaceFile: null })),
  openWorkspaceFilePreview: (file) =>
    set((s) => (s.workspaceArtifactsEnabled === false
      ? s
      : { artifactOpen: true, selectedArtifact: null, previewWorkspaceFile: file, drawer: null })),
  clearWorkspaceFilePreview: () => set({ previewWorkspaceFile: null }),
  setSettings: (open, scope, tab) =>
    set((s) => ({
      settingsOpen: open,
      settingsScope: scope ?? s.settingsScope,
      settingsTab: tab ?? s.settingsTab,
      settingsQuery: open ? s.settingsQuery : "",
    })),
  setDrawer: (drawer) => set((s) => ({ drawer, artifactOpen: drawer ? false : s.artifactOpen })),
  setQuickSearchOpen: (quickSearchOpen) => set({ quickSearchOpen }),
  setNewBotOpen: (newBotOpen) => set({ newBotOpen }),
  setComposerModel: (composerModel) => set({ composerModel }),
  setComposerEffort: (composerEffort) => set({ composerEffort }),
}));
