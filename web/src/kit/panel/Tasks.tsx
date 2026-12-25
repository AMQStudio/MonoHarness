import { AlarmClock, Check, CircleHelp, Loader2 } from "lucide-react";
import { useEffect, useState } from "react";
import type { Conversation, Job } from "../../api/types";
import { chatName } from "../../lib/chats";
import { chatsOf } from "../../lib/requests";
import { activeTurnTasks } from "../../lib/turnParts";
import { useStore } from "../../store";
import { useMonoApi } from "../MonoClientProvider";
import { Plan } from "../Plan";
import { moment, watchText } from "../../lib/schedules";
import { List, Cell } from "../ui/list";
import { Each, Reveal } from "../ui/stay";
import { useT } from "../useT";

const SECTION = "pt-4 first:pt-0";

/** What the assistants of this conversation do now, what comes later, and what is done. */
export function Tasks({ chat }: { chat: Conversation }) {
  const t = useT();
  const api = useMonoApi();
  const locale = useStore((s) => s.resolvedLocale);
  const souls = useStore((s) => s.souls);
  const conversations = useStore((s) => s.conversations);
  const approvals = useStore((s) => s.approvals);
  const schedules = useStore((s) => s.schedules);
  const working = useStore((s) => Boolean(s.processingPlaces[chat.place]));
  const plan = useStore((s) => (s.activePlace === chat.place ? activeTurnTasks(s.messages) : null));
  const openScheduled = useStore((s) => s.openScheduled);
  const selectSession = useStore((s) => s.selectSession);
  const [loaded, setJobs] = useState<Job[] | null>(null);
  useEffect(() => {
    let alive = true;
    void api.listJobs(chat.members).then((found) => { if (alive) setJobs(found); }).catch(() => { if (alive) setJobs((was) => was ?? []); });
    return () => { alive = false; };
  }, [api, chat.members, working]);

  const jobs = loaded ?? [];
  // An assistant's own page shows its work everywhere; a channel only what belongs to it.
  const mine = (soul: string | undefined, place: string | undefined) => (chat.kind === "contact" ? soul === chat.main : place === chat.place);
  const asked = approvals.filter((a) => a.status === "pending" && (chatsOf(a).includes(chat.place) || (chat.kind === "contact" && a.soul_id === chat.main)));
  const running = jobs.filter((j) => j.state === "running" && mine(j.soul_id, j.place));
  const done = jobs.filter((j) => (j.state === "done" || j.state === "failed") && mine(j.soul_id, j.place)).slice(0, 12);
  const promised = jobs.filter((j) => j.state === "later" && mine(j.soul_id, j.place));
  const later = schedules.filter((s) => s.status !== "completed" && mine(s.soul_id, s.place)).sort((a, b) => a.next_due_ms - b.next_due_ms);
  const where = (place: string | undefined) => (place && place !== chat.place ? chatName(conversations.find((c) => c.place === place), souls, t) : "");
  const titleOf = (place: string) => conversations.find((c) => c.place === place)?.title;
  const who = (soul: string | undefined) => (chat.kind === "channel" ? souls.find((x) => x.id === soul)?.name ?? "" : "");
  const line = (...parts: (string | undefined)[]) => parts.filter(Boolean).join(" · ");
  const open = (place: string | undefined) => (place && place !== chat.place && conversations.some((c) => c.place === place) ? () => void selectSession(place) : undefined);

  const empty = loaded !== null && ![asked, running, later, promised, done].some((x) => x.length > 0) && !working;
  const byId = (x: { id: string }) => x.id;
  const now = working && !running.some((j) => j.place === chat.place);
  return (
    <>
      <Reveal>{empty ? <p className="px-3 py-2 text-sm text-mutedfg">{t.tasksEmpty.replace("{name}", chatName(chat, souls, t))}</p> : null}</Reveal>
      <Reveal className={SECTION}>{asked.length ? <List title={t.needsYou}><Each of={asked} id={byId}>{(a) => <Cell icon={<CircleHelp className="text-warn!" />} title={a.summary || a.human_prompt || t.waitingForYou} hint={line(who(a.soul_id), where(a.chat))} onClick={open(a.chat)} />}</Each></List> : null}</Reveal>
      <Reveal className={SECTION}>{now || running.length ? (
        <List title={t.tasksRunning}>
          <Reveal>{now ? plan ? <Plan tasks={plan} live /> : <Cell icon={<Loader2 className="animate-spin motion-reduce:animate-none" />} title={t.chatWorking} /> : null}</Reveal>
          <Each of={running} id={byId}>{(j) => <Cell icon={<Loader2 className="animate-spin motion-reduce:animate-none" />} title={j.title} hint={line(j.step, who(j.soul_id), where(j.place))} onClick={open(j.place)} />}</Each>
        </List>
      ) : null}</Reveal>
      <Reveal className={SECTION}>{later.length || promised.length ? (
        <List title={t.tasksLater}>
          <Each of={promised} id={byId}>{(j) => <Cell icon={<AlarmClock />} title={j.title} hint={line(j.step, who(j.soul_id), where(j.place))} onClick={open(j.place)} />}</Each>
          <Each of={later} id={byId}>{(s) => <Cell icon={<AlarmClock />} title={s.label || s.prompt} hint={line(s.status === "paused" ? t.schedulePaused : s.watch ? watchText(s.watch, titleOf(s.watch), t) : moment(s.next_due_ms, locale), who(s.soul_id), where(s.place))} onClick={() => openScheduled({ place: s.place, name: s.label })} />}</Each>
        </List>
      ) : null}</Reveal>
      <Reveal className={SECTION}>{done.length ? <List title={t.tasksDone}><Each of={done} id={byId}>{(j) => <Cell icon={<Check className={j.state === "failed" ? "text-err!" : "text-ok!"} />} title={j.title} hint={line(j.state === "failed" ? t.taskFailed : j.step, who(j.soul_id), where(j.place))} onClick={open(j.place)} />}</Each></List> : null}</Reveal>
    </>
  );
}
