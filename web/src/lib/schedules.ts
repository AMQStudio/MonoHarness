import type { Dictionary } from "../i18n";

/** How often a schedule runs, as the form shows it. `time` is "HH:MM" in the schedule's time zone. */
export type Repeat =
  | { kind: "once"; at: string }
  | { kind: "daily" | "weekdays"; time: string }
  | { kind: "weekly"; time: string; day: number }
  | { kind: "monthly"; time: string; day: number }
  | { kind: "custom"; cron: string };

const two = (n: number) => String(n).padStart(2, "0");

/** A pattern with one time and one kind of day; anything else stays a cron expression. */
export function repeatOf(cron: string): Repeat {
  const custom: Repeat = { kind: "custom", cron };
  const [minute, hour, date, month, day, ...rest] = cron.trim().split(/\s+/);
  if (rest.length > 0 || month !== "*" || !/^\d{1,2}$/.test(minute) || !/^\d{1,2}$/.test(hour)) return custom;
  const time = `${two(Number(hour))}:${two(Number(minute))}`;
  if (date === "*") {
    if (day === "*") return { kind: "daily", time };
    if (day === "1-5") return { kind: "weekdays", time };
    return /^[0-7]$/.test(day) ? { kind: "weekly", time, day: Number(day) % 7 } : custom;
  }
  return day === "*" && /^\d{1,2}$/.test(date) ? { kind: "monthly", time, day: Number(date) } : custom;
}

export function cronOf(repeat: Exclude<Repeat, { kind: "once" }>): string {
  if (repeat.kind === "custom") return repeat.cron.trim();
  const [hour, minute] = repeat.time.split(":").map(Number);
  const days = { daily: "* * *", weekdays: "* * 1-5", weekly: `* * ${"day" in repeat ? repeat.day : 0}`, monthly: `${"day" in repeat ? repeat.day : 1} * *` };
  return `${minute} ${hour} ${days[repeat.kind]}`;
}

/** Name of a weekday; 0 is Sunday, as in cron. */
export function weekday(day: number, locale: string): string {
  return new Intl.DateTimeFormat(locale, { weekday: "long", timeZone: "UTC" }).format(Date.UTC(2023, 0, 1 + day));
}

/** "HH:MM" the way the language writes a time. */
export function clock(time: string, locale: string): string {
  const [hour, minute] = time.split(":").map(Number);
  return new Intl.DateTimeFormat(locale, { hour: "2-digit", minute: "2-digit", timeZone: "UTC" }).format(Date.UTC(2023, 0, 1, hour, minute));
}

/** Day and time in the time zone of this browser; empty for what has no time, such as a job that waits for a message. */
export function moment(ms: number, locale: string): string {
  if (Number.isNaN(new Date(ms).getTime())) return "";
  return new Intl.DateTimeFormat(locale, { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" }).format(ms);
}

/** Value of a `datetime-local` field for a moment. */
export function localInput(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}T${two(d.getHours())}:${two(d.getMinutes())}`;
}

/** Which messages a job waits for; `chat` is the title of that chat. */
export function watchText(watch: string, chat: string | undefined, t: Dictionary): string {
  return watch.endsWith("*") ? t.onAnyMessage : t.onMessageIn.replace("{chat}", chat || watch);
}

/** One time on several days of the week, such as "30 4 * * 1,4" or "0 7 * * 1-6". */
function severalDays(cron: string): { time: string; days: number[] } | undefined {
  const match = /^(\d{1,2}) (\d{1,2}) \* \* ([0-7](?:[,-][0-7])*)$/.exec(cron.trim().replace(/\s+/g, " "));
  if (!match) return undefined;
  const days = match[3].split(",").flatMap((part) => {
    const [from, to = from] = part.split("-").map(Number);
    return Array.from({ length: Math.max(0, to - from + 1) }, (_, i) => (from + i) % 7);
  });
  return days.length > 0 ? { time: `${two(Number(match[2]))}:${two(Number(match[1]))}`, days } : undefined;
}

export function repeatText(repeat: Repeat, locale: string, t: Dictionary): string {
  if (repeat.kind === "custom") {
    const several = severalDays(repeat.cron);
    if (!several) return `${t.repeatCustom} (${repeat.cron})`;
    const names = new Intl.ListFormat(locale, { type: "conjunction" }).format(several.days.map((day) => weekday(day, locale)));
    return t.everyWeekAt.replace("{day}", names).replace("{time}", clock(several.time, locale));
  }
  if (repeat.kind === "once") return t.repeatOnce;
  const text = { daily: t.everyDayAt, weekdays: t.everyWeekdayAt, weekly: t.everyWeekAt, monthly: t.everyMonthAt }[repeat.kind];
  const day = repeat.kind === "weekly" ? weekday(repeat.day, locale) : repeat.kind === "monthly" ? String(repeat.day) : "";
  return text.replace("{day}", day).replace("{time}", clock(repeat.time, locale));
}
