/** What a turn did, as steps a person can read. Built only from action kinds, manifest text, subjects, exit codes and counts. */
import type { ActionText, DisplayItem, TurnPart, UiMessage } from "../api/types";
import type { Dictionary } from "../i18n";
import { isTerminalStatus, isVisibleSpeech, runningPartOf } from "./turnParts";
import { formatElapsedShort } from "./utils";

type PartOf<K extends TurnPart["kind"]> = Extract<TurnPart, { kind: K }>;
export type StepPart = PartOf<"tool" | "reasoning" | "job" | "approval" | "notice" | "retry">;
export type StepOutcome = "running" | "waiting" | "ok" | "failed" | "denied" | "blocked" | "expired" | "stopped";
export type StepIcon = "read" | "write" | "exec" | "network" | "other" | "thought" | "notice";

/** A sentence with an optional subject, which the page sets in the code font. */
export interface Sentence { before: string; subject?: string; after: string }

export interface Step {
  part: StepPart;
  icon: StepIcon;
  outcome: StepOutcome;
  sentence: Sentence;
  /** Working time: waiting for the user is not counted. */
  ms: number;
  exitCode?: number;
  /** What the user said when they did not allow the step. */
  reason?: string;
  input?: unknown;
  output?: unknown;
  display?: DisplayItem[];
}

const KIND_SENTENCES = {
  read: { running: "stepReading", done: "stepRead" },
  write: { running: "stepChanging", done: "stepChanged" },
  exec: { running: "stepRunning", done: "stepRan" },
} as const;

/** Notes, lists and sheets are known by their name, not by their path: "warung/catatan-stok.md" is "Catatan stok". */
export function noteName(path: string): string | undefined {
  const file = path.split("/").pop() ?? path;
  if (!/\.(?:md|txt|csv|html|pdf|docx|xlsx|pptx)$/i.test(file) || /^index\./i.test(file) || /[\n:*?]/.test(path)) return undefined;
  const name = file.slice(0, file.lastIndexOf(".")).replace(/[-_]/g, " ").trim();
  return name ? name.charAt(0).toUpperCase() + name.slice(1) : undefined;
}

/** A sentence that names notes by their file, as a person reads it: "Add to catatan/stok.md." is "Add to “Stok”.". */
export function inNoteNames(text: string): string {
  return text.split(" ").map((word) => {
    const path = word.replace(/^[`"'(]/, "").replace(/[`"'),.;:]{1,3}$/, "");
    const name = path.includes("/") ? noteName(path) : undefined;
    return name ? word.replaceAll("`", "").replace(path, `“${name}”`) : word;
  }).join(" ");
}

function fill(template: string, subject: string | undefined): Sentence {
  const [before, ...rest] = template.split("{subject}");
  return rest.length > 0 ? { before, subject, after: rest.join("{subject}") } : { before, after: "" };
}

const withoutSubject = (words: string) => words.replace(/["“”']?\{subject\}["“”']?/, "").replace("  ", " ").trim();

/** The manifest's own sentence in the page's language, else the general one for the kind, else the label. */
export function actionSentence(action: ActionText | undefined, phase: "running" | "done", locale: string, t: Dictionary): Sentence {
  const own = action?.activity?.[locale]?.[phase];
  if (own) return action?.subject ? fill(own, action.subject) : fill(withoutSubject(own), undefined);
  const kind = action?.kind && action.kind !== "network" ? KIND_SENTENCES[action.kind] : undefined;
  if (kind && action?.subject) return fill(t[kind[phase]], action.subject);
  return fill((phase === "running" ? t.stepUsing : t.stepUsed).replace("{label}", action?.label ?? t.stepTool), undefined);
}

/** The words for a step that the model is still writing: what it works on is not known yet. */
function beginningSentence(action: ActionText, locale: string, t: Dictionary): Sentence {
  const words = action.activity?.[locale]?.running;
  return words ? fill(`${withoutSubject(words)}…`, undefined) : actionSentence(action, "running", locale, t);
}

export function sentenceText({ before, subject = "", after }: Sentence): string {
  return `${before}${subject}${after}`;
}

/** "one|many" strings: languages without a plural give one form. */
export function plural(text: string, n: number): string {
  const forms = text.split("|");
  return forms[n === 1 ? 0 : forms.length - 1].replace("{n}", String(n));
}

function exitCodeOf(result: unknown): number | undefined {
  const code = result && typeof result === "object" ? (result as { exit_code?: unknown }).exit_code : undefined;
  return typeof code === "number" ? code : undefined;
}

function toolOutcome(part: PartOf<"tool">, decision: PartOf<"approval">["decision"] | undefined): StepOutcome {
  if (decision === "denied") return "denied";
  if (decision === "expired") return "expired";
  if (part.state === "denied") return "blocked";
  if (part.state === "awaiting_approval") return "waiting";
  if (part.state === "running" || part.state === "pending") return "running";
  if (part.state === "cancelled") return "stopped";
  return part.is_error || part.state === "error" || exitCodeOf(part.result) ? "failed" : "ok";
}

const DECISION_OUTCOME = { pending: "waiting", approved: "ok", denied: "denied", expired: "expired" } as const;
const JOB_OUTCOME = { running: "running", exited: "ok", lost: "stopped" } as const;

function taskActivityText(activity: string | undefined, t: Dictionary): string {
  if (!activity) return "";
  if (activity === "queued") return t.stepTaskQueued;
  if (activity === "thinking") return t.stepTaskThinking;
  if (activity === "waiting_approval") return t.stepTaskWaitingApproval;
  return activity;
}

function isTaskJob(part: StepPart): part is PartOf<"job"> {
  return part.kind === "job" && Boolean(part.place?.startsWith("task:"));
}

function stepOf(part: StepPart, approvals: ReadonlyMap<string, PartOf<"approval">>, locale: string, t: Dictionary): Step | null {
  const ms = part.t1 == null ? 0 : Math.max(0, part.t1 - part.t0);
  switch (part.kind) {
    case "tool": {
      const approval = approvals.get(part.call_id);
      const outcome = toolOutcome(part, approval?.decision);
      const waited = approval ? Math.max(0, (approval.t1 ?? approval.t0) - part.t0) : 0;
      return {
        part, outcome, icon: part.action?.kind ?? "other", ms: outcome === "denied" || outcome === "blocked" ? 0 : Math.max(0, ms - waited),
        // What was refused never happened, so it is not told as done.
        sentence: actionSentence(part.action, ["running", "denied", "blocked", "expired"].includes(outcome) ? "running" : "done", locale, t),
        exitCode: exitCodeOf(part.result), reason: approval?.reason, input: part.args, output: part.result, display: part.display,
      };
    }
    case "approval": {
      // A held action has its own step; the request stands alone only when that step is missing.
      const outcome = DECISION_OUTCOME[part.decision];
      return {
        part, outcome, icon: part.request?.kind ?? "other", ms: 0, reason: part.reason, input: part.request?.arguments,
        sentence: actionSentence(part.request, "done", locale, t),
      };
    }
    case "job": {
      const outcome = part.exit_code ? "failed" : JOB_OUTCOME[part.state];
      if (part.place?.startsWith("task:")) {
        const title = part.command ?? t.stepJob;
        const base = fill(outcome === "running" ? t.stepTaskRunning : t.stepTaskDone, title);
        const activity = outcome === "running" ? taskActivityText(part.activity, t) : "";
        return {
          part, outcome, icon: "read", ms, exitCode: part.exit_code, output: part.output_preview,
          sentence: activity ? { ...base, after: `${base.after} · ${activity}` } : base,
        };
      }
      return {
        part, outcome, icon: "exec", ms, exitCode: part.exit_code, output: part.output_preview,
        sentence: part.command ? fill(outcome === "running" ? t.stepJobRunning : t.stepJobRan, part.command) : fill(t.stepJob, undefined),
      };
    }
    case "reasoning": {
      const running = part.status === "running";
      const took = part.model_ms ?? ms;
      const seconds = formatElapsedShort(Math.max(1, Math.round(took / 1000)));
      return { part, icon: "thought", outcome: running ? "running" : "ok", ms: took, output: part.text, sentence: fill(running ? t.thinking : t.thoughtFor.replace("{duration}", seconds), undefined) };
    }
    case "retry":
      return { part, icon: "notice", outcome: "ok", ms: 0, sentence: fill(t.stepRetried, undefined) };
    case "notice":
      return part.level === "error" ? null : { part, icon: "notice", outcome: "ok", ms: 0, sentence: fill(part.text, undefined) };
  }
}

/** The runtime's own capability behind a question card. */
const ASK_USER = "system.interaction_request";

export type TurnBlock = { type: "steps"; key: string; steps: Step[] } | { type: "content"; part: TurnPart };

const STEP_KINDS: ReadonlySet<TurnPart["kind"]> = new Set(["tool", "reasoning", "job", "approval", "notice", "retry"]);
/** Kinds that say nothing by themselves on the page. */
const SILENT_KINDS: ReadonlySet<TurnPart["kind"]> = new Set(["tasks", "metrics", "summary"]);

/**
 * The turn as prose and cards with the finished steps between them. The step in progress is left
 * out: the status line shows it.
 */
export function turnBlocks(parts: readonly TurnPart[], locale: string, t: Dictionary): TurnBlock[] {
  const approvals = new Map(parts.flatMap((p) => (p.kind === "approval" ? [[p.action_id, p] as const] : [])));
  const held = new Set(parts.flatMap((p) => (p.kind === "tool" ? [p.call_id] : [])));
  // A question has its own card, which stands for the action that asked it.
  const asked = new Set(parts.flatMap((p) => (p.kind === "question" ? [p.step] : [])));
  const blocks: TurnBlock[] = [];
  for (const part of parts) {
    if (SILENT_KINDS.has(part.kind) || (part.kind === "speech" && !isVisibleSpeech(part))) continue;
    if (!STEP_KINDS.has(part.kind)) {
      blocks.push({ type: "content", part });
      continue;
    }
    if (part.kind === "approval" && held.has(part.action_id)) continue;
    if (part.kind === "tool" && part.name === ASK_USER && asked.has(part.step)) continue;
    const step = stepOf(part as StepPart, approvals, locale, t);
    if (!step || ((step.outcome === "running" || step.outcome === "waiting") && !isTaskJob(step.part))) continue;
    const last = blocks.at(-1);
    if (last?.type === "steps") last.steps.push(step);
    else blocks.push({ type: "steps", key: part.id, steps: [step] });
  }
  return blocks;
}

const SUMMARY_TEXT = { read: "sumRead", write: "sumChanged", exec: "sumRan", network: "sumUsed", other: "sumUsed" } as const;
const MAX_SUMMARY_PARTS = 3;

/** One muted line for a finished group of steps: what was done, how long it took, what did not work. */
export function summaryOf(steps: readonly Step[], t: Dictionary): Sentence {
  const actions = steps.filter((s) => s.icon !== "thought" && s.icon !== "notice");
  const seconds = Math.round(steps.reduce((sum, s) => sum + s.ms, 0) / 1000);
  const time = seconds > 0 ? ` · ${formatElapsedShort(seconds)}` : "";
  const only = steps.length === 1 ? steps[0] : actions.length === 1 ? actions[0] : undefined;
  if (only) {
    const suffix = outcomeText(only, t);
    const { before, subject, after } = only.sentence;
    return { before, subject, after: `${after}${suffix ? ` · ${suffix}` : ""}${only.icon === "thought" ? "" : time}` };
  }
  if (actions.length === 0) {
    const thought = steps.some((s) => s.icon === "thought");
    return fill(thought ? t.thoughtFor.replace("{duration}", formatElapsedShort(Math.max(1, seconds))) : plural(t.sumNotes, steps.length), undefined);
  }
  const counts = new Map<(typeof SUMMARY_TEXT)[keyof typeof SUMMARY_TEXT], number>();
  const missed = { failed: 0, denied: 0 };
  for (const { icon, outcome } of actions) {
    if (outcome === "failed") missed.failed += 1;
    else if (outcome === "denied" || outcome === "blocked") missed.denied += 1;
    else if (outcome === "ok") {
      const key = SUMMARY_TEXT[icon as keyof typeof SUMMARY_TEXT];
      counts.set(key, (counts.get(key) ?? 0) + 1);
    }
  }
  const did = [...counts].map(([key, n]) => plural(t[key], n));
  const shown = did.length > MAX_SUMMARY_PARTS ? [...did.slice(0, MAX_SUMMARY_PARTS), t.sumMore] : did;
  const what = shown.join(", ");
  const line = [
    what && what.charAt(0).toLocaleUpperCase() + what.slice(1),
    missed.failed > 0 && plural(t.sumFailed, missed.failed),
    missed.denied > 0 && plural(t.sumDenied, missed.denied),
  ].filter(Boolean).join(" · ");
  return fill((line || plural(t.sumStopped, actions.length)) + time, undefined);
}

/** Said after the sentence of a step that did not simply work. */
export function outcomeText(step: Pick<Step, "outcome">, t: Dictionary): string {
  switch (step.outcome) {
    case "failed": return t.stepFailed;
    case "denied": return t.stepDenied;
    case "blocked": return t.stepBlocked;
    case "expired": return t.stepExpired;
    case "stopped": return t.stepStopped;
    default: return "";
  }
}

/** Whether the turn may have changed something: every action that ran and does not only read. */
export function hasChanges(parts: readonly TurnPart[]): boolean {
  return parts.some((p) =>
    (p.kind === "tool" && p.action?.kind !== "read" && p.state !== "denied" && p.state !== "awaiting_approval" && !(p.approval_id && notRun(parts, p.call_id))) ||
    p.kind === "job" || (p.kind === "media" && p.items.length > 0));
}

function notRun(parts: readonly TurnPart[], actionId: string): boolean {
  return parts.some((p) => p.kind === "approval" && p.action_id === actionId && p.decision !== "approved");
}

export interface Status { mark: "work" | "you"; sentence: Sentence; since: number; reasoning?: string }

/** The one line of a turn that is not over; `null` when it is. */
export function statusOf(message: UiMessage, locale: string, t: Dictionary): Status | null {
  if (message.status ? isTerminalStatus(message.status) : !message.pending) return null;
  const parts = message.parts ?? [];
  const running = runningPartOf(parts);
  const started = message.started_at ? Date.parse(message.started_at) : Number.NaN;
  const lastStep = Math.max(0, ...parts.map((p) => p.t1 ?? 0));
  const since = Math.max(message.activity?.since_ms ?? (Number.isFinite(started) ? started : Date.now()), running?.t0 ?? lastStep);
  const line = (mark: Status["mark"], sentence: Sentence, reasoning?: string): Status => ({ mark, sentence, since, reasoning });
  if (message.status === "requires_action") {
    if (message.park_reason !== "background_job") return line("you", fill(t.waitingForAnswer, undefined));
    const job = parts.findLast((p) => p.kind === "job" && p.state === "running");
    if (job?.kind === "job" && isTaskJob(job) && job.command) {
      const base = fill(t.stepTaskRunning, job.command);
      const activity = taskActivityText(job.activity, t);
      return line("work", activity ? { ...base, after: `${base.after} · ${activity}` } : base);
    }
    return line("work", job?.kind === "job" && job.command ? fill(t.stepJobRunning, job.command) : fill(t.waitingBackgroundJob, undefined));
  }
  const retry = parts.findLast((p) => p.kind === "retry" && p.state === "waiting");
  if (retry?.kind === "retry") {
    const text = retry.max ? t.phaseRetryOf.replace("{max}", String(retry.max)) : t.phaseRetry;
    return line("work", fill(text.replace("{n}", String(retry.attempt)), undefined));
  }
  if (running?.kind === "tool") return line("work", actionSentence(running.action, "running", locale, t));
  if (message.activity?.action) return line("work", beginningSentence(message.activity.action, locale, t));
  if (message.preview_text) return line("work", fill(t.statusWriting, undefined));
  return line("work", fill(t.thinking, undefined), running?.kind === "reasoning" ? running.text : undefined);
}
