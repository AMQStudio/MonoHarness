import type { Usage } from "../api/types";

/** Rupiah for one dollar. Prices come in dollars; this is close enough to judge what something costs. */
const RUPIAH = 16_500;

const inRupiah = (locale: string) => locale.startsWith("id");

/** A cost as a person reads it: whole rupiah in Indonesian, dollars and cents otherwise. */
export function money(usd: number, locale: string): string {
  if (inRupiah(locale)) return new Intl.NumberFormat("id-ID", { style: "currency", currency: "IDR", maximumFractionDigits: 0 }).format(usd * RUPIAH);
  return new Intl.NumberFormat("en-US", { style: "currency", currency: "USD", maximumFractionDigits: usd > 0 && usd < 0.01 ? 4 : 2 }).format(usd);
}

/** Round amounts to choose a daily limit from, in dollars. */
export function limitChoices(locale: string): number[] {
  return inRupiah(locale) ? [5_000, 10_000, 25_000, 50_000, 100_000].map((x) => x / RUPIAH) : [0.5, 1, 2, 5, 10];
}

/** How much of the daily limit is used, in percent; without a limit there is nothing to measure against. */
export function usedShare(usage: Pick<Usage, "today" | "limit"> | null | undefined): number | null {
  return usage?.limit ? Math.min(100, Math.round((usage.today / usage.limit) * 100)) : null;
}

/** The part of `usage` in what all assistants used today, in percent. Dollars compare only when every model has a price. */
export function shareOfAll(usage: Usage, all: readonly (Usage | undefined)[]): number {
  const of = (u: Usage | undefined) => (all.some((x) => x?.unpriced) ? u?.tokens_today : u?.today) ?? 0;
  const sum = all.reduce((n, u) => n + of(u), 0);
  return sum > 0 ? Math.round((of(usage) / sum) * 100) : 0;
}

/** What was used, as money, or in tokens when the model has no known price. */
export function spent(usd: number, tokens: number | undefined, usage: Usage, locale: string): string {
  if (!usage.unpriced || usd > 0) return money(usd, locale);
  return `${new Intl.NumberFormat(locale, { notation: "compact", maximumFractionDigits: 1 }).format(tokens ?? 0)} token${inRupiah(locale) ? "" : "s"}`;
}
