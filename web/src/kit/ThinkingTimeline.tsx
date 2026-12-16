import { AnimatePresence, motion, useReducedMotion } from "motion/react";
import { Check, ChevronDown, Copy, Globe, RotateCcw, TriangleAlert, Wrench } from "lucide-react";
import { memo, useEffect, useRef, useState } from "react";
import { DICTS, type Dictionary } from "../i18n";
import { useCopyToClipboard } from "../lib/useCopyToClipboard";
import type { UiMessage } from "../api/types";
import { useStore } from "../store";
import { appendReasoningChunk, cn, normalizeReasoningSpacing } from "@/lib/utils";
export { appendReasoningChunk };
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

function toolHeadline(name: string): "search" | "tool" {
  return /search|web|browse/i.test(name) ? "search" : "tool";
}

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
  const reduce = useReducedMotion();
  const [open, setOpen] = useState(false);
  const userToggled = useRef(false);
  const mountStart = useRef<number>(Date.now());
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    if (!running) return;
    setNow(Date.now());
    const id = setInterval(() => setNow(Date.now()), 500);
    return () => clearInterval(id);
  }, [running]);

  // Auto-collapse on completion unless the reader expanded it themselves.
  useEffect(() => {
    if (!running && !userToggled.current) setOpen(false);
  }, [running]);

  // Live reasoning on the existing channel opens while running so the
  // process is visible; a reader toggle is respected for the rest of the turn.
  useEffect(() => {
    if (running && message.reasoning && !userToggled.current) setOpen(true);
  }, [running, message.reasoning]);

  const parsedStart = message.started_at ? Date.parse(message.started_at) : Number.NaN;
  const startMs = Number.isFinite(parsedStart) ? parsedStart : mountStart.current;
  const elapsedSec = running
    ? Math.max(0, Math.floor((now - startMs) / 1000))
    : message.duration_ms != null
      ? Math.round(message.duration_ms / 1000)
      : null;

  const tools = message.tool_calls ?? [];
  const lastTool = tools.at(-1);
  const isSearch = lastTool ? toolHeadline(lastTool.name) === "search" : false;
  let runningPhaseBase: string | null = null;
  if (running) {
    if (message.phase === "retry") {
      runningPhaseBase = t.phaseRetry.replace("{n}", String(message.phase_attempt ?? 1));
    } else if (message.phase === "tool_call") {
      runningPhaseBase = t.phaseToolCall.replace("{tool}", message.phase_tool ?? lastTool?.name ?? "tool");
    } else if (message.phase === "waiting_model") {
      runningPhaseBase = t.phaseWaitingModel;
    } else if (message.phase === "reasoning") {
      runningPhaseBase = t.phaseReasoning;
    } else if (isSearch) {
      runningPhaseBase = t.searchingWeb;
    } else if (lastTool) {
      runningPhaseBase = lastTool.name;
    } else {
      runningPhaseBase = t.thinkingLabel;
    }
  }
  const headline = running
    ? `${runningPhaseBase} ${elapsedSec ?? 0}s`
    : isSearch
      ? t.searchedWeb
      : elapsedSec != null
        ? t.thoughtFor.replace("{n}", String(elapsedSec))
        : t.thought;

  const hasTraceContent = Boolean(message.reasoning) || tools.length > 0;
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
        {running ? <ContinuumLoader /> : null}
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
                    <Wrench className="size-3 text-mutedfg" aria-hidden="true" />
                    <span className="font-mono text-[11px]">{tc.name}</span>
                    {tc.is_error ? <TriangleAlert className="size-3 text-err" aria-hidden="true" /> : null}
                  </p>
                  {tc.args != null && tc.args !== "" ? (
                    <pre className="overflow-x-auto font-mono text-[11px] text-mutedfg">{typeof tc.args === "string" ? tc.args : JSON.stringify(tc.args, null, 2)}</pre>
                  ) : null}
                  {tc.result != null && tc.result !== "" ? (
                    <pre className="overflow-x-auto whitespace-pre-wrap font-mono text-[11px] text-mutedfg">{typeof tc.result === "string" ? tc.result : JSON.stringify(tc.result, null, 2)}</pre>
                  ) : null}
                </div>
              ))}
            </div>
          </motion.div>
        ) : null}
      </AnimatePresence>
    </div>
  );
});

/** Quiet bottom-of-message toolbar: Copy, Regenerate, relative time. */
export function MessageToolbar({
  text, createdAt, onRegenerate, running,
}: {
  text: string;
  createdAt?: string;
  onRegenerate?: () => void;
  running?: boolean;
}) {
  const t = useT();
  const { isCopied, copyToClipboard } = useCopyToClipboard();
  const when = relativeTimeLabel(createdAt, t);
  return (
    <div className="mt-1 flex items-center gap-1 text-mutedfg" data-testid="message-toolbar">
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
