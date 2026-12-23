import { AlarmClock, Check, CircleHelp, Loader2 } from "lucide-react";
import { useEffect, useState } from "react";
import type { Conversation, Job } from "../../api/types";
import { chatName } from "../../lib/chats";
import { chatsOf } from "../../lib/requests";
import { activeTurnTasks } from "../../lib/turnParts";
import { useStore } from "../../store";
import { useMonoApi } from "../MonoClientProvider";
import { Plan } from "../Plan";
import { moment } from "../../lib/schedules";
import { List, Cell } from "../ui/list";
import { useT } from "../useT";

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
  const [jobs, setJobs] = useState<Job[]>([]);
  useEffect(() => {
    let alive = true;
    void api.listJobs(chat.members).then((found) => { if (alive) setJobs(found); }).catch(() => undefined);
    return () => { alive = false; };
  }, [api, chat.members, working]);

  // An assistant's own page shows its work everywhere; a channel only what belongs to it.
  const mine = (soul: string | undefined, place: string | undefined) => (chat.kind === "contact" ? soul === chat.main : place === chat.place);
  const asked = approvals.filter((a) => a.status === "pending" && (chatsOf(a).includes(chat.place) || (chat.kind === "contact" && a.soul_id === chat.main)));
  const running = jobs.filter((j) => j.state === "running" && mine(j.soul_id, j.place));
  const done = jobs.filter((j) => (j.state === "done" || j.state === "failed") && mine(j.soul_id, j.place)).slice(0, 12);
  const promised = jobs.filter((j) => j.state === "later" && mine(j.soul_id, j.place));
  const later = schedules.filter((s) => s.status !== "completed" && mine(s.soul_id, s.place)).sort((a, b) => a.next_due_ms - b.next_due_ms);
  const where = (place: string | undefined) => (place && place !== chat.place ? chatName(conversations.find((c) => c.place === place), souls, t) : "");
  const who = (soul: string | undefined) => (chat.kind === "channel" ? souls.find((x) => x.id === soul)?.name ?? "" : "");
  const line = (...parts: (string | undefined)[]) => parts.filter(Boolean).join(" · ");
  const open = (place: string | undefined) => (place && place !== chat.place && conversations.some((c) => c.place === place) ? () => void selectSession(place) : undefined);

  if (!asked.length && !running.length && !working && !later.length && !promised.length && !done.length) return <p className="px-3 py-2 text-sm text-mutedfg">{t.tasksEmpty.replace("{name}", chatName(chat, souls, t))}</p>;
  return (
    <>
      {asked.length ? <List title={t.needsYou}>{asked.map((a) => <Cell key={a.id} icon={<CircleHelp className="text-warn!" />} title={a.summary || a.human_prompt || t.waitingForYou} hint={line(who(a.soul_id), where(a.chat))} onClick={open(a.chat)} />)}</List> : null}
      {working || running.length ? (
        <List title={t.tasksRunning}>
          {working && !running.some((j) => j.place === chat.place) ? plan ? <Plan tasks={plan} attached /> : <Cell icon={<Loader2 className="animate-spin motion-reduce:animate-none" />} title={t.chatWorking} /> : null}
          {running.map((j) => <Cell key={j.id} icon={<Loader2 className="animate-spin motion-reduce:animate-none" />} title={j.title} hint={line(j.step, who(j.soul_id), where(j.place))} onClick={open(j.place)} />)}
        </List>
      ) : null}
      {later.length || promised.length ? <List title={t.tasksLater}>{promised.map((j) => <Cell key={j.id} icon={<AlarmClock />} title={j.title} hint={line(j.step, who(j.soul_id), where(j.place))} onClick={open(j.place)} />)}{later.map((s) => <Cell key={s.id} icon={<AlarmClock />} title={s.label || s.prompt} hint={line(s.status === "paused" ? t.schedulePaused : moment(s.next_due_ms, locale), who(s.soul_id), where(s.place))} onClick={() => openScheduled({ place: s.place, name: s.label })} />)}</List> : null}
      {done.length ? <List title={t.tasksDone}>{done.map((j) => <Cell key={j.id} icon={<Check className={j.state === "failed" ? "text-err!" : "text-ok!"} />} title={j.title} hint={line(j.state === "failed" ? t.taskFailed : j.step, who(j.soul_id), where(j.place))} onClick={open(j.place)} />)}</List> : null}
    </>
  );
}
