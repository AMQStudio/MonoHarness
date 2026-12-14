import { en, type Dictionary } from "./en";
import { id } from "./id";
import type { LocaleSetting, ResolvedLocale } from "../api/types";

export { en, id };
export type { Dictionary };

export const DICTS: Record<ResolvedLocale, Dictionary> = { en, id };

export function resolveLocaleSetting(setting: LocaleSetting, browserLanguage: string): ResolvedLocale {
  if (setting === "en" || setting === "id") return setting;
  const primary = (browserLanguage || "").toLowerCase().split(/[-_]/)[0];
  return primary === "id" ? "id" : "en";
}

export function detectLocale(setting: LocaleSetting): ResolvedLocale {
  const lang = typeof navigator !== "undefined" ? navigator.language : "en";
  return resolveLocaleSetting(setting, lang);
}
