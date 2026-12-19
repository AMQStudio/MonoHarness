/**
 * Turn view model: the TypeScript port of `crates/web/src/turn_fold.rs`.
 *
 * `applyEnvelope` / `foldTurn` are pure and verified against the same golden fixtures
 * (`crates/web/tests/fixtures/turn-fold/*.json`) as the Rust fold, so live, reattach and
 * reload render the same `parts`. Everything the UI shows about a turn is a pure function
 * of `(status, parts)` (+ the latest ephemeral activity).
 */
import type {
  BgTaskInfo, MediaDeliveryItem, ParkReason, PhaseKind, ToolCallInfo, ToolState, TurnActivity, TurnEnvelope,
  TurnPart, TurnQuestionItem, TurnStatus, TurnStepInfo, TurnTaskInfo, TurnView, UiMessage,
} from "../api/types";
import { dedupeMediaItems } from "./utils";

export const SPEECH_DRAFT_ID = "speech:draft";
export const METRICS_PART_ID = "turn.metrics";
/** Chat vs agent presentation thresholds (generic counts; never tool names). */
export const AGENT_MODE_MIN_SEGMENTS = 2;
export const AGENT_MODE_MIN_TOOLS = 4;
/** No event for this long while running flips the status line to its "still working" variant. */
export const STALL_AFTER_MS = 45_000;

export function emptyView(): TurnView {
  return { status: "queued", parts: [], last_seq: 0 };
}

export function isTerminalStatus(status: TurnStatus | undefined): boolean {
  return status === "completed" || status === "failed" || status === "interrupted";
}

const OPEN_TOOL_STATES: readonly ToolState[] = ["pending", "running", "awaiting_approval"];

/** Terminal rule (design D3.6): any non-final part becomes `incomplete`. */
function closePart(part: TurnPart, status: TurnStatus): TurnPart {
  const reason = status === "interrupted" ? "cancelled" : "turn_failed";
  const incomplete = (next: TurnPart): TurnPart => ({ ...next, status: "incomplete", incomplete_reason: reason });
  switch (part.kind) {
    case "tool":
      return OPEN_TOOL_STATES.includes(part.state) ? incomplete({ ...part, state: "cancelled" }) : part.status === "running" ? incomplete(part) : part;
    case "job":
      return part.state === "running" ? incomplete({ ...part, state: "lost" }) : part.status === "running" ? incomplete(part) : part;
    case "question":
      return part.state === "pending"
        ? incomplete({ ...part, state: status === "interrupted" ? "cancelled" : "expired" })
        : part.status === "running" ? incomplete(part) : part;
    case "approval":
      return part.decision === "pending" ? incomplete({ ...part, decision: "expired" }) : part.status === "running" ? incomplete(part) : part;
    case "retry":
      return part.state === "waiting" ? incomplete(part) : part.status === "running" ? incomplete(part) : part;
    default:
      return part.status === "running" ? incomplete(part) : part;
  }
}

/** Folds one envelope. Durable events with `seq <= last_seq` are ignored (idempotent). */
export function applyEnvelope(view: TurnView, env: TurnEnvelope): TurnView {
  const ev = env.ev;
  switch (ev.type) {
    case "resync":
      return { status: ev.status, reason: ev.reason, error: ev.error, parts: ev.parts, last_seq: env.seq };
    case "turn.status": {
      if (env.seq <= view.last_seq) return view;
      const parts = isTerminalStatus(ev.status) ? view.parts.map((p) => closePart(p, ev.status)) : view.parts;
      return { status: ev.status, reason: ev.reason, error: ev.error, parts, last_seq: env.seq };
    }
    case "part.upsert": {
      if (env.seq <= view.last_seq) return view;
      let part = ev.part;
      if (isTerminalStatus(view.status)) part = closePart(part, view.status);
      // A committed speech supersedes the in-flight draft.
      const base = part.kind === "speech" ? view.parts.filter((p) => p.id !== SPEECH_DRAFT_ID) : view.parts;
      const at = base.findIndex((p) => p.id === part.id);
      const parts = at >= 0
        ? base.map((p, i) => (i === at ? { ...part, seq: p.seq } : p))
        : [...base, { ...part, seq: env.seq }];
      return { ...view, parts, last_seq: env.seq };
    }
    default:
      return view;
  }
}

export function foldTurn(envs: readonly TurnEnvelope[]): TurnView {
  return envs.reduce((view, env) => applyEnvelope(view, env), emptyView());
}

/** Live-only: extends (or creates) the in-flight draft part. The next upsert is authoritative. */
export function applyDelta(view: TurnView, partId: string, delta: string, now = 0): TurnView {
  if (!delta) return view;
  const at = view.parts.findIndex((p) => p.id === partId);
  if (at >= 0) {
    const current = view.parts[at];
    if ((current.kind !== "speech" && current.kind !== "reasoning") || current.status !== "running") return view;
    return { ...view, parts: view.parts.map((p, i) => (i === at ? { ...current, text: current.text + delta } : p)) };
  }
  const base = { id: partId, seq: view.last_seq + 1, step: 0, status: "running" as const, t0: now };
  const draft: TurnPart = partId.startsWith("reasoning:")
    ? { ...base, kind: "reasoning", text: delta }
    : { ...base, kind: "speech", role: "progress", text: delta };
  return { ...view, parts: [...view.parts, draft] };
}

/** Applies any frame (durable, delta, or resync) to the view. */
export function applyFrame(view: TurnView, env: TurnEnvelope, now = Date.now()): TurnView {
  return env.ev.type === "part.delta" ? applyDelta(view, env.ev.part_id, env.ev.delta, now) : applyEnvelope(view, env);
}

/** Canonical JSON (sorted keys) for byte-for-byte fixture parity. */
export function canonicalJson(value: unknown): string {
  const sort = (v: unknown): unknown => {
    if (Array.isArray(v)) return v.map(sort);
    if (v && typeof v === "object") {
      return Object.fromEntries(Object.entries(v as Record<string, unknown>).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)).map(([k, x]) => [k, sort(x)]));
    }
    return v;
  };
  return JSON.stringify(sort(value));
}

// --------------------------------------------------------------------------- part accessors

type Of<K extends TurnPart["kind"]> = Extract<TurnPart, { kind: K }>;

export function toolCallOf(part: Of<"tool">): ToolCallInfo {
  return {
    id: part.call_id,
    name: part.name,
    args: part.args,
    result: part.result,
    is_error: Boolean(part.is_error),
    status: part.state,
    ...(part.plugin_id ? { plugin_id: part.plugin_id } : {}),
    ...(part.label_i18n ? { activity_label_i18n: part.label_i18n } : {}),
    ...(part.completed_label_i18n ? { completed_label_i18n: part.completed_label_i18n } : {}),
  };
}

export function jobOf(part: Of<"job">): BgTaskInfo {
  return {
    id: part.job_id,
    status: part.state,
    ...(part.command ? { command: part.command } : {}),
    ...(part.exit_code !== undefined ? { exit_code: part.exit_code } : {}),
    ...(part.output_preview ? { output_preview: part.output_preview } : {}),
  };
}

export function questionOf(part: Of<"question">): TurnQuestionItem {
  return {
    ...part.question,
    answered: part.state === "answered",
    dismissed: part.state === "dismissed" || part.state === "cancelled" || part.state === "expired",
  };
}

/** Speech that is shown: committed speech, including partial replies; never a retried draft. */
export function isVisibleSpeech(part: TurnPart): part is Extract<TurnPart, { kind: "speech" }> {
  return part.kind === "speech" && part.id !== SPEECH_DRAFT_ID && !(part.status === "incomplete" && part.incomplete_reason === "retried");
}

export function committedTurnText(parts: readonly TurnPart[]): string {
  return parts.flatMap((part) => (isVisibleSpeech(part) ? [part.text] : [])).join("\n\n");
}

export function isTurnWaiting(phase: string | undefined): boolean {
  return phase === "approval_wait" || phase === "waiting_approval" || phase === "waiting_for_question" ||
    phase === "waiting_question" || phase === "waiting_background";
}

/** A turn is active while it streams or is parked on approval/question/background. */
export function isTurnActive(message: Pick<UiMessage, "status" | "pending">): boolean {
  return message.status ? !isTerminalStatus(message.status) : Boolean(message.pending);
}

/** Terminal failed/stopped/cancelled turn: unfinished work must not read "In progress". */
export function isTurnHalted(message: Pick<UiMessage, "status" | "pending" | "error">): boolean {
  if (isTurnActive(message)) return false;
  return message.status === "failed" || message.status === "interrupted" || Boolean(message.error);
}

/** Tool rows represented by a dedicated card elsewhere in the turn (Ask card, media card). */
function cardBackedSteps(parts: readonly TurnPart[]): Map<string, Set<number>> {
  const questions = new Set<number>();
  const media = new Set<number>();
  for (const part of parts) {
    if (part.kind === "question") questions.add(part.step);
    if (part.kind === "media" && part.items.length > 0) media.add(part.step);
  }
  return new Map([["system.interaction_request", questions], ["chat.send_media", media]]);
}

function isToolRowVisible(part: Of<"tool">, cardSteps: ReadonlyMap<string, Set<number>>): boolean {
  return part.state !== "completed" || Boolean(part.is_error) || !cardSteps.get(part.name)?.has(part.step);
}

/** Latest task list of the open place's active turn (pinned above the composer). */
export function activeTurnTasks(messages: readonly UiMessage[]): TurnTaskInfo[] | null {
  const last = messages.at(-1);
  if (!last || last.role !== "assistant" || !last.parts || !isTurnActive(last)) return null;
  const tasksPart = last.parts.findLast((part) => part.kind === "tasks");
  return tasksPart?.kind === "tasks" && tasksPart.tasks.length > 0 ? tasksPart.tasks : null;
}

// --------------------------------------------------------------------------- derived fields

const PARK_PHASE: Record<ParkReason, PhaseKind> = {
  approval: "approval_wait",
  question: "waiting_for_question",
  background_job: "waiting_background",
};
const PARK_EXIT: Record<ParkReason, string> = {
  approval: "awaiting_approval",
  question: "waiting_for_question",
  background_job: "waiting_background",
};

function phaseOf(view: TurnView, activity: TurnActivity | undefined): Pick<UiMessage, "phase" | "phase_tool" | "phase_attempt"> {
  if (view.status === "requires_action" && view.reason) return { phase: PARK_PHASE[view.reason] };
  if (isTerminalStatus(view.status)) return {};
  const retry = view.parts.findLast((p) => p.kind === "retry" && p.state === "waiting");
  if (retry?.kind === "retry") return { phase: "retry", phase_attempt: retry.attempt };
  if (activity?.kind === "tool") return { phase: "tool_call", ...(activity.tool_name ? { phase_tool: activity.tool_name } : {}) };
  return { phase: activity?.kind === "model" ? "reasoning" : "waiting_model" };
}

function stepsOf(parts: readonly TurnPart[]): TurnStepInfo[] {
  const byStep = new Map<number, TurnStepInfo>();
  const cardSteps = cardBackedSteps(parts);
  for (const part of parts) {
    if (part.kind !== "reasoning" && part.kind !== "tool") continue;
    const step = byStep.get(part.step) ?? { id: `step-${part.step}`, index: part.step };
    if (part.kind === "reasoning") step.reasoning = [step.reasoning, part.text].filter(Boolean).join("\n\n");
    else if (isToolRowVisible(part, cardSteps)) step.tool_calls = [...(step.tool_calls ?? []), toolCallOf(part)];
    byStep.set(part.step, step);
  }
  return [...byStep.values()];
}

/**
 * The single selector from `(status, parts)` to the display fields components still read
 * (`reasoning`, `tool_calls`, `steps`, `bg_tasks`, `tasks`, `questions`, `media`, phase). Nothing
 * else writes those fields.
 */
export function deriveMessageFields(view: TurnView, activity?: TurnActivity): Partial<UiMessage> {
  const parts = view.parts.filter((p) => p.id !== SPEECH_DRAFT_ID);
  const draft = view.parts.find((p) => p.id === SPEECH_DRAFT_ID);
  const tools = parts.flatMap((p) => (p.kind === "tool" ? [toolCallOf(p)] : []));
  const reasoning = parts.flatMap((p) => (p.kind === "reasoning" && p.text.trim() ? [p.text] : [])).join("\n\n");
  const bg = parts.flatMap((p) => (p.kind === "job" ? [jobOf(p)] : []));
  const questions = parts.flatMap((p) => (p.kind === "question" ? [questionOf(p)] : []));
  const lastTasks = parts.findLast((p) => p.kind === "tasks");
  const approval = parts.findLast((p) => p.kind === "approval");
  const media = dedupeMediaItems(parts.flatMap((p) => (p.kind === "media" ? p.items : [])));
  const approvalState = approval?.kind === "approval"
    ? approval.decision === "approved" ? "approved" : approval.decision === "denied" ? "denied" : approval.decision === "pending" ? "awaiting_approval" : undefined
    : undefined;
  return {
    status: view.status,
    park_reason: view.reason,
    parts,
    text: committedTurnText(parts),
    preview_text: draft?.kind === "speech" ? draft.text : undefined,
    pending: view.status === "running" || view.status === "queued",
    activity,
    reasoning: reasoning || undefined,
    tool_calls: tools,
    steps: stepsOf(parts),
    bg_tasks: bg,
    tasks: lastTasks?.kind === "tasks" ? lastTasks.tasks : [],
    questions,
    media: media.length > 0 ? media : undefined,
    ...phaseOf(view, activity),
    exit_reason: view.status === "requires_action" && view.reason ? PARK_EXIT[view.reason]
      : view.status === "completed" ? "stop" : view.status === "failed" ? "error" : view.status === "interrupted" ? "stopped" : undefined,
    approval_state: approvalState,
  };
}

// --------------------------------------------------------------------------- status line

export type StatusIcon = "logo" | "tool" | "wait" | "retry";
export interface StatusLine {
  icon: StatusIcon;
  label_key: string;
  args: { tool?: string; attempt?: number; max?: number };
  /** Milliseconds since the current activity began (drives the `mm:ss` timer). */
  elapsed_ms: number;
  stalled: boolean;
}

/** One line of real activity for an active turn; `null` when the turn is over. Pure. */
export function statusLine(view: TurnView, activity: TurnActivity | undefined, now: number): StatusLine | null {
  if (isTerminalStatus(view.status)) return null;
  const since = activity?.since_ms ?? now;
  const elapsed_ms = Math.max(0, now - since);
  if (view.status === "requires_action") {
    const key = view.reason === "background_job" ? "status.waiting_background"
      : view.reason === "question" ? "status.waiting_question" : "status.waiting_approval";
    return { icon: "wait", label_key: key, args: {}, elapsed_ms, stalled: false };
  }
  const retry = view.parts.findLast((p) => p.kind === "retry" && p.state === "waiting");
  if (retry?.kind === "retry") {
    return { icon: "retry", label_key: "status.retrying", args: { attempt: retry.attempt, max: retry.max }, elapsed_ms, stalled: false };
  }
  const stalled = activity ? now - activity.last_event_ms > STALL_AFTER_MS : false;
  if (stalled) return { icon: "logo", label_key: "status.stalled", args: {}, elapsed_ms, stalled: true };
  if (activity?.kind === "tool") {
    return { icon: "tool", label_key: "status.tool", args: { tool: activity.tool_name }, elapsed_ms, stalled: false };
  }
  return { icon: "logo", label_key: "status.thinking", args: {}, elapsed_ms, stalled: false };
}

/** "Thought for" duration: sum of reasoning `model_ms`; waiting for the user is excluded. */
export function thoughtDurationMs(parts: readonly TurnPart[]): number {
  return parts.reduce((sum, p) => sum + (p.kind === "reasoning" ? (p.model_ms ?? 0) : 0), 0);
}

// --------------------------------------------------------------------------- segments

export interface ToolCounts { ok: number; failed: number; running: number }
export type TurnSegment =
  | { type: "activity"; parts: TurnPart[]; counts: ToolCounts; summary?: string; t0: number; t1?: number }
  | { type: "content"; part: TurnPart };

const ACTIVITY_KINDS = new Set(["reasoning", "tool", "job", "retry", "summary"]);

function isActivityPart(part: TurnPart): boolean {
  if (part.kind === "notice") return part.level !== "error";
  return ACTIVITY_KINDS.has(part.kind);
}

export function countTools(parts: readonly TurnPart[]): ToolCounts {
  const counts: ToolCounts = { ok: 0, failed: 0, running: 0 };
  for (const p of parts) {
    if (p.kind !== "tool") continue;
    if (p.state === "completed" && !p.is_error) counts.ok += 1;
    else if (p.is_error || p.state === "error" || p.state === "denied" || p.state === "cancelled") counts.failed += 1;
    else counts.running += 1;
  }
  return counts;
}

/** Groups consecutive activity parts between content parts into collapsible segments. */
export function segments(parts: readonly TurnPart[]): TurnSegment[] {
  const out: TurnSegment[] = [];
  const cardSteps = cardBackedSteps(parts);
  let run: TurnPart[] = [];
  const flush = () => {
    if (run.length === 0) return;
    const summary = run.find((p) => p.kind === "summary");
    const last = run[run.length - 1];
    out.push({
      type: "activity",
      parts: run,
      counts: countTools(run),
      ...(summary?.kind === "summary" ? { summary: summary.text } : {}),
      t0: run[0].t0,
      t1: last.t1,
    });
    run = [];
  };
  for (const part of parts) {
    if (part.kind === "metrics" || (part.kind === "tool" && !isToolRowVisible(part, cardSteps))) continue;
    if (part.kind === "speech" && !isVisibleSpeech(part)) continue;
    if (isActivityPart(part)) run.push(part);
    else {
      flush();
      out.push({ type: "content", part });
    }
  }
  flush();
  return out;
}

/** One "Worked for Xs" header for a small chat turn; per-segment headers for agent-like turns. */
export function headerMode(segs: readonly TurnSegment[]): "single" | "per-segment" {
  const activity = segs.filter((s): s is Extract<TurnSegment, { type: "activity" }> => s.type === "activity");
  const toolTotal = activity.reduce((n, s) => n + s.counts.ok + s.counts.failed + s.counts.running, 0);
  return activity.length >= AGENT_MODE_MIN_SEGMENTS || toolTotal >= AGENT_MODE_MIN_TOOLS ? "per-segment" : "single";
}

export function mediaOf(parts: readonly TurnPart[]): MediaDeliveryItem[] {
  return parts.flatMap((p) => (p.kind === "media" ? p.items : []));
}

// --------------------------------------------------------------------------- changed files

const WRITE_VERBS = new Set(["write", "edit", "patch", "create", "save", "append", "replace", "update"]);

function pathField(value: unknown): string | undefined {
  if (!value || typeof value !== "object") return undefined;
  const { path, file_path: filePath } = value as { path?: unknown; file_path?: unknown };
  const candidate = typeof path === "string" ? path : filePath;
  return typeof candidate === "string" && candidate.trim() && !candidate.endsWith("/") ? candidate.trim() : undefined;
}

/** Files a turn created or modified: successful write-like tool calls that carry a path, first-seen order. */
export function changedFiles(parts: readonly TurnPart[]): string[] {
  const out = new Set<string>();
  for (const p of parts) {
    if (p.kind !== "tool" || p.state !== "completed" || p.is_error) continue;
    if (!p.name.toLowerCase().split(/[._-]/).some((verb) => WRITE_VERBS.has(verb))) continue;
    const path = pathField(p.args) ?? pathField(p.result);
    if (path) out.add(path);
  }
  return [...out];
}
