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
  ActiveTurn, Approval, Artifact, AttachmentInfo, AuthState, BgTaskInfo, ChatEvent, Delegation, LocaleSetting,
  MarketplaceEntry, MediaDeliveryItem, ModelPreference, ModelPreferencesMap, PluginContributions, PluginContribution, PluginInfo, ProviderInfo, ScheduleJob, Session, Soul,
  StatusResponse, ThemeSetting, TurnQuestionItem, TurnTaskInfo, UiMessage,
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
  jobs: ScheduleJob[];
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
  pluginsDirectoryOpen: boolean;
  pinnedPlaces: Record<string, string[]>;
  notificationsEnabled: boolean;
  shareTarget: { messageId?: string; place?: string } | null;
  drawer: DrawerKind;
  quickSearchOpen: boolean;
  newBotOpen: boolean;
  pendingAttachments: PendingAttachment[];
  pendingArtifactRefs: Pick<Artifact, "id" | "title" | "kind">[];
  composerModel: string;
  composerEffort: string;
  composerEffortTouched: boolean;
  workspaceMutationSeq: number;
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
  renameSession: (place: string, title: string, soulId?: string) => Promise<void>;
  forkSession: (place: string, options?: { up_to_message_id?: string; title?: string; soul_id?: string }) => Promise<Session | null>;
  togglePinSession: (place: string, soulId: string) => void;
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
  replyQuestion: (messageId: string, questionId: string, answers: string[]) => Promise<void>;
  dismissQuestion: (messageId: string, questionId: string) => Promise<void>;
  loadDelegations: () => Promise<void>;
  loadJobs: () => Promise<void>;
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
  updateArtifact: (id: string, patch: { title?: string; content?: string; kind?: string; pinned?: boolean; origin?: "auto" | "manual" | "saved" }) => Promise<Artifact | null>;
  promoteArtifactSaved: (id: string) => Promise<void>;
  deleteArtifact: (id: string) => Promise<void>;
  createArtifactFromCode: (
    content: string,
    kind: string,
    title: string,
    options?: { open?: boolean; origin?: "auto" | "manual" | "saved" },
  ) => Promise<Artifact | null>;
  setArtifactOpen: (open: boolean) => void;
  openWorkspaceFilePreview: (file: { path: string; name?: string; mime?: string }) => void;
  clearWorkspaceFilePreview: () => void;
  setSettings: (open: boolean, scope?: string, tab?: SettingsTab) => void;
  setPluginsDirectoryOpen: (open: boolean) => void;
  setNotificationsEnabled: (enabled: boolean) => void;
  setShareTarget: (target: { messageId?: string; place?: string } | null) => void;
  setDrawer: (d: DrawerKind) => void;
  setQuickSearchOpen: (open: boolean) => void;
  setNewBotOpen: (open: boolean) => void;
  setComposerModel: (m: string) => void;
  setComposerEffort: (e: string) => void;
  syncComposerEffort: (e: string) => void;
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
const notifiedEventKeys = new Set<string>();
let artifactsMutationSeq = 0;

function storedNotificationsEnabled(): boolean {
  try {
    return localStorage.getItem("mono_notifications_enabled") !== "0";
  } catch {
    return true;
  }
}

function maybeNotifyBrowser(opts: {
  title: string;
  body: string;
  place: string;
  soulId?: string;
  tag: string;
  dedupKey: string;
  get: () => State;
}): void {
  if (typeof window === "undefined" || typeof Notification === "undefined") return;
  if (Notification.permission !== "granted" || !opts.get().notificationsEnabled) return;
  if (notifiedEventKeys.has(opts.dedupKey)) return;
  notifiedEventKeys.add(opts.dedupKey);
  if (notifiedEventKeys.size > 200) {
    const first = notifiedEventKeys.values().next().value;
    if (first) notifiedEventKeys.delete(first);
  }
  try {
    const n = new Notification(opts.title, { body: opts.body, tag: opts.tag });
    n.onclick = () => {
      window.focus?.();
      void opts.get().selectSession(opts.place, opts.soulId);
      n.close?.();
    };
  } catch { /* ignore notification errors in restricted contexts */ }
}

function appendTurnText(prev: string, next: string, separate: boolean): string {
  if (!prev) return next;
  if (!next) return prev;
  if (!separate) return prev + next;
  if (prev.endsWith("\n\n") || next.startsWith("\n")) return prev + next;
  if (prev.endsWith("\n")) return `${prev}\n${next}`;
  return `${prev}\n\n${next}`;
}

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
  let sawText = false;
  let needsSegmentSeparator = false;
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
    const shouldSeparate = needsSegmentSeparator && Boolean(textPart);
    if (textPart) {
      sawText = true;
      needsSegmentSeparator = false;
    }
    bufferedText = "";
    bufferedReasoning = "";
    patchAssistant((m) => ({
      ...(textPart ? { text: appendTurnText(m.text, textPart, shouldSeparate) } : {}),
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
        if (sawText) needsSegmentSeparator = true;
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
              x.place === targetPlace && !x.manual_title ? { ...x, title: ev.title } : x,
            );
          }
          return { sessionsBySoul };
        });
      }
      else if (ev.type === "tool_call") {
        sawContent = true;
        flushText();
        if (sawText) needsSegmentSeparator = true;
        patchAssistant((m) => ({ phase: "tool_call", phase_tool: ev.tool_call.name, tool_calls: [...(m.tool_calls ?? []), ev.tool_call] }));
      }
      else if (ev.type === "tool_result") {
        sawContent = true;
        flushText();
        if (sawText) needsSegmentSeparator = true;
        const lowerName = ev.tool_call.name.toLowerCase();
        if (!ev.tool_call.is_error) {
          if (lowerName.includes("soul_manage") || lowerName.includes("soul.") || lowerName.includes("agent.create")) {
            sawSoulMutation = true;
            void get().loadSoulsAndSessions();
          }
          if (lowerName.includes("workspace.") || lowerName === "chat.send_media") {
            set((s) => ({ workspaceMutationSeq: s.workspaceMutationSeq + 1 }));
          }
          if (lowerName.includes("schedule") || lowerName.includes("promise") || lowerName.includes("reminder")) {
            void get().loadJobs();
          }
        }
        const sentMedia = !ev.tool_call.is_error && lowerName === "chat.send_media"
          ? extractMediaFromToolPayload(ev.tool_call.result ?? ev.tool_call.args)
          : [];
        patchAssistant((m) => ({
          ...(sentMedia.length > 0 ? { media: mergeMediaItems(m.media, sentMedia) } : {}),
          tool_calls: (m.tool_calls ?? []).some((t) => t.id === ev.tool_call.id)
            ? (m.tool_calls ?? []).map((t) => (t.id === ev.tool_call.id ? { ...t, ...ev.tool_call } : t))
            : [...(m.tool_calls ?? []), ev.tool_call],
        }));
      }
      else if (ev.type === "bg_started") {
        sawContent = true;
        flushText();
        if (sawText) needsSegmentSeparator = true;
        patchAssistant((m) => {
          const existing = m.bg_tasks ?? [];
          const nextTask: BgTaskInfo = {
            id: ev.job_id,
            command: ev.command,
            status: ev.status ?? "running",
          };
          return {
            bg_tasks: existing.some((b) => b.id === ev.job_id)
              ? existing.map((b) => (b.id === ev.job_id ? { ...b, ...nextTask } : b))
              : [...existing, nextTask],
          };
        });
      }
      else if (ev.type === "bg_update") {
        sawContent = true;
        flushText();
        if (sawText) needsSegmentSeparator = true;
        patchAssistant((m) => ({
          bg_tasks: (m.bg_tasks ?? []).map((b) =>
            b.id === ev.job_id
              ? {
                  ...b,
                  ...(ev.status ? { status: ev.status } : {}),
                  ...(ev.output_preview !== undefined ? { output_preview: ev.output_preview } : {}),
                }
              : b,
          ),
        }));
      }
      else if (ev.type === "bg_exited") {
        sawContent = true;
        flushText();
        if (sawText) needsSegmentSeparator = true;
        patchAssistant((m) => {
          const existing = m.bg_tasks ?? [];
          const patch = {
            status: ev.status ?? "exited",
            ...(ev.exit_code !== undefined ? { exit_code: ev.exit_code } : {}),
            ...(ev.output_preview !== undefined ? { output_preview: ev.output_preview } : {}),
          };
          return {
            bg_tasks: existing.some((b) => b.id === ev.job_id)
              ? existing.map((b) => (b.id === ev.job_id ? { ...b, ...patch } : b))
              : [...existing, { id: ev.job_id, ...patch }],
          };
        });
      }
      else if (ev.type === "task_update") {
        sawContent = true;
        flushText();
        if (sawText) needsSegmentSeparator = true;
        patchAssistant((m) => {
          if (ev.tasks) {
            return { tasks: ev.tasks };
          }
          if (!ev.task) return {};
          const existing: TurnTaskInfo[] = m.tasks ?? [];
          const nextTask = ev.task;
          return {
            tasks: existing.some((t) => t.id === nextTask.id)
              ? existing.map((t) => (t.id === nextTask.id ? { ...t, ...nextTask } : t))
              : [...existing, nextTask],
          };
        });
      }
      else if (ev.type === "question_asked") {
        sawContent = true;
        flushText();
        if (sawText) needsSegmentSeparator = true;
        patchAssistant((m) => {
          const existing: TurnQuestionItem[] = m.questions ?? [];
          const nextQ = ev.question;
          return {
            phase: "waiting_for_question",
            questions: existing.some((q) => q.id === nextQ.id)
              ? existing.map((q) => (q.id === nextQ.id ? { ...q, ...nextQ } : q))
              : [...existing, nextQ],
          };
        });
      }
      else if (ev.type === "question_answered") {
        flushText();
        patchAssistant((m) => ({
          ...(m.phase === "waiting_for_question" ? { phase: "waiting_model" } : {}),
          questions: (m.questions ?? []).map((q) =>
            q.id === ev.question_id
              ? {
                  ...q,
                  answered: !ev.dismissed,
                  dismissed: Boolean(ev.dismissed),
                  ...(ev.answers ? { answers: ev.answers } : {}),
                }
              : q,
          ),
        }));
      }
      else if (ev.type === "media") {
        sawContent = true;
        flushText();
        if (sawText) needsSegmentSeparator = true;
        patchAssistant((m) => ({ media: mergeMediaItems(m.media, ev.items) }));
        set((s) => ({ workspaceMutationSeq: s.workspaceMutationSeq + 1 }));
        if (typeof window !== "undefined" && !window.matchMedia?.("(max-width: 1023px)").matches) {
          const dedicated = ev.items.find((it) => it.presentation === "dedicated" && (it.path || it.content));
          if (dedicated) {
            if (dedicated.path) {
              get().openWorkspaceFilePreview({
                path: dedicated.path,
                name: dedicated.filename || dedicated.title || dedicated.path.split("/").pop(),
                mime: dedicated.mime_type,
              });
            } else if (dedicated.content) {
              const kind =
                dedicated.kind === "mermaid"
                  ? "mermaid"
                  : dedicated.kind === "svg"
                    ? "svg"
                    : "html";
              void get().createArtifactFromCode(
                dedicated.content,
                kind,
                dedicated.title || dedicated.filename || "Deliverable",
                { open: true, origin: "auto" },
              );
            }
          }
        }
      }
      else if (ev.type === "turn_exit") {
        flushText();
        patchAssistant({ exit_reason: ev.exit_reason, pending: false, phase: undefined });
        set({ isStreaming: false });
        if (ev.exit_reason === "awaiting_approval") {
          void get().loadApprovals();
        }
      }
      else if (ev.type === "artifact") {
        sawContent = true;
        flushText();
        artifactsMutationSeq += 1;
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
        patchAssistant({ pending: false, phase: undefined });
        set({ isStreaming: false });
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
    flushText();
    const msg = get().messages.find((m) => m.id === assistantId);
    if (
      !cancelledByUser &&
      !receivedError &&
      msg &&
      !msg.text.trim() &&
      !(msg.tool_calls?.length) &&
      !(msg.media?.length) &&
      !(msg.attachments?.length) &&
      msg.exit_reason !== "awaiting_approval" &&
      !msg.error
    ) {
      const fallback = DICTS[get().resolvedLocale].errorGeneric;
      patchAssistant({ error: fallback, error_code: "empty_reply", error_detail: "No response was received from the provider or tool loop." });
      get().toast("err", fallback);
    } else if (cancelledByUser && msg) {
      const hasAnyProgress = Boolean(
        msg.text.trim() || msg.reasoning?.trim() || msg.tool_calls?.length || msg.bg_tasks?.length || msg.tasks?.length,
      );
      patchAssistant({
        exit_reason: msg.exit_reason ?? "stopped",
        ...(!hasAnyProgress && !receivedError && !msg.error
          ? { error: DICTS[get().resolvedLocale].errorGeneric, error_code: "cancelled", error_detail: "Request was cancelled before a reply arrived." }
          : {}),
      });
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
    if (
      !cancelledByUser &&
      !receivedError &&
      msg?.text.trim() &&
      typeof document !== "undefined" &&
      document.hidden
    ) {
      const ownerSoul = get().souls.find((s) => placeBelongsToSoul(place, s.id));
      maybeNotifyBrowser({
        title: ownerSoul?.name ?? "Mono",
        body: msg.text.trim().slice(0, 140),
        place,
        soulId: ownerSoul?.id,
        tag: `mono-reply-${place}`,
        dedupKey: `${place}:reply:${finishedMs}`,
        get,
      });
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

async function hydrateEffortFromConfig(
  soulId: string | null | undefined,
  get: () => State,
): Promise<void> {
  if (get().composerEffortTouched || typeof api.getConfig !== "function") return;
  const pickEff = (cfg: Record<string, unknown> | undefined): string => {
    const model = cfg?.model && typeof cfg.model === "object" ? (cfg.model as Record<string, unknown>) : undefined;
    const raw = typeof model?.reasoning_effort === "string"
      ? model.reasoning_effort
      : typeof cfg?.reasoning_effort === "string"
        ? cfg.reasoning_effort
        : "";
    return raw.trim();
  };
  try {
    if (soulId) {
      const soulCfg = await api.getConfig(soulId);
      const soulEff = pickEff(soulCfg);
      if (soulEff && !get().composerEffortTouched) {
        get().syncComposerEffort(soulEff);
        return;
      }
    }
    const globalCfg = await api.getConfig(undefined);
    const globalEff = pickEff(globalCfg);
    if (globalEff && !get().composerEffortTouched) {
      get().syncComposerEffort(globalEff);
    }
  } catch { /* noop */ }
}

function mediaItemKey(m: MediaDeliveryItem): string {
  return m.id || m.path || m.handle || m.blob_ref || m.url || `${m.kind}:${m.title ?? m.filename ?? ""}`;
}

function mergeMediaItems(existing: readonly MediaDeliveryItem[] | undefined, incoming: readonly MediaDeliveryItem[]): MediaDeliveryItem[] {
  const out = [...(existing ?? [])];
  const seen = new Set(out.map(mediaItemKey));
  for (const item of incoming) {
    const k = mediaItemKey(item);
    if (k && seen.has(k)) continue;
    if (k) seen.add(k);
    out.push(item);
  }
  return out;
}

function extractMediaFromToolPayload(payload: unknown): MediaDeliveryItem[] {
  if (!payload || typeof payload !== "object") return [];
  const obj = payload as Record<string, unknown>;
  const rawList = Array.isArray(obj.attachments) ? obj.attachments : Array.isArray(obj.media) ? obj.media : [];
  return rawList
    .filter((x): x is Record<string, unknown> => Boolean(x && typeof x === "object"))
    .map((x) => ({
      ...(typeof x.id === "string" ? { id: x.id } : {}),
      kind: typeof x.kind === "string" ? x.kind : "document",
      ...(typeof x.path === "string" ? { path: x.path } : {}),
      ...(typeof x.blob_ref === "string" ? { blob_ref: x.blob_ref } : {}),
      ...(typeof x.handle === "string" ? { handle: x.handle } : {}),
      ...(typeof x.url === "string" ? { url: x.url } : {}),
      ...(typeof x.content === "string" ? { content: x.content } : {}),
      ...(typeof x.filename === "string" ? { filename: x.filename } : {}),
      ...(typeof x.mime_type === "string" ? { mime_type: x.mime_type } : typeof x.mime === "string" ? { mime_type: x.mime } : {}),
      ...(typeof x.size_bytes === "number" ? { size_bytes: x.size_bytes } : {}),
      ...(typeof x.caption === "string" ? { caption: x.caption } : {}),
      ...(typeof x.title === "string" ? { title: x.title } : {}),
      ...(x.presentation === "inline" || x.presentation === "dedicated" ? { presentation: x.presentation } : {}),
    }));
}

async function reattachActiveTurn(
  turn: ActiveTurn,
  set: (partial: Partial<State> | ((s: State) => Partial<State>)) => void,
  get: () => State,
) {
  if (typeof api.streamTurn !== "function" || get().isStreaming) return;
  const assistantId = `turn-${turn.turn_id}`;
  let skipped = false;
  set((s) => {
    if (s.activePlace !== turn.place) {
      skipped = true;
      return {};
    }
    let lastUserIdx = -1;
    let lastAssistantIdx = -1;
    for (let i = 0; i < s.messages.length; i += 1) {
      if (s.messages[i].role === "user") lastUserIdx = i;
      else if (s.messages[i].role === "assistant") lastAssistantIdx = i;
    }
    const tailAssistant = lastAssistantIdx > lastUserIdx ? s.messages[lastAssistantIdx] : null;
    if (
      tailAssistant &&
      !tailAssistant.pending &&
      tailAssistant.exit_reason !== "awaiting_approval" &&
      (tailAssistant.text.trim() || tailAssistant.error)
    ) {
      skipped = true;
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
  if (skipped) return;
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

function storedActiveSoulId(): string | null {
  const fromUrl = urlSelectionParam("soul");
  if (fromUrl) return fromUrl;
  try {
    const v = sessionStorage.getItem("mono_active_soul_id");
    return v && v.trim() ? v : null;
  } catch {
    return null;
  }
}

function storedActivePlace(soulId?: string | null): string | null {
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

function persistActiveSelection(soulId: string | null, place: string | null, isDraft = false): void {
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

function storedPinnedPlaces(): Record<string, string[]> {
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

function persistPinnedPlaces(pinned: Record<string, string[]>): void {
  try {
    localStorage.setItem("mono_pinned_places", JSON.stringify(pinned));
  } catch { /* noop */ }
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
  jobs: [],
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
  pluginsDirectoryOpen: false,
  pinnedPlaces: storedPinnedPlaces(),
  notificationsEnabled: storedNotificationsEnabled(),
  shareTarget: null,
  drawer: null,
  quickSearchOpen: false,
  newBotOpen: false,
  pendingAttachments: [],
  pendingArtifactRefs: [],
  composerModel: "",
  composerEffort: "medium",
  composerEffortTouched: false,
  workspaceMutationSeq: 0,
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
    const [, , , , , , , , activeTurnsRes] = await Promise.allSettled([
      get().loadApprovals(),
      get().loadDelegations(),
      get().loadJobs(),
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
      if (evType.includes("soul") || evType.includes("agent_created") || evType.includes("agent_deleted")) {
        void get().loadSoulsAndSessions();
      }
      if (evType.includes("approval") || evType.includes("status") || evType.includes("schedule") || evType.includes("promise") || evType.includes("reminder")) {
        void get().loadApprovals();
        void get().loadJobs();
        void api.getStatus().then((s) => set({ status: s })).catch(() => undefined);
      }
      const evPlace = typeof ev.place === "string" ? ev.place : typeof ev.session_place === "string" ? ev.session_place : "";
      if (evPlace) {
        if (evType === "session_title" && typeof ev.title === "string" && ev.title) {
          set((s) => {
            const sessionsBySoul = { ...s.sessionsBySoul };
            for (const k of Object.keys(sessionsBySoul)) {
              if (!placeBelongsToSoul(evPlace, k)) continue;
              sessionsBySoul[k] = sessionsBySoul[k].map((x) => (
                x.place === evPlace && !x.manual_title ? { ...x, title: String(ev.title) } : x
              ));
            }
            return { sessionsBySoul };
          });
        }
        const isTurnStart = evType === "turn.started" || evType === "turn_started" || evType === "chat.started";
        const isTurnDone = evType === "turn.completed" || evType === "chat.completed" || evType === "reply" || evType === "action";
        const isPromise = evType.includes("promise") || evType.includes("schedule") || evType.includes("reminder");
        if (isTurnStart) {
          const lastFinished = recentlyFinishedStreamAt.get(evPlace) ?? 0;
          if (Date.now() - lastFinished > 2000) {
            set((s) => ({ processingPlaces: { ...s.processingPlaces, [evPlace]: true } }));
            if (get().activePlace === evPlace && !get().isStreaming && typeof api.getActiveTurns === "function") {
              void api.getActiveTurns().then((turns) => {
                const running = turns.find((t) => t.status === "running" && t.place === evPlace);
                if (running && get().activePlace === evPlace && !get().isStreaming) {
                  void reattachActiveTurn(running, set, get);
                }
              }).catch(() => undefined);
            }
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
                  sessionsBySoul[k].map((x) => (
                    x.place === evPlace
                      ? { ...x, last_activity_ms: nowMs, ...(isPromise ? { has_promise_alert: true } : {}) }
                      : x
                  )),
                );
              }
            }
            return {
              processingPlaces: nextProc,
              sessionsBySoul,
              ...(isPromise
                ? { promiseAlertsByPlace: { ...s.promiseAlertsByPlace, [evPlace]: true } }
                : s.activePlace !== evPlace
                  ? { unreadPlaces: { ...s.unreadPlaces, [evPlace]: (s.unreadPlaces[evPlace] ?? 0) + 1 } }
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
          const hidden = typeof document !== "undefined" && Boolean(document.hidden);
          const ownerSoul = get().souls.find((s) => placeBelongsToSoul(evPlace, s.id));
          const evSess = ownerSoul ? (get().sessionsBySoul[ownerSoul.id] ?? []).find((x) => x.place === evPlace) : undefined;
          const evTs = typeof ev.updated_at_ms === "number" ? ev.updated_at_ms : Math.floor(nowMs / 1000);
          if (isPromise && (hidden || get().activePlace !== evPlace)) {
            maybeNotifyBrowser({
              title: evSess?.title || ownerSoul?.name || "Mono",
              body: (typeof ev.text === "string" && ev.text.trim()) || DICTS[get().resolvedLocale].promiseUpdate,
              place: evPlace,
              soulId: ownerSoul?.id,
              tag: `mono-promise-${evPlace}`,
              dedupKey: `${evPlace}:promise:${evTs}`,
              get,
            });
          } else if (isTurnDone && hidden) {
            maybeNotifyBrowser({
              title: evSess?.title || ownerSoul?.name || "Mono",
              body: (typeof ev.text === "string" && ev.text.trim()) || "Reply finished",
              place: evPlace,
              soulId: ownerSoul?.id,
              tag: `mono-done-${evPlace}`,
              dedupKey: `${evPlace}:done:${evTs}`,
              get,
            });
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
      set((s) => {
        const nextPromises = { ...s.promiseAlertsByPlace };
        const nextUnread = { ...s.unreadPlaces };
        for (const list of Object.values(sessionsBySoul)) {
          for (const sess of list) {
            if (sess.place === s.activePlace) continue;
            if (sess.has_promise_alert) nextPromises[sess.place] = true;
            else if (typeof sess.unread_count === "number" && sess.unread_count > 0) {
              nextUnread[sess.place] = sess.unread_count;
            }
          }
        }
        const activeSoul = souls.find((x) => x.id === activeSoulId);
        const soulEffort = activeSoul?.effort?.trim();
        return {
          souls,
          sessionsBySoul,
          activeSoulId,
          promiseAlertsByPlace: nextPromises,
          unreadPlaces: nextUnread,
          ...(!s.composerEffortTouched && soulEffort ? { composerEffort: soulEffort } : {}),
          error: null,
        };
      });
      if (!get().composerEffortTouched) {
        const activeSoul = souls.find((x) => x.id === activeSoulId);
        if (!activeSoul?.effort) {
          void hydrateEffortFromConfig(activeSoulId, get);
        }
      }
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
    const soul = get().souls.find((s) => s.id === soulId);
    const soulEffort = soul?.effort?.trim();
    set({
      activeSoulId: soulId,
      composerEffortTouched: false,
      ...(soulEffort ? { composerEffort: soulEffort } : {}),
    });
    if (!soulEffort) {
      void hydrateEffortFromConfig(soulId, get);
    }
    const sessions = sortSessionsRecentFirst(get().sessionsBySoul[soulId] ?? []);
    const tabSaved = storedActivePlace(soulId);
    const target = (tabSaved ? sessions.find((s) => s.place === tabSaved) : undefined) ?? sessions[0];
    if (target) await get().selectSession(target.place, soulId);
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
          const sessionsBySoul = { ...s.sessionsBySoul };
          for (const k of Object.keys(sessionsBySoul)) {
            if (sessionsBySoul[k].some((x) => x.place === place && x.has_promise_alert)) {
              sessionsBySoul[k] = sessionsBySoul[k].map((x) => (
                x.place === place ? { ...x, has_promise_alert: false } : x
              ));
            }
          }
          return { unreadPlaces: nextUnread, promiseAlertsByPlace: nextPromises, sessionsBySoul };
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
      const sessionsBySoul = { ...s.sessionsBySoul };
      for (const k of Object.keys(sessionsBySoul)) {
        if (sessionsBySoul[k].some((x) => x.place === place && x.has_promise_alert)) {
          sessionsBySoul[k] = sessionsBySoul[k].map((x) => (
            x.place === place ? { ...x, has_promise_alert: false } : x
          ));
        }
      }
      return {
        activePlace: place,
        activeSoulId: soulId ?? s.activeSoulId,
        loadingSessionPlace: place,
        loadedSessionPlace: s.loadedSessionPlace === place ? s.loadedSessionPlace : null,
        messages: [],
        error: null,
        unreadPlaces: nextUnread,
        promiseAlertsByPlace: nextPromises,
        sessionsBySoul,
      };
    });
    try {
      const [messages, pendingQuestions] = await Promise.all([
        api.listMessages(place),
        typeof api.listQuestions === "function" ? api.listQuestions(place).catch(() => [] as TurnQuestionItem[]) : Promise.resolve([] as TurnQuestionItem[]),
      ]);
      if (get().activePlace === place) {
        let hydrated = messages;
        const openQuestions = pendingQuestions.filter((q) => !q.answered && !q.dismissed);
        if (openQuestions.length > 0 && hydrated.length > 0) {
          const lastAsstIdx = [...hydrated].reverse().findIndex((m) => m.role === "assistant");
          if (lastAsstIdx >= 0) {
            const pos = hydrated.length - 1 - lastAsstIdx;
            hydrated = hydrated.map((m, idx) => {
              if (idx !== pos) return m;
              const existing = m.questions ?? [];
              const missing = openQuestions.filter((oq) => !existing.some((eq) => eq.id === oq.id));
              return missing.length > 0 ? { ...m, questions: [...existing, ...missing] } : m;
            });
          }
        }
        set({ messages: hydrated, loadingSessionPlace: null, loadedSessionPlace: place });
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
    } finally {
      if (get().loadingSessionPlace === place) {
        set({ loadingSessionPlace: null });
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
    persistActiveSelection(target, null, true);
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

  renameSession: async (place, title, soulId) => {
    try {
      await api.renameSession(place, title, soulId);
      set((s) => {
        const sessionsBySoul = { ...s.sessionsBySoul };
        for (const k of Object.keys(sessionsBySoul)) {
          if (soulId && k !== soulId) continue;
          sessionsBySoul[k] = sessionsBySoul[k].map((x) => (x.place === place ? { ...x, title, manual_title: true } : x));
        }
        return { sessionsBySoul };
      });
    } catch { /* toast below */ get().toast("err", "Rename failed"); }
  },
  forkSession: async (place, options) => {
    try {
      const forked = await api.forkSession(place, options);
      const targetSoul = forked.soul_id || options?.soul_id || get().activeSoulId || "soul";
      const normalized: Session = {
        ...forked,
        soul_id: targetSoul,
        last_activity_ms: forked.last_activity_ms ?? Date.now(),
      };
      set((s) => ({
        sessionsBySoul: {
          ...s.sessionsBySoul,
          [targetSoul]: sortSessionsRecentFirst([normalized, ...(s.sessionsBySoul[targetSoul] ?? []).filter((x) => x.place !== normalized.place)]),
        },
      }));
      await get().selectSession(normalized.place, targetSoul);
      return normalized;
    } catch (e) {
      get().toast("err", e instanceof Error ? e.message : "Fork failed");
      return null;
    }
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
      loadingSessionPlace: null,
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
      return {
        isStreaming: false,
        processingPlaces: nextProc,
        messages: s.messages.map((m) =>
          m.pending ? { ...m, pending: false, phase: undefined, exit_reason: m.exit_reason ?? "stopped" } : m,
        ),
      };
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
      loadingSessionPlace: null,
      error: null,
    }));
    const artifactSuffix = lastUser.artifact_ids?.length
      ? `\n${lastUser.artifact_ids.map((id) => `[artifact:${id}]`).join("\n")}`
      : "";
    await streamAssistantTurn(place, assistantId, {
      text: `${lastUser.text}${artifactSuffix}`,
      ...(lastUser.attachments?.length ? { attachments: lastUser.attachments.map((a) => a.handle) } : {}),
      model: get().composerModel || undefined,
      effort: get().composerEffort || undefined,
    }, set, get);
  },

  loadApprovals: async () => {
    try { const approvals = await api.listApprovals(); set({ approvals }); } catch { /* noop */ }
  },
  resolveApproval: async (id, decision) => {
    const approval = get().approvals.find((a) => a.id === id);
    const targetPlace = approval?.places?.find((p) => p === get().activePlace) ?? approval?.places?.[0] ?? get().activePlace;
    try {
      await api.resolveApproval(id, decision);
      set((s) => ({ approvals: s.approvals.map((a) => (a.id === id ? { ...a, status: decision } : a)) }));
      void get().loadApprovals();
      void api.getStatus().then((s) => set({ status: s })).catch(() => undefined);
      if (decision === "approved" && targetPlace && targetPlace === get().activePlace && typeof api.getActiveTurns === "function") {
        const attachFollowUp = async () => {
          if (get().isStreaming || get().activePlace !== targetPlace) return false;
          const turns = await api.getActiveTurns().catch(() => [] as ActiveTurn[]);
          const running = turns.find((t) => t.status === "running" && t.place === targetPlace);
          if (running && !get().isStreaming && get().activePlace === targetPlace) {
            void reattachActiveTurn(running, set, get);
            return true;
          }
          return false;
        };
        void attachFollowUp().then((attached) => {
          if (!attached) {
            window.setTimeout(() => { void attachFollowUp(); }, 150);
          }
        });
      }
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
  replyQuestion: async (messageId, questionId, answers) => {
    try {
      await api.replyQuestion(questionId, answers);
      set((s) => ({
        messages: s.messages.map((m) =>
          m.id !== messageId
            ? m
            : {
                ...m,
                ...(m.phase === "waiting_for_question" ? { phase: "waiting_model" } : {}),
                questions: (m.questions ?? []).map((q) =>
                  q.id === questionId ? { ...q, answered: true, dismissed: false, answers } : q,
                ),
              },
        ),
      }));
    } catch (e) {
      get().toast("err", e instanceof Error ? e.message : "Failed to submit answer");
    }
  },
  dismissQuestion: async (messageId, questionId) => {
    try {
      await api.dismissQuestion(questionId);
      set((s) => ({
        messages: s.messages.map((m) =>
          m.id !== messageId
            ? m
            : {
                ...m,
                ...(m.phase === "waiting_for_question" ? { phase: "waiting_model" } : {}),
                questions: (m.questions ?? []).map((q) =>
                  q.id === questionId ? { ...q, answered: false, dismissed: true } : q,
                ),
              },
        ),
      }));
    } catch (e) {
      get().toast("err", e instanceof Error ? e.message : "Failed to skip question");
    }
  },
  loadDelegations: async () => {
    try { const delegations = await api.listDelegations(); set({ delegations }); } catch { /* noop */ }
  },
  loadJobs: async () => {
    try {
      if (typeof api.listJobs !== "function") return;
      const jobs = await api.listJobs();
      set({ jobs });
    } catch { /* noop */ }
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
    const startSeq = artifactsMutationSeq;
    const knownIdsAtStart = new Set(get().artifacts.map((a) => a.id));
    try {
      const { artifacts, workspacePluginEnabled } = await api.listArtifactsState();
      set((s) => {
        const fetchedIds = new Set(artifacts.map((a) => a.id));
        const inFlightAdditions =
          artifactsMutationSeq !== startSeq
            ? s.artifacts.filter((a) => !knownIdsAtStart.has(a.id) && !fetchedIds.has(a.id))
            : [];
        const merged = sortArtifactsPinnedFirst([...inFlightAdditions, ...artifacts]);
        return {
          artifacts: merged,
          workspaceArtifactsEnabled: workspacePluginEnabled,
          artifactOpen: workspacePluginEnabled || Boolean(s.selectedArtifact?.id.startsWith("ephemeral-")) ? s.artifactOpen : false,
          selectedArtifact: workspacePluginEnabled || Boolean(s.selectedArtifact?.id.startsWith("ephemeral-")) ? s.selectedArtifact : null,
        };
      });
    } catch { /* noop */ }
  },
  openArtifact: (artifact) =>
    set((s) => (s.workspaceArtifactsEnabled === false && !artifact.id.startsWith("ephemeral-") ? s : { selectedArtifact: artifact, artifactOpen: true, previewWorkspaceFile: null, drawer: null })),
  openArtifactById: async (id) => {
    try { const artifact = await api.getArtifact(id); get().openArtifact(artifact); }
    catch (e) { get().toast("err", e instanceof Error ? e.message : "Artifact failed"); }
  },
  pinArtifact: async (id, pinned) => {
    if (id.startsWith("ephemeral-")) return;
    try {
      const updated = await api.patchArtifact(id, { pinned });
      artifactsMutationSeq += 1;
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
      artifactsMutationSeq += 1;
      set((s) => ({
        artifacts: sortArtifactsPinnedFirst(s.artifacts.map((a) => (a.id === id ? { ...a, ...updated, title: trimmed } : a))),
        selectedArtifact: s.selectedArtifact?.id === id ? { ...s.selectedArtifact, ...updated, title: trimmed } : s.selectedArtifact,
      }));
      get().toast("ok", DICTS[get().resolvedLocale].saved);
    } catch (e) { get().toast("err", e instanceof Error ? e.message : "Rename failed"); }
  },
  updateArtifact: async (id, patch) => {
    if (id.startsWith("ephemeral-")) return null;
    try {
      const updated = await api.updateArtifact(id, patch);
      artifactsMutationSeq += 1;
      set((s) => ({
        artifacts: sortArtifactsPinnedFirst(s.artifacts.map((a) => (a.id === id ? { ...a, ...updated } : a))),
        selectedArtifact: s.selectedArtifact?.id === id ? { ...s.selectedArtifact, ...updated } : s.selectedArtifact,
      }));
      get().toast("ok", DICTS[get().resolvedLocale].saved);
      return updated;
    } catch (e) {
      get().toast("err", e instanceof Error ? e.message : "Update failed");
      return null;
    }
  },
  promoteArtifactSaved: async (id) => {
    if (id.startsWith("ephemeral-")) return;
    try {
      const updated = await api.patchArtifact(id, { origin: "saved" });
      artifactsMutationSeq += 1;
      set((s) => ({
        artifacts: sortArtifactsPinnedFirst(s.artifacts.map((a) => (a.id === id ? { ...a, ...updated, origin: "saved" } : a))),
        selectedArtifact: s.selectedArtifact?.id === id ? { ...s.selectedArtifact, ...updated, origin: "saved" } : s.selectedArtifact,
      }));
      get().toast("ok", DICTS[get().resolvedLocale].saved);
    } catch (e) {
      get().toast("err", e instanceof Error ? e.message : "Save failed");
    }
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
      artifactsMutationSeq += 1;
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
    const openEphemeralPreview = () => {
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
      set({ selectedArtifact: ephemeral, artifactOpen: true, previewWorkspaceFile: null, drawer: null });
      get().toast("info", DICTS[get().resolvedLocale].artifactPreviewOnly);
      return ephemeral;
    };
    if (get().workspaceArtifactsEnabled === false) {
      return options?.open !== false ? openEphemeralPreview() : null;
    }
    try {
      const artifact = await api.createArtifact({
        title,
        kind,
        content,
        session_place: get().activePlace ?? undefined,
        origin: options?.origin ?? "manual",
      });
      artifactsMutationSeq += 1;
      set((s) => ({
        artifacts: sortArtifactsPinnedFirst([artifact, ...s.artifacts.filter((a) => a.id !== artifact.id)]),
        ...(options?.open === false ? {} : { selectedArtifact: artifact, artifactOpen: true, previewWorkspaceFile: null, drawer: null }),
      }));
      return artifact;
    } catch (e) {
      if (options?.open !== false) {
        const status = (e as { status?: unknown } | null)?.status;
        const code = (e as { code?: unknown } | null)?.code;
        const msg = e instanceof Error ? e.message : "";
        const unavailableForSave =
          status === 403 ||
          status === 404 ||
          status === 503 ||
          code === "artifact_writes_disabled" ||
          code === "unavailable" ||
          code === "not_found" ||
          code === "not_routed" ||
          /artifact_writes_disabled|unavailable|not_found|not_routed|403|404|503/i.test(msg);
        if (unavailableForSave) {
          return openEphemeralPreview();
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
      pluginsDirectoryOpen: open ? false : s.pluginsDirectoryOpen,
      settingsScope: scope ?? s.settingsScope,
      settingsTab: tab ?? s.settingsTab,
      settingsQuery: open ? s.settingsQuery : "",
    })),
  setPluginsDirectoryOpen: (open) =>
    set((s) => ({
      pluginsDirectoryOpen: open,
      settingsOpen: open ? false : s.settingsOpen,
    })),
  setNotificationsEnabled: (enabled) => {
    try { localStorage.setItem("mono_notifications_enabled", enabled ? "1" : "0"); } catch { /* noop */ }
    set({ notificationsEnabled: enabled });
  },
  setShareTarget: (shareTarget) => set({ shareTarget }),
  togglePinSession: (place, soulId) =>
    set((s) => {
      const current = s.pinnedPlaces[soulId] ?? [];
      const exists = current.includes(place);
      const nextForSoul = exists ? current.filter((p) => p !== place) : [place, ...current];
      const next = { ...s.pinnedPlaces, [soulId]: nextForSoul };
      persistPinnedPlaces(next);
      return { pinnedPlaces: next };
    }),
  setDrawer: (drawer) => set((s) => ({ drawer, artifactOpen: drawer ? false : s.artifactOpen })),
  setQuickSearchOpen: (quickSearchOpen) => set({ quickSearchOpen }),
  setNewBotOpen: (newBotOpen) => set({ newBotOpen }),
  setComposerModel: (composerModel) => set({ composerModel }),
  setComposerEffort: (composerEffort) => set({ composerEffort, composerEffortTouched: true }),
  syncComposerEffort: (composerEffort) => set({ composerEffort }),
}));
