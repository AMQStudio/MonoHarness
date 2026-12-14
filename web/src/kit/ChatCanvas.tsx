import {
  AssistantRuntimeProvider, ComposerPrimitive, MessagePrimitive, ThreadPrimitive,
  fromThreadMessageLike, useAuiState, useExternalStoreRuntime,
  type ReasoningMessagePartProps, type TextMessagePartProps, type ToolCallMessagePartProps,
} from "@assistant-ui/react";
import { AnimatePresence, motion } from "motion/react";
import {
  ArrowDown, ArrowUp, Brain, Check, ChevronDown, ClipboardPaste, FileText, Paperclip,
  RotateCcw, Square, Menu, Wrench, X,
} from "lucide-react";
import {
  createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type FC,
} from "react";
import { DICTS } from "../i18n";
import { bucketForHour, greetingForDate } from "../lib/greetings";
import { cn, formatBytes } from "../lib/utils";
import { useStore } from "../store";
import type { AttachmentInfo, UiMessage } from "../api/types";
import { MarkdownText } from "./assistant-ui/markdown-text";
import { BrandSymbol } from "./Brand";
import { Button } from "./ui/button";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

interface Actions {
  attachmentsByMessage: Record<string, AttachmentInfo[]>;
  isLastAssistant: (id: string) => boolean;
  onRegenerate: () => void;
  onOpenCodeArtifact: (code: string, lang: string) => void;
  running: boolean;
}
const ActionsCtx = createContext<Actions>({
  attachmentsByMessage: {},
  isLastAssistant: () => false,
  onRegenerate: () => undefined,
  onOpenCodeArtifact: () => undefined,
  running: false,
});

const UserText: FC<TextMessagePartProps> = ({ text }) => (
  <span className="whitespace-pre-wrap break-words">{text}</span>
);

function Collapsible({
  title, icon, children, defaultOpen = false, testId,
}: {
  title: string;
  icon: React.ReactNode;
  children: React.ReactNode;
  defaultOpen?: boolean;
  testId?: string;
}) {
  const [open, setOpen] = useState(defaultOpen);
  return (
    <div data-testid={testId} className="mb-2 overflow-hidden rounded-xl border border-border bg-surface2/60">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        className="flex w-full items-center gap-2 px-3 py-2 text-left text-[13px] font-medium text-fg2 hover:text-fg"
      >
        {icon}
        <span className="flex-1">{title}</span>
        <ChevronDown className={cn("size-3.5 transition-transform", open && "rotate-180")} />
      </button>
      <AnimatePresence initial={false}>
        {open ? (
          <motion.div
            initial={{ height: 0, opacity: 0 }} animate={{ height: "auto", opacity: 1 }} exit={{ height: 0, opacity: 0 }}
            transition={{ type: "spring", stiffness: 360, damping: 34 }}
            className="overflow-hidden"
          >
            <div className="border-t border-border px-3 py-2.5 text-[13px] leading-relaxed text-fg2">{children}</div>
          </motion.div>
        ) : null}
      </AnimatePresence>
    </div>
  );
}

const ReasoningPart: FC<ReasoningMessagePartProps> = ({ text }) => {
  const t = useT();
  if (!text) return null;
  return (
    <Collapsible title={t.thinking} icon={<Brain className="size-3.5" />} testId="reasoning-block">
      <p className="whitespace-pre-wrap">{text}</p>
    </Collapsible>
  );
};

const ToolCallPart: FC<ToolCallMessagePartProps> = ({ toolName, argsText, result, isError }) => {
  const t = useT();
  const resultText =
    result == null ? "" : typeof result === "string" ? result : JSON.stringify(result, null, 2);
  return (
    <Collapsible
      title={`${toolName}${isError ? " ⚠️" : ""}`}
      icon={<Wrench className="size-3.5" />}
      testId="tool-call-card"
    >
      {argsText ? (
        <>
          <p className="mb-1 text-[11px] font-semibold uppercase tracking-wide text-mutedfg">{t.toolCalls} · args</p>
          <pre className="mb-2 overflow-x-auto font-mono text-xs">{argsText}</pre>
        </>
      ) : null}
      {resultText ? (
        <>
          <p className="mb-1 text-[11px] font-semibold uppercase tracking-wide text-mutedfg">{t.resultSummary}</p>
          <pre className="overflow-x-auto whitespace-pre-wrap font-mono text-xs">{resultText}</pre>
        </>
      ) : null}
    </Collapsible>
  );
};

function getText(message: { content: readonly { type: string }[] }): string {
  return message.content
    .filter((p) => p.type === "text")
    .map((p) => (p as unknown as { text: string }).text)
    .join("");
}

const MessageItem: FC = () => {
  const t = useT();
  const message = useAuiState((s) => s.message);
  const actions = useContext(ActionsCtx);
  const isUser = message.role === "user";
  const text = getText(message);
  const atts = actions.attachmentsByMessage[String(message.id)] ?? [];
  const blocks = useMemo(() => {
    if (isUser) return [] as { lang: string; code: string }[];
    const out: { lang: string; code: string }[] = [];
    const re = /```(\w*)\n([\s\S]*?)```/g;
    let m: RegExpExecArray | null;
    while ((m = re.exec(text)) !== null && out.length < 5) {
      out.push({ lang: m[1] || "", code: m[2].replace(/\n$/, "") });
    }
    return out;
  }, [text, isUser]);

  if (isUser) {
    return (
      <motion.div
        initial={{ opacity: 0, y: 6 }} animate={{ opacity: 1, y: 0 }} transition={{ duration: 0.18 }}
        className="flex w-full justify-end px-4 py-2"
      >
        <div className="max-w-[85%] sm:max-w-[75%]">
          <div className="inline-block rounded-3xl border border-border bg-surface2 px-4 py-2.5 text-[15px] leading-relaxed text-fg">
            <MessagePrimitive.Parts components={{ Text: UserText }} />
          </div>
          {atts.length > 0 ? (
            <div className="mt-1.5 flex flex-wrap justify-end gap-1.5">
              {atts.map((a) => (
                <span key={a.handle} className="inline-flex items-center gap-1.5 rounded-full border border-border bg-surface px-2 py-0.5 text-xs text-mutedfg">
                  {a.kind === "image" ? <span aria-hidden="true">🖼</span> : <FileText className="size-3" />}
                  {a.filename}
                </span>
              ))}
            </div>
          ) : null}
        </div>
      </motion.div>
    );
  }

  return (
    <motion.div
      initial={{ opacity: 0, y: 6 }} animate={{ opacity: 1, y: 0 }} transition={{ duration: 0.18 }}
      className="w-full px-4 py-2"
    >
      <div className="text-[15px] leading-relaxed text-fg">
        <MessagePrimitive.Parts
          components={{ Text: MarkdownText, Reasoning: ReasoningPart, ToolCall: ToolCallPart } as never}
        />
      </div>
      {blocks.length > 0 || actions.isLastAssistant(String(message.id)) ? (
        <div className="mt-1 flex flex-wrap items-center gap-1.5">
          {blocks.map((b, i) => (
            <Button
              key={i}
              variant="outline"
              size="xs"
              onClick={() => actions.onOpenCodeArtifact(b.code, b.lang)}
            >
              {t.openAsArtifact}
              {b.lang ? <span className="font-mono text-[10px] opacity-70">{b.lang}</span> : null}
            </Button>
          ))}
          {actions.isLastAssistant(String(message.id)) ? (
            <Button
              variant="ghost"
              size="xs"
              disabled={actions.running}
              onClick={() => actions.onRegenerate()}
              aria-label={t.regenerate}
            >
              <RotateCcw className="size-3.5" /> {t.regenerate}
            </Button>
          ) : null}
        </div>
      ) : null}
    </motion.div>
  );
};

function toThreadParts(m: UiMessage) {
  const parts: Array<Record<string, unknown>> = [];
  if (m.role === "assistant" && m.reasoning) parts.push({ type: "reasoning", text: m.reasoning });
  for (const tc of m.tool_calls ?? []) {
    parts.push({
      type: "tool-call",
      toolCallId: tc.id,
      toolName: tc.name,
      args: tc.args && typeof tc.args === "object" ? tc.args : {},
      argsText: tc.args == null ? "" : typeof tc.args === "string" ? tc.args : JSON.stringify(tc.args),
      result: tc.result,
      isError: tc.is_error ?? false,
    });
  }
  parts.push({ type: "text", text: m.text });
  return parts;
}

export function Chat() {
  const t = useT();
  const messages = useStore((s) => s.messages);
  const isStreaming = useStore((s) => s.isStreaming);
  const sendMessage = useStore((s) => s.sendMessage);
  const cancelStream = useStore((s) => s.cancelStream);
  const regenerate = useStore((s) => s.regenerate);
  const createArtifactFromCode = useStore((s) => s.createArtifactFromCode);
  const activeSoulId = useStore((s) => s.activeSoulId);
  const souls = useStore((s) => s.souls);
  const resolvedLocale = useStore((s) => s.resolvedLocale);
  const pendingAttachments = useStore((s) => s.pendingAttachments);
  const addPendingFiles = useStore((s) => s.addPendingFiles);
  const removePending = useStore((s) => s.removePending);
  const providers = useStore((s) => s.providers);
  const composerModel = useStore((s) => s.composerModel);
  const setComposerModel = useStore((s) => s.setComposerModel);
  const composerEffort = useStore((s) => s.composerEffort);
  const setComposerEffort = useStore((s) => s.setComposerEffort);
  const error = useStore((s) => s.error);
  const setMobileSidebarOpen = useStore((s) => s.setMobileSidebarOpen);
  const gatewayOnline = useStore((s) => s.status?.gateway_online);

  const viewportRef = useRef<HTMLDivElement | null>(null);
  const [nearBottom, setNearBottom] = useState(true);
  const stickRef = useRef(true);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [dragOver, setDragOver] = useState(false);

  const activeSoul = souls.find((s) => s.id === activeSoulId) ?? null;
  const greeting = useMemo(
    () => greetingForDate(resolvedLocale, bucketForHour(new Date().getHours()), new Date()),
    [resolvedLocale],
  );

  const attachmentsByMessage = useMemo(() => {
    const out: Record<string, AttachmentInfo[]> = {};
    for (const m of messages) if (m.attachments?.length) out[m.id] = m.attachments;
    return out;
  }, [messages]);

  const lastAssistantId = useMemo(() => {
    for (let i = messages.length - 1; i >= 0; i--) {
      if (messages[i].role === "assistant" && messages[i].text) return messages[i].id;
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
    onCancel: async () => {
      await cancelStream();
    },
    onReload: async () => {
      await regenerate();
    },
  });

  const actions: Actions = {
    attachmentsByMessage,
    isLastAssistant: (id) => id === lastAssistantId,
    onRegenerate: () => void regenerate(),
    onOpenCodeArtifact: (code, lang) => {
      const kind = lang === "html" || /^\s*<!doctype html|^\s*<html/i.test(code) ? "html" : lang === "markdown" || lang === "md" ? "markdown" : "code";
      void createArtifactFromCode(code, kind, activeSoul ? `${activeSoul.name} — ${lang || "code"}` : "Artifact");
    },
    running: isStreaming,
  };

  const scrollToBottom = useCallback((behavior: ScrollBehavior = "auto") => {
    const el = viewportRef.current;
    if (!el) return;
    el.scrollTo({ top: el.scrollHeight, behavior });
    stickRef.current = true;
    setNearBottom(true);
  }, []);

  useEffect(() => {
    if (stickRef.current) scrollToBottom("auto");
  }, [messages, scrollToBottom]);

  function onViewportScroll() {
    const el = viewportRef.current;
    if (!el) return;
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
    stickRef.current = dist < 140;
    setNearBottom(dist < 140);
  }

  function handleFiles(files: FileList | null) {
    if (!files || files.length === 0) return;
    addPendingFiles(Array.from(files));
  }

  const modelOptions = useMemo(() => {
    const seen = new Set<string>();
    const out: { id: string; label: string }[] = [];
    for (const p of providers) {
      for (const m of p.models ?? []) {
        if (!seen.has(m.id)) { seen.add(m.id); out.push({ id: m.id, label: m.name ?? m.id }); }
      }
    }
    return out;
  }, [providers]);

  return (
    <AssistantRuntimeProvider runtime={runtime}>
      <ActionsCtx.Provider value={actions}>
        <main className="flex min-w-0 flex-1 flex-col bg-canvas" aria-label={activeSoul?.name ?? "Mono"}>
          <div className="flex items-center gap-2 border-b border-border bg-canvas px-3 py-2.5">
            <Button variant="ghost" size="icon" className="min-h-11 min-w-11 sm:hidden" aria-label="Menu" onClick={() => setMobileSidebarOpen(true)}>
              <Menu className="size-5" />
            </Button>
            <BrandSymbol size={24} className={cn("sm:hidden", isStreaming && "animate-pulse")} />
            <span className="min-w-0 flex-1 truncate text-sm font-semibold text-fg">{activeSoul?.name ?? "Mono"}</span>
            <span className="flex shrink-0 items-center gap-1.5 text-[11px] text-mutedfg" title={gatewayOnline ? t.gatewayOnline : t.gatewayOffline}>
              <span className={cn("size-1.5 rounded-full", gatewayOnline ? "bg-ok" : "bg-silver")} />
              <span className="hidden sm:inline">{gatewayOnline ? t.gatewayOnline : t.gatewayOffline}</span>
            </span>
          </div>
          {error ? (
            <div role="alert" className="shrink-0 border-b border-err/30 bg-err/10 px-4 py-2 text-sm text-err">
              {error}
            </div>
          ) : null}

          <div className="relative flex min-h-0 flex-1 flex-col">
            <ThreadPrimitive.Root className="flex min-h-0 flex-1 flex-col">
              <ThreadPrimitive.Viewport
                ref={viewportRef as never}
                onScroll={onViewportScroll}
                className="thin-scroll min-h-0 flex-1 overflow-y-auto"
              >
                {messages.length === 0 ? (
                  <div className="mx-auto flex max-w-xl flex-col items-center px-4 pt-[55px] text-center sm:pt-[89px]">
                    <motion.div
                      initial={{ opacity: 0, y: 10, scale: 0.97 }} animate={{ opacity: 1, y: 0, scale: 1 }}
                      transition={{ type: "spring", stiffness: 260, damping: 26 }}
                    >
                      <BrandSymbol size={56} />
                    </motion.div>
                    <motion.h2
                      initial={{ opacity: 0, y: 8 }} animate={{ opacity: 1, y: 0 }} transition={{ delay: 0.08, duration: 0.25 }}
                      className="mt-5 text-2xl font-semibold tracking-tight text-fg"
                    >
                      {greeting}
                    </motion.h2>
                    <motion.p
                      initial={{ opacity: 0 }} animate={{ opacity: 1 }} transition={{ delay: 0.16 }}
                      className="mt-1.5 text-sm text-mutedfg"
                    >
                      {activeSoul ? `${activeSoul.name} · ` : ""}{t.emptySubtitle}
                    </motion.p>
                    <div className="mt-6 flex flex-wrap justify-center gap-2">
                      {[t.suggestionPlan, t.suggestionCode, t.suggestionTool].map((sug) => (
                        <button
                          key={sug}
                          type="button"
                          onClick={() => void sendMessage(sug)}
                          className="rounded-full border border-border bg-surface px-3 py-1.5 text-sm text-fg2 shadow-sm transition-all hover:-translate-y-0.5 hover:bg-surface2 hover:text-fg"
                        >
                          {sug}
                        </button>
                      ))}
                    </div>
                  </div>
                ) : (
                  <div className="mx-auto w-full max-w-3xl py-[21px]">
                    <ThreadPrimitive.Messages components={{ Message: MessageItem }} />
                  </div>
                )}
              </ThreadPrimitive.Viewport>

              <AnimatePresence>
                {!nearBottom && messages.length > 0 ? (
                  <motion.button
                    type="button"
                    aria-label={t.jumpToBottom}
                    initial={{ opacity: 0, y: 6 }} animate={{ opacity: 1, y: 0 }} exit={{ opacity: 0, y: 6 }}
                    onClick={() => scrollToBottom("smooth")}
                    className="absolute bottom-36 left-1/2 z-10 flex -translate-x-1/2 items-center gap-1 rounded-full border border-border bg-surface px-3 py-1.5 text-xs font-medium text-fg shadow-md hover:bg-surface2"
                  >
                    <ArrowDown className="size-3.5" /> {t.jumpToBottom}
                  </motion.button>
                ) : null}
              </AnimatePresence>

              <div className="shrink-0 px-3 pt-[13px] pb-[21px] sm:px-4">
                <div
                  className={cn("mx-auto w-full max-w-3xl", dragOver && "outline-2 outline-dashed outline-silver rounded-[28px]")}
                  onDragOver={(e) => { e.preventDefault(); setDragOver(true); }}
                  onDragLeave={() => setDragOver(false)}
                  onDrop={(e) => { e.preventDefault(); setDragOver(false); handleFiles(e.dataTransfer.files); }}
                  onPaste={(e) => {
                    const files = Array.from(e.clipboardData.files);
                    if (files.length) handleFiles(e.clipboardData.files);
                  }}
                >
                  {pendingAttachments.length > 0 ? (
                    <div className="mb-2 flex flex-wrap gap-1.5" data-testid="pending-attachments">
                      {pendingAttachments.map((a, i) => (
                        <span key={i} className="inline-flex items-center gap-1.5 rounded-full border border-border bg-surface py-0.5 pl-1 pr-2 text-xs text-fg2">
                          {a.previewUrl ? (
                            <img src={a.previewUrl} alt="" className="size-6 rounded-full object-cover" />
                          ) : (
                            <FileText className="size-3.5" />
                          )}
                          <span className="max-w-40 truncate">{a.file.name}</span>
                          <span className="text-mutedfg">{formatBytes(a.file.size)}</span>
                          <button type="button" aria-label={`${t.removeAttachment}: ${a.file.name}`} onClick={() => removePending(i)} className="text-mutedfg hover:text-fg">
                            <X className="size-3" />
                          </button>
                        </span>
                      ))}
                    </div>
                  ) : null}

                  <ComposerPrimitive.Root className="flex flex-col gap-1 rounded-[28px] border border-border bg-surface p-2 shadow-[0_2px_16px_rgba(17,17,17,0.06)] dark:shadow-none focus-within:border-borderstrong">
                    <div className="flex items-end gap-1">
                      <Button
                        variant="ghost"
                        size="icon"
                        aria-label={t.attach}
                        title={`${t.attach} · ${t.dropHint}`}
                        onClick={() => fileInputRef.current?.click()}
                      >
                        <Paperclip className="size-4" />
                      </Button>
                      <input
                        ref={fileInputRef}
                        type="file"
                        multiple
                        className="hidden"
                        aria-label={t.attach}
                        onChange={(e) => { handleFiles(e.target.files); e.target.value = ""; }}
                      />
                      <ComposerPrimitive.Input
                        placeholder={t.placeholder}
                        aria-label={t.placeholder}
                        className="max-h-40 min-w-0 flex-1 resize-none bg-transparent px-1 py-2 text-[15px] text-fg placeholder:text-mutedfg outline-none"
                      />
                      {isStreaming ? (
                        <ComposerPrimitive.Cancel asChild>
                          <Button type="button" variant="secondary" size="icon" aria-label={t.stop} title={t.stop}>
                            <Square className="size-4" />
                          </Button>
                        </ComposerPrimitive.Cancel>
                      ) : (
                        <ComposerPrimitive.Send asChild>
                          <Button type="submit" size="icon" aria-label={t.send} title={t.send} className="rounded-full transition-transform active:scale-90">
                            <ArrowUp className="size-4" />
                          </Button>
                        </ComposerPrimitive.Send>
                      )}
                    </div>
                    <div className="flex flex-wrap items-center gap-2 px-2 pb-0.5">
                      <label className="inline-flex items-center gap-1.5 text-[11px] text-mutedfg">
                        <span>{t.model}</span>
                        <select
                          value={composerModel}
                          onChange={(e) => setComposerModel(e.target.value)}
                          aria-label={t.model}
                          className="max-w-48 truncate rounded-full border border-border bg-surface2 px-2 py-0.5 text-[11px] text-fg outline-none"
                        >
                          <option value="">{t.model}</option>
                          {modelOptions.map((m) => (
                            <option key={m.id} value={m.id}>{m.label}</option>
                          ))}
                        </select>
                      </label>
                      <label className="inline-flex items-center gap-1.5 text-[11px] text-mutedfg">
                        <span>{t.effort}</span>
                        <select
                          value={composerEffort}
                          onChange={(e) => setComposerEffort(e.target.value)}
                          aria-label={t.effort}
                          className="rounded-full border border-border bg-surface2 px-2 py-0.5 text-[11px] text-fg outline-none"
                        >
                          <option value="low">{t.effortLow}</option>
                          <option value="medium">{t.effortMedium}</option>
                          <option value="high">{t.effortHigh}</option>
                        </select>
                      </label>
                      <span className="ml-auto hidden items-center gap-1 text-[11px] text-mutedfg sm:inline-flex">
                        <ClipboardPaste className="size-3" /> {t.dropHint}
                      </span>
                      {pendingAttachments.length > 0 ? (
                        <span className="text-[11px] text-mutedfg">{t.attachNote}</span>
                      ) : null}
                    </div>
                  </ComposerPrimitive.Root>
                  {isStreaming ? (
                    <p className="mt-1.5 flex items-center gap-1 px-2 text-[11px] text-mutedfg" aria-live="polite">
                      <Check className="size-3 animate-pulse" /> {t.streaming}
                    </p>
                  ) : null}
                </div>
              </div>
            </ThreadPrimitive.Root>
          </div>
        </main>
      </ActionsCtx.Provider>
    </AssistantRuntimeProvider>
  );
}

export { useT as useChatT };
