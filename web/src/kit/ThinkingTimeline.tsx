import { useReducedMotion } from "motion/react";
import { Check, ChevronDown, Copy, GitBranch, Globe, MoreHorizontal, RotateCcw, Share2, ThumbsDown, ThumbsUp } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { DICTS, type Dictionary } from "../i18n";
import { useCopyToClipboard } from "../lib/useCopyToClipboard";
import { api } from "../api/client";
import type { PluginInfo, ToolCallInfo, TurnView, UiMessage } from "../api/types";
import { useStore } from "../store";
import { appendReasoningChunk, cn, formatElapsedShort, normalizeReasoningSpacing } from "../lib/utils";
import { isTurnActive, statusLine, thoughtDurationMs, toolCallOf, type StatusLine } from "../lib/turnParts";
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

/** Localized label for one `statusLine()` result. */
function statusLabel(line: StatusLine, t: Dictionary, toolLabel: string | undefined): string {
  switch (line.label_key) {
    case "status.waiting_background": return t.waitingLabel;
    case "status.waiting_question": return t.phaseWaitingQuestion;
    case "status.waiting_approval": return t.awaitingApprovalTrace;
    case "status.retrying":
      return (line.args.max ? t.phaseRetryOf.replace("{max}", String(line.args.max)) : t.phaseRetry).replace("{n}", String(line.args.attempt ?? 1));
    case "status.stalled": return t.statusStalled;
    case "status.tool": return toolLabel ?? t.thinkingLabel;
    default: return t.thinkingLabel;
  }
}

/** Ticks `Date.now()` while `active` so the status line timer stays live. */
function useNow(active: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const id = setInterval(() => setNow(Date.now()), 500);
    return () => clearInterval(id);
  }, [active]);
  return now;
}

/**
 * The turn's one status line (active turns) or its "Thought for" disclosure (finished turns).
 * Both are pure functions of the message's `(status, parts, activity)`.
 */
export function OrderedTurnThought({ message, summary }: { message: UiMessage; summary?: string }) {
  const t = useT();
  const locale = useStore((s) => s.resolvedLocale);
  const plugins = useStore((s) => s.plugins);
  const reducedMotion = useReducedMotion();
  const active = isTurnActive(message);
  const now = useNow(active && !summary);
  const view: TurnView = {
    status: message.status ?? (message.pending ? "running" : "completed"),
    reason: message.park_reason,
    parts: message.parts ?? [],
    last_seq: 0,
  };
  // Before the first `turn.activity` frame the line counts from the message start.
  const startedMs = message.started_at ? Date.parse(message.started_at) : Number.NaN;
  const activity = message.activity ?? (Number.isFinite(startedMs)
    ? { kind: "model" as const, label_key: "activity.thinking", since_ms: startedMs, last_event_ms: now }
    : undefined);
  const line = !summary && active ? statusLine(view, activity, now) : null;
  const tools = (message.parts ?? []).flatMap((part) => part.kind === "tool" ? [toolCallOf(part)] : []);
  const toolCount = tools.length;
  const summaryLine = summary || (toolCount > 0 ? t.toolActivitySummary.replace("{n}", String(toolCount)) : "");
  const reasoning = message.reasoning?.trim() ?? "";
  // "Thought for" sums model time only: waiting on the user never counts (U6).
  const thoughtMs = thoughtDurationMs(message.parts ?? []);
  const label = thoughtMs <= 0 ? t.thought : t.thoughtFor.replace("{n}", String(Math.max(1, Math.round(thoughtMs / 1000))));

  if (line) {
    const activeTool = line.args.tool ? tools.findLast((tool) => tool.name === line.args.tool) : undefined;
    const toolLabel = activeTool ? toolStepLabel(activeTool, plugins, locale) : undefined;
    const waiting = line.icon === "wait";
    return (
      <div role="status" data-testid="ordered-turn-status" data-status-line={line.label_key} className="flex items-center gap-2 text-[13px] text-mutedfg">
        {waiting ? <ContinuumStaticEmblem /> : <ContinuumLoader />}
        <span className={cn(!waiting && !reducedMotion && "mono-thinking-shimmer")}>{statusLabel(line, t, toolLabel)}</span>
        {waiting
          ? <span data-testid="waiting-elapsed" className="tabular-nums">· {formatElapsedShort(Math.floor(line.elapsed_ms / 1000))}</span>
          : <span className="tabular-nums">· {Math.floor(line.elapsed_ms / 1000)}s</span>}
      </div>
    );
  }
  if (active && !summary) return null;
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
