import { inQuietHours } from "./lib/quietHours";
import { create } from "zustand";
import { ApiRequestError } from "./api/http";
import { getMonoApiClient, type MonoApiClient } from "./kit/client";

/**
 * Kit boundary: the store talks to the backend only through the injected
 * MonoApiClient (see kit/MonoClientProvider). This proxy resolves the
 * active client per call, defaulting to the real same-origin client.
 */
const api: MonoApiClient = new Proxy({} as MonoApiClient, {
  get: (_target, prop) => Reflect.get(getMonoApiClient(), prop),
});
import type { ActiveTurn, AttachmentInfo, ChatEvent, ParkReason, Session, TurnActivity, TurnError, TurnStatus, TurnView, UiMessage } from "./api/types";
import { detectLocale, DICTS, productName } from "./i18n";
import { MAX_ATTACHMENT_BYTES, sortSessionsRecentFirst } from "./lib/utils";
import { effortInUse, modelInUse } from "./lib/models";
import { requestsOf } from "./lib/requests";
import { applyFrame, deriveMessageFields, emptyView, foldTurn, isTerminalStatus } from "./lib/turnParts";
import {
  applyTheme, isSetupSkipped, isStoredDraft, persistActiveSelection, persistDrafts, persistPinnedPlaces, storedActivePlace, storedDrafts,
  storedActiveSoulId, storedLocale, storedPinnedPlaces, storePaneWidths, storedPaneWidths, storedSidebarCollapsed, storedTheme,
} from "./store-persist";
import { CHANGES_TAB, PREVIEW_TAB, type NotificationKind, type PendingAttachment, type State } from "./store-types";
import { filterHiddenContributions } from "./store-surfaces";

export { CONTRIBUTION_SURFACES, filterHiddenContributions } from "./store-surfaces";
export { CHANGES_TAB, EMPTY_TAB, PREVIEW_TAB, SETTINGS_SECTIONS, type DeploymentMode, type FilePreview, type NotificationKind, type PendingAttachment, type SettingsSection, type Toast } from "./store-types";
export { applyTheme } from "./store-persist";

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
let msgSeq = 0;
function nextMsgId(prefix: "user" | "assistant"): string {
  msgSeq += 1;
  return `${prefix}-${msgSeq}-${Date.now()}`;
}
const abortControllersByPlace = new Map<string, AbortController>();
const cancelledPlaces = new Set<string>();
/** How long Stop waits for the server to end the turn on its own stream. */
const STOP_GRACE_MS = 1000;
/** Latest assistant snapshot per place, so a stream keeps patching its own
 * bubble even while the user is viewing another chat (#7). */
const placeAssistantCache = new Map<string, UiMessage>();

function messagesForPlace(
  s: Pick<State, "messagesByPlace" | "activePlace" | "messages">,
  place: string,
): UiMessage[] {
  if (Object.prototype.hasOwnProperty.call(s.messagesByPlace, place)) {
    return s.messagesByPlace[place];
  }
  return s.activePlace === place ? s.messages : [];
}

function patchPlaceMessagesState(
  s: State,
  place: string,
  updater: (msgs: UiMessage[]) => UiMessage[],
): Partial<State> {
  const current = messagesForPlace(s, place);
  const nextForPlace = updater(current);
  const nextByPlace = { ...s.messagesByPlace, [place]: nextForPlace };
  return {
    messagesByPlace: nextByPlace,
    ...(s.activePlace === place ? { messages: nextForPlace } : {}),
  };
}

type StreamingStateLike = {
  streamingByPlace?: Record<string, boolean>;
  isStreaming?: boolean;
  activePlace?: string | null;
};

/** Whether `place` (default: active place) is streaming. Legacy `isStreaming`
 * is honoured only while no per-place map is populated. */
/** Where the unsent text of a chat is kept; a chat that does not exist yet has one place for it. */
export function draftKey(place: string | null): string {
  return place ?? "new";
}

function uploadsReady(pending: readonly PendingAttachment[]): boolean {
  return pending.every((p) => p.handle && !p.uploading && !p.error);
}

/** Model and thinking level that go with a message; the server's own choice when none was made here. */
function nextTurnModel(s: State): { model?: string; effort?: string } {
  const { alias } = modelInUse(s);
  return { model: s.composerModel || s.deploymentMode === "managed" ? alias || undefined : undefined, effort: effortInUse(s) };
}

export function selectIsPlaceStreaming(s: StreamingStateLike, place?: string | null): boolean {
  const target = place ?? s.activePlace ?? null;
  const map = s.streamingByPlace ?? {};
  if (target && map[target]) return true;
  if (Object.keys(map).length === 0) {
    return Boolean(s.isStreaming && (!target || !s.activePlace || target === s.activePlace));
  }
  return false;
}

function streamingPatchFor(s: State, place: string, streaming: boolean): Partial<State> {
  const next = { ...s.streamingByPlace };
  if (streaming) next[place] = true;
  else delete next[place];
  return {
    streamingByPlace: next,
    isStreaming: Boolean(s.activePlace && next[s.activePlace]),
  };
}

const recentlyFinishedStreamAt = new Map<string, number>();
const notifiedEventKeys = new Set<string>();

const NOTIFICATIONS_KEY = "mono_notifications";

function storedNotifications(): Record<NotificationKind, boolean> {
  const all = { answer: true, done: true, scheduled: true };
  try {
    return { ...all, ...JSON.parse(localStorage.getItem(NOTIFICATIONS_KEY) ?? "{}") };
  } catch {
    return all;
  }
}

async function maybeNotifyBrowser(opts: {
  kind: NotificationKind;
  title: string;
  body: string;
  place: string;
  soulId?: string;
  tag: string;
  dedupKey: string;
  get: () => State;
}): Promise<void> {
  if (typeof window === "undefined" || typeof Notification === "undefined") return;
  if (Notification.permission !== "granted" || !opts.get().notifications[opts.kind]) return;
  if (notifiedEventKeys.has(opts.dedupKey)) return;
  notifiedEventKeys.add(opts.dedupKey);
  if (notifiedEventKeys.size > 200) {
    const first = notifiedEventKeys.values().next().value;
    if (first) notifiedEventKeys.delete(first);
  }
  // The server holds back what may wait; a message at a named time comes then.
  if (opts.kind !== "scheduled" && inQuietHours(await api.getConfig().catch(() => ({})), new Date())) return;
  try {
    const n = new Notification(opts.title, { body: opts.body, tag: opts.tag });
    n.onclick = () => {
      window.focus?.();
      void opts.get().selectSession(opts.place, opts.soulId);
      n.close?.();
    };
  } catch { /* ignore notification errors in restricted contexts */ }
}

/** A chat waits for the person. One notification for each turn that waits. */
function notifyWaiting(place: string, id: string, get: () => State): void {
  const soul = get().souls.find((s) => placeBelongsToSoul(place, s.id));
  const title = get().sessionsBySoul[soul?.id ?? ""]?.find((x) => x.place === place)?.title;
  void maybeNotifyBrowser({
    kind: "answer", title: title || soul?.name || productName(), body: DICTS[get().resolvedLocale].notifyAnswer,
    place, soulId: soul?.id, tag: `mono-answer-${place}`, dedupKey: `${place}:answer:${id}`, get,
  });
}

function getParkedStatus(get: () => State, place: string, assistantId: string): boolean {
  const msg = messagesForPlace(get(), place).find((m) => m.id === assistantId) ?? placeAssistantCache.get(place);
  return msg?.status === "requires_action";
}

/** Live fold state per turn (durable parts plus in-flight drafts); the message is derived from it. */
const turnViews = new Map<string, TurnView>();
/** Turn ids that currently have an open stream in this tab (a second one is never opened). */
const openTurnStreams = new Set<string>();
const RECONNECT_DELAY_MS = 400;

type StreamFactory = (signal: AbortSignal, after?: number) => AsyncGenerator<ChatEvent>;

function turnErrorFields(get: () => State, err: TurnError): Pick<UiMessage, "error" | "error_code" | "error_upstream_status" | "error_detail"> {
  return {
    error: err.message || DICTS[get().resolvedLocale].errorGeneric,
    error_code: err.code,
    ...(err.upstream_status !== undefined ? { error_upstream_status: err.upstream_status } : {}),
    ...(err.detail ? { error_detail: err.detail } : {}),
  };
}

/** Marks whether the chat's turn waits for the user (an approval or a question). */
function waitingPatch(s: State, place: string, waiting: boolean): Partial<State> {
  if (Boolean(s.waitingPlaces[place]) === waiting) return {};
  const waitingPlaces = { ...s.waitingPlaces };
  if (waiting) waitingPlaces[place] = true;
  else delete waitingPlaces[place];
  return { waitingPlaces };
}

function waitsForUser(turn: { status: TurnStatus; reason?: ParkReason }): boolean {
  return turn.status === "requires_action" && (turn.reason === "approval" || turn.reason === "question");
}

/** Full pages lie over the chat, so what opens beside it closes them. */
const CLOSE_PAGES = { settingsOpen: false };

/** A file preview, a turn's changes and the contexts belong to the chat they were opened in. */
function closePreview(s: State): Partial<State> {
  return { pluginPreview: null, changes: null, contexts: [], panel: s.panel === PREVIEW_TAB || s.panel === CHANGES_TAB ? null : s.panel };
}

/** Side effects of a tool finishing (soul/workspace/schedule mutations); idempotent per call id. */
function toolSettledEffects(get: () => State, set: (partial: Partial<State> | ((s: State) => Partial<State>)) => void, name: string, isError: boolean) {
  if (isError) return;
  const lower = name.toLowerCase();
  if (lower.includes("soul_manage") || lower.includes("soul.") || lower.includes("agent.create")) void get().loadSoulsAndSessions();
  if (lower.includes("workspace.") || lower === "chat.send_media") set((s) => ({ workspaceMutationSeq: s.workspaceMutationSeq + 1 }));
  if (lower.includes("schedule") || lower.includes("promise") || lower.includes("reminder")) void get().loadSchedules();
}

async function consumeChatStream(
  place: string,
  assistantId: string,
  streamFactory: StreamFactory,
  set: (partial: Partial<State> | ((s: State) => Partial<State>)) => void,
  get: () => State,
  startedMs = Date.now(),
  reattachAttempts = 2,
) {
  const controller = new AbortController();
  activeAbortController = controller;
  abortControllersByPlace.set(place, controller);
  userCancelledStream = false;
  cancelledPlaces.delete(place);
  // A parked turn (waiting on a card/job) keeps its stream open without locking the composer.
  const startsParked = getParkedStatus(get, place, assistantId);
  set((s) => streamingPatchFor(s, place, !startsParked));
  let turnId: string | undefined;
  // A history refresh may have replaced the bubble with the server's copy, which has its own id;
  // the turn id still tells that it is the same message.
  const isThisTurn = (m: UiMessage) => m.id === assistantId || (m.role === "assistant" && Boolean(turnId) && m.turn_id === turnId);
  const patchAssistant = (patch: Partial<UiMessage> | ((m: UiMessage) => Partial<UiMessage>)) =>
    set((s) => {
      const placeMsgs = messagesForPlace(s, place);
      const existingIdx = placeMsgs.findIndex(isThisTurn);
      const base = existingIdx >= 0 ? placeMsgs[existingIdx] : placeAssistantCache.get(place);
      if (!base) return {};
      const updated: UiMessage = { ...base, ...(typeof patch === "function" ? patch(base) : patch) };
      placeAssistantCache.set(place, updated);
      const nextForPlace = existingIdx >= 0
        ? placeMsgs.map((m, i) => (i === existingIdx ? updated : m))
        : [...placeMsgs, updated];
      return {
        messagesByPlace: { ...s.messagesByPlace, [place]: nextForPlace },
        ...(s.activePlace === place ? { messages: nextForPlace } : {}),
      };
    });
  const getAssistantMsg = (): UiMessage | undefined =>
    messagesForPlace(get(), place).find(isThisTurn) ?? placeAssistantCache.get(place);

  const startMsg = getAssistantMsg();
  turnId = startMsg?.turn_id;
  if (turnId) openTurnStreams.add(turnId);
  let view: TurnView = (turnId && turnViews.get(turnId))
    || (startMsg?.events && startMsg.events.length > 0 ? foldTurn(startMsg.events) : undefined)
    || (startMsg?.parts && startMsg.status
      ? { status: startMsg.status, reason: startMsg.park_reason, parts: startMsg.parts, last_seq: startMsg.parts.reduce((m, p) => Math.max(m, p.seq), 0) }
      : emptyView());
  let activity: TurnActivity | undefined;
  let sawContent = view.parts.length > 0;
  let receivedError: string | null = null;
  let receivedErrorCode = "";
  let sawSoulMutation = false;
  let terminal = isTerminalStatus(view.status) && view.status !== "queued";
  let madeProgress = false;
  const seenTools = new Set<string>();

  // Token pacer: durable frames render at once; bursty deltas coalesce onto the next frame.
  let renderRaf: number | null = null;
  let renderTimer: ReturnType<typeof setTimeout> | null = null;
  const cancelScheduledRender = () => {
    if (renderTimer) { clearTimeout(renderTimer); renderTimer = null; }
    if (renderRaf !== null && typeof cancelAnimationFrame === "function") { cancelAnimationFrame(renderRaf); renderRaf = null; }
  };
  const render = () => {
    cancelScheduledRender();
    const fields = deriveMessageFields(view, activity);
    patchAssistant({
      ...fields,
      ...(turnId ? { turn_id: turnId } : {}),
      ...(view.error ? turnErrorFields(get, view.error) : {}),
    });
  };
  const scheduleRender = () => {
    if (renderTimer !== null || renderRaf !== null) return;
    const run = () => { renderTimer = null; renderRaf = null; render(); };
    const canUseRaf = typeof requestAnimationFrame === "function" && (typeof document === "undefined" || !document.hidden);
    if (canUseRaf) renderRaf = requestAnimationFrame(run);
    else renderTimer = setTimeout(run, 16);
  };

  // A message that joined the turn is a part of it; the bubble it was sent as goes.
  const joined = new Set(view.parts.flatMap((p) => (p.kind === "message" ? [p.id] : [])));
  const dropJoined = () => {
    for (const part of view.parts) {
      if (part.kind !== "message" || joined.has(part.id)) continue;
      joined.add(part.id);
      set((s) => patchPlaceMessagesState(s, place, (msgs) => {
        const sent = msgs.find((m) => m.joining && m.text.trim() === part.text.trim());
        return sent ? msgs.filter((m) => m !== sent) : msgs;
      }));
    }
  };

  const onDurable = (env: ChatEvent) => {
    if (env.ev.type === "part.upsert") {
      const part = env.ev.part;
      if (part.kind === "approval" && part.decision === "pending") void get().loadApprovals();
      if (part.kind === "tool" && (part.state === "completed" || part.state === "error") && !seenTools.has(part.call_id)) {
        seenTools.add(part.call_id);
        if (part.name.toLowerCase().includes("soul")) sawSoulMutation = true;
        toolSettledEffects(get, set, part.name, part.state === "error" || Boolean(part.is_error));
      }
    }
  };

  try {
    for await (const env of streamFactory(controller.signal, view.last_seq || undefined)) {
      madeProgress = true;
      if (env.ev.type === "session.title") {
        const { place: titlePlace, title } = env.ev;
        const targetPlace = titlePlace || place;
        set((s) => {
          const sessionsBySoul = { ...s.sessionsBySoul };
          for (const k of Object.keys(sessionsBySoul)) {
            sessionsBySoul[k] = sessionsBySoul[k].map((x) => (x.place === targetPlace && !x.manual_title ? { ...x, title } : x));
          }
          return { sessionsBySoul };
        });
        continue;
      }
      if (env.turn_id) {
        if (turnId && turnId !== env.turn_id) continue;
        if (!turnId) {
          turnId = env.turn_id;
          openTurnStreams.add(turnId);
        }
      }
      if (env.ev.type === "turn.activity") {
        activity = env.ev.activity;
        scheduleRender();
        continue;
      }
      view = applyFrame(view, env);
      if (env.ev.type === "resync" && env.ev.activity) activity = env.ev.activity;
      if (turnId) turnViews.set(turnId, view);
      if (env.ev.type === "part.delta" || env.ev.type === "resync" ||
        (env.ev.type === "part.upsert" && env.ev.part.kind !== "notice" && env.ev.part.kind !== "metrics")) sawContent = true;
      if (env.ev.type === "part.delta") {
        scheduleRender();
        continue;
      }
      onDurable(env);
      dropJoined();
      render();
      set((s) => waitingPatch(s, place, waitsForUser(view)));
      if (view.status === "requires_action") {
        // Parked: the stream stays open; only the composer unlocks. A job in the background is still work.
        set((s) => {
          const nextProc = { ...s.processingPlaces };
          if (view.reason === "background_job") nextProc[place] = true;
          else delete nextProc[place];
          return { ...streamingPatchFor(s, place, false), processingPlaces: nextProc };
        });
        if (view.reason === "approval") void get().loadApprovals();
        if (waitsForUser(view) && document.hidden) notifyWaiting(place, turnId ?? assistantId, get);
      } else if (view.status === "running" || view.status === "queued") {
        set((s) => (selectIsPlaceStreaming(s, place) ? {} : { ...streamingPatchFor(s, place, true), processingPlaces: { ...s.processingPlaces, [place]: true } }));
      }
      if (isTerminalStatus(view.status)) {
        terminal = true;
        if (view.error) {
          receivedError = turnErrorFields(get, view.error).error ?? null;
          receivedErrorCode = [view.error.code, view.error.upstream_status !== undefined ? String(view.error.upstream_status) : ""].join(" ");
          if (receivedError) notifyTurnError(get, place, receivedError);
        }
        break;
      }
    }
  } catch (e) {
    const aborted = controller.signal.aborted && (userCancelledStream || cancelledPlaces.has(place));
    if (!aborted && !turnId) {
      const raw = e instanceof Error ? e.message : "Stream failed";
      const friendly = DICTS[get().resolvedLocale].errorGeneric;
      receivedError = friendly;
      receivedErrorCode = raw;
      patchAssistant({
        error: friendly,
        pending: false,
        error_code: (e as { code?: string } | null)?.code || "provider_connection_failed",
        error_detail: raw,
      });
      notifyTurnError(get, place, friendly);
    }
  } finally {
    cancelScheduledRender();
    const cancelledByUser = controller.signal.aborted && (userCancelledStream || cancelledPlaces.has(place));
    const parked = view.status === "requires_action";
    // A stream that ends without a terminal status (network drop, idle close) resumes from the cursor.
    const reconnecting = Boolean(turnId && !terminal && !cancelledByUser && !receivedError);
    render();
    const msg = getAssistantMsg();
    if (!cancelledByUser && !receivedError && !turnId && !sawContent && msg && !msg.error) {
      const fallback = DICTS[get().resolvedLocale].errorGeneric;
      patchAssistant({ error: fallback, error_code: "empty_reply", error_detail: "No response was received from the provider or tool loop.", pending: false });
      notifyTurnError(get, place, fallback);
    } else if (cancelledByUser && msg) {
      patchAssistant({
        pending: false,
        status: msg.status && !isTerminalStatus(msg.status) ? "interrupted" : msg.status,
        exit_reason: msg.exit_reason ?? "stopped",
      });
    }
    const finishedMs = Date.now();
    if (!reconnecting && !parked) recentlyFinishedStreamAt.set(place, finishedMs);
    if (!reconnecting && !parked) {
      patchAssistant({ finished_at: new Date(finishedMs).toISOString(), duration_ms: Math.max(0, finishedMs - startedMs) });
    }
    if (turnId) {
      openTurnStreams.delete(turnId);
      if (terminal || cancelledByUser) turnViews.delete(turnId);
    }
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
      if (!reconnecting) delete nextProcessing[place];
      const nextStreaming = { ...s.streamingByPlace };
      delete nextStreaming[place];
      return {
        streamingByPlace: nextStreaming,
        isStreaming: Boolean(s.activePlace && nextStreaming[s.activePlace]),
        processingPlaces: nextProcessing,
        sessionsBySoul,
        ...(s.activePlace !== place && !cancelledByUser && !reconnecting && !parked
          ? { unreadPlaces: { ...s.unreadPlaces, [place]: (s.unreadPlaces[place] ?? 0) + 1 } }
          : {}),
      };
    });
    if (abortControllersByPlace.get(place) === controller) abortControllersByPlace.delete(place);
    cancelledPlaces.delete(place);
    if (activeAbortController === controller) {
      activeAbortController = null;
      userCancelledStream = false;
    }
    if (reconnecting && turnId) {
      const resumeId = turnId;
      const cursor = view.last_seq;
      // Fresh budget while the stream made progress; otherwise give up after the attempts run out.
      const attemptsLeft = madeProgress ? 2 : reattachAttempts - 1;
      if (attemptsLeft >= 0) {
        window.setTimeout(() => {
          if (get().activePlace !== place || openTurnStreams.has(resumeId)) return;
          void consumeChatStream(
            place,
            assistantId,
            (signal, after) => api.streamTurn(resumeId, signal, after ?? cursor),
            set,
            get,
            startedMs,
            attemptsLeft,
          );
        }, RECONNECT_DELAY_MS);
      } else {
        void get().selectSession(place);
      }
    }
    if (!cancelledByUser && sawSoulMutation) void get().loadSoulsAndSessions();
    if (terminal && get().activePlace === place && !document.hidden) seenLive.add(place);
    if (!cancelledByUser && !receivedError && !reconnecting && !parked && msg?.text.trim() && typeof document !== "undefined" && document.hidden) {
      const ownerSoul = get().souls.find((s) => placeBelongsToSoul(place, s.id));
      void maybeNotifyBrowser({
        kind: "done",
        title: ownerSoul?.name ?? productName(),
        body: msg.text.trim().slice(0, 140),
        place,
        soulId: ownerSoul?.id,
        tag: `mono-reply-${place}`,
        dedupKey: `${place}:reply:${finishedMs}`,
        get,
      });
    }
  }
  return { sawContent, turnId, errorDetail: [receivedError ?? "", receivedErrorCode].filter(Boolean).join(" ") };
}

/**
 * Sends while a turn is open. The server takes the message into that turn, whose stream then shows
 * it, or lets it wait and starts a turn of its own.
 */
async function sendToOpenTurn(
  place: string,
  text: string,
  attachments: AttachmentInfo[],
  set: (partial: Partial<State> | ((s: State) => Partial<State>)) => void,
  get: () => State,
) {
  const id = nextMsgId("user");
  const controller = new AbortController();
  set((s) => patchPlaceMessagesState(s, place, (msgs) => [...msgs, { id, role: "user", text, joining: true, sent_at: Date.now(), ...(attachments.length ? { attachments } : {}) }]));
  const settle = (keep: boolean) => set((s) => patchPlaceMessagesState(s, place, (msgs) =>
    msgs.flatMap((m) => (m.id !== id ? [m] : keep ? [{ ...m, joining: undefined }] : []))));
  const stream = api.streamChat(place, { text, attachments: attachments.map((a) => a.handle), ...nextTurnModel(get()) }, controller.signal);
  const waited: ChatEvent[] = [];
  try {
    // Frames without a turn id say that the message waits.
    do {
      const next = await stream.next();
      if (next.done) throw new Error(DICTS[get().resolvedLocale].errorGeneric);
      waited.push(next.value);
    } while (!waited.at(-1)?.turn_id);
  } catch (e) {
    settle(false);
    get().toast("err", e instanceof Error ? e.message : DICTS[get().resolvedLocale].errorGeneric);
    if (get().activePlace === place && !get().drafts[draftKey(place)]) get().setDraft(text);
    return;
  }
  if (openTurnStreams.has(waited.at(-1)?.turn_id ?? "")) {
    controller.abort();
    return;
  }
  settle(true);
  while (abortControllersByPlace.has(place)) await new Promise((resolve) => { setTimeout(resolve, 20); });
  const answer: UiMessage = { id: nextMsgId("assistant"), role: "assistant", text: "", pending: true, started_at: new Date().toISOString() };
  placeAssistantCache.set(place, answer);
  set((s) => ({
    ...patchPlaceMessagesState(s, place, (msgs) => [...msgs, answer]),
    processingPlaces: { ...s.processingPlaces, [place]: true },
  }));
  await consumeChatStream(place, answer.id, async function* (signal) {
    signal.addEventListener("abort", () => controller.abort());
    yield* waited;
    yield* stream;
  }, set, get);
}

async function streamAssistantTurn(
  place: string,
  assistantId: string,
  body: { text: string; attachments?: string[]; model?: string; effort?: string; replaces_turn?: string },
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

/** Turn errors render inline on the assistant message; only toast when that chat is not on screen. */
function notifyTurnError(get: () => State, place: string, text: string) {
  if (get().activePlace !== place) get().toast("err", text);
}

/** Place that owns message `messageId` (active place first). */
function placeOfMessage(s: Pick<State, "messagesByPlace" | "activePlace" | "messages">, messageId: string): string | null {
  if (s.activePlace && messagesForPlace(s, s.activePlace).some((m) => m.id === messageId)) return s.activePlace;
  return Object.keys(s.messagesByPlace).find((p) => s.messagesByPlace[p].some((m) => m.id === messageId)) ?? null;
}

/** Whether this tab already holds an open stream for the turn shown last at `place`. */
function placeHasOpenStream(get: () => State, place: string): boolean {
  const last = messagesForPlace(get(), place).findLast((m) => m.role === "assistant");
  return Boolean(last?.turn_id && openTurnStreams.has(last.turn_id));
}

/**
 * Attaches the open place to `turn` (cursor resume with `?after=`), or does nothing when a stream
 * for that turn is already open here. The placeholder bubble is created from the message history
 * when it is missing.
 */
async function reattachActiveTurn(
  turn: ActiveTurn,
  set: (partial: Partial<State> | ((s: State) => Partial<State>)) => void,
  get: () => State,
  reattachAttempts = 2,
) {
  if (typeof api.streamTurn !== "function" || openTurnStreams.has(turn.turn_id) || selectIsPlaceStreaming(get(), turn.place)) return;
  let skipped = false;
  let assistantId = `turn-${turn.turn_id}`;
  set((s) => {
    if (s.activePlace !== turn.place) {
      skipped = true;
      return {};
    }
    const placeMsgs = messagesForPlace(s, turn.place);
    const original = placeMsgs.find((m) => m.role === "assistant" && m.turn_id === turn.turn_id);
    if (original) {
      assistantId = original.id;
      placeAssistantCache.set(turn.place, original);
      return streamingPatchFor(s, turn.place, turn.status !== "requires_action");
    }
    const nextAssistant: UiMessage = {
      id: assistantId,
      role: "assistant",
      text: "",
      turn_id: turn.turn_id,
      status: turn.status,
      pending: true,
      started_at: new Date(turn.started_at_ms || Date.now()).toISOString(),
    };
    placeAssistantCache.set(turn.place, nextAssistant);
    return {
      ...patchPlaceMessagesState(s, turn.place, (messages) => [...messages, nextAssistant]),
      ...(turn.status === "requires_action"
        ? {}
        : { streamingByPlace: { ...s.streamingByPlace, [turn.place]: true }, isStreaming: true, processingPlaces: { ...s.processingPlaces, [turn.place]: true } }),
    };
  });
  if (skipped) return;
  await consumeChatStream(
    turn.place,
    assistantId,
    (signal, after) => api.streamTurn(turn.turn_id, signal, after),
    set,
    get,
    turn.started_at_ms || Date.now(),
    reattachAttempts,
  );
}

/** Attaches the open place to all its turns: the ones that wait, then the one that works. */
function reattachActiveTurns(
  turns: ActiveTurn[],
  place: string | null,
  set: (partial: Partial<State> | ((s: State) => Partial<State>)) => void,
  get: () => State,
) {
  const active = turns.filter((t) => t.place === place && isActiveTurn(t));
  const waits = (t: ActiveTurn) => t.status === "requires_action";
  for (const turn of [...active.filter(waits), ...active.filter((t) => !waits(t))]) void reattachActiveTurn(turn, set, get);
}

/** "New chat" was pressed before the assistants were loaded: open the draft, not the last chat. */
let draftWhenLoaded = false;

/** Chats whose last reply was read while it streamed; the server does not know that yet. */
const seenLive = new Set<string>();

function isActiveTurn(turn: ActiveTurn): boolean {
  return !isTerminalStatus(turn.status);
}

/**
 * After an approval/answer resolves: the open stream already carries the continuation. Only when
 * this tab lost its stream (idle close, other tab) is the same turn re-attached with a cursor.
 */
function attachFollowUpToTurn(
  turnId: string | undefined,
  place: string | undefined,
  set: (partial: Partial<State> | ((s: State) => Partial<State>)) => void,
  get: () => State,
) {
  if (!place || get().activePlace !== place || typeof api.getActiveTurns !== "function") return;
  if (turnId ? openTurnStreams.has(turnId) : placeHasOpenStream(get, place)) return;
  void api.getActiveTurns().then((turns) => {
    const running = turns.find((t) => t.place === place && (turnId ? t.turn_id === turnId : isActiveTurn(t)));
    if (running && get().activePlace === place && !openTurnStreams.has(running.turn_id)) {
      void reattachActiveTurn(running, set, get);
    }
  }).catch(() => undefined);
}
let toastCounter = 0;

export const useStore = create<State>((set, get) => ({
  theme: storedTheme(),
  localeSetting: storedLocale(),
  resolvedLocale: detectLocale(storedLocale()),
  deploymentMode: "local",
  sidebarCollapsed: storedSidebarCollapsed(),
  mobileSidebarOpen: false,
  status: null,
  needsSetup: null,
  bootReady: false,
  initialLoading: false,
  loadingSessionPlace: null,
  loadedSessionPlace: null,
  auth: null,
  authError: null,
  connectModelOpen: false,
  contributions: null,
  allContributions: null,
  hiddenPluginUi: [],
  panel: null,
  pluginPreview: null,
  changes: null,
  contexts: [],
  paneWidths: storedPaneWidths(),
  souls: [],
  sessionsBySoul: {},
  activeSoulId: storedActiveSoulId(),
  activePlace: storedActivePlace(),
  messagesByPlace: {},
  messages: [],
  isStreaming: false,
  streamingByPlace: {},
  processingPlaces: {},
  waitingPlaces: {},
  connectionLost: false,
  unreadPlaces: {},
  promiseAlertsByPlace: {},
  approvals: [],
  schedules: [],
  scheduledPage: null,
  providers: [],
  models: [],
  plugins: [],
  marketplace: [],
  settingsOpen: false,
  settingsSection: "general",
  settingsItem: null,
  pinnedPlaces: storedPinnedPlaces(),
  notifications: storedNotifications(),
  shareTarget: null,
  quickSearchOpen: false,
  assistantForm: null,
  pendingAttachments: [],
  drafts: storedDrafts(),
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
    // Plugins name their views in each language.
    if (get().contributions) void get().loadContributions();
  },
  setDeploymentMode: (deploymentMode) => set({ deploymentMode }),
  toggleSidebar: () => set((s) => {
    const next = !s.sidebarCollapsed;
    try { localStorage.setItem("mono_sidebar_collapsed", next ? "1" : "0"); } catch { /* noop */ }
    return { sidebarCollapsed: next };
  }),
  setMobileSidebarOpen: (open) => set({ mobileSidebarOpen: open }),
  setNeedsSetup: (v) => set({ needsSetup: v }),

  setConnectModelOpen: (connectModelOpen) => set({ connectModelOpen }),
  openPanel: (panel) => set(panel ? { panel, ...CLOSE_PAGES } : { panel: null, pluginPreview: null, changes: null }),
  openChanges: (changes) => set({ changes, panel: CHANGES_TAB, ...CLOSE_PAGES }),
  setPaneWidth: (pane, width) => {
    const paneWidths = { ...get().paneWidths, [pane]: width };
    storePaneWidths(paneWidths);
    set({ paneWidths });
  },
  setPluginPreview: (pluginPreview) => set(pluginPreview ? { pluginPreview, panel: PREVIEW_TAB, ...CLOSE_PAGES } : { pluginPreview, panel: null }),
  loadContexts: async () => {
    const place = get().activePlace;
    if (!place) return;
    try {
      const contexts = await api.listContexts(place);
      if (get().activePlace === place) set({ contexts });
    } catch { /* the chips are missing; the next change loads them again */ }
  },
  setContext: async (pluginId, context) => {
    // A new chat exists on the server from its first message on, or from here.
    const typed = get().drafts[draftKey(null)];
    const place = get().activePlace ?? (await get().createSession())?.place;
    if (!place) return false;
    if (typed && !get().drafts[draftKey(place)]) {
      set((s) => ({ drafts: { ...s.drafts, [draftKey(null)]: "", [draftKey(place)]: typed } }));
    }
    try {
      await api.setContext(pluginId, place, context, DICTS[get().resolvedLocale].contextChangedNote);
      await Promise.all([get().loadContexts(), get().loadApprovals()]);
      return true;
    } catch (e) {
      get().toast("err", e instanceof Error ? e.message : DICTS[get().resolvedLocale].errorGeneric);
      return false;
    }
  },
  loadContributions: async () => {
    try {
      const [raw, hidden] = await Promise.all([
        api.listPluginContributions(true, get().resolvedLocale),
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
    set({ authError: null });
    try {
      const res = await api.login(username, password);
      if (!res.ok) {
        set({ authError: res.code ?? res.message ?? "invalid_credentials" });
        return false;
      }
      set({ authError: null, auth: { registered: true, authenticated: true, username: res.username ?? username, needs_setup: res.needs_setup ?? get().needsSetup ?? undefined } });
      await get().init();
      return true;
    } catch (e) {
      const code = e instanceof ApiRequestError ? (e.code ?? e.message) : (e instanceof Error ? e.message : "auth_failed");
      set({ authError: code });
      return false;
    }
  },
  register: async (username, password) => {
    set({ authError: null });
    try {
      const res = await api.register(username, password);
      if (!res.ok) {
        set({ authError: res.code ?? res.message ?? "auth_failed" });
        return false;
      }
      try { localStorage.removeItem("mono_setup_skipped"); } catch { /* noop */ }
      set({ authError: null, auth: { registered: true, authenticated: true, username: res.username ?? username, needs_setup: res.needs_setup ?? true } });
      await get().init();
      return true;
    } catch (e) {
      const code = e instanceof ApiRequestError ? (e.code ?? e.message) : (e instanceof Error ? e.message : "auth_failed");
      set({ authError: code });
      return false;
    }
  },
  finishSetup: async () => {
    try { localStorage.removeItem("mono_setup_skipped"); } catch { /* noop */ }
    set((s) => ({ needsSetup: false, status: s.status && { ...s.status, needs_setup: false } }));
    await get().init();
  },
  skipSetup: async () => {
    try { localStorage.setItem("mono_setup_skipped", "1"); } catch { /* noop */ }
    set({ needsSetup: false });
    await get().init();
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
      // Backend offline: keep UI usable; user can enable the mock API preview via localStorage mono_mock_api=1.
      set({ status: null, needsSetup: false });
    }
    set({ bootReady: true, initialLoading: true });
    await get().loadSoulsAndSessions();
    set({ initialLoading: false });
    const [, , , , , , activeTurnsRes] = await Promise.allSettled([
      get().loadApprovals(),
      get().loadSchedules(),
      get().loadProviders(),
      get().loadModels(),
      get().loadPlugins(),
      get().loadContributions(),
      typeof api.getActiveTurns === "function" ? api.getActiveTurns() : Promise.resolve([] as ActiveTurn[]),
    ]);
    if (activeTurnsRes.status === "fulfilled") {
      const running = activeTurnsRes.value.filter(isActiveTurn);
      if (running.length > 0) {
        set((s) => {
          const nextProc = { ...s.processingPlaces };
          for (const t of running) nextProc[t.place] = true;
          const waitingPlaces = Object.fromEntries(running.filter(waitsForUser).map((t) => [t.place, true]));
          return { processingPlaces: nextProc, waitingPlaces };
        });
        reattachActiveTurns(running, get().activePlace, set, get);
      }
    }
    // One subscription for the lifetime of the page.
    api.subscribeEvents((ev) => {
      const evType = typeof ev.type === "string" ? ev.type : "";
      if (evType.includes("soul") || evType.includes("agent_created") || evType.includes("agent_deleted")) {
        void get().loadSoulsAndSessions();
      }
      if (evType.includes("approval") || evType.includes("status") || evType.includes("schedule") || evType.includes("promise") || evType.includes("reminder")) {
        void get().loadApprovals();
        void get().loadSchedules();
        void api.getStatus().then((s) => set({ status: s })).catch(() => undefined);
      }
      const evPlace = typeof ev.place === "string" ? ev.place : typeof ev.session_place === "string" ? ev.session_place : "";
      if (evPlace) {
        // Open requests come from the approvals list; their events can arrive after the answer.
        const asks = evType === "question.created";
        if (asks || evType === "approval.resolved" || evType.startsWith("turn.")) set((s) => waitingPatch(s, evPlace, asks));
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
            if (get().activePlace === evPlace && !selectIsPlaceStreaming(get(), evPlace) && typeof api.getActiveTurns === "function") {
              void api.getActiveTurns().then((turns) => {
                const running = turns.find((t) => isActiveTurn(t) && t.place === evPlace &&
                  (typeof ev.turn_id !== "string" || t.turn_id === ev.turn_id));
                if (running && get().activePlace === evPlace && !selectIsPlaceStreaming(get(), evPlace)) {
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
                      ? { ...x, last_activity_ms: nowMs, ...(isPromise && s.activePlace !== evPlace ? { has_promise_alert: true } : {}) }
                      : x
                  )),
                );
              }
            }
            return {
              processingPlaces: nextProc,
              sessionsBySoul,
              ...(isPromise && s.activePlace !== evPlace
                ? { promiseAlertsByPlace: { ...s.promiseAlertsByPlace, [evPlace]: true } }
                : s.activePlace !== evPlace
                  ? { unreadPlaces: { ...s.unreadPlaces, [evPlace]: (s.unreadPlaces[evPlace] ?? 0) + 1 } }
                  : {}),
            };
          });
          const lastFinished = recentlyFinishedStreamAt.get(evPlace) ?? 0;
          if (get().activePlace === evPlace && !selectIsPlaceStreaming(get(), evPlace) && nowMs - lastFinished > 2000) {
            void api.listMessages(evPlace).then((msgs) => {
              if (!selectIsPlaceStreaming(get(), evPlace)) {
                set((s) => patchPlaceMessagesState(s, evPlace, () => msgs));
              }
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
            void maybeNotifyBrowser({
              kind: "scheduled",
              title: evSess?.title || ownerSoul?.name || productName(),
              body: (typeof ev.text === "string" && ev.text.trim()) || DICTS[get().resolvedLocale].promiseUpdate,
              place: evPlace,
              soulId: ownerSoul?.id,
              tag: `mono-promise-${evPlace}`,
              dedupKey: `${evPlace}:promise:${evTs}`,
              get,
            });
          } else if (isTurnDone && hidden) {
            void maybeNotifyBrowser({
              kind: "done",
              title: evSess?.title || ownerSoul?.name || productName(),
              body: (typeof ev.text === "string" && ev.text.trim()) || DICTS[get().resolvedLocale].notifyDone,
              place: evPlace,
              soulId: ownerSoul?.id,
              tag: `mono-done-${evPlace}`,
              dedupKey: `${evPlace}:done:${evTs}`,
              get,
            });
          }
        }
      }
    }, (lost) => {
      const back = get().connectionLost && !lost;
      set({ connectionLost: lost });
      if (back) {
        void get().loadSoulsAndSessions();
        void get().loadApprovals();
      }
    });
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
      const prevPlace = get().activePlace;
      // The open chat decides the assistant: a link may name only the chat.
      const owner = prevPlace
        ? souls.find((x) => x.id === get().activeSoulId && sessionsBySoul[x.id].some((c) => c.place === prevPlace))
          ?? souls.find((x) => sessionsBySoul[x.id].some((c) => c.place === prevPlace))
        : undefined;
      const prevSoulId = owner?.id ?? get().activeSoulId;
      const activeSoulId =
        prevSoulId && souls.some((s) => s.id === prevSoulId)
          ? prevSoulId
          : (souls.find((s) => s.is_default)?.id ?? souls[0]?.id ?? null);
      const soulSessions = activeSoulId ? (sessionsBySoul[activeSoulId] ?? []) : [];
      const targetSession =
        (prevPlace ? soulSessions.find((s) => s.place === prevPlace) : undefined)
        ?? (isStoredDraft(activeSoulId) ? undefined : soulSessions[0]);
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
      if (draftWhenLoaded && activeSoulId) {
        draftWhenLoaded = false;
        get().startDraftSession(activeSoulId);
      } else if (targetSession) {
        await get().selectSession(targetSession.place, activeSoulId ?? undefined, true);
      } else if (activeSoulId) {
        persistActiveSelection(activeSoulId, null);
        set({ activeSoulId, activePlace: null });
      }
    } catch (e) {
      set({ error: e instanceof Error ? e.message : "Failed to load souls" });
    }
  },

  selectSession: async (place, soulId, keepPage) => {
    if (!keepPage) set({ scheduledPage: null });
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
    if (state.activePlace && state.activePlace !== place) {
      const prevMsgs = messagesForPlace(state, state.activePlace);
      const prevAssistant = [...prevMsgs].reverse().find((m) => m.role === "assistant");
      if (prevAssistant) placeAssistantCache.set(state.activePlace, prevAssistant);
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
      const cachedPlaceMsgs = s.messagesByPlace[place] ?? [];
      return {
        activePlace: place,
        activeSoulId: soulId ?? s.activeSoulId,
        loadingSessionPlace: place,
        loadedSessionPlace: s.loadedSessionPlace === place ? s.loadedSessionPlace : null,
        messages: cachedPlaceMsgs,
        error: null,
        isStreaming: selectIsPlaceStreaming(s, place),
        unreadPlaces: nextUnread,
        promiseAlertsByPlace: nextPromises,
        sessionsBySoul,
        ...(s.activePlace === place ? {} : closePreview(s)),
      };
    });
    void get().loadContexts();
    try {
      const messages = await api.listMessages(place);
      const hydrated = messages;
      // A stream still running for THIS place keeps its live bubble (#7):
      // server history wins, the live pending turn for `place` re-attaches once.
      const livePlaceMsgs = messagesForPlace(get(), place);
      const livePendingIdx = [...livePlaceMsgs].reverse().findIndex((m) => m.role === "assistant" && m.pending);
      const livePending = livePendingIdx >= 0 ? livePlaceMsgs[livePlaceMsgs.length - 1 - livePendingIdx] : placeAssistantCache.get(place);
      const livePrecedingUser = livePendingIdx >= 0
        ? livePlaceMsgs[livePlaceMsgs.length - 2 - livePendingIdx]
        : undefined;
      const liveMatch = livePending?.turn_id ? hydrated.find((m) => m.turn_id === livePending.turn_id) : undefined;
      let finalMessages = liveMatch && livePending && selectIsPlaceStreaming(get(), place)
        ? hydrated.map((m) => m === liveMatch ? livePending : m)
        : hydrated;
      if (
        livePending &&
        selectIsPlaceStreaming(get(), place) &&
        !liveMatch && !hydrated.some((m) => m.id === livePending.id) &&
        !hydrated.some((m) => m.role === "assistant" && m.pending)
      ) {
        const prefix =
          livePrecedingUser &&
          livePrecedingUser.role === "user" &&
          !hydrated.some((m) => m.id === livePrecedingUser.id) &&
          hydrated.at(-1)?.role !== "user"
            ? [livePrecedingUser]
            : [];
        finalMessages = [...hydrated, ...prefix, livePending];
      }
      set((s) => ({
        messagesByPlace: { ...s.messagesByPlace, [place]: finalMessages },
        ...(s.activePlace === place
          ? {
              messages: finalMessages,
              loadingSessionPlace: null,
              loadedSessionPlace: place,
              isStreaming: selectIsPlaceStreaming(s, place),
            }
          : {}),
      }));
      if (get().activePlace === place) {
        if (get().processingPlaces[place] && !selectIsPlaceStreaming(get(), place) && typeof api.getActiveTurns === "function") {
          void api.getActiveTurns().then((turns) => {
            const running = turns.find((t) => isActiveTurn(t) && t.place === place);
            if (!running) {
              set((s) => {
                if (!s.processingPlaces[place]) return {};
                const nextProc = { ...s.processingPlaces };
                delete nextProc[place];
                return { processingPlaces: nextProc };
              });
              return;
            }
            if (get().activePlace === place && !selectIsPlaceStreaming(get(), place)) {
              reattachActiveTurns(turns, place, set, get);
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
    if (!target) {
      draftWhenLoaded = true;
      return;
    }
    persistActiveSelection(target, null, true);
    // New chats preserve the hydrated effort (e.g. Max) — never reset (#7).
    const soul = get().souls.find((x) => x.id === target);
    const soulEffort = soul?.effort?.trim();
    set((s) => ({
      ...closePreview(s),
      scheduledPage: null,
      activeSoulId: target,
      activePlace: null,
      loadingSessionPlace: null,
      loadedSessionPlace: null,
      messages: [],
      error: null,
      isStreaming: false,
      mobileSidebarOpen: false,
      ...(!s.composerEffortTouched && soulEffort ? { composerEffort: soulEffort } : {}),
    }));
    if (!get().composerEffortTouched && !soulEffort) {
      void hydrateEffortFromConfig(target, get);
    }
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
        messagesByPlace: { ...s.messagesByPlace, [session.place]: [] },
        messages: [],
        isStreaming: selectIsPlaceStreaming(s, session.place),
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
        const { waitingPlaces = s.waitingPlaces } = waitingPatch(s, place, false);
        const nextProm = { ...s.promiseAlertsByPlace };
        delete nextProm[place];
        const nextStreaming = { ...s.streamingByPlace };
        delete nextStreaming[place];
        const nextByPlace = { ...s.messagesByPlace };
        delete nextByPlace[place];
        placeAssistantCache.delete(place);
        const drafts = { ...s.drafts };
        delete drafts[place];
        persistDrafts(drafts);
        const nextPlace = s.activePlace === place ? null : s.activePlace;
        if (s.activePlace === place) persistActiveSelection(s.activeSoulId, null);
        return {
          sessionsBySoul: { ...s.sessionsBySoul, [soulId]: (s.sessionsBySoul[soulId] ?? []).filter((x) => x.place !== place) },
          activePlace: nextPlace,
          loadingSessionPlace: s.loadingSessionPlace === place ? null : s.loadingSessionPlace,
          loadedSessionPlace: s.activePlace === place ? null : s.loadedSessionPlace,
          messagesByPlace: nextByPlace,
          drafts,
          messages: s.activePlace === place ? [] : s.messages,
          unreadPlaces: nextUnread,
          processingPlaces: nextProc,
          waitingPlaces,
          promiseAlertsByPlace: nextProm,
          streamingByPlace: nextStreaming,
          isStreaming: nextPlace ? Boolean(nextStreaming[nextPlace]) : false,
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

  setDraft: (text) => set((s) => {
    const drafts = { ...s.drafts, [draftKey(s.activePlace)]: text };
    if (!text) delete drafts[draftKey(s.activePlace)];
    persistDrafts(drafts);
    return { drafts };
  }),
  submit: async (text) => {
    const trimmed = text.trim();
    const { activePlace: place, approvals, pendingAttachments } = get();
    if (!trimmed || !uploadsReady(pendingAttachments)) return;
    get().setDraft("");
    const [request] = requestsOf(approvals, place);
    if (request) {
      await get().resolveApproval(request.id, "denied", trimmed);
    } else if (place && abortControllersByPlace.has(place)) {
      set({ pendingAttachments: [] });
      await sendToOpenTurn(place, trimmed, pendingAttachments.flatMap((p) => p.attachment ?? []), set, get);
    } else {
      await get().sendMessage(trimmed);
    }
  },
  sendMessage: async (text, opts) => {
    const trimmed = text.trim();
    if (!trimmed) return;
    // Attachments upload on add; never send while one is still uploading,
    // failed, or missing its handle (chips stay visible for retry/removal).
    const pending = opts?.place ? [] : get().pendingAttachments;
    if (!uploadsReady(pending)) {
      if (pending.some((p) => p.error)) {
        get().toast("err", DICTS[get().resolvedLocale].uploadFailed);
      }
      return;
    }
    const targetSoulId = get().activeSoulId;
    let place = opts?.place ?? get().activePlace;
    if (!opts?.place && place && targetSoulId && !placeBelongsToSoul(place, targetSoulId)) {
      place = null;
    }
    if (!place) {
      const session = await get().createSession(targetSoulId ?? undefined);
      if (!session) return;
      place = session.place;
    }
    // Per-session gate (#7): only this place's own stream blocks sending.
    if (selectIsPlaceStreaming(get(), place)) return;
    const uploadedFromPending = pending.flatMap((p) => (p.attachment ? [p.attachment] : []));
    const reattached = (opts?.attachments ?? []).filter((a) => !uploadedFromPending.some((u) => u.handle === a.handle));
    const uploaded = [...reattached, ...uploadedFromPending];
    if (!opts?.place) set({ pendingAttachments: [] });
    const userId = nextMsgId("user");
    const assistantId = nextMsgId("assistant");
    const userMsg: UiMessage = {
      id: userId,
      role: "user",
      text: trimmed,
      sent_at: Date.now(),
      attachments: uploaded.length ? uploaded : undefined,
    };
    const assistantMsg: UiMessage = { id: assistantId, role: "assistant", text: "", pending: true, started_at: new Date().toISOString() };
    placeAssistantCache.set(place, assistantMsg);
    set((s) => ({
      ...patchPlaceMessagesState(s, place, (msgs) => [...msgs, userMsg, assistantMsg]),
      streamingByPlace: { ...s.streamingByPlace, [place]: true },
      ...(s.activePlace === place ? { isStreaming: true, loadingSessionPlace: null, error: null } : {}),
      processingPlaces: { ...s.processingPlaces, [place]: true },
    }));

    const turnBody = {
      text: trimmed,
      attachments: uploaded.map((a) => a.handle),
      ...nextTurnModel(get()),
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
        ...patchPlaceMessagesState(s, place, (msgs) =>
          msgs.map((m) =>
            m.id === assistantId
              ? { id: m.id, role: m.role, text: "", pending: true, started_at: m.started_at }
              : m,
          ),
        ),
        streamingByPlace: { ...s.streamingByPlace, [place]: true },
        ...(s.activePlace === place ? { isStreaming: true } : {}),
      }));
      const { promise: retryDelay, resolve: resolveRetryDelay } = Promise.withResolvers<void>();
      setTimeout(resolveRetryDelay, 1500);
      await retryDelay;
      // The failed turn is on record; the retry takes its place, so the message is there once.
      const replaces = turnResult.turnId ? { replaces_turn: turnResult.turnId } : {};
      await streamAssistantTurn(place, assistantId, { ...turnBody, ...replaces }, set, get);
    }
  },

  cancelStream: async () => {
    const place = get().activePlace;
    if (place) {
      // The server ends the turn on the open stream, with its partial text and steps. Only a
      // stream that stays open past the grace time is cut here.
      const controller = abortControllersByPlace.get(place);
      const deadline = Date.now() + STOP_GRACE_MS;
      const pause = (ms: number) => new Promise<void>((resolve) => { setTimeout(resolve, ms); });
      await Promise.race([api.cancelChat(place).catch(() => undefined), pause(STOP_GRACE_MS)]);
      while (controller && abortControllersByPlace.get(place) === controller && Date.now() < deadline) await pause(20);
      if (controller && abortControllersByPlace.get(place) === controller) {
        userCancelledStream = true;
        cancelledPlaces.add(place);
        controller.abort();
      }
    } else {
      userCancelledStream = true;
      activeAbortController?.abort();
    }
    set((s) => {
      const nextProc = { ...s.processingPlaces };
      const nextStreaming = { ...s.streamingByPlace };
      if (place) {
        delete nextProc[place];
        delete nextStreaming[place];
      }
      const markStopped = (msgs: UiMessage[]) =>
        msgs.map((m) =>
          m.pending ? { ...m, pending: false, status: "interrupted" as const, phase: undefined, phase_tool: undefined, phase_attempt: undefined, exit_reason: m.exit_reason ?? "stopped" } : m,
        );
      return {
        streamingByPlace: nextStreaming,
        isStreaming: place ? Boolean(nextStreaming[place]) : false,
        processingPlaces: nextProc,
        ...(place
          ? patchPlaceMessagesState(s, place, markStopped)
          : { messages: markStopped(s.messages) }),
      };
    });
  },

  regenerate: async () => {
    const place = get().activePlace;
    if (!place || selectIsPlaceStreaming(get(), place)) return;
    const msgs = messagesForPlace(get(), place);
    const lastUser = [...msgs].reverse().find((m) => m.role === "user");
    if (!lastUser) return;
    const replacesTurn = msgs.slice(msgs.indexOf(lastUser)).find((m) => m.turn_id)?.turn_id;
    set((s) =>
      patchPlaceMessagesState(s, place, (placeMsgs) => {
        const idx = [...placeMsgs].reverse().findIndex((m) => m.role === "assistant");
        if (idx < 0) return placeMsgs;
        const pos = placeMsgs.length - 1 - idx;
        return placeMsgs.filter((_, i) => i !== pos);
      }),
    );
    await api.cancelChat(place).catch(() => undefined);
    const assistantId = nextMsgId("assistant");
    const regenMsg: UiMessage = { id: assistantId, role: "assistant", text: "", pending: true, started_at: new Date().toISOString() };
    placeAssistantCache.set(place, regenMsg);
    set((s) => ({
      ...patchPlaceMessagesState(s, place, (placeMsgs) => [...placeMsgs, regenMsg]),
      streamingByPlace: { ...s.streamingByPlace, [place]: true },
      ...(s.activePlace === place ? { isStreaming: true, loadingSessionPlace: null, error: null } : {}),
    }));
    const artifactSuffix = lastUser.artifact_ids?.length
      ? `\n${lastUser.artifact_ids.map((id) => `[artifact:${id}]`).join("\n")}`
      : "";
    await streamAssistantTurn(place, assistantId, {
      text: `${lastUser.text}${artifactSuffix}`,
      ...(lastUser.attachments?.length ? { attachments: lastUser.attachments.map((a) => a.handle) } : {}),
      ...nextTurnModel(get()),
      ...(replacesTurn ? { replaces_turn: replacesTurn } : {}),
    }, set, get);
  },

  loadApprovals: async () => {
    try {
      const approvals = await api.listApprovals();
      set({ approvals });
      if (!document.hidden) return;
      for (const a of approvals) if (a.chat && a.status === "pending" && a.chat !== get().activePlace) notifyWaiting(a.chat, a.id, get);
    } catch { /* noop */ }
  },
  resolveApproval: async (id, decision, reason) => {
    const chat = get().approvals.find((a) => a.id === id)?.chat ?? get().activePlace;
    try {
      const resolution = await api.resolveApproval(id, decision, reason);
      const targetPlace = resolution?.place ?? chat ?? undefined;
      // The part flips to approved/denied through the turn stream (single source of truth).
      set((s) => ({ approvals: s.approvals.map((a) => (a.id === id ? { ...a, status: decision } : a)) }));
      void get().loadApprovals();
      void api.getStatus().then((s) => set({ status: s })).catch(() => undefined);
      if (resolution?.turn_id || decision === "approved") {
        attachFollowUpToTurn(resolution?.turn_id, targetPlace, set, get);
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
        get().toast("info", DICTS[get().resolvedLocale].requestGone);
        void get().loadApprovals();
        void api.getStatus().then((s) => set({ status: s })).catch(() => undefined);
        return;
      }
      get().toast("err", msg);
    }
  },
  replyQuestion: async (messageId, questionId, answers) => {
    try {
      const resolution = await api.replyQuestion(questionId, answers);
      const place = resolution?.place ?? placeOfMessage(get(), messageId) ?? undefined;
      if (resolution?.turn_id || place) attachFollowUpToTurn(resolution?.turn_id, place, set, get);
    } catch (e) {
      get().toast("err", e instanceof Error ? e.message : "Failed to submit answer");
    }
  },
  dismissQuestion: async (messageId, questionId) => {
    try {
      const resolution = await api.dismissQuestion(questionId);
      const place = resolution?.place ?? placeOfMessage(get(), messageId) ?? undefined;
      if (resolution?.turn_id || place) attachFollowUpToTurn(resolution?.turn_id, place, set, get);
    } catch (e) {
      get().toast("err", e instanceof Error ? e.message : "Failed to skip question");
    }
  },
  loadSchedules: async () => {
    try {
      set({ schedules: await api.listSchedules() });
    } catch { /* the list on screen stays */ }
  },
  openScheduled: (scheduledPage) => set({ scheduledPage, ...(scheduledPage ? { panel: null, settingsOpen: false, mobileSidebarOpen: false } : {}) }),
  loadProviders: async () => {
    try {
      const providers = await api.listProviders();
      set({ providers });
    } catch { /* noop */ }
  },
  loadModels: async () => {
    try {
      const models = await api.listModels();
      set({ models });
    } catch { /* noop */ }
  },
  loadPlugins: async (soulId?: string) => {
    try {
      const [plugins, marketplace] = await Promise.all([api.listPlugins(soulId), api.listMarketplace()]);
      set({ plugins, marketplace });
    } catch { /* noop */ }
  },
  setSettings: (open, section, item) =>
    set((s) => ({ settingsOpen: open, settingsSection: section ?? s.settingsSection, settingsItem: section ? item ?? null : s.settingsItem })),
  setNotification: (kind, on) => {
    const notifications = { ...get().notifications, [kind]: on };
    try { localStorage.setItem(NOTIFICATIONS_KEY, JSON.stringify(notifications)); } catch { /* noop */ }
    set({ notifications });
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
  setQuickSearchOpen: (quickSearchOpen) => set({ quickSearchOpen }),
  setAssistantForm: (assistantForm) => set({ assistantForm }),
  setComposerModel: (composerModel) => set({ composerModel }),
  setComposerEffort: (composerEffort) => set({ composerEffort, composerEffortTouched: true }),
  syncComposerEffort: (composerEffort) => set({ composerEffort }),
}));

// Keep `messagesByPlace` synchronized whenever tests or external callers reset
// `messages` via `useStore.setState({ messages: ... })`.
const rawStoreSetState = useStore.setState;
useStore.setState = ((partial, replace) => {
  if (
    typeof partial === "object" &&
    partial !== null &&
    "messages" in partial &&
    !("messagesByPlace" in partial)
  ) {
    const nextMsgs = (partial as Partial<State>).messages ?? [];
    const cur = useStore.getState();
    const targetPlace = "activePlace" in partial ? (partial as Partial<State>).activePlace : cur.activePlace;
    if (targetPlace) {
      return rawStoreSetState(
        (s) => ({
          ...partial,
          messagesByPlace: { ...s.messagesByPlace, [targetPlace]: nextMsgs },
        }),
        replace as never,
      );
    }
    if (nextMsgs.length === 0 && Object.keys(cur.messagesByPlace).length > 0 && !("activePlace" in partial)) {
      return rawStoreSetState({ ...partial, messagesByPlace: {} }, replace as never);
    }
  }
  return rawStoreSetState(partial, replace as never);
}) as typeof useStore.setState;

// Loading the history is what marks a chat as read on the server. The open chat loads it again
// after a page reload, so only leaving a chat needs this.
useStore.subscribe((s, before) => {
  const left = before.activePlace;
  if (left && left !== s.activePlace && seenLive.delete(left)) void api.listMessages(left).catch(() => undefined);
});
