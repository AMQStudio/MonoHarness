import type { CSSProperties } from "react";
import type { Soul } from "../api/types";

/** Colours of assistants: on a light ground and behind white text, and the bright one for names on a dark ground. */
export const COLORS: readonly (readonly [color: string, bright: string])[] = [
  ["#0c7a5b", "#6fd3ae"], ["#0a6fc2", "#74bcf7"], ["#c4412a", "#ff9d87"], ["#8a5a08", "#e6b45c"],
  ["#7748bd", "#c3a3f5"], ["#b02a69", "#f59ac3"], ["#4a6b1d", "#b2d47a"], ["#51596a", "#b9c1d1"],
];
export const ICONS = ["mono", "lens", "book", "stack", "spark", "moon", "dots", "leaf"] as const;
export type Icon = (typeof ICONS)[number];
export interface Look { icon: Icon; color: string }

type Looking = Pick<Soul, "name" | "is_default" | "look"> & { id?: string };

function hash(text: string): number {
  let h = 2166136261;
  for (let i = 0; i < text.length; i += 1) h = Math.imul(h ^ text.charCodeAt(i), 16777619);
  return h >>> 0;
}

/** The look somebody chose, or one that always comes out the same for this assistant. The first one keeps its own. */
export function lookOf(soul: Looking): Look {
  const chosen = soul.look;
  const h = hash(soul.id || soul.name);
  const free = soul.is_default ? { icon: ICONS[0], color: COLORS[0][0] } : { icon: ICONS[1 + (h % (ICONS.length - 1))], color: COLORS[1 + ((h >>> 8) % (COLORS.length - 1))][0] };
  return {
    icon: ICONS.find((x) => x === chosen?.icon) ?? free.icon,
    color: COLORS.find(([c]) => c === chosen?.color)?.[0] ?? free.color,
  };
}

/** The look nobody has yet, for a new assistant. */
export function freeLook(souls: readonly Looking[]): Look {
  const taken = souls.map(lookOf);
  return {
    icon: ICONS.find((x) => !taken.some((l) => l.icon === x)) ?? ICONS[1],
    color: COLORS.find(([c]) => !taken.some((l) => l.color === c))?.[0] ?? COLORS[1][0],
  };
}

/** Gives an element and what is in it the colour of an assistant. */
export function tint(soul: Looking | null | undefined): CSSProperties | undefined {
  if (!soul) return undefined;
  const { color } = lookOf(soul);
  return { "--who": color, "--who-soft": COLORS.find(([c]) => c === color)?.[1] } as CSSProperties;
}

/** The colour of somebody who writes from a connected app. */
export function personColor(name: string): string {
  return COLORS[hash(name) % COLORS.length][0];
}
