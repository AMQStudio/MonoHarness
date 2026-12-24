import type { Dictionary } from "../i18n";
import { effortLabel } from "./models";
import { money } from "./money";
import { moment, repeatOf, repeatText } from "./schedules";

/** What a part of a setting is called; an unknown one keeps its own name, readable. */
export function fieldWords(key: string, t: Dictionary): string {
  return (t as unknown as Record<string, string>)[`field_${key}`] ?? key.replaceAll("_", " ");
}

/** A value of a setting in the words that the settings pages use for it. `key` is the last part of its name. */
export function settingWords(key: string, value: string, locale: string, t: Dictionary): string {
  const words: Record<string, Record<string, string>> = {
    approval_mode: { ask: t.permAsk, auto: t.permBlock, never: t.permNever },
    level: { called: t.levelCalled, important: t.levelImportant, active: t.levelActive },
    director: { auto: t.auto, off: t.directorOff },
    theme: { light: t.light, dark: t.dark, system: t.system },
    language: { id: "Bahasa Indonesia", en: "English" },
  };
  const known = words[key]?.[value];
  if (known) return known;
  if (key === "thinking" || key === "reasoning_effort") return effortLabel(value, t);
  if (key === "cron") return repeatText(repeatOf(value), locale, t);
  if (key === "run_at" && !Number.isNaN(Date.parse(value))) return moment(Date.parse(value), locale);
  if (key === "daily_limit") return money(Number(value), locale);
  if (value === "true") return t.on;
  if (value === "false") return t.off;
  return value;
}
