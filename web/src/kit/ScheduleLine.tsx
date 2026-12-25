import { CalendarClock } from "lucide-react";
import { cn } from "../lib/utils";
import { useStore } from "../store";
import { Button } from "./ui/button";
import { useT } from "./useT";

/** Says why Mono wrote on its own, in place of the instruction it was given. */
export function ScheduleLine({ name, className }: { name: string; className?: string }) {
  const t = useT();
  const place = useStore((s) => s.activePlace);
  const openScheduled = useStore((s) => s.openScheduled);
  // Without a name of its own it comes with its id, which says nothing to a reader.
  const label = useStore((s) => s.schedules.find((x) => x.id === name)?.label ?? (/^sched-\d/.test(name) ? null : name));
  return (
    <div className={cn("flex w-full items-center gap-2 text-xs text-mutedfg outline-none", className)} data-testid="schedule-line">
      <CalendarClock className="size-4 shrink-0" aria-hidden="true" />
      <span className="min-w-0 truncate" title={label ?? undefined}>{label ? t.fromSchedule.replace("{name}", () => label) : t.fromUnnamedSchedule}</span>
      <Button variant="ghost" size="xs" onClick={() => openScheduled({ place: place ?? undefined, name })}>{t.scheduleChange}</Button>
    </div>
  );
}
