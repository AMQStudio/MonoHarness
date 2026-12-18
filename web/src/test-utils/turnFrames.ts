/** Test builders for v2 turn envelopes (the only stream format the client understands). */
import type { ParkReason, ToolState, TurnActivity, TurnEnvelope, TurnError, TurnEv, TurnPart, TurnQuestionItem, TurnStatus, UiMessage } from "../api/types";
import { SPEECH_DRAFT_ID, deriveMessageFields, foldTurn } from "../lib/turnParts";

type Body = Record<string, unknown>;

/** Upserts a part of any kind (`seq` is assigned by the fold from the envelope). */
export function part(id: string, status: TurnPart["status"], body: Body, step = 1): TurnEv {
  return { type: "part.upsert", part: { id, seq: 0, step, status, t0: 1_000, ...(status === "running" ? {} : { t1: 1_005 }), ...body } as TurnPart };
}

export const ev = {
  status: (status: TurnStatus, reason?: ParkReason, error?: TurnError): TurnEv => ({
    type: "turn.status", status, ...(reason ? { reason } : {}), ...(error ? { error } : {}),
  }),
  speech: (id: string, text: string, role: "opening" | "progress" | "final" = "final"): TurnEv =>
    part(`speech:${id}`, "done", { kind: "speech", role, text }),
  reasoning: (step: number, text: string, modelMs = 1000): TurnEv =>
    part(`reasoning:${step}`, "done", { kind: "reasoning", text, model_ms: modelMs }, step),
  tool: (id: string, name: string, state: ToolState, extra: Body = {}, step = 1): TurnEv =>
    part(`tool:${id}`, state === "running" || state === "pending" || state === "awaiting_approval" ? "running" : state === "error" ? "error" : "done",
      { kind: "tool", call_id: id, name, state, ...extra }, step),
  question: (q: Partial<TurnQuestionItem> & { id: string }, state: "pending" | "answered" | "dismissed" = "pending"): TurnEv =>
    part(`question:${q.id}`, state === "pending" ? "running" : "done", {
      kind: "question", state,
      question: { header: "Question", question: "Pick one?", options: [], ...q, answered: state === "answered", dismissed: state === "dismissed" },
    }),
  approval: (actionId: string, decision: "pending" | "approved" | "denied"): TurnEv =>
    part(`approval:${actionId}`, decision === "pending" ? "running" : "done", { kind: "approval", action_id: actionId, decision }),
  job: (jobId: string, state: "running" | "exited" | "lost", extra: Body = {}): TurnEv =>
    part(`job:${jobId}`, state === "running" ? "running" : "done", { kind: "job", job_id: jobId, state, ...extra }),
  tasks: (tasks: { id: string; title: string; status: string }[], open = true): TurnEv =>
    part("tasks", open ? "running" : "done", { kind: "tasks", tasks }),
  media: (n: number, items: Body[]): TurnEv => part(`media:${n}`, "done", { kind: "media", items }),
  artifact: (id: string, title: string, version = 1): TurnEv =>
    part(`artifact:${id}`, "done", { kind: "artifact", artifact_id: id, title, artifact_kind: "html", version }),
  retry: (n: number, state: "waiting" | "resumed" = "waiting"): TurnEv =>
    part(`retry:${n}`, state === "waiting" ? "running" : "done", { kind: "retry", attempt: n, reason: "provider_retry", state }),
  notice: (text: string, code = "provider_timeout"): TurnEv => part("notice:error", "error", { kind: "notice", level: "error", code, text }),
  delta: (text: string, partId = SPEECH_DRAFT_ID): TurnEv => ({ type: "part.delta", part_id: partId, field: "text", delta: text }),
  activity: (kind: TurnActivity["kind"], label_key = "activity.thinking", extra: Partial<TurnActivity> = {}): TurnEv => ({
    type: "turn.activity", activity: { kind, label_key, since_ms: 1_000, last_event_ms: 1_000, ...extra },
  }),
  title: (place: string, title: string): TurnEv => ({ type: "session.title", place, title }),
};

/** Wraps events into envelopes: durable ones advance `seq`, ephemeral ones repeat it. */
export function frames(turnId: string, events: TurnEv[], firstSeq = 1): TurnEnvelope[] {
  let seq = firstSeq - 1;
  return events.map((e) => {
    const durable = e.type === "turn.status" || e.type === "part.upsert";
    if (durable) seq += 1;
    return { v: 2 as const, turn_id: turnId, seq, ts: 1_000 + seq, ev: e };
  });
}

/** A complete turn: running, the given events, then the terminal status. */
export function completedTurn(turnId: string, events: TurnEv[], terminal: TurnStatus = "completed", error?: TurnError): TurnEnvelope[] {
  return frames(turnId, [ev.status("running"), ...events, ev.status(terminal, undefined, error)]);
}

export async function* streamOf(list: readonly TurnEnvelope[]): AsyncGenerator<TurnEnvelope> {
  for (const f of list) yield f;
}

/** `streamOf(completedTurn(...))` for the common one-shot reply. */
export function replyStream(text: string, turnId = "turn-test"): AsyncGenerator<TurnEnvelope> {
  return streamOf(completedTurn(turnId, [ev.speech("a1", text)]));
}

/**
 * An assistant message exactly as the store derives it: fold of `running, ...events, <status>`
 * (so the terminal rule closes whatever is still open, like the server does).
 */
export function asstMsg(
  id: string,
  events: TurnEv[],
  opts: { turnId?: string; status?: TurnStatus; reason?: ParkReason; activity?: TurnActivity; extra?: Partial<UiMessage> } = {},
): UiMessage {
  const turnId = opts.turnId ?? "tt";
  const view = foldTurn(frames(turnId, [ev.status("running"), ...events, ev.status(opts.status ?? "completed", opts.reason)]));
  return { id, role: "assistant", turn_id: turnId, ...deriveMessageFields(view, opts.activity), ...opts.extra } as UiMessage;
}
