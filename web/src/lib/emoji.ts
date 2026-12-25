import { useEffect, useState } from "react";
import type { Dictionary } from "../i18n";

export interface Emoji {
  emoji: string;
  name: string;
  /** What it is found by, in lower case: its name first, then other words, also the English ones. */
  words: string[];
}
export interface EmojiGroup { id: EmojiGroupId; list: Emoji[] }

/** The groups of Unicode by their number in the data; number 2 are only skin tones. */
const GROUPS = { 0: "faces", 1: "people", 3: "nature", 4: "food", 5: "travel", 6: "activities", 7: "objects", 8: "symbols", 9: "flags" } as const;
export type EmojiGroupId = (typeof GROUPS)[keyof typeof GROUPS];

export const emojiGroupTitle = (id: EmojiGroupId, t: Dictionary): string => t[`emoji_${id}`];

interface Entry { group?: number; label: string; order?: number; tags?: string[]; unicode: string }
type Words = Record<string, { default?: string[]; tts?: string[] }>;

/** All emoji of the current Unicode, with the names that the language has for them. */
async function load(locale: "en" | "id"): Promise<EmojiGroup[]> {
  const [all, own] = await Promise.all([
    import("emojibase-data/en/compact.json").then((m) => m.default as Entry[]),
    locale === "id" ? import("cldr-annotations-full/annotations/id/annotations.json").then((m) => m.default.annotations.annotations as Words) : Promise.resolve<Words>({}),
  ]);
  const countries = new Intl.DisplayNames(locale, { type: "region" });
  const nameOf = ({ unicode, label, group }: Entry, words?: Words[string]) => {
    if (words?.tts?.[0]) return words.tts[0];
    const letters = [...unicode].map((c) => c.codePointAt(0)! - 0x1f1e6);
    const isCountry = group === 9 && letters.length === 2 && letters.every((n) => n >= 0 && n < 26);
    return isCountry ? countries.of(String.fromCharCode(...letters.map((n) => n + 65))) ?? label : label;
  };
  const groups = new Map<EmojiGroupId, Emoji[]>(Object.values(GROUPS).map((id) => [id, []]));
  for (const entry of all.toSorted((a, b) => (a.order ?? 0) - (b.order ?? 0))) {
    const id = GROUPS[entry.group as keyof typeof GROUPS];
    if (!id) continue;
    const words = own[entry.unicode] ?? own[entry.unicode.replaceAll("\ufe0f", "")];
    const name = nameOf(entry, words);
    groups.get(id)!.push({ emoji: entry.unicode, name, words: [name, ...(words?.default ?? []), entry.label, ...(entry.tags ?? [])].map((w) => w.toLowerCase()) });
  }
  return [...groups].map(([id, list]) => ({ id, list }));
}

const loaded = new Map<string, Promise<EmojiGroup[]>>();

/** The emoji once they are here; they are only fetched when `wanted`. */
export function useEmoji(locale: "en" | "id", wanted = true): EmojiGroup[] | null {
  const [groups, setGroups] = useState<EmojiGroup[] | null>(null);
  useEffect(() => {
    if (!wanted) return;
    let current = true;
    const all = loaded.get(locale) ?? load(locale);
    loaded.set(locale, all);
    all.then((found) => { if (current) setGroups(found); }).catch(() => loaded.delete(locale));
    return () => { current = false; };
  }, [locale, wanted]);
  return groups;
}

/** Those a search finds, the best first: a name that begins with it, then any word that does. */
export function findEmoji(groups: EmojiGroup[], query: string): Emoji[] {
  const wanted = query.trim().toLowerCase();
  const rank = ({ words }: Emoji) => (words[0] === wanted ? 0 : words[0].startsWith(wanted) ? 1 : words.includes(wanted) ? 2 : words.some((w) => w.split(" ").some((part) => part.startsWith(wanted))) ? 3 : 4);
  return groups.flatMap((g) => g.list).map((e) => ({ e, at: rank(e) })).filter((x) => x.at < 4).sort((a, b) => a.at - b.at).map((x) => x.e);
}

const OFTEN = "mono_emoji_often";
const FIRST = ["👍", "🙏", "😂", "❤️", "🔥", "👀", "✅", "🎉"];

function counted(): Record<string, number> {
  try {
    const kept: unknown = JSON.parse(localStorage.getItem(OFTEN) ?? "{}");
    return kept && typeof kept === "object" ? (kept as Record<string, number>) : {};
  } catch { return {}; }
}

/** What this person picks most; at the beginning, what most people do. */
export function oftenUsed(): string[] {
  const own = Object.entries(counted()).sort((a, b) => b[1] - a[1]).map(([emoji]) => emoji);
  return [...new Set([...own, ...FIRST])].slice(0, 16);
}

export function countEmoji(emoji: string): void {
  const kept = counted();
  try { localStorage.setItem(OFTEN, JSON.stringify({ ...kept, [emoji]: (kept[emoji] ?? 0) + 1 })); } catch { /* not kept */ }
}
