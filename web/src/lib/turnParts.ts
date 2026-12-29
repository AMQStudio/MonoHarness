/**
 * Turn view model: the TypeScript port of `crates/web/src/turn_fold.rs`.
 *
 * `applyEnvelope` / `foldTurn` are pure and verified against the same golden fixtures
 * (`crates/web/tests/fixtures/turn-fold/*.json`) as the Rust fold, so live, reattach and
 * reload render the same `parts`. Everything the UI shows about a turn is a pure function
 * of `(status, parts)` (+ the latest ephemeral activity).
 */
import type {
  ParkReason, PhaseKind, ToolState, TurnActivity, TurnEnvelope,
  TurnPart, TurnQuestionItem, TurnStatus, TurnTaskInfo, TurnView, UiMessage,
} from "../api/types";
import { dedupeMediaItems } from "./utils";

export const SPEECH_DRAFT_ID = "speech:draft";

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
export function applyFrame(view: TurnView, env: TurnEnvelope, now = env.ts || Date.now()): TurnView {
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

/** The round in progress: the last reasoning part still streaming or tool still running. */
export function runningPartOf(parts: TurnPart[] | undefined): TurnPart | undefined {
  return parts?.findLast((p) =>
    (p.kind === "reasoning" && p.status === "running") ||
    (p.kind === "tool" && (p.state === "running" || p.state === "pending" || p.state === "awaiting_approval")));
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

/** Splits a turn's parts around joined person messages so a person's message never sits
 * between an assistant's name and its own state. */
export type TurnSegment =
  | { type: "message"; part: Extract<TurnPart, { kind: "message" }> }
  | { type: "assistant"; parts: TurnPart[]; tail: boolean };

export function hasVisibleTurnPart(part: TurnPart): boolean {
  switch (part.kind) {
    case "speech": return isVisibleSpeech(part);
    case "tool":
    case "job":
    case "question":
    case "approval":
    case "retry":
    case "media":
    case "plugin_part":
    case "artifact": return true;
    case "tasks": return part.tasks.length > 0;
    default: return false;
  }
}

export function splitTurnSegments(parts: readonly TurnPart[]): TurnSegment[] {
  const segments: TurnSegment[] = [];
  let bucket: TurnPart[] = [];
  const flush = () => {
    if (bucket.some(hasVisibleTurnPart)) {
      segments.push({ type: "assistant", parts: bucket, tail: false });
    }
    bucket = [];
  };
  for (const part of parts) {
    if (part.kind === "message") {
      flush();
      segments.push({ type: "message", part });
    } else {
      bucket.push(part);
    }
  }
  if (bucket.length > 0) {
    segments.push({ type: "assistant", parts: bucket, tail: true });
  } else {
    segments.push({ type: "assistant", parts: [], tail: true });
  }
  return segments;
}

/** Whether an active turn currently has something visible to show below the assistant's name. */
export function hasActiveTurnBody(message: Pick<UiMessage, "parts" | "pending" | "status" | "preview_text" | "activity">): boolean {
  if (!isTurnActive(message)) return false;
  if (message.pending || message.status === "running" || message.status === "requires_action") return true;
  if (message.preview_text || message.activity) return true;
  return Boolean(message.parts?.some(hasVisibleTurnPart));
}

/** Whether a turn has anything worth rendering under the assistant's name. */
export function hasTurnBody(message: Pick<UiMessage, "parts" | "text" | "pending" | "status" | "error" | "media" | "asked_in" | "asked" | "proposal" | "kept" | "reply_to" | "preview_text" | "activity">): boolean {
  if (message.error || message.status === "interrupted" || message.asked_in) return true;
  if (message.asked?.length || message.proposal || message.kept || message.reply_to) return true;
  if (message.preview_text || message.media?.length) return true;
  if (isTurnActive(message)) return hasActiveTurnBody(message);
  if (message.parts) return message.parts.some((p) => p.kind === "message" || hasVisibleTurnPart(p));
  return Boolean(message.text?.trim());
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

/** Latest task list of the open place's active turn (for the page Tasks). */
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

/**
 * The single selector from `(status, parts)` to the display fields components still read
 * (`text`, `media`, phase, exit reason, approval state). Nothing else writes those fields.
 */
export function deriveMessageFields(view: TurnView, activity?: TurnActivity): Partial<UiMessage> {
  const parts = view.parts.filter((p) => p.id !== SPEECH_DRAFT_ID);
  const draft = view.parts.find((p) => p.id === SPEECH_DRAFT_ID);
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
    media: media.length > 0 ? media : undefined,
    ...phaseOf(view, activity),
    exit_reason: view.status === "requires_action" && view.reason ? PARK_EXIT[view.reason]
      : view.status === "completed" ? "stop" : view.status === "failed" ? "error" : view.status === "interrupted" ? "stopped" : undefined,
    approval_state: approvalState,
  };
}
