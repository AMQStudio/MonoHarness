import { Check, ChevronDown, CircleSlash, FileText, Loader2, X } from "lucide-react";
import { useEffect, useState, type ReactNode } from "react";
import type { Artifact, BgTaskInfo, ToolCallInfo, TurnPart, TurnTaskInfo } from "../api/types";
import { SandboxedHtmlPreview } from "./InlineDiagram";
import { useMonoApi } from "./MonoClientProvider";
import { DICTS, type Dictionary } from "../i18n";
import { cn, formatElapsedShort, normalizeReasoningSpacing } from "../lib/utils";
import { jobOf, thoughtDurationMs, toolCallOf, type TurnSegment } from "../lib/turnParts";
import { useStore } from "../store";
import { toolStepLabel, useIsMobileViewport } from "./ThinkingTimeline";
import { Button } from "./ui/button";

/** Keyboard users must be able to focus and scroll overflowing output regions. */
const SCROLLABLE_TAB_INDEX = 0;

type StatusTone = "done" | "failed" | "stopped" | "blocked" | "pending" | "running";

function statusTone(status: string | undefined): StatusTone {
  switch (status) {
    case "ok":
    case "done":
    case "completed":
    case "exited": return "done";
    case "error":
    case "denied":
    case "refused":
    case "failed": return "failed";
    case "cancelled":
    case "killed":
    case "lost":
    case "stopped": return "stopped";
    case "hold":
    case "held":
    case "awaiting_approval":
    case "blocked": return "blocked";
    case "pending": return "pending";
    default: return "running";
  }
}

function toneLabel(tone: StatusTone, t: Dictionary): string {
  const labels: Record<StatusTone, string> = {
    done: t.activityCompleted,
    failed: t.activityFailed,
    stopped: t.activityStopped,
    blocked: t.activityBlocked,
    pending: t.activityPending,
    running: t.activityRunning,
  };
  return labels[tone];
}

function activityStatus(status: string | undefined, t: Dictionary): string {
  return toneLabel(statusTone(status), t);
}

/** Statuses that need attention keep visible text; routine ones are an icon (label for AT only). */
const TONE_NEEDS_TEXT = new Set<StatusTone>(["failed", "blocked", "stopped"]);

function StatusIcon({ tone }: { tone: StatusTone }) {
  const cls = "size-3.5 shrink-0";
  switch (tone) {
    case "done": return <Check className={cn(cls, "text-mutedfg")} aria-hidden="true" />;
    case "failed": return <X className={cn(cls, "text-err")} aria-hidden="true" />;
    case "stopped":
    case "blocked": return <CircleSlash className={cn(cls, tone === "blocked" ? "text-warn" : "text-mutedfg")} aria-hidden="true" />;
    case "pending": return <span className={cn(cls, "inline-block rounded-full border border-borderstrong")} aria-hidden="true" />;
    default: return <Loader2 className={cn(cls, "animate-spin text-mutedfg motion-reduce:animate-none")} aria-hidden="true" />;
  }
}

/** Status text only when it needs attention; otherwise the label is exposed to assistive tech only. */
function StatusText({ tone, t }: { tone: StatusTone; t: Dictionary }) {
  const label = toneLabel(tone, t);
  if (!TONE_NEEDS_TEXT.has(tone)) return <span className="sr-only">{label}</span>;
  return <span className={cn("shrink-0", tone === "failed" ? "text-err" : tone === "blocked" ? "text-fg2" : "text-mutedfg")}>{label}</span>;
}

const CLAMP_LINES = 6;
const CLAMP_CHARS = 480;

function needsClamp(text: string): boolean {
  if (text.length > CLAMP_CHARS) return true;
  let lines = 1;
  for (const ch of text) {
    if (ch === "\n" && ++lines > CLAMP_LINES) return true;
  }
  return false;
}

/** Long tool text is clamped to ~6 lines with an explicit Show more toggle (no inner scroll region). */
function ClampedPre({ text, className }: { text: string; className?: string }) {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const [expanded, setExpanded] = useState(false);
  const long = needsClamp(text);
  return (
    <div className="mt-0.5">
      <pre className={cn("whitespace-pre-wrap break-words font-mono", long && !expanded && "line-clamp-6", className)}>{text}</pre>
      {long ? (
        <button
          type="button"
          aria-expanded={expanded}
          onClick={() => setExpanded((v) => !v)}
          className="mt-0.5 rounded text-[11px] font-medium text-fg2 underline-offset-2 hover:text-fg hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          {expanded ? t.showLess : t.showMore}
        </button>
      ) : null}
    </div>
  );
}

function isUrlDelimiter(ch: string): boolean {
  return /\s/.test(ch) || "\"')]>,;".includes(ch);
}

function redactUrlPrefix(text: string, prefix: string, replacement: string): string {
  let out = text;
  for (;;) {
    const idx = out.indexOf(prefix);
    if (idx < 0) return out;
    let end = idx + prefix.length;
    while (end < out.length && !isUrlDelimiter(out[end])) end += 1;
    out = `${out.slice(0, idx)}${replacement}${out.slice(end)}`;
  }
}

/** Redacts internal loopback service URLs and XML namespace URLs from tool display text. */
function sanitizeToolText(text: string): string {
  let out = text;
  for (const prefix of [
    "http://127.0.0.1",
    "https://127.0.0.1",
    "http://localhost",
    "https://localhost",
    "http://[::1]",
    "https://[::1]",
  ]) {
    out = redactUrlPrefix(out, prefix, "[internal service]");
  }
  for (const prefix of [
    "http://schemas.openxmlformats.org",
    "https://schemas.openxmlformats.org",
    "http://schemas.microsoft.com",
    "https://schemas.microsoft.com",
    "http://www.w3.org/",
    "https://www.w3.org/",
  ]) {
    out = redactUrlPrefix(out, prefix, "[xml namespace]");
  }
  for (;;) {
    const idx = out.indexOf("schemas.openxmlformats.org");
    if (idx < 0) break;
    out = `${out.slice(0, idx)}[xml namespace]${out.slice(idx + "schemas.openxmlformats.org".length)}`;
  }
  return out;
}

function parseMaybeJson(value: unknown): unknown {
  if (typeof value !== "string") return value;
  const trimmed = value.trim();
  if (!trimmed || (trimmed[0] !== "{" && trimmed[0] !== "[")) return value;
  try {
    return JSON.parse(trimmed) as unknown;
  } catch {
    return value;
  }
}

function ScalarValue({ value }: { value: unknown }) {
  if (value == null) return null;
  if (typeof value === "string") {
    return <span className="break-words">{sanitizeToolText(value)}</span>;
  }
  if (typeof value === "number" || typeof value === "boolean") {
    return <span className="tabular-nums">{String(value)}</span>;
  }
  return <span className="break-words font-mono">{sanitizeToolText(JSON.stringify(value))}</span>;
}

function ToolPayloadView({ label, value, t }: { label: string; value: unknown; t: Dictionary }) {
  const parsed = parseMaybeJson(value);
  if (parsed == null || parsed === "") return null;
  if (typeof parsed === "string") {
    return (
      <div>
        <p className="font-medium">{label}</p>
        <ClampedPre text={sanitizeToolText(parsed).slice(0, 4000)} />
      </div>
    );
  }
  if (Array.isArray(parsed)) {
    return (
      <div>
        <p className="font-medium">{label}</p>
        <ul className="mt-0.5 space-y-0.5">
          {parsed.slice(0, 20).map((item, index) => (
            <li key={index} className="break-words font-mono">
              <ScalarValue value={item} />
            </li>
          ))}
        </ul>
      </div>
    );
  }
  if (typeof parsed === "object") {
    const obj = parsed as Record<string, unknown>;
    const command = typeof obj.command === "string" ? obj.command : undefined;
    const stdout = typeof obj.stdout === "string" ? obj.stdout : undefined;
    const stderr = typeof obj.stderr === "string" ? obj.stderr : undefined;
    const exitCode = typeof obj.exit_code === "number" ? obj.exit_code : undefined;
    const cwd = typeof obj.cwd === "string" ? obj.cwd : undefined;
    const hasToolShape =
      command !== undefined ||
      stdout !== undefined ||
      stderr !== undefined ||
      exitCode !== undefined;
    if (hasToolShape) {
      return (
        <div className="space-y-1.5">
          <p className="font-medium">{label}</p>
          {command ? (
            <div>
              <p className="text-[11px] text-mutedfg">{t.toolCommand}</p>
              <ClampedPre text={sanitizeToolText(command)} className="rounded-md bg-surface2/60 px-2 py-1" />
            </div>
          ) : null}
          {exitCode !== undefined ? (
            <p className="text-[11px] text-mutedfg">
              {t.toolExitCode}: <span className="tabular-nums text-fg2">{exitCode}</span>
            </p>
          ) : null}
          {cwd ? (
            <p className="break-all text-[11px] text-mutedfg">
              {t.toolWorkingDir}: <span className="font-mono">{sanitizeToolText(cwd)}</span>
            </p>
          ) : null}
          {stdout ? (
            <div>
              <p className="text-[11px] text-mutedfg">{t.toolStdout}</p>
              <ClampedPre text={sanitizeToolText(stdout).slice(0, 4000)} />
            </div>
          ) : null}
          {stderr ? (
            <div>
              <p className="text-[11px] text-mutedfg">{t.toolStderr}</p>
              <ClampedPre text={sanitizeToolText(stderr).slice(0, 4000)} className="text-err" />
            </div>
          ) : null}
        </div>
      );
    }
    const entries = Object.entries(obj).filter(
      ([, v]) => v !== undefined && v !== null && v !== "",
    );
    return (
      <div>
        <p className="font-medium">{label}</p>
        <dl className="mt-0.5 grid grid-cols-[minmax(0,auto)_minmax(0,1fr)] gap-x-2 gap-y-0.5">
          {entries.slice(0, 12).map(([key, val]) => (
            <div key={key} className="contents">
              <dt className="text-mutedfg">{key}</dt>
              <dd className="min-w-0 break-words">
                <ScalarValue value={val} />
              </dd>
            </div>
          ))}
        </dl>
      </div>
    );
  }
  return (
    <div>
      <p className="font-medium">{label}</p>
      <p className="break-words">
        <ScalarValue value={parsed} />
      </p>
    </div>
  );
}

type Activity = Extract<TurnSegment, { type: "activity" }>;

export function ActivityGroup({ segment, mode }: { segment: Activity; mode: "single" | "per-segment" }) {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const { parts, counts, t0, t1, summary } = segment;
  const total = counts.ok + counts.failed + counts.running;
  const thought = thoughtDurationMs(parts);
  const duration = t1 == null ? "" : formatElapsedShort(Math.max(1, Math.round(Math.max(t1 - t0, thought) / 1000)));
  const label = summary || (mode === "per-segment" && total > 0 ? t.toolActivity : "");
  const testId = total ? "turn-tool-group" : "turn-activity";
  const title = duration ? t.workedFor.replace("{duration}", duration) : t.liveProgressTitle;
  const summaryStatus = [
    counts.ok > 0 ? `${counts.ok} ✓` : "",
    counts.failed > 0 ? `${counts.failed} ✕` : "",
    counts.running > 0 ? `${counts.running} ⟳` : "",
  ].filter(Boolean).join(" · ");
  const summaryLabel = [
    counts.ok > 0 ? `${counts.ok} ${t.activityCompleted}` : "",
    counts.failed > 0 ? `${counts.failed} ${t.activityFailed}` : "",
    counts.running > 0 ? `${counts.running} ${t.activityRunning}` : "",
  ].filter(Boolean).join(", ");
  return (
    <details data-testid={testId} className="group text-xs text-mutedfg">
      <summary className="flex w-fit max-w-full cursor-pointer list-none flex-wrap items-center gap-x-2 gap-y-1 rounded-md px-1 py-1 hover:bg-surface2/50 hover:text-fg [&::-webkit-details-marker]:hidden">
        <ChevronDown className="size-3.5 shrink-0 transition-transform group-open:rotate-180" aria-hidden="true" />
        <span className="max-w-full truncate font-medium text-fg2">{label || title}</span>
        {duration && label ? <span>· {duration}</span> : null}
        {total > Math.max(counts.ok, counts.failed, counts.running) && <span className="tabular-nums">· {total}</span>}
        {total > 0 && <span aria-live="polite" aria-label={summaryLabel} className="tabular-nums">· {summaryStatus}</span>}
      </summary>
      <div className="mt-0.5 space-y-0.5 border-l border-border/60 pl-2">
        {parts.map((part) => {
          switch (part.kind) {
            case "tool": return <TurnToolActivity key={part.id} tool={toolCallOf(part)} />;
            case "reasoning": return <TurnReasoningActivity key={part.id} part={part} />;
            case "job": return <div key={part.id} data-part-id={part.id} data-part-kind={part.kind} data-part-status={part.status}><TurnJobCard job={jobOf(part)} /></div>;
            case "retry": return <p key={part.id} data-part-id={part.id} data-part-kind={part.kind} data-part-status={part.status} data-testid="turn-retry-note">{t.phaseRetry.replace("{n}", String(part.attempt))}</p>;
            case "notice": return <p key={part.id}>{part.text}</p>;
            default: return null;
          }
        })}
      </div>
    </details>
  );
}

/** One reasoning round as its own collapsible block, timed from that round alone. */
function TurnReasoningActivity({ part }: { part: Extract<TurnPart, { kind: "reasoning" }> }) {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const running = part.status === "running";
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!running) return;
    setNow(Date.now());
    const id = setInterval(() => setNow(Date.now()), 500);
    return () => clearInterval(id);
  }, [running]);
  const seconds = running
    ? Math.max(0, Math.floor((now - part.t0) / 1000))
    : Math.max(1, Math.round((part.model_ms ?? (part.t1 != null ? Math.max(0, part.t1 - part.t0) : 0)) / 1000));
  const label = running ? `${t.thinkingLabel} · ${seconds}s` : t.thoughtFor.replace("{n}", String(seconds));
  const tone: StatusTone = running ? "running" : "done";
  const rowClass = "flex w-fit max-w-full items-center gap-x-2 gap-y-1 rounded-md px-1 py-1";
  return (
    <details data-testid="reasoning-block" data-part-id={part.id} data-part-kind="reasoning" data-part-status={part.status} className="group/reasoning text-xs text-mutedfg">
      <summary className={cn(rowClass, "cursor-pointer list-none hover:bg-surface2/50 hover:text-fg [&::-webkit-details-marker]:hidden")}>
        <StatusIcon tone={tone} />
        <span className="min-w-0 break-words text-fg2">{label}</span>
        <StatusText tone={tone} t={t} />
        <ChevronDown className="size-3.5 shrink-0 transition-transform group-open/reasoning:rotate-180" aria-hidden="true" />
      </summary>
      <div className="my-1 ml-2.5 border-l border-border/60 pl-3">
        <p data-testid="thought-reasoning" className="max-h-80 overflow-auto whitespace-pre-wrap break-words">{normalizeReasoningSpacing(part.text)}</p>
      </div>
    </details>
  );
}

/** Whether a tool payload has anything worth an expand affordance. */
function hasPayload(value: unknown): boolean {
  const parsed = parseMaybeJson(value);
  if (parsed == null || parsed === "") return false;
  if (Array.isArray(parsed)) return parsed.length > 0;
  if (typeof parsed === "object") {
    return Object.values(parsed as Record<string, unknown>).some((v) => v !== undefined && v !== null && v !== "");
  }
  return true;
}

/** Stable part identity for the live==reload replay assertion. */
function toolPartAttrs(tool: ToolCallInfo) {
  return { "data-part-id": `tool:${tool.id}`, "data-part-kind": "tool", "data-part-status": tool.status ?? "running" };
}

function TurnToolActivity({ tool }: { tool: ToolCallInfo }) {
  const locale = useStore((s) => s.resolvedLocale);
  const plugins = useStore((s) => s.plugins);
  const t = DICTS[locale];
  const label = toolStepLabel(tool, plugins, locale);
  const tone = statusTone(tool.is_error ? "failed" : tool.status);
  const hasDetails = label !== tool.name || hasPayload(tool.args) || hasPayload(tool.result);
  const head: ReactNode = (
    <>
      <StatusIcon tone={tone} />
      <span className="min-w-0 break-words text-fg2">{label}</span>
      <StatusText tone={tone} t={t} />
    </>
  );
  const rowClass = "flex w-fit max-w-full items-center gap-x-2 gap-y-1 rounded-md px-1 py-1";
  if (!hasDetails) {
    return (
      <div data-testid="turn-tool-activity" data-tool-id={tool.id} {...toolPartAttrs(tool)} className={cn(rowClass, "text-xs text-mutedfg")}>
        {head}
      </div>
    );
  }
  return (
    <details data-testid="turn-tool-activity" data-tool-id={tool.id} {...toolPartAttrs(tool)} className="group/tool text-xs text-mutedfg">
      <summary className={cn(rowClass, "cursor-pointer list-none hover:bg-surface2/50 hover:text-fg [&::-webkit-details-marker]:hidden")}>
        {head}
        <ChevronDown className="size-3.5 shrink-0 transition-transform group-open/tool:rotate-180" aria-hidden="true" />
      </summary>
      <div className="my-1 ml-2.5 space-y-2 border-l border-border/60 pl-3">
        {label !== tool.name ? <p className="break-all font-mono">{tool.name}</p> : null}
        <ToolPayloadView label={t.toolInput} value={tool.args} t={t} />
        <ToolPayloadView label={t.toolOutput} value={tool.result} t={t} />
      </div>
    </details>
  );
}

const FINAL_TASK_TONES = new Set<StatusTone>(["done", "failed", "stopped"]);

/**
 * Task progress card. `halted` (turn failed/stopped/cancelled) renders every
 * unfinished item as Stopped. `pinned` is the live variant docked above the
 * composer: collapsible to one line (`3/5 tasks`).
 */
export function TurnTaskCard({ tasks, halted = false, pinned = false }: { tasks: TurnTaskInfo[]; halted?: boolean; pinned?: boolean }) {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const mobile = useIsMobileViewport();
  const [collapsedPref, setCollapsed] = useState<boolean | null>(null);
  if (tasks.length === 0) return null;
  const rows = tasks.map((task) => {
    const tone = statusTone(task.status);
    return { task, tone: halted && !FINAL_TASK_TONES.has(tone) ? "stopped" as const : tone };
  });
  const done = rows.filter((row) => row.tone === "done").length;
  const progress = t.tasksProgress.replace("{done}", String(done)).replace("{total}", String(rows.length));
  const collapsed = pinned && (collapsedPref ?? mobile);
  const current = rows.find((row) => row.tone === "running") ?? rows.find((row) => row.tone === "pending");
  const heading = (
    <>
      <span className="font-semibold text-fg">{t.turnPlanTitle}</span>
      <span className="shrink-0 tabular-nums text-mutedfg">{progress}</span>
      {collapsed && current ? <span className="min-w-0 flex-1 truncate text-left text-fg2">{current.task.title}</span> : null}
    </>
  );
  return (
    <section
      aria-label={t.turnPlanTitle}
      data-testid={pinned ? "pinned-task-list" : "turn-task-list"}
      className={cn("rounded-xl border border-border px-3 py-2 text-xs", pinned ? "mb-2 bg-surface shadow-sm" : "bg-surface2/40")}
    >
      {pinned ? (
        <button
          type="button"
          aria-expanded={!collapsed}
          onClick={() => setCollapsed(!collapsed)}
          className="flex w-full min-w-0 items-center gap-2 rounded-md text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          {heading}
          <ChevronDown className={cn("ml-auto size-3.5 shrink-0 text-mutedfg transition-transform", !collapsed && "rotate-180")} aria-hidden="true" />
        </button>
      ) : (
        <p className="flex items-center gap-2">{heading}</p>
      )}
      {collapsed ? null : (
        <ul className="mt-1.5 space-y-1">
          {rows.map(({ task, tone }) => (
            <li key={task.id} className="flex min-w-0 items-start gap-2">
              <span className="mt-px flex h-4 items-center"><StatusIcon tone={tone} /></span>
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-baseline justify-between gap-x-2 gap-y-0.5">
                  <span className={cn("break-words", tone === "done" ? "text-mutedfg" : "text-fg2")}>{task.title}</span>
                  <StatusText tone={tone} t={t} />
                </div>
                {task.detail ? <p className="break-words text-mutedfg">{task.detail}</p> : null}
              </div>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function TurnJobCard({ job }: { job: BgTaskInfo }) {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const status = job.exit_code && job.status === "exited" ? "failed" : job.status;
  return (
    <div role="group" aria-label={t.backgroundJobTitle} data-testid="background-job-card" data-job-id={job.id} className="space-y-1 rounded-xl border border-border bg-surface2/40 px-3 py-2 text-xs">
      <div className="flex flex-wrap items-baseline justify-between gap-x-2 gap-y-0.5">
        <p className="font-semibold text-fg">{t.backgroundJobTitle}</p>
        <span aria-live="polite" className="tabular-nums text-mutedfg">{activityStatus(status, t)}</span>
      </div>
      {job.command ? <ClampedPre text={sanitizeToolText(job.command)} className="text-fg2" /> : null}
      {job.output_preview ? (
        <pre
          tabIndex={SCROLLABLE_TAB_INDEX}
          role="group"
          aria-label={t.backgroundJobOutput}
          className="thin-scroll max-h-40 overflow-auto whitespace-pre-wrap break-words rounded-md font-mono text-mutedfg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          {sanitizeToolText(job.output_preview)}
        </pre>
      ) : null}
    </div>
  );
}

export function LinkedArtifactCard({ artifact }: { artifact: Extract<TurnPart, { kind: "artifact" }> }) {
  const { artifact_id: id, version, inline, title } = artifact;
  const api = useMonoApi();
  const [loaded, setLoaded] = useState<Artifact>();
  const openArtifact = useStore((s) => s.openArtifact);
  useEffect(() => {
    let active = true;
    void api.getArtifact(id).then((a) => { if (active && a.id === id) setLoaded(a); }).catch(() => undefined);
    return () => { active = false; };
  }, [api, id, version]);
  const revision = loaded?.versions?.find((v) => v.version === version);
  const content = loaded?.id === id ? revision?.content ?? (loaded.current_version === version && loaded.content) : undefined;
  const mime = inline?.mime ?? "text/plain";
  const binary = mime.startsWith("video/") || (mime.startsWith("image/") && mime !== "image/svg+xml");
  const url = content && (binary ? `data:${mime};base64,${content}` : `data:text/plain;charset=utf-8,${encodeURIComponent(content)}`);
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  return <div className="overflow-hidden rounded-xl border border-border">
    {inline?.eligible && content && url && (binary
      ? mime.startsWith("video/") ? <video controls preload="metadata" className="max-h-80" src={url} /> : <img loading="lazy" className="max-h-80" alt={title} src={url} />
      : <SandboxedHtmlPreview autoResize fitContent title={title} code={content} />)}
    <div data-testid="linked-artifact-card" data-artifact-id={id} className="flex flex-wrap items-center gap-2 border-t border-border bg-surface2/40 px-3 py-2 text-xs first:border-t-0">
      <FileText className="size-4 shrink-0 text-fg2" aria-hidden="true" />
      <span className="min-w-0 flex-1 break-words font-semibold text-fg">{artifact.title || t.artifacts}</span>
      <Button type="button" size="xs" variant="outline" disabled={!content} onClick={() => {
        if (content && loaded) openArtifact({ ...loaded, ...revision, current_version: version, content });
      }}>
        {t.preview}
      </Button>
      {url && <a href={url} download={revision?.entry_file || loaded?.entry_file || title}>{t.download}</a>}
    </div>
  </div>;
}

/** Compact per-turn summary of files the agent wrote; each name opens the existing file preview. */
export function TurnChangesCard({ paths }: { paths: readonly string[] }) {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const openPreview = useStore((s) => s.openWorkspaceFilePreview);
  if (paths.length === 0) return null;
  return (
    <div role="group" aria-label={t.changedFilesTitle} data-testid="turn-changes-card" className="flex flex-wrap items-center gap-1.5 rounded-xl border border-border bg-surface2/40 px-3 py-1.5 text-xs leading-4">
      <span className="font-semibold text-fg">{t.changedFilesTitle}</span>
      <span className="tabular-nums text-mutedfg">{paths.length}</span>
      {paths.map((path) => {
        const name = path.slice(path.lastIndexOf("/") + 1);
        return (
          <button key={path} type="button" title={path} data-testid="turn-changes-file" onClick={() => openPreview({ path, name })} className="inline-flex h-5 min-w-0 items-center gap-1 rounded-md px-1.5 leading-4 text-fg2 hover:bg-surface2 hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
            <FileText className="size-3.5 shrink-0" aria-hidden="true" />
            <span className="block truncate">{name}</span>
          </button>
        );
      })}
    </div>
  );
}
