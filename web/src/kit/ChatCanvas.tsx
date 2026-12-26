import { AssistantRuntimeProvider, ThreadPrimitive, fromThreadMessageLike, useAuiState, useExternalStoreRuntime } from "@assistant-ui/react";
import { AlarmClock, ArrowDown, ListChecks, MessageCircleQuestion, NotebookPen } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type RefObject } from "react";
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
import { PHONE, WIDE, useMedia } from "../lib/useMedia";
import { Skeleton } from "./ui/skeleton";
import { ShareChatModal, type ShareRequest, type ShareResult } from "./ShareChatModal";
import { useStay } from "./ui/stay";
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
    <div ref={ref} inert={leaving} data-leaving={leaving} className="mono-rise pointer-events-none absolute inset-x-0 bottom-full z-10 flex justify-center">
      <button type="button" aria-label={t.jumpToBottom} onClick={onClick} className="pointer-events-auto flex items-center gap-1 rounded-full bg-surface2 px-3.5 py-2 text-xs font-medium text-fg shadow-overlay hover:bg-hover">
        <ArrowDown className="size-3.5" /> {t.jumpToBottom}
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

/** The open chat, or the page that takes its place. */
export function Chat(props: { onShare?: (req: ShareRequest) => Promise<ShareResult> } = {}) {
  const scheduled = useStore((s) => s.scheduledPage !== null);
  return scheduled ? <Scheduled /> : <Conversation {...props} />;
}

function Conversation({ onShare }: { onShare?: (req: ShareRequest) => Promise<ShareResult> } = {}) {
  const t = useT();
  const loaded = useStore((s) => s.messages);
  const messages = useMemo(() => withoutSilentRuns(loaded), [loaded]);
  const isStreaming = useStore((s) => selectIsPlaceStreaming(s, s.activePlace));
  const lastAssistant = [...messages].reverse().find((m) => m.role === "assistant");
  // One live region: what the turn does now, a request, then the answer. Never the seconds.
  const locale = useStore((s) => s.resolvedLocale);
  const status = lastAssistant ? statusOf(lastAssistant, locale, t) : null;
  const answer = lastAssistant?.status === "completed" ? lastAssistant.text.trim().slice(0, 600) : "";
  const announcement = status ? sentenceText(status.sentence) : lastAssistant?.text ? `${t.responseComplete} ${answer}` : "";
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
  // The chat list and, below 1200 px, the side panel lie over the chat.
  const covered = useStore((s) => (phone && s.mobileSidebarOpen) || (!wide && s.panel !== null));
  const activePlace = useStore((s) => s.activePlace);
  const conversations = useStore((s) => s.conversations);
  const chat = conversations.find((c) => c.place === activePlace);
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
  const scrollToBottom = useCallback((behavior: ScrollBehavior = "auto") => {
    const el = viewportRef.current;
    if (!el) return;
    el.scrollTo({ top: el.scrollHeight, behavior });
    placedAt.current = el.scrollTop;
    stickRef.current = true;
    setNearBottom(true);
  }, []);

  const restoredPlaceRef = useRef<string | null>(null);
  useEffect(() => {
    restoredPlaceRef.current = null;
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
    const room = row ? row.getBoundingClientRect().top - el.getBoundingClientRect().top : Infinity;
    if (asked?.id !== question.current) { question.current = asked?.id; atEnd.current = false; }
    if (!atEnd.current && room + el.scrollTop > 0 && el.scrollHeight - el.clientHeight > el.scrollTop + room) {
      el.scrollTo({ top: el.scrollTop + room, behavior: "auto" });
      placedAt.current = el.scrollTop;
      return;
    }
    scrollToBottom("auto");
  }, [messages, activePlace, isStreaming, scrollToBottom]);

  function onViewportScroll() {
    const el = viewportRef.current;
    // Until a chat is back where it was left, the page moves by itself.
    if (!el || (activePlace && restoredPlaceRef.current !== activePlace)) return;
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
    const isNear = dist < 140;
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
        <div className="relative h-full min-w-0 flex-1">
        <div data-chat-stage className="mono-chat-stage relative h-full w-full">
        <main style={tint(activeSoul)} className="mono-who absolute inset-0 flex min-w-0 flex-col overflow-hidden" aria-label={activeSoul?.name ?? "Mono"} aria-busy={isStreaming} inert={covered}>
          <ChatHeader canShare={Boolean(onShare)} />
          {error ? (
            <div role="alert" style={{ paddingLeft: "calc(var(--settled-l, 0px) + 16px)", paddingRight: "calc(var(--settled-r, 0px) + 16px)" }} className="mono-pane-center shrink-0 border-b border-err/30 bg-err/10 px-4 py-2 text-sm text-err">
              {error}
            </div>
          ) : null}

          <div className="relative flex min-h-0 flex-1 flex-col">
            <ThreadPrimitive.Root className="flex min-h-0 flex-1 flex-col">
              <ThreadPrimitive.Viewport
                ref={viewportRef as never}
                onScroll={onViewportScroll}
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
                className="thin-scroll min-h-0 flex-1 overflow-x-hidden overflow-y-auto"
              >
                {showChatSkeleton ? (
                  <div className="mono-pane-center mx-auto w-full space-y-4 px-4 py-8" style={{ maxWidth: "min(720px, var(--chat-w, 720px))" }} data-testid="chat-loading-skeleton" aria-label={t.loadingChats}>
                    <div className="ml-auto w-2/3"><Skeleton className="h-12 rounded-2xl" /></div>
                    <div className="w-4/5 space-y-2">
                      <Skeleton className="h-4 w-3/4 rounded-md" />
                      <Skeleton className="h-4 w-full rounded-md" />
                      <Skeleton className="h-4 w-5/6 rounded-md" />
                    </div>
                  </div>
                ) : messages.length === 0 && chat && (chat.kind === "channel" || chat.kind === "pair" || chat.kind === "app") ? (
                  <div className="mono-pane-center mx-auto flex w-full flex-col items-center px-4 pt-[89px] text-center" style={{ maxWidth: "min(384px, var(--chat-w, 384px))" }}>
                    <span className="mono-rise"><ChatFace chat={chat} souls={souls} size={64} /></span>
                    <h2 className="mono-rise mt-5 text-2xl font-semibold">{chatName(chat, souls, t)}</h2>
                    <p className="mono-rise mt-1.5 text-pretty text-sm text-mutedfg">{chat.kind === "pair" ? t.pairAbout : chat.kind === "app" ? t.appChatEmpty : t.channelEmpty}</p>
                  </div>
                ) : messages.length === 0 ? (
                  <div className="@container mono-pane-center mx-auto flex w-full flex-col items-center px-4 pt-[55px] text-center sm:pt-[89px]" style={{ maxWidth: "min(576px, var(--chat-w, 576px))" }}>
                    {activeSoul ? <BotAvatar soul={activeSoul} size={64} className="mono-rise" /> : <BrandSymbol size={56} className="mono-rise" />}
                    <h2 className="mono-rise mt-5 text-balance text-2xl font-medium tracking-[-0.015em] text-fg">{newcomer ? t.firstGreeting.replace("{name}", activeSoul?.name ?? "Mono") : greeting}</h2>
                    <p className="mono-rise mt-1.5 text-pretty text-sm text-mutedfg">{activeSoul?.bio || t.emptySubtitle}</p>
                    {needsModel ? null : <EmptyStarterPrompts />}
                  </div>
                ) : (
                  <div key={activePlace ?? "draft"} data-testid="chat-thread" data-glide="thread" className="mono-pane-center mx-auto w-full" style={{ maxWidth: "min(772px, var(--chat-w, 772px))" }}>
                    <div className="mono-place px-2.5 py-[21px]">
                      <OlderMessages viewport={viewportRef} />
                      <ThreadPrimitive.Messages components={{ Message: MessageItem }} />
                    </div>
                  </div>
                )}
              </ThreadPrimitive.Viewport>

              <div className="relative shrink-0 px-2 pt-2 pb-3 sm:px-4 sm:pb-4" style={{ marginRight: "var(--vp-r, 0px)" }}>
                <div className="mono-pane-center relative">
                  <JumpToBottom shown={!nearBottom && messages.length > 0} onClick={() => scrollToBottom("smooth")} />
                  <div
                    data-testid="chat-composer-dropzone"
                    data-glide="composer"
                    style={{ maxWidth: "min(744px, calc(var(--chat-w, 776px) - 32px))" }}
                    className={cn(
                      "mx-auto w-full rounded-3xl border-2 border-dashed transition-[opacity,border-color]",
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
        </div>
        <SidePanel />
        </div>
      </ActionsCtx.Provider>
    </AssistantRuntimeProvider>
  );
}

