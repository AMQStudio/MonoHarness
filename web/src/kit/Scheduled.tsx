import { ArrowLeft, Pause, Pencil, Play, Trash2 } from "lucide-react";
import { useEffect, useState, type FormEvent } from "react";
import type { Schedule } from "../api/types";
import { cronOf, localInput, moment, repeatOf, repeatText, weekday, type Repeat, watchText } from "../lib/schedules";
import { chatName } from "../lib/chats";
import { PHONE, useMedia } from "../lib/useMedia";
import { chatAt, useStore } from "../store";
import { useMonoApi } from "./MonoClientProvider";
import { errorText } from "./settings/parts";
import { Button, IconButton } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { Stay } from "./ui/stay";
import { Field, Input, Select, Textarea } from "./ui/field";
import { useT } from "./useT";

const nameOf = (s: Schedule) => s.label ?? s.prompt;

/** Everything Mono does at a set time: when next, for which chat, and pause, change, remove. */
export function Scheduled() {
  const t = useT();
  const phone = useMedia(PHONE);
  const locale = useStore((s) => s.resolvedLocale);
  const schedules = useStore((s) => s.schedules);
  const load = useStore((s) => s.loadSchedules);
  const target = useStore((s) => s.scheduledPage);
  const close = useStore((s) => s.openScheduled);
  const [editing, setEditing] = useState<string | null>(null);
  const [removing, setRemoving] = useState<Schedule | null>(null);
  const [gone, setGone] = useState(false);

  useEffect(() => {
    let stale = false;
    void load().then(() => {
      const wanted = useStore.getState().scheduledPage;
      if (stale || !wanted?.name) return;
      const hit = useStore.getState().schedules.find((s) => s.place === wanted.place && [s.label, s.id].includes(wanted.name));
      setEditing(hit?.id ?? null);
      setGone(!hit);
    });
    return () => { stale = true; };
  }, [load, target]);

  const edited = schedules.find((s) => s.id === editing);
  return (
    <div className="relative h-full min-w-0 flex-1 max-md:fixed max-md:inset-0 max-md:z-20">
      <div data-chat-stage className="mono-chat-stage relative h-full w-full overflow-clip">
        <main className="thin-scroll absolute inset-0 overflow-y-auto" aria-label={t.scheduled} data-testid="scheduled-page">
          <div className="mono-pane-center mx-auto w-full px-4 py-6 max-md:pt-[calc(18px+env(safe-area-inset-top,0px))] max-md:pr-[calc(16px+env(safe-area-inset-right,0px))] max-md:pb-[calc(96px+env(safe-area-inset-bottom,0px))] max-md:pl-[calc(16px+env(safe-area-inset-left,0px))] md:py-10" style={{ maxWidth: "min(720px, var(--chat-w, 720px))" }}>
            {phone ? null : <Button variant="ghost" size="sm" className="mb-3 -ml-2.5" onClick={() => close(null)}><ArrowLeft aria-hidden="true" />{t.backToChat}</Button>}
            <h1 className="text-[22px] leading-7 font-semibold text-fg">{t.scheduled}</h1>
            <p className="mt-2 text-sm text-mutedfg">{t.scheduledLead}</p>
            {gone ? <p role="status" className="mt-6 text-sm text-fg2">{t.scheduleGone}</p> : null}
            {schedules.length === 0
              ? <p className="mt-10 text-sm text-fg2">{t.scheduledEmpty}</p>
              : <ul className="mt-6 rounded-2xl bg-surface2 px-4">{schedules.map((s) => <ScheduleRow key={s.id} schedule={s} locale={locale} onChange={() => setEditing(s.id)} onRemove={() => setRemoving(s)} />)}</ul>}
          </div>
          <Stay>{edited ? <ChangeSchedule key={edited.id} schedule={edited} onClose={() => setEditing(null)} /> : null}</Stay>
          <Stay>{removing ? <RemoveSchedule schedule={removing} onClose={() => setRemoving(null)} /> : null}</Stay>
        </main>
      </div>
    </div>
  );
}

function ScheduleRow({ schedule, locale, onChange, onRemove }: { schedule: Schedule; locale: string; onChange: () => void; onRemove: () => void }) {
  const t = useT();
  const api = useMonoApi();
  const load = useStore((s) => s.loadSchedules);
  const selectSession = useStore((s) => s.selectSession);
  const souls = useStore((s) => s.souls);
  const chat = useStore((s) => chatAt(s, schedule.place));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const paused = schedule.status === "paused";
  // A single run whose time is over has nothing to continue; it needs a new time first.
  const watched = useStore((s) => s.conversations.find((c) => c.place === schedule.watch)?.title);
  const when = schedule.watch
    ? watchText(schedule.watch, watched, t)
    : schedule.cron ? repeatText(repeatOf(schedule.cron), locale, t) : t.repeatOnce;
  const over = !schedule.cron && !schedule.watch && schedule.next_due_ms <= Date.now();
  const toggle = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.changeSchedule(schedule.id, { action: paused ? "resume" : "pause" });
      await load();
    } catch (e) {
      setError(errorText(e, t.errorGeneric));
    } finally {
      setBusy(false);
    }
  };
  const name = nameOf(schedule);
  return (
    <li className="flex items-start gap-3 py-4 text-sm" data-testid="schedule-row">
      <div className="min-w-0 flex-1 space-y-0.5">
        <h2 className="font-medium break-words text-fg">{name}</h2>
        <p className="text-fg2">
          {[when, paused ? t.schedulePaused : schedule.watch ? "" : t.scheduleNext.replace("{time}", moment(schedule.next_due_ms, locale))].filter(Boolean).join(" · ")}
        </p>
        {chat ? <Button variant="ghost" size="xs" className="-ml-2.5 max-w-full text-mutedfg" onClick={() => void selectSession(chat.place)}><span className="truncate">{t.scheduleIn.replace("{chat}", chatName(chat, souls, t))}</span></Button> : null}
        {error ? <p role="alert" className="text-xs text-err">{error}</p> : null}
      </div>
      <span className="flex shrink-0 items-center gap-1">
        {paused && over ? null : <IconButton label={`${paused ? t.scheduleResume : t.schedulePause}: ${name}`} disabled={busy} onClick={() => void toggle()}>{paused ? <Play aria-hidden="true" /> : <Pause aria-hidden="true" />}</IconButton>}
        <IconButton label={`${t.scheduleChange}: ${name}`} onClick={onChange}><Pencil aria-hidden="true" /></IconButton>
        <IconButton label={`${t.scheduleRemove}: ${name}`} onClick={onRemove}><Trash2 aria-hidden="true" /></IconButton>
      </span>
    </li>
  );
}

function ChangeSchedule({ schedule, onClose }: { schedule: Schedule; onClose: () => void }) {
  const t = useT();
  const api = useMonoApi();
  const locale = useStore((s) => s.resolvedLocale);
  const load = useStore((s) => s.loadSchedules);
  const [label, setLabel] = useState(schedule.label ?? "");
  const [prompt, setPrompt] = useState(schedule.prompt);
  const [repeat, setRepeat] = useState<Repeat>(() => (schedule.cron ? repeatOf(schedule.cron) : { kind: "once", at: localInput(schedule.next_due_ms) }));
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const time = "time" in repeat ? repeat.time : "09:00";
  const choose = (kind: Repeat["kind"]) => setRepeat(
    kind === "once" ? { kind, at: localInput(Math.max(schedule.next_due_ms, Date.now() + 3_600_000)) }
      : kind === "custom" ? { kind, cron: repeat.kind === "once" ? schedule.cron ?? "0 9 * * *" : cronOf(repeat) }
      : kind === "weekly" || kind === "monthly" ? { kind, time, day: 1 }
      : { kind, time },
  );
  const past = !schedule.watch && repeat.kind === "once" && Date.parse(repeat.at) <= Date.now();
  const save = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await api.changeSchedule(schedule.id, {
        action: "update", label: label.trim(), prompt: prompt.trim(),
        ...(schedule.watch ? {} : repeat.kind === "once" ? { run_at_ms: Date.parse(repeat.at) } : { cron: cronOf(repeat) }),
      });
      await load();
      onClose();
    } catch (err) {
      setError(errorText(err, t.errorGeneric));
      setBusy(false);
    }
  };
  const kinds: [Repeat["kind"], string][] = [["once", t.repeatOnce], ["daily", t.repeatDaily], ["weekdays", t.repeatWeekdays], ["weekly", t.repeatWeekly], ["monthly", t.repeatMonthly], ["custom", t.repeatCustom]];
  return (
    <Dialog open onClose={onClose} title={t.scheduleChangeTitle}>
      <form className="space-y-4 px-5 pt-1 pb-5" onSubmit={(e) => void save(e)}>
        <Field label={t.scheduleName}><Input value={label} placeholder={prompt} onChange={(e) => setLabel(e.target.value)} /></Field>
        <Field label={t.schedulePrompt}><Textarea required value={prompt} onChange={(e) => setPrompt(e.target.value)} /></Field>
        {schedule.watch ? null : <>
        <Field label={t.scheduleRepeat}>
          <Select value={repeat.kind} onChange={(e) => choose(e.target.value as Repeat["kind"])}>
            {kinds.map(([kind, text]) => <option key={kind} value={kind}>{text}</option>)}
          </Select>
        </Field>
        <div className="grid grid-cols-2 gap-3 empty:hidden">
          {repeat.kind === "weekly" ? (
            <Field label={t.scheduleDay}>
              <Select value={repeat.day} onChange={(e) => setRepeat({ ...repeat, day: Number(e.target.value) })}>
                {[1, 2, 3, 4, 5, 6, 0].map((day) => <option key={day} value={day}>{weekday(day, locale)}</option>)}
              </Select>
            </Field>
          ) : repeat.kind === "monthly" ? (
            <Field label={t.scheduleDate}><Input type="number" min={1} max={31} required value={repeat.day} onChange={(e) => setRepeat({ ...repeat, day: Number(e.target.value) })} /></Field>
          ) : null}
          {"time" in repeat ? <Field label={t.scheduleTime} hint={schedule.timezone}><Input type="time" required value={repeat.time} onChange={(e) => setRepeat({ ...repeat, time: e.target.value })} /></Field> : null}
        </div>
        {repeat.kind === "once" ? <Field label={t.scheduleTime} error={past ? t.schedulePast : null}><Input type="datetime-local" required aria-invalid={past} value={repeat.at} onChange={(e) => setRepeat({ kind: "once", at: e.target.value })} /></Field> : null}
        {repeat.kind === "custom" ? <Field label={t.scheduleCron} hint={schedule.timezone}><Input required className="font-mono" value={repeat.cron} onChange={(e) => setRepeat({ kind: "custom", cron: e.target.value })} /></Field> : null}
        </>}
        {error ? <p role="alert" className="text-xs text-err">{error}</p> : null}
        <div className="flex justify-end gap-2">
          <Button variant="outline" onClick={onClose}>{t.cancel}</Button>
          <Button type="submit" disabled={busy || past || !prompt.trim()}>{t.save}</Button>
        </div>
      </form>
    </Dialog>
  );
}

function RemoveSchedule({ schedule, onClose }: { schedule: Schedule; onClose: () => void }) {
  const t = useT();
  const api = useMonoApi();
  const load = useStore((s) => s.loadSchedules);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const remove = async () => {
    setBusy(true);
    try {
      await api.deleteSchedule(schedule.id);
      await load();
      onClose();
    } catch (e) {
      setError(errorText(e, t.errorGeneric));
      setBusy(false);
    }
  };
  return (
    <Dialog open onClose={onClose} title={t.scheduleRemoveTitle}>
      <div className="space-y-4 px-5 pt-1 pb-5 text-sm">
        <p className="break-words text-fg2">{t.scheduleRemoveBody.replace("{name}", nameOf(schedule))}</p>
        {error ? <p role="alert" className="text-xs text-err">{error}</p> : null}
        <div className="flex justify-end gap-2">
          <Button variant="outline" onClick={onClose}>{t.cancel}</Button>
          <Button variant="destructive" disabled={busy} onClick={() => void remove()}>{t.scheduleRemove}</Button>
        </div>
      </div>
    </Dialog>
  );
}
