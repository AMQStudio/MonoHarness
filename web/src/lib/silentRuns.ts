import type { TurnPart, UiMessage } from "../api/types";

const SHOWN = new Set<TurnPart["kind"]>(["question", "approval", "artifact", "media"]);

/** A schedule that looked and found nothing to say. */
function saidNothing(answer: UiMessage): boolean {
  return answer.role === "assistant" ? answer.status === "completed" && !answer.text && !answer.parts?.some((p) => SHOWN.has(p.kind)) : answer.role === "user";
}

/** The messages without the runs of schedules that ended in silence: they stay in the log and would only fill the chat. */
export function withoutSilentRuns(messages: UiMessage[]): UiMessage[] {
  const silent = new Set<UiMessage>();
  messages.forEach((m, i) => {
    const answer = messages[i + 1];
    if (!m.schedule || !answer || !saidNothing(answer)) return;
    silent.add(m);
    if (answer.role === "assistant") silent.add(answer);
  });
  return silent.size > 0 ? messages.filter((m) => !silent.has(m)) : messages;
}
