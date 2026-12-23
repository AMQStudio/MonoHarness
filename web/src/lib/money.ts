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
export function usedShare(usage: { today: number; limit: number | null } | null | undefined): number | null {
  return usage?.limit ? Math.min(100, Math.round((usage.today / usage.limit) * 100)) : null;
}
