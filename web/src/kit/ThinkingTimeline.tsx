import { AnimatePresence, motion, useReducedMotion } from "motion/react";
import { Check, ChevronDown, Copy, GitBranch, Globe, MoreHorizontal, RotateCcw, Share2, ThumbsDown, ThumbsUp } from "lucide-react";
import { memo, useEffect, useRef, useState } from "react";
import { DICTS, type Dictionary } from "../i18n";
import { useCopyToClipboard } from "../lib/useCopyToClipboard";
import { api } from "../api/client";
import type { PluginInfo, ToolCallInfo, TurnStepInfo, UiMessage } from "../api/types";
import { seedTurnSteps, useStore } from "../store";
import { appendReasoningChunk, cn, formatElapsedShort, normalizeReasoningSpacing } from "../lib/utils";
import { isTurnWaiting } from "../lib/turnParts";
export { appendReasoningChunk };
import { Button } from "./ui/button";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

const LOOPBACK_HOSTS = new Set(["localhost", "[::1]", "0.0.0.0"]);

/** Domains backing an answer: explicit `sources` + URLs in tool results. */
export function sourceDomains(message: Pick<UiMessage, "sources" | "tool_calls" | "text">): string[] {
  const out = new Set<string>();
  const add = (raw: string) => {
    try {
      const host = new URL(raw.startsWith("http") ? raw : `https://${raw}`).hostname;
      // Loopback services are tool plumbing, not sources (U15).
      if (host && !LOOPBACK_HOSTS.has(host) && !host.startsWith("127.")) out.add(host);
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
 * ribbon (`Mono_Brand_Kit/02_Logo/SVG/mono-symbol-flat-on-light.svg`) with a
 * calm flowing stroke and zero scale/opacity pulsing.
 */
export function ContinuumLoader({ className }: { className?: string }) {
  const reduce = useReducedMotion();
  return (
    <span
      className={cn(
        "relative inline-flex h-4 w-7 shrink-0 items-center justify-center text-fg",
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

function ContinuumStaticEmblem() {
  return (
    <span className="inline-flex h-4 w-5 shrink-0 items-center justify-center text-mutedfg" aria-hidden="true">
      <svg viewBox="-2 -2 178.88 96.88" className="h-3 w-5 overflow-visible" fill="none" aria-hidden="true">
        <path
          d="M97.25 24.81C106.03 16.67 114.30 7.62 125.60 2.91C142.26 -4.03 158.39 2.09 167.26 17.55C179.67 39.16 178.08 76.99 153.09 89.15C144.81 93.18 135.74 93.54 126.98 90.83C111.53 86.07 99.50 73.02 88.86 61.45C85.21 57.48 81.98 53.40 77.50 50.31C74.79 53.47 71.96 56.52 69.25 59.69C56.82 74.27 35.45 99.62 13.91 87.40C8.50 84.33 4.39 79.44 2.16 73.65C-7.02 49.88 15.33 16.20 36.11 5.18C46.12 -0.13 58.60 -1.43 69.20 2.74C80.47 7.17 87.97 16.43 96.68 24.36Z"
          stroke="currentColor"
          strokeWidth={12}
          strokeLinejoin="round"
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

/** Total-turn elapsed seconds: live tick from `started_at` while running;
 * `duration_ms`, else `finished_at - started_at`, once done. */
export function useElapsedSeconds(
  startedAt: string | undefined,
  durationMs: number | undefined,
  running: boolean,
  finishedAt?: string,
): number | null {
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
  if (durationMs != null) return Math.round(durationMs / 1000);
  const finishedMs = finishedAt ? Date.parse(finishedAt) : Number.NaN;
  if (Number.isFinite(parsedStart) && Number.isFinite(finishedMs)) {
    return Math.max(0, Math.round((finishedMs - parsedStart) / 1000));
  }
  return null;
}

/** Chronological steps to render interleaved (#21): stored `steps[]` when
 * present, otherwise one legacy step seeded from flat reasoning/tool_calls. */
export function buildTimelineSteps(message: UiMessage): TurnStepInfo[] {
  const stored = (message.steps ?? []).filter(
    (st) =>
      Boolean(st.reasoning && st.reasoning.trim().length > 0) ||
      Boolean(st.tool_calls && st.tool_calls.length > 0),
  );
  if (stored.length > 0) {
    const stepToolIds = new Set(stored.flatMap((st) => (st.tool_calls ?? []).map((tc) => tc.id)));
    const orphanTools = (message.tool_calls ?? []).filter((tc) => !stepToolIds.has(tc.id));
    const hasStepReasoning = stored.some((st) => Boolean(st.reasoning && st.reasoning.trim().length > 0));
    const result = stored.map((st) => ({ ...st, tool_calls: st.tool_calls ? [...st.tool_calls] : [] }));
    if (!hasStepReasoning && message.reasoning?.trim()) {
      result[0] = { ...result[0], reasoning: message.reasoning };
    }
    if (orphanTools.length > 0) {
      const last = result[result.length - 1];
      result[result.length - 1] = {
        ...last,
        tool_calls: [...(last.tool_calls ?? []), ...orphanTools],
      };
    }
    return result;
  }
  return seedTurnSteps({
    steps: undefined,
    reasoning: message.reasoning?.trim() ? message.reasoning : undefined,
    tool_calls: message.tool_calls,
    text: message.text,
  });
}

/** True when every question is answered/dismissed, visible text exists, and
 * the phase is still a live reasoning/retry label — the stuck case (#6). */
export function isQuestionSettledStuck(message: UiMessage): boolean {
  const questions = message.questions ?? [];
  if (questions.length === 0) return false;
  if (!questions.every((q) => q.answered || q.dismissed)) return false;
  if (!message.text?.trim()) return false;
  return (
    message.phase === "reasoning" ||
    message.phase === "retry" ||
    message.phase === "waiting_for_question" ||
    message.phase === "waiting_model"
  );
}

/** Plain step label for one tool call: localized completed/activity label
 * from the call or its plugin capability meta, falling back to the raw name. */
export function toolStepLabel(tc: ToolCallInfo, plugins: readonly PluginInfo[], locale: string, fallback = tc.name): string {
  const plugin = resolveToolPlugin(tc.name, tc.plugin_id, plugins);
  const isDone = !tc.is_error && (tc.status === "done" || tc.status === "ok" || (tc.result != null && tc.result !== ""));
  const label = isDone
    ? pickLocalizedLabel(tc.completed_label_i18n, locale) ??
      pickLocalizedLabel(plugin?.capability_meta?.[tc.name]?.completed_label_i18n, locale)
    : pickLocalizedLabel(tc.activity_label_i18n, locale) ??
      pickLocalizedLabel(plugin?.capability_meta?.[tc.name]?.activity_label_i18n, locale);
  return label ?? fallback;
}

export function OrderedTurnThought({ message, summary }: { message: UiMessage; summary?: string }) {
  const t = useT();
  const reducedMotion = useReducedMotion();
  const waiting = isTurnWaiting(message.phase);
  const running = Boolean(message.pending && !waiting);
  // A parked turn (approval/question/background) is `pending: false` but still
  // alive: keep a status row with its own ticking wait timer.
  const showStatus = !summary && (message.pending || waiting);
  const elapsed = useElapsedSeconds(message.started_at, message.duration_ms, running, message.finished_at);
  const waitElapsed = useElapsedSeconds(message.waiting_since ?? message.started_at, undefined, waiting, undefined);
  const tools = (message.parts ?? []).flatMap((part) => part.kind === "tool" ? [part.tool_call] : []);
  const toolCount = tools.length;
  const summaryLine = summary || (toolCount > 0 ? t.toolActivitySummary.replace("{n}", String(toolCount)) : "");
  const reasoning = message.reasoning?.trim() ?? "";
  const label = elapsed == null ? t.thought : t.thoughtFor.replace("{n}", String(elapsed));
  const status = message.phase === "waiting_background" ? t.waitingLabel
    : message.phase === "waiting_for_question" || message.phase === "waiting_question" ? t.phaseWaitingQuestion
    : waiting ? t.awaitingApprovalTrace
    : t.thinkingLabel;

  if (showStatus) {
    return (
      <div role="status" data-testid="ordered-turn-status" className="flex items-center gap-2 text-[13px] text-mutedfg">
        {running ? <ContinuumLoader /> : <ContinuumStaticEmblem />}
        <span className={cn(running && !reducedMotion && "mono-thinking-shimmer")}>{status}</span>
        {running ? <span className="tabular-nums">· {elapsed ?? 0}s</span> : null}
        {waiting ? <span data-testid="waiting-elapsed" className="tabular-nums">· {formatElapsedShort(waitElapsed ?? 0)}</span> : null}
      </div>
    );
  }
  if (!summaryLine && !reasoning) return null;
  return (
    <details data-testid="reasoning-block" className="group text-[13px] text-mutedfg">
      <summary className="flex w-fit cursor-pointer list-none items-center gap-1.5 rounded-md px-1 py-0.5 hover:bg-surface2/50 hover:text-fg [&::-webkit-details-marker]:hidden">
        <ContinuumStaticEmblem />
        <span>{message.pending ? t.thought : label}</span>
        <ChevronDown className="size-3.5 transition-transform group-open:rotate-180" aria-hidden="true" />
      </summary>
      <div data-testid="thought-trace" className="mt-1 max-h-80 overflow-auto whitespace-pre-wrap break-words border-l border-border/60 pl-3 text-xs">
        {reasoning ? (
          <p data-testid="thought-reasoning">{normalizeReasoningSpacing(reasoning)}</p>
        ) : summaryLine ? (
          <p>{summaryLine}</p>
        ) : null}
      </div>
    </details>
  );
}

/** One tool call as a plain one-line step label inside expanded Thought:
 * `› <localized label>` — no icon, border, chip, or payload dump. */
function ToolCallRow({ tc, plugins, locale }: { tc: ToolCallInfo; plugins: readonly PluginInfo[]; locale: string }) {
  const statusSuffix = tc.status ? ` · ${tc.status}` : "";
  return (
    <p data-testid="tool-call-row">
      › {toolStepLabel(tc, plugins, locale)}
      {statusSuffix}
    </p>
  );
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
  const flatTools = message.tool_calls ?? [];
  const tools = flatTools.length > 0
    ? flatTools
    : (message.steps ?? []).flatMap((s) => s.tool_calls ?? []);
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
    // Never surface a raw capability id: generic phase status when the
    // plugin provides no localized activity label.
    runningPhaseBase = activityLabel ?? t.thinkingLabel;
  } else if (message.phase === "waiting_model") {
    runningPhaseBase = t.phaseWaitingModel;
  } else if (message.phase === "reasoning") {
    runningPhaseBase = t.phaseReasoning;
  } else if (activeToolName) {
    runningPhaseBase = activityLabel ?? t.thinkingLabel;
  } else {
    runningPhaseBase = t.thinkingLabel;
  }
  return { isToolStep, activePlugin, activeBg, runningPhaseBase, completedLabel };
}

/**
 * Loop status line (Wave 5.1): exactly one muted plain-text line directly
 * below the opening text while the turn runs — `› <step label> · Ns` with
 * the total-turn elapsed. No card, border, background, or icon; the label
 * updates in place per step and the line disappears on completion.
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
  const elapsedSec = useElapsedSeconds(message.started_at, message.duration_ms, true, message.finished_at);
  const { activeBg, runningPhaseBase } = resolveTurnPhase(message, plugins, locale, t);

  // A settled question must not keep a stuck live label alive (#6).
  if (isQuestionSettledStuck(message)) return null;

  return (
    <div
      role="status"
      data-testid="live-turn-activity"
      className="mt-1 flex max-w-full flex-wrap items-center gap-1.5 text-[13px] text-mutedfg"
    >
      <span aria-hidden="true">›</span>{" "}
      <span className={cn("min-w-0 truncate", !reduce && "mono-thinking-shimmer")}>
        {runningPhaseBase}
      </span>
      {activeBg ? (
        <> <span className="truncate">bg: {activeBg.command || activeBg.id}</span></>
      ) : null}{" "}
      <span className="shrink-0 tabular-nums">· {elapsedSec ?? 0}s</span>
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
  const elapsedSec = useElapsedSeconds(message.started_at, message.duration_ms, running, message.finished_at);

  useEffect(() => {
    userToggled.current = false;
    if (!running) setOpen(false);
  }, [message.id]);

  // Auto-collapse on completion unless the reader expanded it themselves.
  useEffect(() => {
    if (!running && !userToggled.current) setOpen(false);
  }, [running]);

  // Live reasoning on the existing channel opens while running so the
  // process is visible; a reader toggle is respected for the rest of the turn.
  useEffect(() => {
    if (running && message.reasoning?.trim() && !userToggled.current) setOpen(true);
  }, [running, message.reasoning]);

  const tools = message.tool_calls ?? [];
  const bgTasks = message.bg_tasks ?? [];
  const exitReason = message.exit_reason;
  const timelineSteps = buildTimelineSteps(message);
  // A settled question escapes the stuck live label even if `pending` lingers (#6).
  const effectiveRunning = running && !isQuestionSettledStuck(message);
  // Header timer is always the total turn elapsed (never a per-step slice).
  const headline = effectiveRunning
    ? `${t.thinkingLabel} · ${elapsedSec ?? 0}s`
    : elapsedSec != null
      ? t.thoughtFor.replace("{n}", String(elapsedSec))
      : t.thought;

  const approvalBadgeLabel =
    message.approval_state === "approved" || exitReason === "approved"
      ? t.approvedBadge
      : message.approval_state === "denied" || exitReason === "denied"
        ? t.deniedBadge
        : message.approval_state === "awaiting_approval" || exitReason === "awaiting_approval"
          ? t.awaitingApprovalTrace
          : null;

  const { runningPhaseBase } = resolveTurnPhase(message, plugins, locale, t);
  const hasReasoning =
    Boolean(message.reasoning?.trim()) ||
    timelineSteps.some((st) => Boolean(st.reasoning?.trim()));
  const hasTools =
    timelineSteps.some((st) => (st.tool_calls?.length ?? 0) > 0) ||
    tools.length > 0;
  const hasExitNote =
    Boolean(approvalBadgeLabel) ||
    Boolean(exitReason && exitReason !== "stop");
  const hasTraceContent =
    hasReasoning ||
    hasTools ||
    bgTasks.length > 0 ||
    hasExitNote;
  const canShowCompleted = hasTraceContent || elapsedSec != null;
  if (!effectiveRunning && !canShowCompleted) return null;

  return (
    <div data-testid="reasoning-block" className="mb-1">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => {
          userToggled.current = true;
          setOpen((v) => !v);
        }}
        className={cn(
          "inline-flex max-w-full items-center gap-1.5 rounded-md px-1 py-0.5 text-left text-[13px] transition-colors duration-150",
          effectiveRunning ? "text-fg hover:bg-surface2/50" : "text-mutedfg hover:bg-surface2/50 hover:text-fg",
        )}
      >
        {effectiveRunning ? (
          <ContinuumLoader />
        ) : (
          <ContinuumStaticEmblem />
        )}
        {effectiveRunning ? (
          <>
            <span className="sr-only" role="status">{headline}</span>
            <span aria-hidden="true" className="inline-flex min-w-0 items-center gap-1.5" data-testid="thinking-pill-text">
              <span className={cn("truncate font-medium", !reduce && "mono-thinking-shimmer")}>
                {t.thinkingLabel}
              </span>{" "}
              <span className="shrink-0 tabular-nums">· {elapsedSec ?? 0}s</span>
            </span>
          </>
        ) : (
          <span className="font-medium">{headline}</span>
        )}
        <ChevronDown
          className={cn(
            "size-3.5 shrink-0 text-mutedfg transition-transform duration-200 ease-out",
            open && "rotate-180",
          )}
          aria-hidden="true"
        />
      </button>
      {effectiveRunning && elapsedSec != null && elapsedSec >= 45 ? (
        <p data-testid="thinking-long-hint" className="mt-0.5 px-1 text-[11px] text-mutedfg">
          {t.waitingLongHint}
        </p>
      ) : null}
      <AnimatePresence initial={false}>
        {open ? (
          <motion.div
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: "auto", opacity: 1 }}
            exit={{ height: 0, opacity: 0 }}
            transition={{ duration: reduce ? 0 : 0.2, ease: [0.22, 1, 0.36, 1] }}
            className="overflow-hidden"
          >
            <div data-testid="thought-trace" className="mt-1 max-h-80 space-y-1 overflow-y-auto pr-1 text-xs leading-relaxed text-mutedfg">
              <div className="space-y-1 border-l border-border/60 pl-3">
                {timelineSteps.map((step, stepIdx) => (
                  <div key={step.id || `step-${stepIdx + 1}`} data-testid="turn-step" data-step-index={stepIdx + 1} className="space-y-1">
                    {step.reasoning?.trim() ? (
                      <p className="whitespace-pre-wrap">{normalizeReasoningSpacing(step.reasoning)}</p>
                    ) : null}
                    {(step.tool_calls ?? []).map((tc) => (
                      <ToolCallRow key={tc.id} tc={tc} plugins={plugins} locale={locale} />
                    ))}
                  </div>
                ))}
                {timelineSteps.length === 0 && message.reasoning?.trim() ? (
                  <p className="whitespace-pre-wrap">{normalizeReasoningSpacing(message.reasoning)}</p>
                ) : null}
                {timelineSteps.length === 0 && tools.map((tc) => (
                  <ToolCallRow key={tc.id} tc={tc} plugins={plugins} locale={locale} />
                ))}
                {bgTasks.map((bg) => (
                  <div key={bg.id} data-testid={`bg-task-${bg.id}`} className="space-y-0.5">
                    <p>
                      › {bg.command || bg.id} · {bg.exit_code !== undefined ? `${bg.status} (${bg.exit_code})` : bg.status}
                    </p>
                    {bg.output_preview ? (
                      <pre className="overflow-x-auto whitespace-pre-wrap font-mono text-[11px] text-mutedfg">{bg.output_preview}</pre>
                    ) : null}
                  </div>
                ))}
                {approvalBadgeLabel ? (
                  <p data-testid="turn-exit-badge">
                    › {approvalBadgeLabel}
                  </p>
                ) : exitReason && exitReason !== "stop" ? (
                  <p data-testid="turn-exit-badge">
                    › {exitReason === "stopped" || exitReason === "cancelled"
                      ? t.turnStopped
                      : `exit: ${exitReason}`}
                  </p>
                ) : null}
                {!hasTraceContent ? (
                  <p data-testid="thought-summary-fallback">
                    {effectiveRunning ? runningPhaseBase : t.thoughtNoDetails}
                  </p>
                ) : null}
              </div>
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

/**
 * Quiet bottom-of-message toolbar: icon-only Copy, feedback, Share/Fork/Regenerate
 * (collapsed on < 640px), relative time. `revealOnHover` hides it until the
 * message is hovered/focused on pointer desktops (always shown on touch/mobile).
 */
export function MessageToolbar({
  text, createdAt, onRegenerate, onShare, onFork, running, messageId, revealOnHover = false,
}: {
  revealOnHover?: boolean;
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
    <div className={cn("mt-1 flex flex-wrap items-center gap-0.5 text-mutedfg", revealOnHover && "mono-hover-actions")} data-testid="message-toolbar">
      <Button
        type="button"
        variant="ghost"
        size="icon-sm"
        aria-label={isCopied ? t.copied : t.copy}
        title={t.copy}
        onClick={() => copyToClipboard(text)}
      >
        {isCopied ? <Check className="size-3.5 text-ok" aria-hidden="true" /> : <Copy className="size-3.5" aria-hidden="true" />}
        <span className="sr-only" aria-live="polite">{isCopied ? t.copied : ""}</span>
      </Button>
      {messageId ? (
        <>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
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
            size="icon-sm"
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
              size="icon-sm"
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
              size="icon-sm"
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
              size="icon-sm"
              aria-label={t.regenerate}
              title={t.regenerate}
              disabled={running}
              onClick={onRegenerate}
            >
              <RotateCcw className="size-3.5" aria-hidden="true" />
            </Button>
          ) : null}
        </>
      ) : hasSecondary ? (
        <div ref={menuRef} className="relative">
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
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
