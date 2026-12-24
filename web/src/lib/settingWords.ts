import type { Dictionary } from "../i18n";
import { effortLabel } from "./models";

/** A value of a setting in the words that the settings pages use for it. */
export function settingWords(setting: string, value: string, t: Dictionary): string {
  const words: Record<string, Record<string, string>> = {
    "soul.approval_mode": { ask: t.permAsk, auto: t.permBlock, never: t.permNever },
    "channel.level": { called: t.levelCalled, important: t.levelImportant, active: t.levelActive },
    "channel.director": { auto: t.auto, off: t.directorOff },
    "appearance.theme": { light: t.light, dark: t.dark, system: t.system },
    "appearance.language": { id: "Bahasa Indonesia", en: "English" },
  };
  const known = words[setting]?.[value];
  if (known) return known;
  if (setting === "soul.thinking") return effortLabel(value, t);
  if (value === "true") return t.on;
  if (value === "false") return t.off;
  return value;
}
