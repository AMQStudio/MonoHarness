import { en, type Dictionary } from "./en";
import { id } from "./id";
import type { LocaleSetting, ResolvedLocale } from "../api/types";

export { en, id };
export type { Dictionary };

/** The product as it calls itself: MonoHarness on one's own computer, Mono where it is hosted. */
export type Brand = "harness" | "mono";
const PRODUCT: Record<Brand, string> = { harness: "MonoHarness", mono: "Mono" };

/** The texts are written for "Mono" and carry the name of the product that shows them. */
const named = (words: Dictionary, brand: Brand) =>
  Object.fromEntries(Object.entries(words).map(([key, text]) => [key, text.replace(/\bMono\b/g, PRODUCT[brand])])) as unknown as Dictionary;

export let brand: Brand = "harness";
export const DICTS: Record<ResolvedLocale, Dictionary> = { en: named(en, brand), id: named(id, brand) };

/** Set once, before the first render, by the app that is built from the kit. */
export function setBrand(next: Brand): void {
  if (next === brand) return;
  brand = next;
  DICTS.en = named(en, next);
  DICTS.id = named(id, next);
}

export const productName = () => PRODUCT[brand];

export function resolveLocaleSetting(setting: LocaleSetting, browserLanguage: string): ResolvedLocale {
  if (setting === "en" || setting === "id") return setting;
  const primary = (browserLanguage || "").toLowerCase().split(/[-_]/)[0];
  return primary === "id" ? "id" : "en";
}

export function detectLocale(setting: LocaleSetting): ResolvedLocale {
  const lang = typeof navigator !== "undefined" ? navigator.language : "en";
  return resolveLocaleSetting(setting, lang);
}
