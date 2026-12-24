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
  return new Intl.DateTimeFormat(locale, { hour: "numeric", minute: "2-digit", timeZone: "UTC" }).format(Date.UTC(2023, 0, 1, hour, minute));
}

/** Day and time in the time zone of this browser. */
export function moment(ms: number, locale: string): string {
  return new Intl.DateTimeFormat(locale, { weekday: "short", day: "numeric", month: "short", hour: "numeric", minute: "2-digit" }).format(ms);
}

/** Value of a `datetime-local` field for a moment. */
export function localInput(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}T${two(d.getHours())}:${two(d.getMinutes())}`;
}

export function repeatText(repeat: Repeat, locale: string, t: Dictionary): string {
  if (repeat.kind === "custom") return `${t.repeatCustom} (${repeat.cron})`;
  if (repeat.kind === "once") return t.repeatOnce;
  const text = { daily: t.everyDayAt, weekdays: t.everyWeekdayAt, weekly: t.everyWeekAt, monthly: t.everyMonthAt }[repeat.kind];
  const day = repeat.kind === "weekly" ? weekday(repeat.day, locale) : repeat.kind === "monthly" ? String(repeat.day) : "";
  return text.replace("{day}", day).replace("{time}", clock(repeat.time, locale));
}
