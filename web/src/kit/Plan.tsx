import { Check, ChevronDown, Circle, CircleDot, CircleSlash } from "lucide-react";
import { useState } from "react";
import type { TurnTaskInfo } from "../api/types";
import { PHONE, useMedia } from "../lib/useMedia";
import { cn, focusRing } from "../lib/utils";
import { Reveal } from "./ui/stay";
import { useT } from "./useT";

type TaskState = "done" | "now" | "next" | "ended";

function taskState(status: string, halted: boolean): TaskState {
  if (status === "completed") return "done";
  if (halted || status === "failed") return "ended";
  return status === "in_progress" ? "now" : "next";
}

const ICONS = { done: Check, now: CircleDot, next: Circle, ended: CircleSlash };

/** The plan of a turn. `attached` is the live one at the composer, which folds to its current step. A finished plan folds to one line. */
export function Plan({ tasks, halted = false, attached = false }: { tasks: TurnTaskInfo[]; halted?: boolean; attached?: boolean }) {
  const t = useT();
  const phone = useMedia(PHONE);
  const [choice, setChoice] = useState<boolean | null>(null);
  const rows = tasks.map((task) => ({ task, state: taskState(task.status, halted) }));
  const labels: Record<TaskState, string> = { done: t.taskDone, now: t.taskNow, next: t.taskNext, ended: t.taskEnded };
  const done = rows.filter((row) => row.state === "done").length;
  const folds = attached || done === rows.length;
  const open = folds ? (choice ?? (attached && !phone)) : true;
  const at = rows.findIndex((row) => row.state === "now");
  const current = at >= 0 ? at : rows.findIndex((row) => row.state === "next");
  const step = (n: number) => t.planStep.replace("{n}", String(n)).replace("{total}", String(rows.length));
  const title = attached && current >= 0
    ? <><span className="font-medium text-fg">{step(current + 1)}</span> {rows[current].task.title}</>
    : <span className="font-medium text-fg">{t.planDone.replace("{n}", String(done)).replace("{total}", String(rows.length))}</span>;
  return (
    <section aria-label={t.plan} data-testid={attached ? "composer-plan" : "turn-plan"} className={cn("text-sm text-mutedfg", !attached && "rounded-lg border border-border", !folds && "px-3 py-2")}>
      {folds ? (
        <button type="button" aria-expanded={open} onClick={() => setChoice(!open)} className={cn(focusRing, "flex min-h-9 w-full items-center gap-2 rounded-md text-left max-md:min-h-11", attached ? "px-3.5" : "px-3")}>
          <span className="min-w-0 flex-1 truncate">{title}</span>
          <ChevronDown className={cn("size-4 shrink-0 transition-transform", open && "rotate-180")} aria-hidden="true" />
        </button>
      ) : <p>{title}</p>}
      <Reveal>{open ? (
        <ul className={cn("space-y-2", attached ? "thin-scroll max-h-48 overflow-y-auto px-3.5 pb-3" : folds ? "px-3 pb-3" : "mt-2")}>
          {rows.map(({ task, state }) => {
            const Icon = ICONS[state];
            return (
              <li key={task.id} className="flex items-start gap-2.5">
                <Icon className={cn("mt-0.5 size-4 shrink-0", state === "now" && "text-fg")} aria-hidden="true" />
                <span className={cn("min-w-0 break-words", state === "now" ? "font-medium text-fg" : state === "next" && "text-fg2")}>
                  <span className="sr-only">{labels[state]}: </span>{task.title}
                  {state === "ended" ? <span className="text-mutedfg"> · {t.taskEnded}</span> : null}
                  {task.detail ? <span className="block font-normal text-mutedfg">{task.detail}</span> : null}
                </span>
              </li>
            );
          })}
        </ul>
      ) : null}</Reveal>
    </section>
  );
}
