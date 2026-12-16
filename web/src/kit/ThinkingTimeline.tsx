import { AnimatePresence, motion, useReducedMotion } from "motion/react";
import { Check, ChevronDown, Copy, GitBranch, Globe, MoreHorizontal, RotateCcw, Share2, ThumbsDown, ThumbsUp, TriangleAlert, Wrench } from "lucide-react";
import { memo, useEffect, useRef, useState } from "react";
import { DICTS, type Dictionary } from "../i18n";
import { useCopyToClipboard } from "../lib/useCopyToClipboard";
import { api } from "../api/client";
import type { PluginInfo, UiMessage } from "../api/types";
import { useStore } from "../store";
import { appendReasoningChunk, cn, normalizeReasoningSpacing } from "@/lib/utils";
export { appendReasoningChunk };
import { PluginIcon } from "./PluginIcon";
import { Button } from "./ui/button";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

/** Domains backing an answer: explicit `sources` + URLs in tool results. */
export function sourceDomains(message: Pick<UiMessage, "sources" | "tool_calls" | "text">): string[] {
  const out = new Set<string>();
  const add = (raw: string) => {
    try {
      const host = new URL(raw.startsWith("http") ? raw : `https://${raw}`).hostname;
      if (host) out.add(host);
    } catch { /* not a URL */ }
  };
  for (const s of message.sources ?? []) add(s);
  const urlRe = /https?:\/\/([^\s)"'\]]+)/g;
  const scan = (v: unknown) => {
    if (typeof v === "string") { for (const m of v.matchAll(urlRe)) add(m[0]); }
    else if (v && typeof v === "object") { for (const x of Object.values(v)) scan(x); }
  };
  for (const tc of message.tool_calls ?? []) { scan(tc.result); scan(tc.args); }
  return [...out].slice(0, 6);
}

export function relativeTimeLabel(iso: string | undefined, t: Dictionary, nowMs = Date.now()): string | null {
  if (!iso) return null;
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return null;
  const diff = Math.max(0, nowMs - ms);
  if (diff < 45_000) return t.justNow;
  const mins = Math.round(diff / 60_000);
  if (mins < 60) return t.minutesAgo.replace("{n}", String(mins));
  return new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" }).format(new Date(ms));
}

/**
 * Signature Mono Brandkit thinking emblem: the official Mono Continuum infinity
 * ribbon (`Mono_Brand_Kit/02_Logo/SVG/mono-symbol-flat-on-light.svg`) subtly
 * breathing with GPU-composited transform/opacity and a warm terracotta aura.
 */
export function ContinuumLoader({ className }: { className?: string }) {
  const reduce = useReducedMotion();
  return (
    <span
      className={cn(
        "relative inline-flex h-4 w-7 shrink-0 items-center justify-center text-fg",
        !reduce && "mono-continuum-breathe",
        className,
      )}
      aria-hidden="true"
      data-testid="continuum-loader"
    >
      <svg
        viewBox="-2 -2 178.88 96.88"
        className="h-3.5 w-6 overflow-visible"
        fill="none"
        aria-hidden="true"
      >
        <path
          d="M97.25 24.81C106.03 16.67 114.30 7.62 125.60 2.91C142.26 -4.03 158.39 2.09 167.26 17.55C179.67 39.16 178.08 76.99 153.09 89.15C144.81 93.18 135.74 93.54 126.98 90.83C111.53 86.07 99.50 73.02 88.86 61.45C85.21 57.48 81.98 53.40 77.50 50.31C74.79 53.47 71.96 56.52 69.25 59.69C56.82 74.27 35.45 99.62 13.91 87.40C8.50 84.33 4.39 79.44 2.16 73.65C-7.02 49.88 15.33 16.20 36.11 5.18C46.12 -0.13 58.60 -1.43 69.20 2.74C80.47 7.17 87.97 16.43 96.68 24.36Z"
          fill="currentColor"
          fillOpacity={0.14}
          stroke="currentColor"
          strokeWidth={11}
          strokeLinejoin="round"
        />
        <path
          d="M97.25 24.81C106.03 16.67 114.30 7.62 125.60 2.91C142.26 -4.03 158.39 2.09 167.26 17.55C179.67 39.16 178.08 76.99 153.09 89.15C144.81 93.18 135.74 93.54 126.98 90.83C111.53 86.07 99.50 73.02 88.86 61.45C85.21 57.48 81.98 53.40 77.50 50.31C74.79 53.47 71.96 56.52 69.25 59.69C56.82 74.27 35.45 99.62 13.91 87.40C8.50 84.33 4.39 79.44 2.16 73.65C-7.02 49.88 15.33 16.20 36.11 5.18C46.12 -0.13 58.60 -1.43 69.20 2.74C80.47 7.17 87.97 16.43 96.68 24.36Z"
          stroke="var(--terra)"
          strokeWidth={10}
          strokeLinecap="round"
          strokeDasharray="110 380"
          className={cn(!reduce && "mono-continuum-flow")}
        />
      </svg>
    </span>
  );
}

function pickLocalizedLabel(
  map: Record<string, string> | undefined,
  locale: string,
): string | null {
  if (!map) return null;
  const direct = map[locale]?.trim();
  if (direct) return direct;
  const enFallback = map.en?.trim();
  if (enFallback) return enFallback;
  for (const val of Object.values(map)) {
    const trimmed = val?.trim();
    if (trimmed) return trimmed;
  }
  return null;
}

function normalizeCapPrefix(raw: string): string {
  return raw.toLowerCase().replace(/^(plugin-|mono-)/, "").replace(/-/g, "_");
}

function resolveToolPlugin(
  toolName: string,
  pluginId: string | undefined,
  plugins: readonly PluginInfo[],
): PluginInfo | undefined {
  if (pluginId) {
    const exact = plugins.find((p) => p.id === pluginId);
    if (exact) return exact;
  }
  const byMeta = plugins.find((p) => p.capability_meta && toolName in p.capability_meta);
  if (byMeta) return byMeta;
  const byCap = plugins.find((p) => p.capabilities?.includes(toolName));
  if (byCap) return byCap;
  const dotIdx = toolName.indexOf(".");
  if (dotIdx > 0) {
    const prefix = normalizeCapPrefix(toolName.slice(0, dotIdx));
    return plugins.find((p) => {
      const pid = normalizeCapPrefix(p.id);
      return pid === prefix || pid.startsWith(`${prefix}_`);
    });
  }
  return undefined;
}

function ToolBadgeIcon({ plugin, size = 14 }: { plugin?: PluginInfo; size?: number }) {
  if (plugin) {
    return (
      <PluginIcon
        id={plugin.id}
        name={plugin.name}
        displayName={plugin.display_name}
        iconUrl={plugin.icon_url}
        iconSvg={plugin.icon_svg}
        size={size}
        className="shrink-0"
      />
    );
  }
  return <Wrench className="size-3.5 shrink-0 text-mutedfg" aria-hidden="true" />;
}

function formatToolPayload(val: unknown): string {
  let text: string;
  if (
    Array.isArray(val) &&
    val.length > 0 &&
    val.every((n) => typeof n === "number" && Number.isInteger(n) && n >= 0 && n <= 255)
  ) {
    text = new TextDecoder("utf-8", { fatal: false }).decode(new Uint8Array(val));
    const trimmed = text.trim();
    if ((trimmed.startsWith("{") && trimmed.endsWith("}")) || (trimmed.startsWith("[") && trimmed.endsWith("]"))) {
      try {
        text = JSON.stringify(JSON.parse(trimmed), null, 2);
      } catch { /* keep decoded UTF-8 text */ }
    }
  } else if (typeof val === "string") {
    text = val;
  } else {
    text = JSON.stringify(val, null, 2) ?? "";
  }
  const MAX_LEN = 600;
  return text.length > MAX_LEN ? `${text.slice(0, MAX_LEN)}\n… (truncated)` : text;
}

function useElapsedSeconds(startedAt: string | undefined, durationMs: number | undefined, running: boolean): number | null {
  const mountStart = useRef<number>(Date.now());
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    if (!running) return;
    setNow(Date.now());
    const id = setInterval(() => setNow(Date.now()), 500);
    return () => clearInterval(id);
  }, [running]);

  const parsedStart = startedAt ? Date.parse(startedAt) : Number.NaN;
  const startMs = Number.isFinite(parsedStart) ? parsedStart : mountStart.current;
  if (running) {
    return Math.max(0, Math.floor((now - startMs) / 1000));
  }
  return durationMs != null ? Math.round(durationMs / 1000) : null;
}

function resolveTurnPhase(
  message: UiMessage,
  plugins: readonly PluginInfo[],
  locale: string,
  t: Dictionary,
): {
  isToolStep: boolean;
  activePlugin: PluginInfo | undefined;
  activeBg: NonNullable<UiMessage["bg_tasks"]>[number] | undefined;
  runningPhaseBase: string;
  completedLabel: string | null;
} {
  const tools = message.tool_calls ?? [];
  const bgTasks = message.bg_tasks ?? [];
  const hasPendingQuestion = (message.questions ?? []).some((q) => !q.answered && !q.dismissed);
  const lastTool = tools.at(-1);
  const activeBg = bgTasks.find((b) => b.status === "running");
  const activeToolName = message.phase === "tool_call" ? (message.phase_tool ?? lastTool?.name) : lastTool?.name;
  let activeTool = lastTool;
  if (activeToolName) {
    for (let i = tools.length - 1; i >= 0; i -= 1) {
      if (tools[i].name === activeToolName) {
        activeTool = tools[i];
        break;
      }
    }
  }
  const activePlugin = activeToolName ? resolveToolPlugin(activeToolName, activeTool?.plugin_id, plugins) : undefined;
  const waitingForQuestion = message.phase === "waiting_for_question" || hasPendingQuestion;
  const isToolStep =
    !waitingForQuestion &&
    (message.phase === "tool_call" ||
      Boolean(activeToolName && message.phase !== "reasoning" && message.phase !== "waiting_model" && message.phase !== "retry"));

  const activityLabel = activeToolName
    ? pickLocalizedLabel(activeTool?.activity_label_i18n, locale) ??
      pickLocalizedLabel(activePlugin?.capability_meta?.[activeToolName]?.activity_label_i18n, locale)
    : null;
  const completedLabel = lastTool
    ? pickLocalizedLabel(lastTool.completed_label_i18n, locale) ??
      pickLocalizedLabel(
        resolveToolPlugin(lastTool.name, lastTool.plugin_id, plugins)?.capability_meta?.[lastTool.name]?.completed_label_i18n,
        locale,
      )
    : null;

  let runningPhaseBase: string;
  if (waitingForQuestion) {
    runningPhaseBase = t.phaseWaitingQuestion;
  } else if (message.phase === "retry") {
    runningPhaseBase = t.phaseRetry.replace("{n}", String(message.phase_attempt ?? 1));
  } else if (message.phase === "tool_call") {
    runningPhaseBase = activityLabel ?? t.phaseToolCall.replace("{tool}", activeToolName ?? "tool");
  } else if (message.phase === "waiting_model") {
    runningPhaseBase = t.phaseWaitingModel;
  } else if (message.phase === "reasoning") {
    runningPhaseBase = t.phaseReasoning;
  } else if (activeToolName) {
    runningPhaseBase = activityLabel ?? t.phaseToolCall.replace("{tool}", activeToolName);
  } else {
    runningPhaseBase = t.thinkingLabel;
  }
  return { isToolStep, activePlugin, activeBg, runningPhaseBase, completedLabel };
}

/**
 * Quiet single-line live turn activity bar rendered directly below already-streamed
 * preamble/Part-1 text while a multi-step follow-up turn is still running (ala ChatGPT.com).
 */
export const LiveTurnActivity = memo(function LiveTurnActivity({
  message,
}: {
  message: UiMessage;
}) {
  const t = useT();
  const locale = useStore((s) => s.resolvedLocale);
  const plugins = useStore((s) => s.plugins);
  const reduce = useReducedMotion();
  const elapsedSec = useElapsedSeconds(message.started_at, message.duration_ms, true);
  const { isToolStep, activePlugin, activeBg, runningPhaseBase } = resolveTurnPhase(message, plugins, locale, t);
  const activeTask = (message.tasks ?? []).find((task) => task.status === "in_progress");

  return (
    <div
      role="status"
      data-testid="live-turn-activity"
      className="mt-2.5 inline-flex max-w-full flex-wrap items-center gap-2 rounded-lg border border-border/70 bg-surface2/50 px-2.5 py-1 text-[13px] text-fg2"
    >
      {isToolStep ? <ToolBadgeIcon plugin={activePlugin} /> : <ContinuumLoader />}
      <span className={cn("truncate font-medium", !reduce && "mono-thinking-shimmer")}>
        {runningPhaseBase}
      </span>
      {activeTask ? (
        <span
          data-testid="live-turn-active-task"
          className="truncate rounded border border-border bg-surface px-1.5 py-px text-[11px] text-fg2"
        >
          {activeTask.title}
        </span>
      ) : null}
      {activeBg ? (
        <span className="rounded border border-border bg-surface px-1.5 py-px font-mono text-[10px] text-fg2">
          bg: {activeBg.command || activeBg.id}
        </span>
      ) : null}
      <span className="shrink-0 font-mono text-[11px] font-medium tabular-nums text-mutedfg">
        {elapsedSec ?? 0}s
      </span>
    </div>
  );
});

/**
 * Claude.ai-style live thinking & action timeline: single-line live status
 * with ticking elapsed while streaming; collapses to a quiet 1-line
 * disclosure ("Thought for 7s ›") above the answer when done.
 */
export const ThinkingTimeline = memo(function ThinkingTimeline({
  message, running,
}: {
  message: UiMessage;
  running: boolean;
}) {
  const t = useT();
  const locale = useStore((s) => s.resolvedLocale);
  const plugins = useStore((s) => s.plugins);
  const reduce = useReducedMotion();
  const [open, setOpen] = useState(false);
  const userToggled = useRef(false);
  const elapsedSec = useElapsedSeconds(message.started_at, message.duration_ms, running);

  // Auto-collapse on completion unless the reader expanded it themselves.
  useEffect(() => {
    if (!running && !userToggled.current) setOpen(false);
  }, [running]);

  // Live reasoning on the existing channel opens while running so the
  // process is visible; a reader toggle is respected for the rest of the turn.
  useEffect(() => {
    if (running && message.reasoning && !userToggled.current) setOpen(true);
  }, [running, message.reasoning]);

  const tools = message.tool_calls ?? [];
  const bgTasks = message.bg_tasks ?? [];
  const tasks = message.tasks ?? [];
  const exitReason = message.exit_reason;
  const { isToolStep, activePlugin, runningPhaseBase, completedLabel } = resolveTurnPhase(message, plugins, locale, t);
  const headline = running
    ? `${runningPhaseBase} ${elapsedSec ?? 0}s`
    : completedLabel ??
      (elapsedSec != null
        ? t.thoughtFor.replace("{n}", String(elapsedSec))
        : t.thought);

  const hasTraceContent =
    Boolean(message.reasoning) ||
    tools.length > 0 ||
    bgTasks.length > 0 ||
    tasks.length > 0 ||
    Boolean(exitReason);
  if (!running && !hasTraceContent) return null;

  return (
    <div data-testid="reasoning-block" className="mb-2">
      <button
        type="button"
        aria-expanded={hasTraceContent ? open : undefined}
        onClick={() => {
          if (!hasTraceContent) return;
          userToggled.current = true;
          setOpen((v) => !v);
        }}
        className={cn(
          "inline-flex max-w-full items-center gap-2 rounded-md px-1 py-0.5 text-left text-[13px] transition-colors duration-150",
          running ? "text-fg" : "text-mutedfg hover:bg-surface2/50 hover:text-fg",
          !hasTraceContent && "cursor-default",
        )}
      >
        {running ? (isToolStep && activePlugin ? <ToolBadgeIcon plugin={activePlugin} /> : <ContinuumLoader />) : null}
        {running ? (
          <>
            <span className="sr-only" role="status">{headline}</span>
            <span aria-hidden="true" className="inline-flex min-w-0 items-center gap-1.5" data-testid="thinking-pill-text">
              <span className={cn("truncate font-medium", !reduce && "mono-thinking-shimmer")}>
                {runningPhaseBase}
              </span>
              <span className="shrink-0 font-mono text-[11px] font-medium tabular-nums text-mutedfg">
                {elapsedSec ?? 0}s
              </span>
            </span>
          </>
        ) : (
          <span className="font-medium">{headline}</span>
        )}
        {hasTraceContent ? (
          <ChevronDown
            className={cn(
              "size-3.5 shrink-0 text-mutedfg transition-transform duration-200 ease-out",
              open && "rotate-180",
            )}
            aria-hidden="true"
          />
        ) : null}
      </button>
      {running && elapsedSec != null && elapsedSec >= 45 ? (
        <p data-testid="thinking-long-hint" className="mt-1 px-1 text-[11px] text-mutedfg">
          {t.waitingLongHint}
        </p>
      ) : null}
      <AnimatePresence initial={false}>
        {open && hasTraceContent ? (
          <motion.div
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: "auto", opacity: 1 }}
            exit={{ height: 0, opacity: 0 }}
            transition={{ duration: reduce ? 0 : 0.2, ease: [0.22, 1, 0.36, 1] }}
            className="overflow-hidden"
          >
            <div className="mt-1.5 space-y-2 border-l-2 border-border/70 pl-3 text-xs leading-relaxed text-mutedfg">
              {message.reasoning ? <p className="whitespace-pre-wrap">{normalizeReasoningSpacing(message.reasoning)}</p> : null}
              {tools.map((tc) => (
                <div key={tc.id} className="space-y-0.5">
                  <p className="flex items-center gap-1.5 font-medium text-fg2">
                    <ToolBadgeIcon plugin={resolveToolPlugin(tc.name, tc.plugin_id, plugins)} size={12} />
                    <span className="font-mono text-[11px]">{tc.name}</span>
                    {tc.status ? (
                      <span className="rounded bg-surface2 px-1 py-px font-mono text-[10px] text-mutedfg">
                        {tc.status}
                      </span>
                    ) : null}
                    {tc.is_error ? <TriangleAlert className="size-3 text-err" aria-hidden="true" /> : null}
                  </p>
                  {tc.args != null && tc.args !== "" ? (
                    <pre className="overflow-x-auto font-mono text-[11px] text-mutedfg">{formatToolPayload(tc.args)}</pre>
                  ) : null}
                  {tc.result != null && tc.result !== "" ? (
                    <pre className="overflow-x-auto whitespace-pre-wrap font-mono text-[11px] text-mutedfg">{formatToolPayload(tc.result)}</pre>
                  ) : null}
                </div>
              ))}
              {bgTasks.map((bg) => (
                <div key={bg.id} data-testid={`bg-task-${bg.id}`} className="space-y-0.5">
                  <p className="flex flex-wrap items-center gap-1.5 font-medium text-fg2">
                    <span className="font-mono text-[11px]">{bg.command || bg.id}</span>
                    <span className="rounded border border-border bg-surface2 px-1.5 py-px font-mono text-[10px] text-fg2">
                      {bg.exit_code !== undefined ? `${bg.status} (${bg.exit_code})` : bg.status}
                    </span>
                  </p>
                  {bg.output_preview ? (
                    <pre className="overflow-x-auto whitespace-pre-wrap font-mono text-[11px] text-mutedfg">{bg.output_preview}</pre>
                  ) : null}
                </div>
              ))}
              {tasks.length > 0 ? (
                <ul data-testid="turn-task-list" className="space-y-1">
                  {tasks.map((task) => (
                    <li
                      key={task.id}
                      data-testid={`turn-task-${task.id}`}
                      className="flex flex-wrap items-center gap-1.5 text-[11px] text-fg2"
                    >
                      {task.status === "completed" ? (
                        <Check className="size-3 shrink-0 text-ok" aria-hidden="true" />
                      ) : task.status === "failed" ? (
                        <TriangleAlert className="size-3 shrink-0 text-err" aria-hidden="true" />
                      ) : (
                        <span
                          aria-hidden="true"
                          className={cn(
                            "size-2 shrink-0 rounded-full",
                            task.status === "in_progress" ? "bg-accent animate-pulse" : "bg-mutedfg/50",
                          )}
                        />
                      )}
                      <span className={cn("font-medium", task.status === "completed" && "text-mutedfg")}>
                        {task.title}
                      </span>
                      <span className="rounded bg-surface2 px-1 py-px font-mono text-[10px] text-mutedfg">
                        {task.status}
                      </span>
                      {task.detail ? <span className="text-mutedfg">— {task.detail}</span> : null}
                    </li>
                  ))}
                </ul>
              ) : null}
              {exitReason && exitReason !== "stop" ? (
                <p data-testid="turn-exit-badge" className="inline-flex items-center gap-1 rounded border border-border bg-surface2 px-1.5 py-0.5 font-mono text-[10px] text-fg2">
                  {exitReason === "stopped" || exitReason === "cancelled"
                    ? t.turnStopped
                    : exitReason === "awaiting_approval"
                      ? t.awaitingApprovalTrace
                      : `exit: ${exitReason}`}
                </p>
              ) : null}
            </div>
          </motion.div>
        ) : null}
      </AnimatePresence>
    </div>
  );
});

export function useIsMobileViewport(): boolean {
  const [mobile, setMobile] = useState(() =>
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia("(max-width: 639px)").matches
      : false,
  );
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const mq = window.matchMedia("(max-width: 639px)");
    setMobile(mq.matches);
    const onChange = (e: MediaQueryListEvent) => setMobile(e.matches);
    if (typeof mq.addEventListener === "function") {
      mq.addEventListener("change", onChange);
      return () => mq.removeEventListener("change", onChange);
    }
    return undefined;
  }, []);
  return mobile;
}

/** Quiet bottom-of-message toolbar: Copy, feedback, Share/Fork/Regenerate (collapsed on < 640px), relative time. */
export function MessageToolbar({
  text, createdAt, onRegenerate, onShare, onFork, running, messageId,
}: {
  text: string;
  createdAt?: string;
  onRegenerate?: () => void;
  onShare?: () => void;
  onFork?: () => void;
  running?: boolean;
  messageId?: string;
}) {
  const t = useT();
  const { isCopied, copyToClipboard } = useCopyToClipboard();
  const when = relativeTimeLabel(createdAt, t);
  const mobile = useIsMobileViewport();
  const [feedback, setFeedback] = useState<"a" | "b" | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const menuRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!menuOpen) return;
    const onDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) setMenuOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMenuOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [menuOpen]);
  const vote = (choice: "a" | "b") => {
    const previous = feedback;
    setFeedback(choice);
    void api.submitFeedback({ choice, message_id: messageId }).catch(() => setFeedback(previous));
  };
  const hasSecondary = Boolean(onShare || onFork || onRegenerate);
  return (
    <div className="mt-1 flex flex-wrap items-center gap-1 text-mutedfg" data-testid="message-toolbar">
      <Button
        type="button"
        variant="ghost"
        size="xs"
        aria-label={isCopied ? t.copied : t.copy}
        title={t.copy}
        onClick={() => copyToClipboard(text)}
      >
        {isCopied ? <Check className="size-3.5 text-ok" aria-hidden="true" /> : <Copy className="size-3.5" aria-hidden="true" />}
        <span aria-live="polite">{isCopied ? t.copied : t.copy}</span>
      </Button>
      {messageId ? (
        <>
          <Button
            type="button"
            variant="ghost"
            size="xs"
            data-testid="feedback-a"
            aria-label={t.feedbackHelpful}
            title={t.feedbackHelpful}
            aria-pressed={feedback === "a"}
            className={feedback === "a" ? "bg-surface2 text-fg" : undefined}
            onClick={() => vote("a")}
          >
            <ThumbsUp className="size-3.5" aria-hidden="true" />
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="xs"
            data-testid="feedback-b"
            aria-label={t.feedbackNotHelpful}
            title={t.feedbackNotHelpful}
            aria-pressed={feedback === "b"}
            className={feedback === "b" ? "bg-surface2 text-fg" : undefined}
            onClick={() => vote("b")}
          >
            <ThumbsDown className="size-3.5" aria-hidden="true" />
          </Button>
          {feedback ? <span className="text-[11px]">{t.feedbackRecorded}</span> : null}
        </>
      ) : null}
      {!mobile ? (
        <>
          {onShare ? (
            <Button
              type="button"
              variant="ghost"
              size="xs"
              data-testid="message-share-btn"
              aria-label={t.shareChat}
              title={t.shareChat}
              onClick={onShare}
            >
              <Share2 className="size-3.5" aria-hidden="true" />
            </Button>
          ) : null}
          {onFork ? (
            <Button
              type="button"
              variant="ghost"
              size="xs"
              data-testid="message-fork-btn"
              aria-label={t.forkFromHere}
              title={t.forkFromHere}
              disabled={running}
              onClick={onFork}
            >
              <GitBranch className="size-3.5" aria-hidden="true" />
            </Button>
          ) : null}
          {onRegenerate ? (
            <Button
              type="button"
              variant="ghost"
              size="xs"
              aria-label={t.regenerate}
              title={t.regenerate}
              disabled={running}
              onClick={onRegenerate}
            >
              <RotateCcw className="size-3.5" aria-hidden="true" /> {t.regenerate}
            </Button>
          ) : null}
        </>
      ) : hasSecondary ? (
        <div ref={menuRef} className="relative">
          <Button
            type="button"
            variant="ghost"
            size="xs"
            data-testid="message-toolbar-overflow"
            aria-haspopup="menu"
            aria-expanded={menuOpen}
            aria-label={t.moreActions}
            title={t.moreActions}
            onClick={() => setMenuOpen((o) => !o)}
          >
            <MoreHorizontal className="size-3.5" aria-hidden="true" />
          </Button>
          {menuOpen ? (
            <div
              role="menu"
              data-testid="message-toolbar-overflow-menu"
              className="absolute bottom-full left-0 z-30 mb-1 min-w-[164px] rounded-xl border border-border bg-surface p-1 shadow-xl"
            >
              {onShare ? (
                <button
                  type="button"
                  role="menuitem"
                  data-testid="message-share-btn"
                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs text-fg hover:bg-surface2"
                  onClick={() => { setMenuOpen(false); onShare(); }}
                >
                  <Share2 className="size-3.5 text-mutedfg" aria-hidden="true" />
                  <span>{t.shareChat}</span>
                </button>
              ) : null}
              {onFork ? (
                <button
                  type="button"
                  role="menuitem"
                  data-testid="message-fork-btn"
                  disabled={running}
                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs text-fg hover:bg-surface2 disabled:opacity-40"
                  onClick={() => { setMenuOpen(false); onFork(); }}
                >
                  <GitBranch className="size-3.5 text-mutedfg" aria-hidden="true" />
                  <span>{t.forkFromHere}</span>
                </button>
              ) : null}
              {onRegenerate ? (
                <button
                  type="button"
                  role="menuitem"
                  disabled={running}
                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs text-fg hover:bg-surface2 disabled:opacity-40"
                  onClick={() => { setMenuOpen(false); onRegenerate(); }}
                >
                  <RotateCcw className="size-3.5 text-mutedfg" aria-hidden="true" />
                  <span>{t.regenerate}</span>
                </button>
              ) : null}
            </div>
          ) : null}
        </div>
      ) : null}
      {when ? <span className="ml-1 text-[11px]" title={createdAt}>{when}</span> : null}
    </div>
  );
}

/** Inline source-domain pills (grounding), e.g. `docs.amqs.net`. */
export function SourcePills({ message }: { message: UiMessage }) {
  const domains = sourceDomains(message);
  if (domains.length === 0) return null;
  return (
    <div className="mb-1 flex flex-wrap gap-1.5" data-testid="source-pills" aria-label="sources">
      {domains.map((d) => (
        <span key={d} className="inline-flex items-center gap-1 rounded-full border border-border bg-surface px-2 py-0.5 text-[11px] text-fg2">
          <Globe className="size-3 text-mutedfg" aria-hidden="true" />
          {d}
        </span>
      ))}
    </div>
  );
}
