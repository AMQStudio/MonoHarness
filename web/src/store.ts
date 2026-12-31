import { inQuietHours } from "./lib/quietHours";
import { create } from "zustand";
import { ApiRequestError } from "./api/http";
import { getMonoApiClient, type MonoApiClient } from "./kit/client";
import { refreshBoardIfLoaded } from "./kit/boardStore";

/**
 * Kit boundary: the store talks to the backend only through the injected
 * MonoApiClient (see kit/MonoClientProvider). This proxy resolves the
 * active client per call, defaulting to the real same-origin client.
 */
const api: MonoApiClient = new Proxy({} as MonoApiClient, {
  get: (_target, prop) => Reflect.get(getMonoApiClient(), prop),
});
import type { ActiveTurn, AttachmentInfo, ChatEvent, MessagePage, ParkReason, Conversation, Quoted, Soul, TakeoverState, TurnActivity, TurnError, TurnStatus, TurnView, UiMessage } from "./api/types";
import { normTakeover } from "./api/normalize";
import { detectLocale, DICTS, productName } from "./i18n";
import { MAX_ATTACHMENT_BYTES } from "./lib/utils";
import { effortOf, modelInUse } from "./lib/models";
import { requestsOf } from "./lib/requests";
import { applyFrame, deriveMessageFields, emptyView, foldTurn, isTerminalStatus } from "./lib/turnParts";
import { onPageSleep, pageAsleep } from "./lib/pageSleep";
import {
  applyTheme, isPhoneViewport, isSetupSkipped, persistActivePlace, persistDrafts, persistPinnedPlaces, storedActivePlace, storedDrafts,
  storedLocale, storedPinnedPlaces, storePaneWidths, storedPaneWidths, storedSidebarCollapsed, storedTheme, forgetInBrowser } from "./store-persist";
import { CHANGES_TAB, PREVIEW_TAB, type NotificationKind, type PendingAttachment, type State } from "./store-types";
import { filterHiddenContributions } from "./store-surfaces";

export { CONTRIBUTION_SURFACES, filterHiddenContributions } from "./store-surfaces";
export { BOARD_TAB, CHANGES_TAB, FILES_TAB, PREVIEW_TAB, PROFILE_TAB, SETTINGS_SECTIONS, TASKS_TAB, type DeploymentMode, type FilePreview, type NotificationKind, type PendingAttachment, type SettingsSection, type Toast } from "./store-types";
export { applyTheme } from "./store-persist";

export function chatAt(s: Pick<State, "conversations">, place: string | null): Conversation | undefined {
  return s.conversations.find((c) => c.place === place);
}

export function takeoverAt(
  s: Pick<State, "conversations" | "takeoverByPlace">,
  place: string | null,
): TakeoverState | undefined {
  if (!place) return undefined;
  return s.takeoverByPlace[place] ?? chatAt(s, place)?.takeover;
}

function patchTakeover(s: State, place: string, next: TakeoverState): Pick<State, "takeoverByPlace" | "conversations"> {
  return {
    takeoverByPlace: { ...s.takeoverByPlace, [place]: next },
    ...patchChat(s, place, { takeover: next }),
  };
}

function assistantNameFor(s: Pick<State, "conversations" | "souls">, place: string): string {
  const mainId = chatAt(s, place)?.main;
  return s.souls.find((x) => x.id === mainId)?.name ?? "Mono";
}

function patchChat(s: State, place: string, patch: Partial<Conversation>): Pick<State, "conversations"> {
  return { conversations: s.conversations.map((c) => (c.place === place ? { ...c, ...patch } : c)) };
}

function plainPreview(text: string): string {
  return text.replace(/[*_`#>|]+/g, "").replace(/\s+/g, " ").trim().slice(0, 120);
}

/** The last thing said, as the list shows it. */
function lineOf(messages: readonly UiMessage[]): string {
  return plainPreview(messages.findLast((m) => m.role === "assistant" && m.text)?.text ?? "");
}

const channelId = (place: string) => place.replace(/^web:ch-/, "");

let msgSeq = 0;
function nextMsgId(prefix: "user" | "assistant"): string {
  msgSeq += 1;
  return `${prefix}-${msgSeq}-${Date.now()}`;
}
const abortControllersByPlace = new Map<string, AbortController>();
const openTurnIdsByPlace = new Map<string, Set<string>>();
const cancelledPlaces = new Set<string>();
/** How long Stop waits for the server to end the turn on its own stream. */
const STOP_GRACE_MS = 1000;
/** Latest assistant snapshot per place, so a stream keeps patching its own
 * bubble even while the user is viewing another chat (#7). */
const placeAssistantCache = new Map<string, UiMessage>();
const turnAssistantCache = new Map<string, UiMessage>();

function noteOpenTurnForPlace(place: string, turnId: string) {
  let set = openTurnIdsByPlace.get(place);
  if (!set) { set = new Set(); openTurnIdsByPlace.set(place, set); }
  set.add(turnId);
}
function dropOpenTurnForPlace(place: string, turnId: string) {
  const set = openTurnIdsByPlace.get(place);
  if (!set) return false;
  set.delete(turnId);
  if (set.size === 0) { openTurnIdsByPlace.delete(place); return false; }
  return true;
}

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

function withOlder(s: State, place: string, older: string | undefined): Record<string, string> {
  const next = { ...s.olderByPlace };
  if (older) next[place] = older;
  else delete next[place];
  return next;
}

/** Puts the last page of a chat in place, behind the older messages that are already here. */
function patchLastPage(s: State, place: string, page: MessagePage, messages = page.messages): Partial<State> {
  const here = messagesForPlace(s, place);
  const joins = page.older ? here.findIndex((m) => m.id === page.messages[0]?.id) : -1;
  if (joins > 0) return patchPlaceMessagesState(s, place, () => [...here.slice(0, joins), ...messages]);
  return { ...patchPlaceMessagesState(s, place, () => messages), olderByPlace: withOlder(s, place, page.older) };
}

/** `page` in front of the messages that are here, each of them once. */
function putBefore(page: UiMessage[], here: UiMessage[]): UiMessage[] {
  const known = new Set(here.map((m) => m.id));
  return [...page.filter((m) => !known.has(m.id)), ...here];
}

/** How many messages may have come since a chat was read. */
const NEWER_AT_MOST = 60;

/** Reads the last page, and the ones before it as far back as the messages that are `shown`. The
 * first of them may be gone, or never have reached the server. */
async function readAsFarAs(shown: UiMessage[], place: string): Promise<MessagePage> {
  let { messages, older } = await api.listMessages(place);
  const isAllHere = () => messages.length >= shown.length + NEWER_AT_MOST || messages.some((m) => m.id === shown[0].id);
  while (older && shown.length > 0 && !isAllHere()) {
    const page = await api.listMessages(place, older);
    messages = putBefore(page.messages, messages);
    older = page.older;
  }
  return { messages, older };
}
const loadingOlder = new Map<string, Promise<boolean>>();

type StreamingStateLike = {
  streamingByPlace?: Record<string, boolean>;
  isStreaming?: boolean;
  activePlace?: string | null;
};

/** Files that go with the next message in the open chat. */
export function pendingHere(s: Pick<State, "pendingAttachments" | "activePlace">): PendingAttachment[] {
  return s.pendingAttachments.filter((p) => (p.place ?? s.activePlace) === s.activePlace);
}

function withoutPending(s: State, done: readonly PendingAttachment[]): Pick<State, "pendingAttachments"> {
  for (const { previewUrl } of done) if (previewUrl) URL.revokeObjectURL(previewUrl);
  return { pendingAttachments: s.pendingAttachments.filter((p) => !done.includes(p)) };
}

/** Ends what `init` listens to; it may run again in the same page. */
let stopListening = () => {};

function uploadsReady(pending: readonly PendingAttachment[]): boolean {
  return pending.every((p) => p.handle && !p.uploading && !p.error);
}

/** The model and thinking level of the assistant; a hosted account always names one it may use. */
function nextTurnModel(s: State): { model?: string; effort?: string } {
  const { alias, model } = modelInUse(s);
  const soul = s.souls.find((x) => x.id === s.activeSoulId);
  return { model: s.deploymentMode === "managed" ? alias || undefined : undefined, effort: effortOf(model, soul?.effort) };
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

/** The last message of each chat, for the notification when its turn ends. */
const lastReplyText = new Map<string, string>();
const recentlyFinishedStreamAt = new Map<string, number>();
/** Conversations whose messages changed on the server while an answer was being written. */
const changedMeanwhile = new Set<string>();

/** Reads the messages of `place` again, unless an answer is being written: then once it is done. */
/** The app itself did not answer, whatever the model does. */
const UNREACHABLE = "app_unreachable";

/** What was sent while the app could not be reached, and is not on record there. */
function unsent(shown: UiMessage[], onRecord: UiMessage[]): UiMessage[] {
  const failed = shown.at(-1);
  const sent = shown.at(-2);
  if (failed?.error_code !== UNREACHABLE || !sent?.sent_at) return [];
  const since = sent.sent_at - 120_000;
  const arrived = onRecord.some((m) => m.role === "user" && m.text.trim() === sent.text.trim() && !(Date.parse(m.created_at ?? "") < since));
  return arrived ? [] : [sent, failed];
}

function rereadMessages(place: string, set: (partial: Partial<State> | ((s: State) => Partial<State>)) => void, get: () => State): void {
  if (get().activePlace !== place) return;
  if (selectIsPlaceStreaming(get(), place)) { changedMeanwhile.add(place); return; }
  changedMeanwhile.delete(place);
  // What changed can be an older message.
  void readAsFarAs(messagesForPlace(get(), place), place).then((page) => {
    if (selectIsPlaceStreaming(get(), place)) changedMeanwhile.add(place);
    else set((s) => ({ ...patchPlaceMessagesState(s, place, (shown) => [...page.messages, ...unsent(shown, page.messages)]), olderByPlace: withOlder(s, place, page.older) }));
  }).then(() => api.getActiveTurns()).then((turns) => reattachActiveTurns(turns, place, set, get)).catch(() => undefined);
}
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
      void opts.get().selectSession(opts.place);
      n.close?.();
    };
  } catch { /* ignore notification errors in restricted contexts */ }
}

/** A chat waits for the person. One notification for each turn that waits. */
function notifyWaiting(place: string, id: string, get: () => State): void {
  const chat = chatAt(get(), place);
  void maybeNotifyBrowser({
    kind: "answer", title: chat?.title || productName(), body: DICTS[get().resolvedLocale].notifyAnswer,
    place, soulId: chat?.main, tag: `mono-answer-${place}`, dedupKey: `${place}:answer:${id}`, get,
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

/** An open stream of a turn. `rest` lets it go; it is taken up again when somebody looks. */
interface OpenStream { place: string; waits: () => boolean; rest: () => void }
/** The oldest first. */
const openStreams = new Set<OpenStream>();
/** Chats with a turn that goes on without a stream of this page. */
const restingPlaces = new Set<string>();
/** With the stream of events this leaves room for requests, also with a second window open. */
const MAX_TURN_STREAMS = 2;

/** Lets streams go that nobody looks at: all while the page sleeps, else the ones over the limit. */
function restStreams(get: () => State, newest?: OpenStream): void {
  const open = [...openStreams].filter((s) => s !== newest || pageAsleep());
  const away = (s: OpenStream) => s.place !== get().activePlace;
  const order = pageAsleep() ? open : [...open.filter(away), ...open.filter((s) => !away(s) && s.waits())];
  for (const stream of order) if (pageAsleep() || openStreams.size > MAX_TURN_STREAMS) stream.rest();
}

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
const CLOSE_PAGES = { settingsOpen: false, settingsMenu: false };

/** The chat that opens when there is no other choice: the one with the main assistant. */
const homeChat = (conversations: readonly Conversation[], souls: readonly Soul[]) =>
  conversations.find((c) => c.kind === "contact" && souls.some((x) => x.id === c.main && x.is_default)) ?? conversations[0];

/** What the panel shows apart from an opened file: there it goes back to when the file is closed. */
function besideFiles(s: State): string | null {
  return s.panel === PREVIEW_TAB || s.panel === CHANGES_TAB ? s.panelBefore : s.panel;
}

/** A file preview, a turn's changes and the contexts belong to the chat they were opened in. */
function closePreview(s: State): Partial<State> {
  return { pluginPreview: null, changes: null, contexts: [], panel: s.panel === PREVIEW_TAB || s.panel === CHANGES_TAB ? null : s.panel };
}

/** Side effects of a tool finishing (soul/workspace/schedule mutations); idempotent per call id. */
function toolSettledEffects(get: () => State, set: (partial: Partial<State> | ((s: State) => Partial<State>)) => void, name: string, isError: boolean) {
  if (isError) return;
  const lower = name.toLowerCase();
  if (lower.includes("soul_manage") || lower.includes("soul.") || lower.includes("agent.create")) void get().loadAssistants();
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
  userId?: string,
) {
  const controller = new AbortController();
  abortControllersByPlace.set(place, controller);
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
      const base = existingIdx >= 0 ? placeMsgs[existingIdx] : (turnId ? turnAssistantCache.get(turnId) : undefined) ?? placeAssistantCache.get(place);
      if (!base) return {};
      const updated: UiMessage = { ...base, ...(typeof patch === "function" ? patch(base) : patch) };
      placeAssistantCache.set(place, updated);
      if (turnId) turnAssistantCache.set(turnId, updated);
      const nextForPlace = existingIdx >= 0
        ? placeMsgs.map((m, i) => (i === existingIdx ? updated : m))
        : [...placeMsgs, updated];
      return {
        messagesByPlace: { ...s.messagesByPlace, [place]: nextForPlace },
        ...(s.activePlace === place ? { messages: nextForPlace } : {}),
      };
    });
  const getAssistantMsg = (): UiMessage | undefined =>
    messagesForPlace(get(), place).find(isThisTurn) ?? (turnId ? turnAssistantCache.get(turnId) : undefined) ?? placeAssistantCache.get(place);

  const startMsg = getAssistantMsg();
  turnId = startMsg?.turn_id;
  if (turnId) { openTurnStreams.add(turnId); noteOpenTurnForPlace(place, turnId); }
  const followed = turnId ? turnViews.get(turnId) : undefined;
  let view: TurnView = followed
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
  let routing = false;
  let waited = view.status === "requires_action";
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
        // It can also have joined a turn that this page did not know of, such as that of a schedule.
        const last = msgs.findLast((m) => m.role === "user");
        const sent = msgs.find((m) => (m.joining || m === last) && m.text.trim() === part.text.trim());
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

  let resting = false;
  const stream: OpenStream = {
    place,
    waits: () => waitsForUser(view),
    rest: () => {
      // Without its turn it could not be taken up again.
      if (!turnId) return;
      resting = true;
      openStreams.delete(stream);
      restingPlaces.add(place);
      controller.abort();
    },
  };
  openStreams.add(stream);
  restingPlaces.delete(place);
  restStreams(get, stream);

  try {
    // What is being written is not in the history: a page that did not follow it asks for it all.
    for await (const env of streamFactory(controller.signal, followed?.last_seq || undefined)) {
      madeProgress = true;
      if (env.ev.type === "session.title") {
        const { place: titlePlace, title } = env.ev;
        const targetPlace = titlePlace || place;
        set((s) => patchChat(s, targetPlace, { title }));
        continue;
      }
      if (env.ev.type === "route_pending") {
        const { message_id } = env.ev;
        routing = true;
        // The answer comes as a turn of its own; the place that was kept for it goes.
        set((s) => {
          const msgs = messagesForPlace(s, place);
          const asked = userId ? msgs.findIndex((m) => m.id === userId) : msgs.findLastIndex((m) => m.role === "user");
          const askedMsg = asked >= 0 ? msgs[asked] : undefined;
          const preview = askedMsg ? plainPreview(askedMsg.text) : "";
          return {
            ...patchPlaceMessagesState(s, place, (cur) =>
              cur.flatMap((m, i) => (m.id === assistantId ? [] : i === asked ? [{ ...m, id: message_id, route: null }] : [m]))),
            ...(preview ? patchChat(s, place, { last_message: { text: preview, from: "person", timestamp_ms: askedMsg?.sent_at ?? Date.now() } }) : {}),
          };
        });
        placeAssistantCache.delete(place);
        break;
      }
      if (env.turn_id) {
        if (turnId && turnId !== env.turn_id) continue;
        if (!turnId) {
          turnId = env.turn_id;
          openTurnStreams.add(turnId);
          noteOpenTurnForPlace(place, turnId);
          if (!getAssistantMsg()) {
            const seeded: UiMessage = {
              id: assistantId,
              role: "assistant",
              text: "",
              turn_id: turnId,
              pending: true,
              started_at: new Date().toISOString(),
            };
            placeAssistantCache.set(place, seeded);
            turnAssistantCache.set(turnId, seeded);
          }
          if (pageAsleep()) restStreams(get);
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
      waited ||= view.status === "requires_action";
      const isChannelTurn = chatAt(get(), place)?.kind === "channel";
      if ((waited && view.status !== "requires_action") || (isChannelTurn && isTerminalStatus(view.status))) {
        set((s) => patchPlaceMessagesState(s, place, (msgs) => lateAnswerLast(msgs, isThisTurn, isChannelTurn)));
      }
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
    const aborted = controller.signal.aborted && !resting && cancelledPlaces.has(place);
    if (!aborted && !turnId) {
      const raw = e instanceof Error ? e.message : "Stream failed";
      const friendly = DICTS[get().resolvedLocale].errorGeneric;
      receivedError = friendly;
      receivedErrorCode = raw;
      patchAssistant({
        error: friendly,
        pending: false,
        error_code: (e as { code?: string } | null)?.code || (e instanceof TypeError ? UNREACHABLE : "provider_connection_failed"),
        error_detail: raw,
      });
      notifyTurnError(get, place, friendly);
    }
  } finally {
    openStreams.delete(stream);
    cancelScheduledRender();
    const cancelledByUser = controller.signal.aborted && !resting && cancelledPlaces.has(place);
    const parked = view.status === "requires_action";
    // A stream that ends without a terminal status (network drop, idle close) resumes from the cursor.
    const reconnecting = Boolean(turnId && !terminal && !cancelledByUser && !receivedError);
    if (!routing) render();
    const msg = getAssistantMsg();
    if (!routing && !cancelledByUser && !receivedError && !turnId && !sawContent && msg && !msg.error) {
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
    if (!routing && !reconnecting && !parked) {
      recentlyFinishedStreamAt.set(place, finishedMs);
      patchAssistant({ finished_at: new Date(finishedMs).toISOString(), duration_ms: Math.max(0, finishedMs - startedMs) });
    }
    let othersOpen = false;
    if (turnId) {
      openTurnStreams.delete(turnId);
      othersOpen = dropOpenTurnForPlace(place, turnId);
      turnAssistantCache.delete(turnId);
      if (terminal || cancelledByUser) turnViews.delete(turnId);
    }
    if (!reconnecting && !parked && placeAssistantCache.get(place)?.id === assistantId) {
      placeAssistantCache.delete(place);
    }
    set((s) => {
      const nextProcessing = { ...s.processingPlaces };
      if (!reconnecting && !othersOpen) delete nextProcessing[place];
      const nextStreaming = { ...s.streamingByPlace };
      if (!othersOpen) delete nextStreaming[place];
      const lastText = lineOf(messagesForPlace(s, place));
      return {
        streamingByPlace: nextStreaming,
        isStreaming: Boolean(s.activePlace && nextStreaming[s.activePlace]),
        processingPlaces: nextProcessing,
        ...(!routing && lastText ? patchChat(s, place, { last_message: { text: lastText, from: chatAt(s, place)?.main ?? "", timestamp_ms: finishedMs } }) : {}),
        ...(s.activePlace !== place && !cancelledByUser && !reconnecting && !parked
          ? { unreadPlaces: { ...s.unreadPlaces, [place]: (s.unreadPlaces[place] ?? 0) + 1 } }
          : {}),
      };
    });
    if (abortControllersByPlace.get(place) === controller) abortControllersByPlace.delete(place);
    cancelledPlaces.delete(place);
    if (reconnecting && turnId && !resting) {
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
      } else if (get().activePlace === place) {
        void get().selectSession(place);
      }
    }
    if (!cancelledByUser && sawSoulMutation) void get().loadAssistants();
    // What the answer used is counted at the assistant.
    else if (terminal) void Promise.resolve(api.listSouls?.()).then((souls) => { if (souls) set({ souls }); }).catch(() => undefined);
    if (!reconnecting && changedMeanwhile.has(place)) rereadMessages(place, set, get);
    if (terminal && get().activePlace === place && !document.hidden) seenLive.add(place);
    if (!cancelledByUser && !receivedError && !reconnecting && !parked && msg?.text.trim() && typeof document !== "undefined" && document.hidden) {
      const chat = chatAt(get(), place);
      void maybeNotifyBrowser({
        kind: "done",
        title: chat?.title || productName(),
        body: msg.text.trim().slice(0, 140),
        place,
        soulId: chat?.main,
        tag: `mono-reply-${place}`,
        dedupKey: `${place}:reply:${finishedMs}`,
        get,
      });
    }
  }
  return { sawContent, turnId, errorDetail: [receivedError ?? "", receivedErrorCode].filter(Boolean).join(" ") };
}

/** When people wrote something else while its turn waited, an answer is news: it goes last of what was said and quotes the question. */
export function lateAnswerLast(messages: UiMessage[], isAnswer: (m: UiMessage) => boolean, includeJoining = false): UiMessage[] {
  const at = messages.findIndex(isAnswer);
  if (at < 0 || !messages.slice(at + 1).some((m) => m.role === "user" && (includeJoining || !m.joining))) return messages;
  const question = messages.slice(0, at).findLast((m) => m.role === "user");
  const answer = messages[at].reply_to || !question ? messages[at]
    : { ...messages[at], reply_to: { id: question.id, from: "person", text: question.text.slice(0, 200) } };
  const rest = [...messages.slice(0, at), ...messages.slice(at + 1)];
  // An answer that has said nothing yet is newer than this one.
  const place = rest.findLastIndex((m) => m.role !== "assistant" || Boolean(m.text)) + 1;
  return [...rest.slice(0, place), answer, ...rest.slice(place)];
}

/** Stops showing the answer in a chat that is no longer there. */
function leaveAnswer(place: string) {
  const answer = abortControllersByPlace.get(place);
  if (answer) { cancelledPlaces.add(place); answer.abort(); }
}

/**
 * Sends while a turn is open. The server takes the message into that turn, whose stream then shows
 * it, or lets it wait and starts a turn of its own.
 */
async function sendToOpenTurn(
  place: string,
  text: string,
  attachments: AttachmentInfo[],
  to: string[] | null,
  replyTo: Quoted | null,
  set: (partial: Partial<State> | ((s: State) => Partial<State>)) => void,
  get: () => State,
) {
  const id = nextMsgId("user");
  const controller = new AbortController();
  const chat = chatAt(get(), place);
  const choosingInChannel = chat?.kind === "channel" && chat.director !== "off";
  set((s) => patchPlaceMessagesState(s, place, (msgs) => [...msgs, { id, role: "user", text, joining: true, sent_at: Date.now(), ...(choosingInChannel ? { route: null } : {}), ...(replyTo ? { reply_to: replyTo } : {}), ...(attachments.length ? { attachments } : {}) }]));
  const settle = (keep: boolean) => set((s) => patchPlaceMessagesState(s, place, (msgs) =>
    msgs.flatMap((m) => (m.id !== id ? [m] : keep ? [{ ...m, joining: undefined }] : []))));
  const stream = api.streamChat(place, { text, attachments: attachments.map((a) => a.handle), ...(to ? { to } : {}), ...(replyTo ? { reply_to: replyTo.id } : {}), ...nextTurnModel(get()) }, controller.signal);
  const waited: ChatEvent[] = [];
  try {
    // Frames without a turn id say that the message waits.
    do {
      const next = await stream.next();
      if (next.done) throw new Error(DICTS[get().resolvedLocale].errorGeneric);
      if (next.value.ev.type === "route_pending") {
        // In a channel, it is first decided whom the message is for; the answers come by themselves.
        const { message_id } = next.value.ev;
        const preview = plainPreview(text);
        set((s) => ({
          ...patchPlaceMessagesState(s, place, (msgs) => msgs.map((m) => (m.id === id ? { ...m, id: message_id, route: null, joining: undefined } : m))),
          ...(preview ? patchChat(s, place, { last_message: { text: preview, from: "person", timestamp_ms: Date.now() } }) : {}),
        }));
        return;
      }
      waited.push(next.value);
    } while (!waited.at(-1)?.turn_id);
  } catch (e) {
    settle(false);
    get().toast("err", e instanceof Error ? e.message : DICTS[get().resolvedLocale].errorGeneric);
    if (get().activePlace === place && !get().drafts[place]) {
      get().setDraft(text);
      set({ aim: to, replyTo });
    }
    return;
  }
  if (openTurnStreams.has(waited.at(-1)?.turn_id ?? "")) {
    controller.abort();
    return;
  }
  settle(true);
  const wasListed = chatAt(get(), place) !== undefined;
  while (abortControllersByPlace.has(place)) await new Promise((resolve) => { setTimeout(resolve, 20); });
  if (wasListed && !chatAt(get(), place)) { // deleted meanwhile
    controller.abort();
    return;
  }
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
  body: { text: string; attachments?: string[]; model?: string; effort?: string; to?: string[]; reply_to?: string; replaces_turn?: string },
  set: (partial: Partial<State> | ((s: State) => Partial<State>)) => void,
  get: () => State,
  userId?: string,
) {
  return consumeChatStream(
    place,
    assistantId,
    (signal) => api.streamChat(place, body, signal),
    set,
    get,
    undefined,
    undefined,
    userId,
  );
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
  const isChannel = chatAt(get(), turn.place)?.kind === "channel";
  if (typeof api.streamTurn !== "function" || openTurnStreams.has(turn.turn_id) || (!isChannel && selectIsPlaceStreaming(get(), turn.place))) return;
  let skipped = false;
  let assistantId = `turn-${turn.turn_id}`;
  set((s) => {
    if (s.activePlace !== turn.place) {
      skipped = true;
      return {};
    }
    const cached = placeAssistantCache.get(turn.place);
    if (cached && cached.pending && !cached.turn_id && (!cached.soul_id || cached.soul_id === turn.soul_id)) {
      skipped = true;
      return {};
    }
    const placeMsgs = messagesForPlace(s, turn.place);
    const original = placeMsgs.find((m) => m.role === "assistant" && m.turn_id === turn.turn_id);
    if (original) {
      assistantId = original.id;
      placeAssistantCache.set(turn.place, original);
      turnAssistantCache.set(turn.turn_id, original);
      return streamingPatchFor(s, turn.place, turn.status !== "requires_action");
    }
    const nextAssistant: UiMessage = {
      id: assistantId,
      role: "assistant",
      soul_id: turn.soul_id,
      text: "",
      turn_id: turn.turn_id,
      status: turn.status,
      pending: true,
      started_at: new Date(turn.started_at_ms || Date.now()).toISOString(),
    };
    placeAssistantCache.set(turn.place, nextAssistant);
    turnAssistantCache.set(turn.turn_id, nextAssistant);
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

let pendingCount = 0;

export const useStore = create<State>((set, get) => ({
  theme: storedTheme(),
  localeSetting: storedLocale(),
  resolvedLocale: detectLocale(storedLocale()),
  deploymentMode: "local",
  sidebarCollapsed: storedSidebarCollapsed(),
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
  panelBefore: null,
  contexts: [],
  paneWidths: storedPaneWidths(),
  souls: [],
  conversations: [],
  activeSoulId: null,
  activePlace: storedActivePlace(),
  messagesByPlace: {},
  olderByPlace: {},
  messages: [],
  isStreaming: false,
  streamingByPlace: {},
  processingPlaces: {},
  waitingPlaces: {},
  takeoverByPlace: {},
  takeoverPendingByPlace: {},
  takeoverAnnouncement: null,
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
  settingsMenu: false,
  settingsSection: "general",
  settingsItem: null,
  pinnedPlaces: storedPinnedPlaces(),
  notifications: storedNotifications(),
  shareTarget: null,
  quickSearchOpen: false,
  assistantForm: null,
  channelForm: false,
  pendingAttachments: [],
  aim: null,
  replyTo: null,
  drafts: storedDrafts(),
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
  closeChat: () => set({ activePlace: null, panel: null, pluginPreview: null, changes: null, scheduledPage: null, settingsOpen: false, settingsMenu: false, contexts: [], loadingSessionPlace: null, error: null }),
  setNeedsSetup: (v) => set({ needsSetup: v }),

  setConnectModelOpen: (connectModelOpen) => set({ connectModelOpen }),
  closeTab: (tab) => set((s) => ({
    ...(tab === PREVIEW_TAB ? { pluginPreview: null } : { changes: null }),
    ...(s.panel === tab ? { panel: s.panelBefore } : {}),
  })),
  openPanel: (panel) => set(panel ? { panel, ...CLOSE_PAGES } : { panel: null, pluginPreview: null, changes: null }),
  openChanges: (changes) => set((s) => ({ changes, panel: CHANGES_TAB, panelBefore: besideFiles(s), ...CLOSE_PAGES })),
  setPaneWidth: (pane, width) => {
    const paneWidths = { ...get().paneWidths, [pane]: width };
    storePaneWidths(paneWidths);
    set({ paneWidths });
  },
  setPluginPreview: (pluginPreview) => set((s) => pluginPreview ? { pluginPreview, panel: PREVIEW_TAB, panelBefore: besideFiles(s), ...CLOSE_PAGES } : { pluginPreview, panel: null }),
  loadContexts: async () => {
    const place = get().activePlace;
    if (!place) return;
    try {
      const contexts = await api.listContexts(place);
      if (get().activePlace === place) set({ contexts });
    } catch { /* the chips are missing; the next change loads them again */ }
  },
  setContext: async (pluginId, context) => {
    const place = get().activePlace;
    if (!place) return false;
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
    forgetInBrowser();
    set({ auth: { registered: get().auth?.registered ?? true, authenticated: false, username: get().auth?.username } });
    // Whoever signs in next starts with an empty page: no chats, files or open answers of this account.
    window.location.reload();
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
    await get().loadAssistants();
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
    stopListening();
    // What happened meanwhile was not heard here.
    const catchUp = () => {
      const { activePlace } = get();
      if (activePlace) {
        rereadMessages(activePlace, set, get);
        if (chatAt(get(), activePlace)?.kind === "app") void get().loadTakeover(activePlace);
      }
      void get().loadConversations();
      void get().loadAssistants();
      void get().loadApprovals();
      void get().loadSchedules();
    };
    const stopSleep = onPageSleep((asleep) => {
      if (asleep) restStreams(get);
      else catchUp();
    });
    let heardBefore = false;
    const stopEvents = api.subscribeEvents((ev) => {
      const evType = typeof ev.type === "string" ? ev.type : "";
      if (evType.includes("soul") || evType.includes("agent_created") || evType.includes("agent_deleted")) {
        void get().loadAssistants();
      }
      if (evType === "channels_changed") void get().loadConversations();
      if (evType === "board.changed" && typeof ev.soul_id === "string" && typeof ev.place === "string") {
        refreshBoardIfLoaded(ev.soul_id, ev.place);
      }
      // An assistant changed for the person what this page keeps itself.
      if (evType === "preference" && ev.name === "theme" && (ev.value === "light" || ev.value === "dark" || ev.value === "system")) get().setTheme(ev.value);
      if (evType === "preference" && ev.name === "language" && (ev.value === "id" || ev.value === "en")) get().setLocale(ev.value);
      if (evType === "message_changed") {
        const changedPlace = String(ev.place);
        if (ev.route && ev.message_id !== undefined) {
          const msgId = String(ev.message_id);
          set((s) => patchPlaceMessagesState(s, changedPlace, (msgs) =>
            msgs.map((m) => (m.id === msgId ? { ...m, route: ev.route as UiMessage["route"] } : m))));
        }
        rereadMessages(changedPlace, set, get);
        if (get().activePlace !== ev.place) void get().loadConversations();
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
        // A page that sleeps has no stream that would say it.
        if (pageAsleep() && (asks || evType === "approval.created")) notifyWaiting(evPlace, String(ev.action_id ?? ev.id ?? ev.timestamp_ms ?? ""), get);
        if (evType === "approval.resolved" && restingPlaces.has(evPlace) && !pageAsleep()) rereadMessages(evPlace, set, get);
        if (asks || evType === "approval.resolved" || evType.startsWith("turn.")) set((s) => waitingPatch(s, evPlace, asks));
        if (evType === "session_title" && typeof ev.title === "string" && ev.title) {
          set((s) => patchChat(s, evPlace, { title: String(ev.title) }));
        }
        if (evType === "takeover.changed" && ev.takeover && typeof ev.takeover === "object") {
          const prev = takeoverAt(get(), evPlace);
          const next = normTakeover(ev.takeover as Record<string, unknown>, evPlace);
          const t = DICTS[get().resolvedLocale];
          const assistant = assistantNameFor(get(), evPlace);
          const notice = prev?.active && !next.active
            ? t.takeoverAnnounceExpired.replace("{assistant}", assistant)
            : !prev?.active && next.active
              ? t.takeoverAnnounceStarted.replace("{assistant}", assistant).replace("{minutes}", String(next.duration_minutes))
              : undefined;
          set((s) => ({
            ...patchTakeover(s, evPlace, next),
            ...(notice && s.activePlace === evPlace ? { takeoverAnnouncement: { place: evPlace, text: notice } } : {}),
          }));
        }
        const isTurnStart = evType === "turn.started" || evType === "turn_started" || evType === "chat.started";
        const isTurnDone = evType === "turn.completed" || evType === "chat.completed";
        // A message; the turn may still go on after it.
        const isReply = evType === "reply";
        if (isTurnStart || isReply) lastReplyText.set(evPlace, isReply && typeof ev.text === "string" ? ev.text.trim() : "");
        const isPromise = evType.includes("promise") || evType.includes("schedule") || evType.includes("reminder");
        if (isTurnStart) {
          const isChannel = chatAt(get(), evPlace)?.kind === "channel";
          const lastFinished = recentlyFinishedStreamAt.get(evPlace) ?? 0;
          if (isChannel || Date.now() - lastFinished > 2000) {
            set((s) => ({ processingPlaces: { ...s.processingPlaces, [evPlace]: true } }));
            if (get().activePlace === evPlace && (isChannel || !selectIsPlaceStreaming(get(), evPlace)) && typeof api.getActiveTurns === "function") {
              void api.getActiveTurns().then((turns) => {
                const running = turns.find((t) => isActiveTurn(t) && t.place === evPlace &&
                  (typeof ev.turn_id !== "string" || t.turn_id === ev.turn_id));
                if (running && get().activePlace === evPlace && (isChannel || !selectIsPlaceStreaming(get(), evPlace))) {
                  void reattachActiveTurn(running, set, get);
                }
              }).catch(() => undefined);
            }
          }
        } else if (isTurnDone || isReply || isPromise) {
          const nowMs = Date.now();
          set((s) => {
            const nextProc = { ...s.processingPlaces };
            if (isTurnDone && !openTurnIdsByPlace.has(evPlace)) delete nextProc[evPlace];
            return {
              processingPlaces: nextProc,
              ...(isPromise && s.activePlace !== evPlace
                ? { promiseAlertsByPlace: { ...s.promiseAlertsByPlace, [evPlace]: true } }
                : s.activePlace !== evPlace && (isReply || ev.ok === false)
                  ? { unreadPlaces: { ...s.unreadPlaces, [evPlace]: (s.unreadPlaces[evPlace] ?? 0) + 1 } }
                  : {}),
            };
          });
          void get().loadConversations();
          const lastFinished = recentlyFinishedStreamAt.get(evPlace) ?? 0;
          if (get().activePlace === evPlace && !selectIsPlaceStreaming(get(), evPlace) && nowMs - lastFinished > 2000) {
            void api.listMessages(evPlace).then((page) => {
              if (!selectIsPlaceStreaming(get(), evPlace)) {
                set((s) => patchLastPage(s, evPlace, page));
              }
            }).catch(() => undefined);
          }
          if (isPromise && typeof ev.text === "string" && ev.text.trim()) {
            get().toast("info", ev.text.slice(0, 120));
          }
          const hidden = typeof document !== "undefined" && Boolean(document.hidden);
          const chat = chatAt(get(), evPlace);
          const evTs = typeof ev.updated_at_ms === "number" ? ev.updated_at_ms : Math.floor(nowMs / 1000);
          if (isPromise && (hidden || get().activePlace !== evPlace)) {
            void maybeNotifyBrowser({
              kind: "scheduled",
              title: chat?.title || productName(),
              body: (typeof ev.text === "string" && ev.text.trim()) || DICTS[get().resolvedLocale].promiseUpdate,
              place: evPlace,
              soulId: chat?.main,
              tag: `mono-promise-${evPlace}`,
              dedupKey: `${evPlace}:promise:${evTs}`,
              get,
            });
          } else if (isTurnDone && hidden && (chat?.kind !== "app" || lastReplyText.get(evPlace))) {
            void maybeNotifyBrowser({
              kind: "done",
              title: chat?.title || productName(),
              body: lastReplyText.get(evPlace) || DICTS[get().resolvedLocale].notifyDone,
              place: evPlace,
              soulId: chat?.main,
              tag: `mono-done-${evPlace}`,
              dedupKey: `${evPlace}:done:${evTs}`,
              get,
            });
          }
        }
      }
    }, (lost) => {
      set({ connectionLost: lost });
      if (lost) return;
      const { activePlace, messages } = get();
      const last = messages.at(-1);
      if (heardBefore) catchUp();
      // An answer that ended after the chat was read, but before this page could hear it.
      else if (activePlace && (!last || last.role === "user" || last.pending)) rereadMessages(activePlace, set, get);
      heardBefore = true;
    });
    stopListening = () => { stopSleep(); stopEvents(); };
  },

  loadConversations: async () => {
    try {
      const conversations = await api.listConversations();
      const open = get().activePlace;
      get().conversations.filter((c) => !conversations.some((x) => x.place === c.place)).forEach((c) => { leaveAnswer(c.place); });
      const isGone = get().conversations.some((c) => c.place === open) && !conversations.some((c) => c.place === open);
      // An app that was just connected brings its name and logo along; both were unknown before.
      const known = new Set(get().conversations.map((c) => c.plugin));
      if (conversations.some((c) => c.plugin && !known.has(c.plugin) && !get().plugins.find((p) => p.id === c.plugin)?.icon_svg)) void get().loadPlugins();
      set((s) => {
        const nextTakeovers = { ...s.takeoverByPlace };
        for (const c of conversations) {
          if (c.takeover) nextTakeovers[c.place] = c.takeover;
        }
        return {
          conversations,
          takeoverByPlace: nextTakeovers,
          unreadPlaces: Object.fromEntries(conversations.flatMap((c) => (c.place !== s.activePlace && c.unread_count > 0 ? [[c.place, c.unread_count]] : []))),
        };
      });
      // The open chat was deleted elsewhere: on another page, or by an assistant.
      if (isGone) {
        if (isPhoneViewport()) get().closeChat();
        else {
          const next = homeChat(conversations, get().souls);
          if (next) await get().selectSession(next.place, true);
        }
      }
    } catch (e) {
      if (get().conversations.length === 0) set({ error: e instanceof Error ? e.message : DICTS[get().resolvedLocale].errorGeneric });
    }
  },

  loadAssistants: async () => {
    try {
      const [souls] = await Promise.all([api.listSouls(), get().loadConversations()]);
      set({ souls });
      const { activePlace, conversations } = get();
      const chat = conversations.find((c) => c.place === activePlace)
        ?? (isPhoneViewport() ? undefined : homeChat(conversations, souls));
      if (chat) await get().selectSession(chat.place, true);
      else if (activePlace && isPhoneViewport()) set({ activePlace: null });
    } catch (e) {
      set({ error: e instanceof Error ? e.message : DICTS[get().resolvedLocale].errorGeneric });
    }
  },

  loadOlder: (place) => {
    const running = loadingOlder.get(place);
    if (running) return running;
    const before = get().olderByPlace[place];
    if (!before) return Promise.resolve(false);
    const load = api.listMessages(place, before).then((page) => {
      if (get().olderByPlace[place] !== before) return true;
      set((s) => ({ ...patchPlaceMessagesState(s, place, (here) => putBefore(page.messages, here)), olderByPlace: withOlder(s, place, page.older) }));
      return true;
    }).catch(() => false).finally(() => loadingOlder.delete(place));
    loadingOlder.set(place, load);
    return load;
  },

  selectSession: async (place, keepPage) => {
    if (!keepPage) set({ scheduledPage: null, ...CLOSE_PAGES });
    const state = get();
    // The main assistant of a channel stands for it where one is needed: its model, its plugins.
    const soulId = chatAt(state, place)?.main ?? state.activeSoulId;
    const alreadyLoaded = state.messages.length > 0 || state.loadedSessionPlace === place;
    if (
      state.activePlace === place &&
      state.activeSoulId === soulId &&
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
    if (state.activePlace && state.activePlace !== place) {
      const prevMsgs = messagesForPlace(state, state.activePlace);
      const prevAssistant = [...prevMsgs].reverse().find((m) => m.role === "assistant");
      if (prevAssistant) placeAssistantCache.set(state.activePlace, prevAssistant);
    }
    persistActivePlace(place);
    set((s) => {
      const nextUnread = { ...s.unreadPlaces };
      delete nextUnread[place];
      const nextPromises = { ...s.promiseAlertsByPlace };
      delete nextPromises[place];
      const cachedPlaceMsgs = s.messagesByPlace[place] ?? [];
      return {
        activePlace: place,
        activeSoulId: soulId,
        aim: null,
        replyTo: null,
        loadingSessionPlace: place,
        loadedSessionPlace: s.loadedSessionPlace === place ? s.loadedSessionPlace : null,
        messages: cachedPlaceMsgs,
        error: null,
        isStreaming: selectIsPlaceStreaming(s, place),
        unreadPlaces: nextUnread,
        promiseAlertsByPlace: nextPromises,
        ...(s.activePlace === place ? {} : closePreview(s)),
      };
    });
    void get().loadContexts();
    if (chatAt(get(), place)?.kind === "app") void get().loadTakeover(place);
    try {
      const page = await api.listMessages(place);
      const hydrated = page.messages;
      // A stream still running for THIS place keeps its live bubble (#7):
      // server history wins, the live pending turn for `place` re-attaches once.
      const livePlaceMsgs = messagesForPlace(get(), place);
      const livePendingIdx = [...livePlaceMsgs].reverse().findIndex((m) => m.role === "assistant" && m.pending);
      const livePending = livePendingIdx >= 0 ? livePlaceMsgs[livePlaceMsgs.length - 1 - livePendingIdx] : placeAssistantCache.get(place);
      const livePrecedingUser = livePendingIdx >= 0
        ? livePlaceMsgs[livePlaceMsgs.length - 2 - livePendingIdx]
        : undefined;
      const liveMatch = livePending?.turn_id ? hydrated.find((m) => m.role === "assistant" && m.turn_id === livePending.turn_id) : undefined;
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
        ...patchLastPage(s, place, page, finalMessages),
        ...(s.activePlace === place
          ? {
              loadingSessionPlace: null,
              loadedSessionPlace: place,
              isStreaming: selectIsPlaceStreaming(s, place),
            }
          : {}),
      }));
      if (get().activePlace === place) {
        if ((get().processingPlaces[place] || restingPlaces.has(place)) && !selectIsPlaceStreaming(get(), place) && typeof api.getActiveTurns === "function") {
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
      set((s) => ({ souls: [...s.souls, soul] }));
      await get().loadConversations();
      return { soul };
    } catch (e) {
      const t = DICTS[get().resolvedLocale];
      const code = e && typeof e === "object" && "code" in e ? String((e as { code?: unknown }).code ?? "") : "";
      const raw = e instanceof Error ? e.message : "";
      const error =
        code === "MAX_SOULS_REACHED" || raw.includes("MAX_SOULS_REACHED") || raw.toLowerCase().includes("maximum of 8 assistants")
          ? t.errMaxSoulsReached
          : code === "SOUL_CREATE_RATE_LIMITED" || raw.includes("SOUL_CREATE_RATE_LIMITED") || raw.toLowerCase().includes("rate limit")
            ? t.errSoulCreateRateLimited
            : raw || t.errorGeneric;
      return { soul: null, error };
    }
  },

  updateSoul: async (id, body) => {
    try {
      const updated = await api.updateSoul(id, body);
      set((s) => ({ souls: s.souls.map((x) => (x.id === id ? { ...x, ...updated } : x)) }));
      return true;
    } catch (e) {
      get().toast("err", e instanceof Error ? e.message : "Update failed");
      return false;
    }
  },

  deleteSoul: async (id) => {
    const soul = get().souls.find((s) => s.id === id);
    if (!soul || soul.is_default) return; // default soul is undeletable
    try {
      await api.deleteSoul(id);
      set((s) => ({ souls: s.souls.filter((x) => x.id !== id) }));
      await get().loadAssistants();
    } catch (e) {
      get().toast("err", e instanceof Error ? e.message : "Delete failed");
    }
  },

  patchMessage: (id, patch) => set((s) => {
    const place = placeOfMessage(s, id);
    return place ? patchPlaceMessagesState(s, place, (msgs) => msgs.map((m) => (m.id === id ? { ...m, ...patch } : m))) : {};
  }),
  renameSession: async (place, title) => {
    try {
      await (chatAt(get(), place)?.kind === "channel" ? api.updateChannel(channelId(place), { title }) : api.renameSession(place, title));
      set((s) => patchChat(s, place, { title }));
    } catch (e) { get().toast("err", e instanceof Error ? e.message : DICTS[get().resolvedLocale].errorGeneric); }
  },
  saveChannel: async (place, body) => {
    try {
      const saved = place ? await api.updateChannel(channelId(place), body) : await api.createChannel(body);
      await get().loadConversations();
      if (!place) await get().selectSession(saved.place);
      return true;
    } catch (e) {
      get().toast("err", e instanceof Error ? e.message : DICTS[get().resolvedLocale].errorGeneric);
      return false;
    }
  },
  channelFrom: async (place, messageId) => {
    try {
      const made = await api.channelFromMessage(place, messageId);
      await get().loadConversations();
      await get().selectSession(made.place);
    } catch (e) { get().toast("err", e instanceof Error ? e.message : DICTS[get().resolvedLocale].errorGeneric); }
  },

  forkSession: async (place, options) => {
    try {
      const forked = await api.forkSession(place, options);
      await get().loadConversations();
      await get().selectSession(forked.place);
    } catch (e) { get().toast("err", e instanceof Error ? e.message : DICTS[get().resolvedLocale].errorGeneric); }
  },

  deleteSession: async (place, options) => {
    try {
      await (chatAt(get(), place)?.kind === "channel" ? api.deleteChannel(channelId(place), options) : api.deleteSession(place, options));
      const wasOpen = get().activePlace === place;
      leaveAnswer(place);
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
        const nextTakeovers = { ...s.takeoverByPlace };
        delete nextTakeovers[place];
        const nextTakeoverPending = { ...s.takeoverPendingByPlace };
        delete nextTakeoverPending[place];
        placeAssistantCache.delete(place);
        const drafts = { ...s.drafts };
        delete drafts[place];
        persistDrafts(drafts);
        const nextPlace = s.activePlace === place ? null : s.activePlace;
        return {
          conversations: s.conversations.filter((x) => x.place !== place),
          activePlace: nextPlace,
          loadingSessionPlace: s.loadingSessionPlace === place ? null : s.loadingSessionPlace,
          loadedSessionPlace: s.activePlace === place ? null : s.loadedSessionPlace,
          messagesByPlace: nextByPlace,
          takeoverByPlace: nextTakeovers,
          takeoverPendingByPlace: nextTakeoverPending,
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
      if (wasOpen) await get().loadAssistants();
    } catch (e) { get().toast("err", e instanceof Error ? e.message : DICTS[get().resolvedLocale].errorGeneric); }
  },

  addPendingFiles: (files) => {
    const t = DICTS[get().resolvedLocale];
    const items = files.map((file): PendingAttachment => {
      const tooLarge = file.size > MAX_ATTACHMENT_BYTES;
      return {
        id: `file-${++pendingCount}`,
        place: get().activePlace,
        file,
        previewUrl: !tooLarge && file.type.startsWith("image/") ? URL.createObjectURL(file) : undefined,
        ...(tooLarge ? { error: t.fileTooLarge } : {}),
      };
    });
    set((s) => ({ pendingAttachments: [...s.pendingAttachments, ...items] }));
    for (const item of items) get().retryPending(item.id);
  },
  retryPending: (id) => {
    const change = (now: Partial<PendingAttachment>) => set((s) => ({ pendingAttachments: s.pendingAttachments.map((x) => (x.id === id ? { ...x, ...now } : x)) }));
    const failed = (error: string) => { change({ error, uploading: false }); get().toast("err", error); };
    const item = get().pendingAttachments.find((x) => x.id === id);
    if (!item || item.uploading) return;
    if (item.file.size > MAX_ATTACHMENT_BYTES) { failed(DICTS[get().resolvedLocale].fileTooLarge); return; }
    change({ error: undefined, uploading: true });
    void api.uploadAttachment(item.file).then(
      (info) => change({ handle: info.handle, attachment: info, uploading: false }),
      () => failed(DICTS[get().resolvedLocale].uploadFailed),
    );
  },
  removePending: (id) =>
    set((s) => withoutPending(s, s.pendingAttachments.filter((x) => x.id === id))),

  setDraft: (text) => set((s) => {
    const place = s.activePlace ?? "";
    const drafts = { ...s.drafts, [place]: text };
    if (!text) delete drafts[place];
    persistDrafts(drafts);
    return { drafts };
  }),
  submit: async (text) => {
    const trimmed = text.trim();
    const { activePlace: place, approvals, aim, replyTo } = get();
    const pending = pendingHere(get());
    if (!trimmed || !uploadsReady(pending)) return;
    get().setDraft("");
    const [request] = requestsOf(approvals, place);
    if (request) {
      await get().resolveApproval(request.id, "denied", trimmed);
    } else if (place && (abortControllersByPlace.has(place) || selectIsPlaceStreaming(get(), place))) {
      set((s) => ({ ...withoutPending(s, pending), aim: null, replyTo: null }));
      await sendToOpenTurn(place, trimmed, pending.flatMap((p) => p.attachment ?? []), aim, replyTo, set, get);
    } else {
      await get().sendMessage(trimmed);
    }
  },
  sendMessage: async (text, opts) => {
    const trimmed = text.trim();
    if (!trimmed) return;
    // Attachments upload on add; never send while one is still uploading,
    // failed, or missing its handle (chips stay visible for retry/removal).
    const pending = opts?.place ? [] : pendingHere(get());
    if (!uploadsReady(pending)) {
      if (pending.some((p) => p.error)) {
        get().toast("err", DICTS[get().resolvedLocale].uploadFailed);
      }
      return;
    }
    const place = opts?.place ?? get().activePlace;
    if (!place) return;
    // Per-session gate (#7): only this place's own stream blocks sending.
    if (selectIsPlaceStreaming(get(), place)) return;
    const uploadedFromPending = pending.flatMap((p) => (p.attachment ? [p.attachment] : []));
    const reattached = (opts?.attachments ?? []).filter((a) => !uploadedFromPending.some((u) => u.handle === a.handle));
    const uploaded = [...reattached, ...uploadedFromPending];
    const to = opts?.place ? null : get().aim;
    const replyTo = opts?.place ? null : get().replyTo;
    if (!opts?.place) set((s) => ({ ...withoutPending(s, pending), aim: null, replyTo: null }));
    const userId = nextMsgId("user");
    const assistantId = nextMsgId("assistant");
    const chat = chatAt(get(), place);
    const choosingInChannel = !opts?.place && chat?.kind === "channel" && chat.director !== "off";
    const userMsg: UiMessage = {
      id: userId,
      role: "user",
      text: trimmed,
      sent_at: Date.now(),
      attachments: uploaded.length ? uploaded : undefined,
      ...(replyTo ? { reply_to: replyTo } : {}),
      ...(choosingInChannel ? { route: null } : {}),
    };
    const assistantMsg: UiMessage = { id: assistantId, role: "assistant", text: "", pending: true, started_at: new Date().toISOString() };
    if (choosingInChannel) {
      placeAssistantCache.delete(place);
    } else {
      placeAssistantCache.set(place, assistantMsg);
    }
    set((s) => ({
      ...patchPlaceMessagesState(s, place, (msgs) => (choosingInChannel ? [...msgs, userMsg] : [...msgs, userMsg, assistantMsg])),
      streamingByPlace: { ...s.streamingByPlace, [place]: true },
      ...(s.activePlace === place ? { isStreaming: true, loadingSessionPlace: null, error: null } : {}),
      processingPlaces: { ...s.processingPlaces, [place]: true },
    }));

    const turnBody = {
      text: trimmed,
      attachments: uploaded.map((a) => a.handle),
      ...(to ? { to } : {}),
      ...(replyTo ? { reply_to: replyTo.id } : {}),
      ...nextTurnModel(get()),
    };
    const turnResult = await streamAssistantTurn(place, assistantId, turnBody, set, get, userId);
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
      await streamAssistantTurn(place, assistantId, { ...turnBody, ...replaces }, set, get, userId);
    }
  },

  loadTakeover: async (place) => {
    if (!place || typeof api.getTakeover !== "function") return;
    try {
      const prev = takeoverAt(get(), place);
      const next = await api.getTakeover(place);
      const t = DICTS[get().resolvedLocale];
      const assistant = assistantNameFor(get(), place);
      set((s) => ({
        ...patchTakeover(s, place, next),
        ...(prev?.active && !next.active && s.activePlace === place
          ? { takeoverAnnouncement: { place, text: t.takeoverAnnounceExpired.replace("{assistant}", assistant) } }
          : {}),
      }));
    } catch { /* non-app or offline: keep current state */ }
  },

  takeoverChat: async (place, durationMinutes) => {
    if (!place || get().takeoverPendingByPlace[place]) return false;
    set((s) => ({ takeoverPendingByPlace: { ...s.takeoverPendingByPlace, [place]: true } }));
    try {
      const next = await api.takeoverChat(place, durationMinutes);
      const t = DICTS[get().resolvedLocale];
      const assistant = assistantNameFor(get(), place);
      set((s) => ({
        ...patchTakeover(s, place, next),
        takeoverAnnouncement: {
          place,
          text: t.takeoverAnnounceStarted
            .replace("{assistant}", assistant)
            .replace("{minutes}", String(next.duration_minutes)),
        },
      }));
      return true;
    } catch (e) {
      const t = DICTS[get().resolvedLocale];
      const msg = e instanceof ApiRequestError && e.message ? e.message : t.takeoverActionFailed;
      get().toast("err", msg);
      return false;
    } finally {
      set((s) => {
        const nextPending = { ...s.takeoverPendingByPlace };
        delete nextPending[place];
        return { takeoverPendingByPlace: nextPending };
      });
    }
  },

  returnToAssistant: async (place) => {
    if (!place || get().takeoverPendingByPlace[place]) return false;
    set((s) => ({ takeoverPendingByPlace: { ...s.takeoverPendingByPlace, [place]: true } }));
    try {
      const next = await api.returnToAssistant(place);
      const t = DICTS[get().resolvedLocale];
      const assistant = assistantNameFor(get(), place);
      set((s) => ({
        ...patchTakeover(s, place, next),
        takeoverAnnouncement: { place, text: t.takeoverAnnounceReturned.replace("{assistant}", assistant) },
      }));
      return true;
    } catch (e) {
      const t = DICTS[get().resolvedLocale];
      const msg = e instanceof ApiRequestError && e.message ? e.message : t.takeoverActionFailed;
      get().toast("err", msg);
      return false;
    } finally {
      set((s) => {
        const nextPending = { ...s.takeoverPendingByPlace };
        delete nextPending[place];
        return { takeoverPendingByPlace: nextPending };
      });
    }
  },

  sendOwnerReply: async (text, place) => {
    const targetPlace = place ?? get().activePlace;
    const trimmed = text.trim();
    if (!targetPlace || !trimmed || get().takeoverPendingByPlace[targetPlace]) return false;
    const previousDraft = get().drafts[targetPlace] ?? "";
    set((s) => {
      const drafts = { ...s.drafts };
      delete drafts[targetPlace];
      persistDrafts(drafts);
      return { drafts, takeoverPendingByPlace: { ...s.takeoverPendingByPlace, [targetPlace]: true } };
    });
    try {
      const res = await api.sendOwnerReply(targetPlace, trimmed);
      const sentMsg: UiMessage = {
        id: res.message_id,
        role: "user",
        text: res.text,
        created_at: new Date(res.timestamp_ms).toISOString(),
        sent_at: res.timestamp_ms,
        app: { type: "text" },
      };
      set((s) => {
        const nextProc = { ...s.processingPlaces };
        delete nextProc[targetPlace];
        const nextByPlace = patchPlaceMessagesState(s, targetPlace, (msgs) =>
          msgs.some((m) => m.id === sentMsg.id) ? msgs : [...msgs, sentMsg],
        );
        return {
          ...nextByPlace,
          ...patchTakeover(s, targetPlace, res.takeover),
          conversations: s.conversations.map((c) =>
            c.place === targetPlace
              ? { ...c, takeover: res.takeover, last_message: { text: res.text, from: "person", timestamp_ms: res.timestamp_ms } }
              : c,
          ),
          processingPlaces: nextProc,
        };
      });
      return true;
    } catch (e) {
      if (!get().drafts[targetPlace]) {
        set((s) => {
          const drafts = { ...s.drafts, [targetPlace]: previousDraft || trimmed };
          persistDrafts(drafts);
          return { drafts };
        });
      }
      const t = DICTS[get().resolvedLocale];
      const code = e instanceof ApiRequestError ? e.code : undefined;
      const errText =
        code === "app_not_connected" || code === "send_failed"
          ? t.takeoverSendFailed
          : e instanceof ApiRequestError && e.message
            ? e.message
            : t.takeoverSendFailed;
      get().toast("err", errText);
      return false;
    } finally {
      set((s) => {
        const nextPending = { ...s.takeoverPendingByPlace };
        delete nextPending[targetPlace];
        return { takeoverPendingByPlace: nextPending };
      });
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
        cancelledPlaces.add(place);
        controller.abort();
      }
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

  regenerate: async (targetMessageId) => {
    const place = get().activePlace;
    if (!place || selectIsPlaceStreaming(get(), place)) return;
    const msgs = messagesForPlace(get(), place);
    const chat = chatAt(get(), place);
    const targetIdx = targetMessageId
      ? msgs.findIndex((m) => m.id === targetMessageId && m.role === "assistant")
      : -1;
    const lastAssistantIdx = targetIdx >= 0
      ? targetIdx
      : msgs.findLastIndex((m) => m.role === "assistant");
    const failedMsg = lastAssistantIdx >= 0 ? msgs[lastAssistantIdx] : undefined;
    const quotedUser = failedMsg?.reply_to
      ? msgs.find((m) => m.role === "user" && m.id === failedMsg.reply_to?.id)
      : undefined;
    const userBefore = lastAssistantIdx >= 0
      ? msgs.slice(0, lastAssistantIdx).findLast((m) => m.role === "user")
      : undefined;
    const lastUser = quotedUser ?? (targetIdx >= 0 ? userBefore : undefined) ?? msgs.findLast((m) => m.role === "user");
    if (!lastUser) return;
    const replacesTurn = failedMsg?.turn_id ?? msgs.slice(msgs.indexOf(lastUser)).find((m) => m.turn_id)?.turn_id;
    const retrySoulId = chat?.kind === "channel" && failedMsg?.soul_id ? failedMsg.soul_id : undefined;
    set((s) =>
      patchPlaceMessagesState(s, place, (placeMsgs) => {
        const pos = failedMsg
          ? placeMsgs.findIndex((m) => m.id === failedMsg.id)
          : placeMsgs.findLastIndex((m) => m.role === "assistant");
        if (pos < 0) return placeMsgs;
        return placeMsgs.filter((_, i) => i !== pos);
      }),
    );
    await api.cancelChat(place).catch(() => undefined);
    const assistantId = nextMsgId("assistant");
    const regenMsg: UiMessage = {
      id: assistantId,
      role: "assistant",
      ...(retrySoulId ? { soul_id: retrySoulId } : {}),
      text: "",
      pending: true,
      started_at: new Date().toISOString(),
    };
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
      ...(retrySoulId ? { to: [retrySoulId] } : {}),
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
      return null;
    } catch (e) {
      const t = DICTS[get().resolvedLocale];
      const message = e instanceof Error ? e.message : "";
      const isSecret = get().messages.some((m) =>
        m.id === messageId && m.parts?.some((p) => p.kind === "question" && p.question.id === questionId && p.question.secret),
      );
      if (message.includes("secret_request_ended")) return t.questionSecretEnded;
      if (isSecret || message.toLowerCase().includes("unsupported secret")) return t.questionSecretSaveFailed;
      return t.questionSaveFailed;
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
  welcome: async () => {
    const { activePlace: place, resolvedLocale } = get();
    if (!place) return;
    try {
      const { welcomed } = await api.welcome(place, resolvedLocale, Intl.DateTimeFormat().resolvedOptions().timeZone);
      if (!welcomed) return;
      rereadMessages(place, set, get);
      void get().loadConversations();
    } catch { /* the empty chat says hello */ }
  },
  loadSchedules: async () => {
    try {
      set({ schedules: await api.listSchedules() });
    } catch { /* the list on screen stays */ }
  },
  openScheduled: (scheduledPage) => set({ scheduledPage, ...(scheduledPage ? { panel: null, settingsOpen: false, settingsMenu: false } : {}) }),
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
    // The catalog comes from the internet; what is installed is known without it.
    await Promise.all([
      api.listPlugins(soulId).then((plugins) => set({ plugins })).catch(() => {}),
      api.listMarketplace().then((marketplace) => set({ marketplace })).catch(() => {}),
    ]);
  },
  setSettings: (open, section, item) =>
    set((s) => ({
      settingsOpen: open,
      settingsMenu: false,
      settingsSection: section ?? s.settingsSection,
      settingsItem: section ? item ?? null : s.settingsItem,
      ...(open ? { scheduledPage: null } : {}),
    })),
  openSettingsMenu: () =>
    set({ settingsOpen: true, settingsMenu: true, settingsItem: null, scheduledPage: null, panel: null, pluginPreview: null, changes: null }),
  setNotification: (kind, on) => {
    const notifications = { ...get().notifications, [kind]: on };
    try { localStorage.setItem(NOTIFICATIONS_KEY, JSON.stringify(notifications)); } catch { /* noop */ }
    set({ notifications });
  },
  setShareTarget: (shareTarget) => set({ shareTarget }),
  togglePin: (place) =>
    set((s) => {
      const pinnedPlaces = s.pinnedPlaces.includes(place) ? s.pinnedPlaces.filter((p) => p !== place) : [place, ...s.pinnedPlaces];
      persistPinnedPlaces(pinnedPlaces);
      return { pinnedPlaces };
    }),
  setAim: (aim) => set({ aim }),
  setReplyTo: (replyTo) => set({ replyTo }),
  setQuickSearchOpen: (quickSearchOpen) => set({ quickSearchOpen }),
  setChannelForm: (channelForm) => set({ channelForm }),
  setAssistantForm: (assistantForm) => set({ assistantForm }),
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
