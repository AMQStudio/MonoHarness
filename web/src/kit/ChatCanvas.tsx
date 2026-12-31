import { AssistantRuntimeProvider, ThreadPrimitive, fromThreadMessageLike, useAuiState, useExternalStoreRuntime } from "@assistant-ui/react";
import { AlarmClock, ArrowDown, ListChecks, MessageCircleQuestion, NotebookPen } from "lucide-react";
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type RefObject } from "react";
import { bucketForHour, greetingForDate } from "../lib/greetings";
import { cn, focusRing, isArtifactPresentation, mediaFilePath } from "../lib/utils";
import { withoutSilentRuns } from "../lib/silentRuns";
import { PROFILE_TAB, selectIsPlaceStreaming, useStore } from "../store";
import type { AttachmentInfo, UiMessage } from "../api/types";
import { BotAvatar } from "./BotAvatar";
import { BrandSymbol } from "./Brand";
import { chatName, isOnlyRead, standings } from "../lib/chats";
import { tint } from "../lib/look";
import { sentenceText, statusOf } from "../lib/steps";
import { isVisibleSpeech } from "../lib/turnParts";
import { ChatFace } from "./ChatRow";
import { ChatHeader } from "./ChatHeader";
import { Scheduled } from "./Scheduled";
import { SidePanel } from "./SidePanel";
import { reducedMotion } from "../lib/motion";
import { PHONE, WIDE, useMedia } from "../lib/useMedia";
import { Skeleton } from "./ui/skeleton";
import { ShareChatModal, type ShareRequest, type ShareResult } from "./ShareChatModal";
import { useStay } from "./ui/stay";
import { useFocusReturn } from "./ui/useFocusReturn";
import { useChatBackSwipe } from "./ui/useSwipe";
import { useT } from "./useT";
import { isHtmlMedia } from "./AssistantMedia";
import { Composer, type ComposerPopover } from "./Composer";
import { type Actions, ActionsCtx, MessageItem } from "./MessageItem";

export type { ShareRequest, ShareResult };

function classifyChatDrag(dt: DataTransfer | null | undefined): "files" | null {
  if (!dt) return null;
  const types = Array.from(dt.types ?? []);
  if (types.includes("Files") || (dt.files?.length ?? 0) > 0) return "files";
  return null;
}

function toThreadParts(m: UiMessage) {
  if (m.parts) {
    const parts = m.parts.flatMap((part) => isVisibleSpeech(part) ? [{ type: "text", text: part.text }] : []);
    if (m.pending && m.preview_text) parts.push({ type: "text", text: m.preview_text });
    return parts;
  }
  // History rows without a turn (plain events) are text only.
  return [{ type: "text", text: m.text }];
}

/** First things to ask, for somebody who does not know yet what an assistant can do. */
const MAIN_PLACE = "web:soul";

function EmptyStarterPrompts() {
  const t = useT();
  const setDraft = useStore((s) => s.setDraft);
  const starters = [[ListChecks, t.starterPlan], [AlarmClock, t.starterSchedule], [NotebookPen, t.starterNote], [MessageCircleQuestion, t.starterHelp]] as const;
  return (
    <div role="group" className="mono-rise mt-7 grid w-full grid-cols-1 gap-2 @min-[460px]:grid-cols-2" data-testid="empty-starter-prompts" aria-label={t.starterUsePrompt}>
      {starters.map(([Icon, prompt]) => (
        <button
          key={prompt}
          type="button"
          onClick={() => {
            setDraft(prompt);
            document.getElementById("message")?.focus();
          }}
          className={cn(focusRing, "flex items-start gap-3 rounded-2xl bg-surface2 px-4 py-3.5 text-left text-sm text-fg2 transition-colors hover:bg-hover hover:text-fg")}
        >
          <Icon className="mt-0.5 size-4 shrink-0 text-mutedfg" aria-hidden="true" />
          <span className="min-w-0 text-pretty">{prompt}</span>
        </button>
      ))}
    </div>
  );
}

function JumpToBottom({ shown: wanted, onClick }: { shown: boolean; onClick: () => void }) {
  const t = useT();
  const ref = useRef<HTMLDivElement | null>(null);
  const { shown, leaving } = useStay(wanted, ref);
  return shown ? (
    <div ref={ref} inert={leaving} data-leaving={leaving} className="mono-rise pointer-events-none absolute inset-x-0 bottom-full z-10 mb-2.5 flex justify-center">
      <button type="button" aria-label={t.jumpToBottom} onClick={onClick} className="mono-glass pointer-events-auto flex min-h-10 items-center gap-1.5 rounded-full px-4 py-2 text-xs font-medium text-fg hover:text-fg max-md:min-h-11">
        <ArrowDown className="size-3.5" aria-hidden="true" /> {t.jumpToBottom}
      </button>
    </div>
  ) : null;
}

/** Above the oldest message that is here: reads the page before it when a person comes near. */
function OlderMessages({ viewport }: { viewport: RefObject<HTMLDivElement | null> }) {
  const t = useT();
  const place = useStore((s) => s.activePlace);
  const older = useStore((s) => (place ? s.olderByPlace[place] : undefined));
  const first = useAuiState((s) => s.thread.messages[0]?.id);
  const loadOlder = useStore((s) => s.loadOlder);
  const mark = useRef<HTMLDivElement | null>(null);
  const shown = useRef(first);

  // What was read stays where it is while older messages come in above it: measured before they are there, and after.
  const topOf = (id?: string) => id && viewport.current?.querySelector(`[data-message-id="${CSS.escape(id)}"]`)?.getBoundingClientRect().top;
  const top = shown.current === first ? undefined : topOf(shown.current);
  useLayoutEffect(() => {
    const now = top === undefined ? undefined : topOf(shown.current);
    if (viewport.current && typeof now === "number" && typeof top === "number") viewport.current.scrollTop += now - top;
    shown.current = first;
  });

  useEffect(() => {
    const el = mark.current;
    if (!el || !place || !older || typeof IntersectionObserver === "undefined") return;
    const near = new IntersectionObserver((seen) => { if (seen.some((x) => x.isIntersecting)) void loadOlder(place); }, { root: viewport.current, rootMargin: "800px 0px 0px" });
    near.observe(el);
    return () => near.disconnect();
  }, [older, place, loadOlder, viewport]);

  return older ? (
    <div ref={mark} data-testid="older-messages" role="status" aria-label={t.loadingChats} className="space-y-2 px-4 py-3">
      <Skeleton className="h-4 w-3/4 rounded-md" />
      <Skeleton className="h-4 w-1/2 rounded-md" />
    </div>
  ) : null;
}

/** This close to the end (px) counts as being there. */
const NEAR = 140;

/** The open chat, or the page that takes its place. */
export function Chat(props: { onShare?: (req: ShareRequest) => Promise<ShareResult> } = {}) {
  const scheduled = useStore((s) => s.scheduledPage !== null);
  const settingsOpen = useStore((s) => s.settingsOpen);
  const activePlace = useStore((s) => s.activePlace);
  const loadingSessionPlace = useStore((s) => s.loadingSessionPlace);
  const phone = useMedia(PHONE);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const chatOpen = !phone || (Boolean(activePlace) && !scheduled && !settingsOpen);
  const stay = useStay(phone ? chatOpen : true, stageRef);
  const lastPlace = useRef(activePlace);
  if (activePlace) lastPlace.current = activePlace;
  const displayPlace = activePlace ?? (phone ? lastPlace.current : null);
  const waitingFirstLoad = phone && chatOpen && Boolean(loadingSessionPlace && loadingSessionPlace === activePlace);
  const enteredRef = useRef(false);

  useChatBackSwipe(stageRef, phone && chatOpen, () => useStore.getState().closeChat());
  useFocusReturn(phone && chatOpen, stageRef);

  // Hold the phone slide-in until initial fetch finishes (capped at 250ms) and two frames paint,
  // toggling all three layers together with no extra React render.
  useLayoutEffect(() => {
    const stageEl = stageRef.current;
    if (!phone || !chatOpen) {
      enteredRef.current = false;
      return;
    }
    if (!stageEl || stay.still || reducedMotion() || enteredRef.current) return;
    const listEl = document.querySelector<HTMLElement>("[data-phone-list]");
    const scrimEl = document.querySelector<HTMLElement>("[data-phone-scrim]");
    stageEl.dataset.entering = "";
    if (listEl) listEl.dataset.entering = "";
    if (scrimEl) scrimEl.dataset.entering = "";
    return () => {
      delete stageEl.dataset.entering;
      if (listEl) delete listEl.dataset.entering;
      if (scrimEl) delete scrimEl.dataset.entering;
    };
  }, [phone, chatOpen, stay.still]);
  useEffect(() => {
    const stageEl = stageRef.current;
    if (!phone || !chatOpen || !stageEl || stay.still || reducedMotion() || enteredRef.current) return;
    const start = () => {
      if (enteredRef.current) return;
      enteredRef.current = true;
      const listEl = document.querySelector<HTMLElement>("[data-phone-list]");
      const scrimEl = document.querySelector<HTMLElement>("[data-phone-scrim]");
      delete stageEl.dataset.entering;
      if (listEl) delete listEl.dataset.entering;
      if (scrimEl) delete scrimEl.dataset.entering;
    };
    let inner = 0;
    let outer = 0;
    const raf = () => {
      outer = requestAnimationFrame(() => { inner = requestAnimationFrame(start); });
    };
    if (!waitingFirstLoad) {
      raf();
      return () => { cancelAnimationFrame(outer); cancelAnimationFrame(inner); };
    }
    const timer = window.setTimeout(raf, 250);
    return () => {
      window.clearTimeout(timer);
      cancelAnimationFrame(outer);
      cancelAnimationFrame(inner);
    };
  }, [phone, chatOpen, stay.still, waitingFirstLoad]);

  // Move keyboard focus into the chat page on phones without raising the keyboard.
  useEffect(() => {
    if (!phone || !chatOpen) return;
    const el = stageRef.current;
    if (el && !el.contains(document.activeElement)) {
      el.querySelector<HTMLElement>("main")?.focus({ preventScroll: true });
    }
  }, [phone, chatOpen]);

  if (scheduled) return <Scheduled />;
  return (
    <div className="relative h-full min-w-0 flex-1 max-md:pointer-events-none max-md:fixed max-md:inset-0 max-md:z-40">
      {phone && !stay.shown ? null : (
        <div
          ref={stageRef}
          inert={phone ? stay.leaving : undefined}
          data-chat-stage=""
          data-leaving={phone ? stay.leaving : undefined}
          data-still={stay.still}
          className="mono-chat-stage pointer-events-auto relative h-full w-full overflow-clip max-md:fixed max-md:inset-0"
        >
          <Conversation onShare={props.onShare} displayPlace={displayPlace} />
        </div>
      )}
      <SidePanel />
    </div>
  );
}

const Conversation = memo(function Conversation({
  onShare,
  displayPlace,
}: {
  onShare?: (req: ShareRequest) => Promise<ShareResult>;
  displayPlace: string | null;
}) {
  const t = useT();
  const loaded = useStore((s) => s.messages);
  const messages = useMemo(() => withoutSilentRuns(loaded), [loaded]);
  const isStreaming = useStore((s) => selectIsPlaceStreaming(s, displayPlace));
  const lastAssistant = [...messages].reverse().find((m) => m.role === "assistant");
  // One live region: what the turn does now, a request, then the answer, or takeover state changes. Never the seconds.
  const locale = useStore((s) => s.resolvedLocale);
  const takeoverAnnouncement = useStore((s) => (s.takeoverAnnouncement?.place === displayPlace ? s.takeoverAnnouncement.text : ""));
  const status = lastAssistant ? statusOf(lastAssistant, locale, t) : null;
  const answer = lastAssistant?.status === "completed" ? lastAssistant.text.trim().slice(0, 600) : "";
  const announcement = takeoverAnnouncement || (status ? sentenceText(status.sentence) : answer ? `${t.responseComplete} ${answer}` : "");
  const sendMessage = useStore((s) => s.sendMessage);
  const regenerate = useStore((s) => s.regenerate);
  const activeSoulId = useStore((s) => s.activeSoulId);
  const souls = useStore((s) => s.souls);
  const resolvedLocale = useStore((s) => s.resolvedLocale);
  const addPendingFiles = useStore((s) => s.addPendingFiles);
  const error = useStore((s) => s.error);
  const initialLoading = useStore((s) => s.initialLoading);
  const loadingSessionPlace = useStore((s) => s.loadingSessionPlace);
  const phone = useMedia(PHONE);
  const wide = useMedia(WIDE);
  // Below 1200 px, the side panel lies over the chat.
  const covered = useStore((s) => (!wide && s.panel !== null));
  const activePlace = displayPlace;
  const place = displayPlace;
  const conversations = useStore((s) => s.conversations);
  const chat = conversations.find((c) => c.place === place);
  const forkSession = useStore((s) => s.forkSession);
  const shareTarget = useStore((s) => s.shareTarget);
  const setShareTarget = useStore((s) => s.setShareTarget);
  const [openPopover, setOpenPopover] = useState<ComposerPopover>(null);
  const isManagedMode = useStore((s) => s.deploymentMode) === "managed";
  const needsModel = useStore((s) => s.status?.needs_setup === true) && !isManagedMode;

  const viewportRef = useRef<HTMLDivElement | null>(null);
  const [nearBottom, setNearBottom] = useState(true);
  const stickRef = useRef(true);
  const [dragMode, setDragMode] = useState<"artifact" | "files" | null>(null);
  const dragDepthRef = useRef(0);
  const viewportDragDepthRef = useRef(0);

  const activeSoul = souls.find((s) => s.id === activeSoulId) ?? null;
  // Nobody has written here yet, so an everyday greeting would not make sense.
  const newcomer = conversations.every((c) => !c.last_message);
  const greeting = useMemo(
    () => greetingForDate(resolvedLocale, bucketForHour(new Date().getHours()), new Date()),
    [resolvedLocale],
  );

  const attachmentsByMessage = useMemo(() => {
    const out: Record<string, AttachmentInfo[]> = {};
    for (const m of messages) if (m.attachments?.length) out[m.id] = m.attachments;
    return out;
  }, [messages]);

  const messageById = useMemo(() => {
    const out: Record<string, UiMessage> = {};
    for (const m of messages) out[m.id] = m;
    return out;
  }, [messages]);

  const standing = useMemo(() => standings(messages), [messages]);

  const lastAssistantId = useMemo(() => {
    for (let i = messages.length - 1; i >= 0; i--) {
      if (messages[i].role === "assistant" && (messages[i].text || messages[i].error)) return messages[i].id;
    }
    return null;
  }, [messages]);

  const sendRef = useRef(sendMessage);
  sendRef.current = sendMessage;

  const runtime = useExternalStoreRuntime<UiMessage>({
    messages,
    convertMessage: (m) =>
      fromThreadMessageLike(
        { id: m.id, role: m.role, content: toThreadParts(m) as never },
        m.id,
        m.pending ? { type: "running" } : { type: "complete", reason: "stop" },
      ),
    isRunning: isStreaming,
    onNew: async (message) => {
      const text = message.content
        .filter((p) => p.type === "text")
        .map((p) => (p as unknown as { text: string }).text)
        .join("");
      await sendRef.current(text);
    },
    onReload: async () => {
      await regenerate();
    },
  });

  const activeInlineHtmlKeys = useMemo(() => {
    const keys: string[] = [];
    for (let i = messages.length - 1; i >= 0 && keys.length < 4; i -= 1) {
      const m = messages[i];
      if (m.role !== "assistant") continue;
      if (m.media?.length) {
        for (let j = m.media.length - 1; j >= 0 && keys.length < 4; j -= 1) {
          const item = m.media[j];
          if (isHtmlMedia(item) && !isArtifactPresentation(item) && item.content && !mediaFilePath(item)) {
            const k = item.id || item.path || item.handle || item.id || item.blob_ref || `${j}-${item.filename || item.title || ""}`;
            keys.push(`${m.id}:media:${k}`);
          }
        }
      }
    }
    return new Set(keys);
  }, [messages]);

  const actions: Actions = {
    attachmentsByMessage,
    messageById,
    standing,
    isLastAssistant: (id) => id === lastAssistantId,
    isInlineHtmlActive: (key) => activeInlineHtmlKeys.has(key),
    onRegenerate: () => void regenerate(),
    onEditSend: (text, attachments) => { void sendRef.current(text, { attachments }); },
    onShareMessage: onShare ? (messageId?: string) => setShareTarget({ messageId }) : undefined,
    readOnly: chat !== undefined && isOnlyRead(chat),
    onForkMessage: activePlace && (chat?.kind === "contact" || chat?.kind === "other")
      ? (messageId?: string) => {
          void forkSession(activePlace, {
            up_to_message_id: messageId,
            soul_id: activeSoulId ?? undefined,
          });
        }
      : undefined,
    onSwitchModel: () => useStore.getState().openPanel(PROFILE_TAB),
    running: isStreaming,
  };

  // Where the page put itself last, and whether the person has gone on from there to the end.
  const placedAt = useRef(0);
  const atEnd = useRef(false);
  const question = useRef<string | undefined>(undefined);
  // The page put itself at the end and nobody has touched it since: a picture that loads late moves it on.
  const held = useRef(false);
  const scrollToBottom = useCallback((behavior: ScrollBehavior = "auto") => {
    const el = viewportRef.current;
    if (!el) return;
    el.scrollTo({ top: el.scrollHeight, behavior });
    placedAt.current = el.scrollTop;
    stickRef.current = true;
    held.current = true;
    setNearBottom(true);
  }, []);

  const restoredPlaceRef = useRef<string | null>(null);
  useEffect(() => {
    restoredPlaceRef.current = null;
    held.current = false;
  }, [activePlace]);

  const showChatSkeleton =
    !isStreaming &&
    messages.length === 0 &&
    (Boolean(loadingSessionPlace && loadingSessionPlace === activePlace) || Boolean(initialLoading));

  // Whoever just arrived is spoken to first.
  const welcome = useStore((s) => s.welcome);
  const arrived = newcomer && messages.length === 0 && !showChatSkeleton && !isStreaming && !needsModel && activePlace === MAIN_PLACE;
  useEffect(() => { if (arrived) void welcome(); }, [arrived, welcome]);

  useEffect(() => {
    if (!activePlace || showChatSkeleton || messages.length === 0) return;
    if (restoredPlaceRef.current === activePlace) return;
    restoredPlaceRef.current = activePlace;
    const el = viewportRef.current;
    if (!el) return;
    try {
      const rawSaved = sessionStorage.getItem(`mono_scroll_${activePlace}`);
      if (rawSaved) {
        const parsed = JSON.parse(rawSaved) as { top?: number; nearBottom?: boolean };
        if (parsed && parsed.nearBottom === false && typeof parsed.top === "number" && Number.isFinite(parsed.top)) {
          el.scrollTop = parsed.top;
          stickRef.current = false;
          setNearBottom(false);
          return;
        }
      }
    } catch { /* noop */ }
    scrollToBottom("auto");
  }, [activePlace, showChatSkeleton, messages.length, scrollToBottom]);

  // A card that changes after the answer, by its own button, must not move under the finger.
  const followed = useRef("");
  useEffect(() => {
    const el = viewportRef.current;
    const last = messages.at(-1);
    const said = `${activePlace}:${messages.length}:${last?.turn_id ?? last?.id}`;
    const settled = !isStreaming && followed.current === said;
    followed.current = isStreaming ? "" : said;
    if (settled || !el || !stickRef.current || (activePlace && restoredPlaceRef.current !== activePlace)) return;
    // A long answer is read from its beginning: the view follows it until the question is on top.
    const asked = messages.findLast((m) => m.role === "user");
    const row = asked && el.querySelector(`[data-message-id="${CSS.escape(asked.id)}"]`);
    const room = row ? row.getBoundingClientRect().top - el.getBoundingClientRect().top - (Number.parseFloat(el.style.paddingTop) || 0) : Infinity;
    if (asked?.id !== question.current) { question.current = asked?.id; atEnd.current = false; }
    if (!atEnd.current && room + el.scrollTop > 0 && el.scrollHeight - el.clientHeight > el.scrollTop + room) {
      held.current = false;
      el.scrollTo({ top: el.scrollTop + room, behavior: "auto" });
      placedAt.current = el.scrollTop;
      return;
    }
    scrollToBottom("auto");
  }, [messages, activePlace, isStreaming, scrollToBottom]);

  const headerWrapRef = useRef<HTMLDivElement | null>(null);
  const composerWrapRef = useRef<HTMLDivElement | null>(null);
  // Keep the first and last messages clear of the floating header and composer even as the composer grows.
  useLayoutEffect(() => {
    const vp = viewportRef.current;
    const hw = headerWrapRef.current;
    const cw = composerWrapRef.current;
    if (!vp) return;
    const sync = () => {
      const top = hw ? Math.ceil(hw.getBoundingClientRect().height) + 8 : 74;
      const bottom = cw ? Math.ceil(cw.getBoundingClientRect().height) + 8 : 80;
      const prevBottom = Number.parseFloat(vp.style.paddingBottom) || 0;
      const wasAtEnd = vp.scrollHeight - vp.scrollTop - vp.clientHeight < 4;
      // The viewport has no transition, not even the short one of reduced motion: its height is read right after.
      vp.style.paddingTop = `${top}px`;
      vp.style.scrollPaddingTop = `${top}px`;
      vp.style.paddingBottom = `${bottom}px`;
      vp.style.scrollPaddingBottom = `${bottom}px`;
      // Only what was at the end stays there; a long answer is still read from its beginning.
      if (held.current || (bottom > prevBottom && wasAtEnd)) {
        vp.scrollTop = vp.scrollHeight;
        placedAt.current = vp.scrollTop;
      }
      setNearBottom(vp.scrollHeight - vp.scrollTop - vp.clientHeight < NEAR);
    };
    sync();
    if (typeof ResizeObserver === "undefined") return;
    const obs = new ResizeObserver(sync);
    if (hw) obs.observe(hw);
    if (cw) obs.observe(cw);
    if (vp.firstElementChild) obs.observe(vp.firstElementChild);
    return () => obs.disconnect();
  }, [activePlace, showChatSkeleton, messages.length === 0]);

  const touched = () => { held.current = false; };
  function onViewportScroll() {
    const el = viewportRef.current;
    // Until a chat is back where it was left, the page moves by itself.
    if (!el || (activePlace && restoredPlaceRef.current !== activePlace)) return;
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
    const isNear = dist < NEAR;
    stickRef.current = isNear;
    if (!isNear) atEnd.current = false;
    else if (el.scrollTop > placedAt.current + 4) atEnd.current = true;
    setNearBottom(isNear);
    if (activePlace) {
      try {
        sessionStorage.setItem(`mono_scroll_${activePlace}`, JSON.stringify({ top: el.scrollTop, nearBottom: isNear }));
      } catch { /* noop */ }
    }
  }

  function handleFiles(files: FileList | null) {
    if (!files || files.length === 0) return;
    addPendingFiles(Array.from(files));
  }

  return (
    <AssistantRuntimeProvider runtime={runtime}>
      <ActionsCtx.Provider value={actions}>
        <main tabIndex={-1} style={tint(activeSoul)} className="mono-who absolute inset-0 flex min-w-0 flex-col overflow-clip outline-none" aria-label={activeSoul?.name ?? "Mono"} aria-busy={isStreaming} inert={covered}>
          <div ref={headerWrapRef} className="pointer-events-none absolute inset-x-0 top-0 z-20">
            <ChatHeader canShare={Boolean(onShare)} displayPlace={displayPlace} />
            {error ? (
              <div role="alert" style={phone ? undefined : { paddingLeft: "calc(var(--settled-l, 0px) + 16px)", paddingRight: "calc(var(--settled-r, 0px) + 16px)" }} className="mono-edge-left pointer-events-auto shrink-0 border-b border-err/30 bg-err/10 px-4 py-2 text-sm text-err">
                {error}
              </div>
            ) : null}
          </div>

          <div className="relative flex min-h-0 flex-1 flex-col">
            <ThreadPrimitive.Root className="relative flex min-h-0 flex-1 flex-col">
              <ThreadPrimitive.Viewport
                ref={viewportRef as never}
                autoScroll={false}
                scrollToBottomOnRunStart={false}
                scrollToBottomOnInitialize={false}
                scrollToBottomOnThreadSwitch={false}
                onScroll={onViewportScroll}
                onPointerDownCapture={touched}
                onKeyDownCapture={touched}
                onWheelCapture={touched}
                style={{ marginRight: "var(--vp-r, 0px)" }}
                onDragEnter={(e) => {
                  const kind = classifyChatDrag(e.dataTransfer);
                  if (!kind) return;
                  viewportDragDepthRef.current += 1;
                  setDragMode((prev) => (prev === kind ? prev : kind));
                }}
                onDragOver={(e) => {
                  const kind = classifyChatDrag(e.dataTransfer);
                  if (!kind) return;
                  e.preventDefault();
                  e.dataTransfer.dropEffect = "copy";
                  setDragMode((prev) => (prev === kind ? prev : kind));
                }}
                onDragLeave={() => {
                  viewportDragDepthRef.current = Math.max(0, viewportDragDepthRef.current - 1);
                  if (viewportDragDepthRef.current === 0 && dragDepthRef.current === 0) {
                    setDragMode(null);
                  }
                }}
                onDrop={(e) => {
                  const droppedFiles = e.dataTransfer?.files;
                  viewportDragDepthRef.current = 0;
                  dragDepthRef.current = 0;
                  if (droppedFiles && droppedFiles.length > 0) {
                    e.preventDefault();
                    e.stopPropagation();
                    setDragMode(null);
                    handleFiles(droppedFiles);
                  }
                }}
                className="thin-scroll min-h-0 flex-1 overflow-x-hidden overflow-y-auto transition-none"
              >
                {showChatSkeleton ? (
                  <div className="mono-pane-center mx-auto w-full space-y-4 px-4 py-4" style={{ maxWidth: "min(720px, var(--chat-w, 720px))" }} data-testid="chat-loading-skeleton" aria-label={t.loadingChats}>
                    <div className="ml-auto w-2/3"><Skeleton className="h-12 rounded-2xl" /></div>
                    <div className="w-4/5 space-y-2">
                      <Skeleton className="h-4 w-3/4 rounded-md" />
                      <Skeleton className="h-4 w-full rounded-md" />
                      <Skeleton className="h-4 w-5/6 rounded-md" />
                    </div>
                  </div>
                ) : messages.length === 0 && chat && (chat.kind === "channel" || chat.kind === "pair" || chat.kind === "app") ? (
                  <div className="mono-pane-center mx-auto flex w-full flex-col items-center px-4 pt-12 text-center" style={{ maxWidth: "min(384px, var(--chat-w, 384px))" }}>
                    <span className="mono-rise"><ChatFace chat={chat} souls={souls} size={64} /></span>
                    <h2 className="mono-rise mt-5 text-2xl font-semibold">{chatName(chat, souls, t)}</h2>
                    <p className="mono-rise mt-1.5 text-pretty text-sm text-mutedfg">{chat.kind === "pair" ? t.pairAbout : chat.kind === "app" ? t.appChatEmpty : t.channelEmpty}</p>
                  </div>
                ) : messages.length === 0 ? (
                  <div className="@container mono-pane-center mx-auto flex w-full flex-col items-center px-4 pt-6 text-center sm:pt-12" style={{ maxWidth: "min(576px, var(--chat-w, 576px))" }}>
                    {activeSoul ? <BotAvatar soul={activeSoul} size={64} className="mono-rise" /> : <BrandSymbol size={56} className="mono-rise" />}
                    <h2 className="mono-rise mt-5 text-balance text-2xl font-medium tracking-[-0.015em] text-fg">{newcomer ? t.firstGreeting.replace("{name}", activeSoul?.name ?? "Mono") : greeting}</h2>
                    <p className="mono-rise mt-1.5 text-pretty text-sm text-mutedfg">{activeSoul?.bio || t.emptySubtitle}</p>
                    {needsModel ? null : <EmptyStarterPrompts />}
                  </div>
                ) : (
                  <div key={place ?? "draft"} data-testid="chat-thread" data-glide="thread" className="mono-pane-center mx-auto w-full" style={{ maxWidth: "min(772px, var(--chat-w, 772px))" }}>
                    <div className="mono-place px-2.5 py-2">
                      <OlderMessages viewport={viewportRef} />
                      <ThreadPrimitive.Messages components={{ Message: MessageItem }} />
                    </div>
                  </div>
                )}
              </ThreadPrimitive.Viewport>

              <div
                ref={composerWrapRef}
                className="pointer-events-none absolute inset-x-0 bottom-0 z-20 px-2 pt-3 pb-[calc(10px+max(0px,env(safe-area-inset-bottom,0px)-var(--kb-h,0px)))] max-md:pr-[calc(8px+env(safe-area-inset-right,0px))] max-md:pl-[calc(8px+env(safe-area-inset-left,0px))] sm:px-4 sm:pb-3.5"
                style={{ marginRight: "var(--vp-r, 0px)" }}
              >
                <div aria-hidden="true" className="mono-fade-bottom pointer-events-none absolute inset-x-0 bottom-0 -z-10 h-[calc(100%+18px)]" />
                <div
                  className="mono-pane-center relative mx-auto w-full"
                  style={{ maxWidth: "min(744px, calc(var(--chat-w, 776px) - 32px))" }}
                >
                  <JumpToBottom shown={!nearBottom && messages.length > 0} onClick={() => scrollToBottom("smooth")} />
                  <div
                    data-testid="chat-composer-dropzone"
                    data-glide="composer"
                    className={cn(
                      "pointer-events-auto w-full rounded-3xl border-2 border-dashed transition-[opacity,border-color]",
                      dragMode === "artifact" && "border-accent",
                      dragMode === "files" && "border-borderstrong",
                      !dragMode && "border-transparent",
                    )}
                    onDragEnter={(e) => {
                      const kind = classifyChatDrag(e.dataTransfer) ?? "files";
                      dragDepthRef.current += 1;
                      setDragMode((prev) => (prev === kind ? prev : kind));
                    }}
                    onDragOver={(e) => {
                      e.preventDefault();
                      e.dataTransfer.dropEffect = "copy";
                      const kind = classifyChatDrag(e.dataTransfer) ?? "files";
                      setDragMode((prev) => (prev === kind ? prev : kind));
                    }}
                    onDragLeave={() => {
                      dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
                      if (dragDepthRef.current === 0) {
                        setDragMode(null);
                      }
                    }}
                    onDrop={(e) => {
                      e.preventDefault();
                      e.stopPropagation();
                      dragDepthRef.current = 0;
                      viewportDragDepthRef.current = 0;
                      setDragMode(null);
                      handleFiles(e.dataTransfer.files);
                    }}
                    onPaste={(e) => {
                      const files = Array.from(e.clipboardData.files);
                      if (files.length) handleFiles(e.clipboardData.files);
                    }}
                  >
                    <Composer popover={openPopover} setPopover={setOpenPopover} />
                  </div>
                </div>
              </div>
            </ThreadPrimitive.Root>
          </div>
          <div className="sr-only" aria-live="polite" aria-atomic="true" data-testid="assistant-live-region">
            {announcement}
          </div>
          <ShareChatModal
            open={Boolean(onShare && shareTarget)}
            targetMessageId={shareTarget?.messageId}
            targetPlace={shareTarget?.place}
            activePlace={activePlace}
            messages={messages}
            sessionTitle={chatName(shareTarget?.place ? conversations.find((c) => c.place === shareTarget.place) : chat, souls, t) || "Mono"}
            onShare={onShare}
            onClose={() => setShareTarget(null)}
          />
        </main>
      </ActionsCtx.Provider>
    </AssistantRuntimeProvider>
  );
});

