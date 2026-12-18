import type { TurnPart, TurnTaskInfo, UiMessage } from "../api/types";

/** Upserts an event without moving its first position when progress changes. */
export function upsertTurnPart(parts: TurnPart[], part: TurnPart): TurnPart[] {
  const existing = parts.findIndex(({ id }) => id === part.id);
  if (existing >= 0) {
    return parts.map((current, index) => index === existing ? { ...part, seq: current.seq } : current);
  }
  const next = [...parts, part];
  if (next.length > 1 && next[next.length - 2].seq > part.seq) {
    next.sort((a, b) => a.seq - b.seq);
  }
  return next;
}

export function committedTurnText(parts: readonly TurnPart[]): string {
  return parts.flatMap((part) => part.kind === "speech" ? [part.text] : []).join("\n\n");
}

export function isTurnWaiting(phase: string | undefined): boolean {
  return phase === "approval_wait" || phase === "waiting_approval" || phase === "waiting_for_question" ||
    phase === "waiting_question" || phase === "waiting_background";
}

type TurnState = Pick<UiMessage, "pending" | "phase" | "exit_reason" | "error">;

/** A turn is active while it streams or is parked on approval/question/background. */
export function isTurnActive(message: TurnState): boolean {
  return Boolean(message.pending) || isTurnWaiting(message.phase);
}

const HALTED_EXIT_REASONS = new Set(["error", "failed", "stopped", "cancelled", "canceled", "killed", "interrupted", "aborted"]);

/** Terminal failed/stopped/cancelled turn: unfinished work must not read "In progress". */
export function isTurnHalted(message: TurnState): boolean {
  if (isTurnActive(message)) return false;
  return Boolean(message.error) || HALTED_EXIT_REASONS.has(message.exit_reason ?? "");
}

/** Tool rows represented by a dedicated card elsewhere in the turn (the Ask card). */
const CARD_BACKED_TOOLS = new Set(["system.interaction_request"]);

export function isToolRowVisible(name: string): boolean {
  return !CARD_BACKED_TOOLS.has(name);
}

/** Latest task list of the open place's active turn (pinned above the composer). */
export function activeTurnTasks(messages: readonly UiMessage[]): TurnTaskInfo[] | null {
  const last = messages.at(-1);
  if (!last || last.role !== "assistant" || !last.parts || !isTurnActive(last)) return null;
  const tasksPart = last.parts.findLast((part) => part.kind === "tasks");
  return tasksPart?.kind === "tasks" && tasksPart.tasks.length > 0 ? tasksPart.tasks : null;
}
