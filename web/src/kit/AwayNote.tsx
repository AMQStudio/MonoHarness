import { Check, CheckCheck, TriangleAlert } from "lucide-react";
import { useEffect, useState } from "react";
import type { Job } from "../api/types";
import { useStore } from "../store";
import { BotAvatar } from "./BotAvatar";
import { useMonoApi } from "./MonoClientProvider";
import { Popover } from "./ui/popover";
import { MenuItem } from "./ui/row";
import { useT } from "./useT";

const SEEN = "mono_seen_at";
/** Shorter than this, somebody was not away. */
const AWAY_MS = 10 * 60_000;

/** When the person was last here, if that is long enough ago; keeps the time from then on. */
function useAwaySince(): number | null {
  const [since, setSince] = useState<number | null>(null);
  useEffect(() => {
    const look = () => {
      if (document.hidden) return;
      const last = Number(localStorage.getItem(SEEN));
      const now = Date.now();
      if (last && now - last > AWAY_MS) setSince(last);
      localStorage.setItem(SEEN, String(now));
    };
    look();
    const every = setInterval(look, 60_000);
    document.addEventListener("visibilitychange", look);
    return () => { clearInterval(every); document.removeEventListener("visibilitychange", look); };
  }, []);
  return since;
}

/** What was finished while nobody was here. Opened once, it is read. */
export function AwayNote() {
  const t = useT();
  const api = useMonoApi();
  const souls = useStore((s) => s.souls);
  const selectSession = useStore((s) => s.selectSession);
  const setLayerOpen = useStore((s) => s.setMobileSidebarOpen);
  const since = useAwaySince();
  const [jobs, setJobs] = useState<Job[]>([]);
  const [open, setOpen] = useState(false);
  const known = souls.map((s) => s.id).join();
  useEffect(() => {
    if (since === null || !known) return;
    let alive = true;
    void api.listJobs(known.split(",")).then((all) => { if (alive) setJobs(all.filter((j) => (j.ended_ms ?? 0) > since)); }).catch(() => undefined);
    return () => { alive = false; };
  }, [api, since, known]);
  if (jobs.length === 0) return null;
  return (
    <Popover
      open={open} onOpenChange={(next) => { setOpen(next); if (!next) setJobs([]); }} align="start" className="w-72" aria-label={t.awayTitle}
      trigger={<button type="button" data-testid="away-note" aria-haspopup="menu" className="mono-rise mt-2 flex w-full items-center gap-2.5 rounded-xl px-2.5 py-2 text-left text-sm text-mutedfg transition-colors hover:bg-canvas hover:text-fg"><CheckCheck aria-hidden="true" className="size-4 shrink-0" />{t.awayLine.replace("{n}", String(jobs.length))}</button>}
    >
      {jobs.map((j) => {
        const soul = souls.find((x) => x.id === j.soul_id);
        return (
          <MenuItem key={j.id} icon={soul ? <BotAvatar soul={soul} size={24} /> : null} trailing={j.state === "failed" ? <TriangleAlert className="text-err" aria-label={t.taskFailed} /> : <Check className="text-ok" />} onClick={() => { setOpen(false); setJobs([]); setLayerOpen(false); void selectSession(j.place ?? `web:${j.soul_id}`); }}>
            {j.title}{j.step ? <span className="block truncate text-xs text-mutedfg">{j.step}</span> : null}
          </MenuItem>
        );
      })}
    </Popover>
  );
}
