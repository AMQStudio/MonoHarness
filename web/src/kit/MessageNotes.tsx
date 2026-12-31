import { Check, ChevronDown, CircleAlert, KeyRound, Loader2, Plus, Sparkles, Undo2 } from "lucide-react";
import { useEffect, useState, type FormEvent, type ReactNode } from "react";
import type { Asked, Job, Proposal, Quoted, UiMessage } from "../api/types";
import { chatName } from "../lib/chats";
import { tint } from "../lib/look";
import { money } from "../lib/money";
import { fieldWords, settingWords } from "../lib/settingWords";
import { showInThread } from "../lib/showInThread";
import { plainWords } from "../lib/words";
import { cn, focusRing } from "../lib/utils";
import { chatAt, useStore } from "../store";
import { BotAvatar } from "./BotAvatar";
import { useMonoApi } from "./MonoClientProvider";
import { Button } from "./ui/button";
import { Input } from "./ui/field";
import { Popover } from "./ui/popover";
import { MenuItem } from "./ui/row";
import { Reveal } from "./ui/stay";
import { useT } from "./useT";

const NOTE = cn(focusRing, "inline-flex min-h-6 max-w-full items-center gap-1.5 rounded-md text-xs text-mutedfg [&>svg]:size-3.5 [&>svg]:shrink-0");
const TAP = cn(NOTE, "transition-colors hover:text-fg");

/** Runs a change on the server; a refusal is said and changes nothing here. */
function useTry() {
  const t = useT();
  const toast = useStore((s) => s.toast);
  return async (run: () => Promise<unknown>) => {
    try { await run(); return true; } catch (e) { toast("err", e instanceof Error && e.message ? e.message : t.errorGeneric); return false; }
  };
}

const QUOTE_LENGTH = 120;

/** The beginning of `message`, to be answered; nothing while the server does not know it yet. */
export function quoteOf(message: UiMessage, text: string): Quoted | null {
  const id = message.role === "assistant" ? message.turn_id : /^\d+$/.test(message.id) ? message.id : undefined;
  const words = plainWords(text);
  if (!id || !words) return null;
  return { id, from: message.role === "assistant" ? message.soul_id ?? "" : "person", text: words.length > QUOTE_LENGTH ? `${words.slice(0, QUOTE_LENGTH)}…` : words };
}

/** Whom a quoted message is from, and how it begins. */
export function QuotedWords({ quoted }: { quoted: Quoted }) {
  const t = useT();
  const main = useStore((s) => chatAt(s, s.activePlace)?.main);
  const name = useStore((s) => s.souls.find((x) => x.id === (quoted.from || main))?.name);
  return <><b className="font-semibold">{quoted.from === "person" ? t.you : name ?? "Mono"}</b> {quoted.text}</>;
}

/** On the edge of a message: an assistant’s emoji, and whose it is. */
export function Reaction({ react }: { react: NonNullable<UiMessage["react"]> }) {
  const t = useT();
  const name = useStore((s) => s.souls.find((x) => x.id === react.soul_id)?.name) ?? "Mono";
  const label = t.reactedBy.replace("{name}", name).replace("{emoji}", react.emoji);
  return <span role="img" aria-label={label} title={label} data-testid="reaction" className="mono-swap relative z-1 -mt-2 inline-grid h-6 min-w-7 place-items-center rounded-full border-2 border-canvas bg-surface2 px-1.5 text-sm leading-none">{react.emoji}</span>;
}

const isQuoted = (m: UiMessage, id: string) => m.id === id || (m.role === "assistant" && m.turn_id === id);

/** Above a message: the one it answers. It leads there. */
export function QuoteLine({ quoted }: { quoted: Quoted }) {
  const there = useStore((s) => s.messages.some((m) => isQuoted(m, quoted.id)) || Boolean(s.activePlace && s.olderByPlace[s.activePlace]));
  return (
    <button type="button" data-testid="quote-line" disabled={!there} onClick={() => void showInThread((m) => isQuoted(m, quoted.id))} className={cn(focusRing, "mb-1 block min-w-0 max-w-full truncate rounded-xl border-l-2 border-borderstrong bg-surface2 px-3 py-1.5 text-left text-xs text-fg2 enabled:hover:text-fg")}>
      <QuotedWords quoted={quoted} />
    </button>
  );
}

/** Under a message of the person in a channel: whom the harness understood, why, and one tap to change it. */
export function RouteNote({ message }: { message: UiMessage }) {
  const t = useT();
  const api = useMonoApi();
  const attempt = useTry();
  const chat = useStore((s) => chatAt(s, s.activePlace));
  const souls = useStore((s) => s.souls);
  const patch = useStore((s) => s.patchMessage);
  const [open, setOpen] = useState(false);
  const [picked, setPicked] = useState<string[]>([]);
  const { route } = message;
  const isLatestFinding = useStore((s) => {
    if (route !== null) return false;
    const at = s.messages.findIndex((m) => m.id === message.id);
    if (at < 0) return true;
    return !s.messages.slice(at + 1).some((m) =>
      (m.role === "user" && m.route === null) ||
      (m.role === "assistant" && m.status !== "queued" && (!m.reply_to || m.reply_to.id === message.id)),
    );
  });
  if (route === undefined || !chat || chat.kind !== "channel") return null;
  if (route === null) return isLatestFinding ? <p className={cn(NOTE, "mono-late")} data-testid="route-finding">{t.routeFinding}</p> : null;
  const soulOf = (id: string) => souls.find((x) => x.id === id);
  const everyone = route.to.length > 1 && route.to.length === chat.members.length;
  const send = (to: string[]) => {
    setOpen(false);
    void attempt(() => api.routeMessage(message.id, { to })).then((ok) => { if (ok) patch(message.id, { route: { to, in_turn: false, sure: true, why: "chosen" } }); });
  };
  const why = route.sure ? (t as unknown as Record<string, string>)[`routeWhy_${route.why}`] || route.note || "" : t.routeAsk;
  const names = everyone ? t.aimAll : route.to.map((id) => soulOf(id)?.name ?? id).join(route.in_turn ? t.listThen : t.listAnd);
  const label = !route.sure ? t.routeAsk : route.to.length ? names : t.routeNobody;
  return (
    <Popover
      open={open} onOpenChange={(next) => { setPicked(route.sure ? route.to : []); setOpen(next); }} align="end" className="w-60" aria-label={why}
      trigger={<button type="button" aria-haspopup="menu" title={why} className={TAP}>{route.sure && route.to.length ? <>{t.routeTo}{route.to.map(soulOf).map((x) => x ? <BotAvatar key={x.id} soul={x} size={16} /> : null)}</> : null}<span key={label} className="mono-swap truncate">{label}</span><ChevronDown aria-hidden="true" /></button>}
    >
      <p className="px-2 pt-1.5 pb-1 text-xs text-mutedfg">{route.note && route.sure ? route.note : why}</p>
      {chat.members.map(soulOf).map((x) => {
        if (!x) return null;
        const on = picked.includes(x.id);
        return <MenuItem key={x.id} role="menuitemcheckbox" aria-checked={on} icon={<BotAvatar soul={x} size={22} />} trailing={on ? <Check /> : null} onClick={() => setPicked(on ? picked.filter((id) => id !== x.id) : [...picked, x.id])}>{x.name}</MenuItem>;
      })}
      <div className="flex gap-1.5 p-1.5">
        {chat.members.length > 1 ? <Button size="sm" variant="outline" className="flex-1" onClick={() => send(chat.members)}>{t.aimAll}</Button> : null}
        <Button size="sm" className="flex-1" disabled={!picked.length} onClick={() => send(picked)}>{t.routeSend}</Button>
      </div>
    </Popover>
  );
}

/** Under a message to one assistant: the running work it was taken for. */
export function AboutNote({ message }: { message: UiMessage }) {
  const t = useT();
  const api = useMonoApi();
  const attempt = useTry();
  const main = useStore((s) => chatAt(s, s.activePlace)?.main);
  const patch = useStore((s) => s.patchMessage);
  const [open, setOpen] = useState(false);
  const [jobs, setJobs] = useState<Job[]>([]);
  useEffect(() => {
    if (!open || !main) return;
    let alive = true;
    void api.listJobs([main]).then((found) => { if (alive) setJobs(found.filter((j) => j.state === "running")); }).catch(() => undefined);
    return () => { alive = false; };
  }, [open, main, api]);
  const { about } = message;
  if (!about) return null;
  const move = (job: Job | null) => {
    setOpen(false);
    void attempt(() => api.routeMessage(message.id, { task: job?.id ?? null })).then((ok) => { if (ok) patch(message.id, { about: job ? { task_id: job.id, title: job.title } : null }); });
  };
  return (
    <Popover
      open={open} onOpenChange={setOpen} align="end" className="w-64" aria-label={t.aboutTask}
      trigger={<button type="button" aria-haspopup="menu" className={TAP}>{t.aboutTask}<span key={about.task_id} className="mono-swap truncate text-fg2">{about.title}</span><ChevronDown aria-hidden="true" /></button>}
    >
      {jobs.map((j) => <MenuItem key={j.id} role="menuitemradio" aria-checked={j.id === about.task_id} icon={<Loader2 />} trailing={j.id === about.task_id ? <Check /> : null} onClick={() => move(j)}>{j.title}</MenuItem>)}
      <MenuItem role="menuitemradio" aria-checked={false} icon={<Plus />} onClick={() => move(null)}>{t.aboutNew}</MenuItem>
    </Popover>
  );
}

/** An assistant asked another one. The line says it; a tap shows what was said, and the way there. */
export function AskedNote({ asked }: { asked: Asked }) {
  const t = useT();
  const api = useMonoApi();
  const locale = useStore((s) => s.resolvedLocale);
  const souls = useStore((s) => s.souls);
  const pair = useStore((s) => chatAt(s, asked.pair_place));
  const selectSession = useStore((s) => s.selectSession);
  const [open, setOpen] = useState(false);
  const [said, setSaid] = useState<UiMessage[] | null>(null);
  const ids = asked.message_ids.join();
  useEffect(() => {
    if (!open) return;
    let alive = true;
    void api.wholeChat(asked.pair_place).then((list) => { if (alive) setSaid(list.filter((m) => [m.id, m.turn_id].some((id) => id && ids.split(",").includes(id)))); }).catch(() => { if (alive) setSaid([]); });
    return () => { alive = false; };
  }, [open, api, asked.pair_place, ids]);
  const other = souls.find((x) => x.id === asked.to);
  const name = other?.name ?? asked.to;
  const words = asked.handed ? { running: t.handedNow, done: t.handedDone, failed: t.handedFailed } : { running: t.askedNow, done: t.askedDone, failed: t.askedFailed };
  const line = (asked.state === "stopped" ? t.askedStopped : asked.reused ? t.askedReused : words[asked.state]).replace("{name}", name).replace(", {cost}", asked.cost_usd >= 0.01 ? `, ${money(asked.cost_usd, locale)}` : "");
  return (
    <div data-testid="asked-line">
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className={TAP}>
        {other ? <BotAvatar soul={other} size={18} /> : null}
        <span key={line} className="mono-swap truncate">{line}</span>
        {asked.state === "running" ? <span aria-hidden="true" className="mono-dots flex scale-75 gap-1"><i /><i /><i /></span> : <ChevronDown aria-hidden="true" className={cn("transition-transform duration-200", open && "rotate-180")} />}
      </button>
      <Reveal>{open && said ? (
        <div className="my-1.5 grid max-w-[520px] gap-2.5 border-l-2 border-border py-1 pl-3.5 text-sm">
          {said.map((m) => {
            const by = souls.find((x) => x.id === m.soul_id);
            return <div key={m.id} style={tint(by)}><b className="block text-xs font-semibold text-whotext">{by?.name}</b><p className="whitespace-pre-wrap text-fg2">{m.text}</p></div>;
          })}
          {pair ? <Button size="xs" variant="outline" className="justify-self-start" onClick={() => void selectSession(pair.place)}>{t.openChat.replace("{name}", chatName(pair, souls, t))}</Button> : null}
        </div>
      ) : null}</Reveal>
    </div>
  );
}

/** What was remembered because of a message, and the way to take it back. */
export function KeptNote({ message }: { message: UiMessage }) {
  const t = useT();
  const api = useMonoApi();
  const attempt = useTry();
  const patch = useStore((s) => s.patchMessage);
  if (!message.kept) return null;
  return (
    <p className={NOTE} data-testid="kept-line">
      <Sparkles aria-hidden="true" /><span className="truncate">{t.keptLine.replace("{text}", message.kept.text)}</span>
      <button type="button" className={cn(focusRing, "min-h-6 shrink-0 rounded-sm font-medium text-fg2 underline-offset-2 hover:underline")} onClick={() => void attempt(() => api.forgetKept(message.id)).then((ok) => { if (ok) patch(message.id, { kept: undefined }); })}>{t.takeBack}</button>
    </p>
  );
}

/** One of the owner's things that somebody may look at: a file by its name. */
function whatIsSeen(value: unknown): string | undefined {
  const values = Object.values((value as { with?: Record<string, string> } | null)?.with ?? {});
  return values.length ? values.map((v) => v.split("/").pop()).join(" · ") : undefined;
}

/** A value of a setting as a person knows it: a list in words, several parts by name, a colour shown and not spelled. */
function SettingValue({ name, value }: { name: string; value: unknown }): ReactNode {
  const t = useT();
  const locale = useStore((s) => s.resolvedLocale);
  if (value === null || value === undefined || value === "") return name === "daily_limit" ? t.noLimit : t.valueNone;
  if (Array.isArray(value)) return value.map((v) => settingWords(name, whatIsSeen(v) ?? String(v), locale, t)).join(", ") || t.valueNone;
  if (typeof value === "object") {
    const parts = Object.entries(value).filter(([, v]) => v !== null && v !== "");
    if (parts.length === 1) return <SettingValue name={parts[0][0]} value={parts[0][1]} />;
    return parts.map(([key, v]) => <span key={key} className="block"><span className="font-normal text-mutedfg">{fieldWords(key, t)}: </span><SettingValue name={key} value={v} /></span>);
  }
  const text = String(value);
  if (/^#[0-9a-f]{6}$/i.test(text)) return <span role="img" aria-label={text} className="inline-block size-4 rounded-full align-[-3px]" style={{ background: text }} />;
  return settingWords(name, text, locale, t);
}

const isLong = (value: unknown) => typeof value === "string" && (value.length > 200 || value.includes("\n"));

/** The lines of `text` that `before` did not have, and the ones that are gone. `null` when that says no more than the text. */
export function changedLines(before: unknown, text: string): { gone: string[]; added: string[] } | null {
  if (typeof before !== "string" || !before.trim()) return null;
  const lines = (all: string) => all.split("\n").map((line) => line.trim()).filter(Boolean);
  const [old, now] = [lines(before), lines(text)];
  const added = now.filter((line) => !old.includes(line));
  return added.length < now.length ? { gone: old.filter((line) => !now.includes(line)), added } : null;
}

/** A text of many lines, such as what an assistant may tell customers: what changes in it or its beginning, and all of it at a press. */
function LongText({ before, text }: { before: unknown; text: string }) {
  const t = useT();
  const [all, setAll] = useState(false);
  const changed = changedLines(before, text);
  return (
    <span className="block">
      {changed && !all ? (
        <>
          {changed.gone.map((line) => <s key={line} className="block wrap-anywhere text-mutedfg">{line}</s>)}
          {changed.added.map((line) => <span key={line} className="block font-medium wrap-anywhere">{line}</span>)}
        </>
      ) : <span className={cn("whitespace-pre-line wrap-anywhere", all ? "block" : "line-clamp-6")}>{text}</span>}
      <Button type="button" variant="ghost" size="xs" className="-ml-2 mt-1" aria-expanded={all} onClick={() => setAll(!all)}>{all ? t.showLess : t.showAll}</Button>
    </span>
  );
}

/** Settings asked for in words: what changes, before it changes. Only the person applies it. */
export function ProposalCard({ messageId, proposal }: { messageId: string; proposal: Proposal }) {
  const t = useT();
  const api = useMonoApi();
  const attempt = useTry();
  const patch = useStore((s) => s.patchMessage);
  const reload = useStore((s) => s.loadAssistants);
  const locale = useStore((s) => s.resolvedLocale);
  const [secret, setSecret] = useState("");
  const [busy, setBusy] = useState(false);
  const { state, risk } = proposal;
  const open = state === "open";
  const inIndonesian = locale === "id";
  const nameOf = (r: Proposal["rows"][number]) => [(inIndonesian && r.name_id) || r.name, r.of].filter(Boolean).join(" · ");
  const keyOf = (r: Proposal["rows"][number]) => r.id?.split(".").at(-1) ?? "";
  const title = proposal.rows.length === 1 ? nameOf(proposal.rows[0]) : t.severalChanges.replace("{n}", String(proposal.rows.length));
  // One change of a whole thing, such as a deletion, is said by the title.
  const shown = proposal.rows.filter((r) => proposal.rows.length > 1 || r.to !== undefined);
  const consequence = (inIndonesian && proposal.rows.flatMap((r) => r.consequence_id ?? []).join(" ")) || proposal.consequence;
  const decide = async (action: "apply" | "cancel" | "undo") => {
    setBusy(true);
    let now: Partial<Proposal> = {};
    const ok = await attempt(async () => { now = await api.decideProposal(proposal.proposal_id, action, action === "apply" ? secret : undefined); });
    setBusy(false);
    if (!ok) return;
    setSecret("");
    patch(messageId, { proposal: { ...proposal, ...now } });
    if (action !== "cancel") void reload();
  };
  const heading: Record<Proposal["state"], ReactNode> = { open: title, applied: <><Check aria-hidden="true" className="size-4 shrink-0 text-ok" />{title}</>, undone: t.proposalUndone, cancelled: t.proposalCancelled, replaced: t.proposalReplaced, failed: t.proposalFailed };
  return (
    <form data-testid="proposal-card" className="mt-1.5 w-full min-w-0 max-w-[440px] rounded-2xl bg-surface2 px-4 py-3.5 text-sm" onSubmit={(e: FormEvent) => { e.preventDefault(); void decide("apply"); }}>
      <p key={state} className={cn("mono-swap flex min-w-0 origin-left items-center gap-2 font-semibold wrap-anywhere", !open && state !== "applied" && "font-normal text-mutedfg")}>{heading[state]}</p>
      <Reveal>{shown.length > 0 && (open || state === "applied") ? (
        <dl className="grid min-w-0 grid-cols-[minmax(0,1fr)] gap-y-1.5 pt-2.5">
          {shown.map((r, i) => (
            <div key={i} className="flex min-w-0 flex-wrap gap-x-4">
              <dt className={proposal.rows.length > 1 && (i === 0 || nameOf(shown[i - 1]) !== nameOf(r)) ? "w-full min-w-0 wrap-anywhere text-mutedfg" : "sr-only"}>{nameOf(r)}</dt>
              <dd className="min-w-0 wrap-anywhere">{isLong(r.to) ? <LongText before={r.from} text={String(r.to)} /> : <>{r.from !== undefined ? <><s className="text-mutedfg"><SettingValue name={keyOf(r)} value={r.from} /></s> → </> : null}{r.to === undefined ? null : <span className="font-medium"><SettingValue name={keyOf(r)} value={r.to} /></span>}</>}</dd>
            </div>
          ))}
        </dl>
      ) : null}</Reveal>
      <Reveal>{state === "failed" && proposal.reason ? <p className="pt-2 wrap-anywhere text-err">{proposal.reason}</p> : null}</Reveal>
      <Reveal>{open ? (
        <div className="grid min-w-0 gap-3 pt-3">
          {consequence ? <p className={cn("flex min-w-0 gap-2 wrap-anywhere", risk === "risky" ? "text-err" : "text-fg2")}><CircleAlert aria-hidden="true" className="mt-0.5 size-4 shrink-0" /><span className="min-w-0">{consequence}</span></p> : null}
          {proposal.secret ? (
            <label className="grid gap-1.5">
              <span className="font-medium">{fieldWords(proposal.secret.name, t)}</span>
              <Input type="password" autoComplete="off" required value={secret} onChange={(e) => setSecret(e.target.value)} />
              <span className="flex gap-1.5 text-xs text-mutedfg"><KeyRound aria-hidden="true" className="size-3.5 shrink-0" />{t.proposalSecret}</span>
            </label>
          ) : null}
          <div className="flex flex-wrap gap-2">
            <Button type="submit" size="sm" variant={risk === "risky" ? "destructive" : "default"} disabled={busy}>{t.applyChange}</Button>
            <Button size="sm" variant="outline" disabled={busy} onClick={() => void decide("cancel")}>{t.cancel}</Button>
          </div>
        </div>
      ) : null}</Reveal>
      <Reveal>{state === "applied" && proposal.undoable ? <div className="pt-3"><Button size="sm" variant="outline" disabled={busy} onClick={() => void decide("undo")}><Undo2 aria-hidden="true" />{t.undoChange}</Button></div> : null}</Reveal>
    </form>
  );
}
