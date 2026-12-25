import { memo, type ReactNode } from "react";
import type { Soul } from "../api/types";
import { lookOf, personColor, type Icon } from "../lib/look";
import { cn } from "../lib/utils";

const ICON: Record<Icon, ReactNode> = {
  mono: <svg viewBox="-2 -2 178.9 96.9" fill="currentColor"><path d="M97.25 24.81C106.03 16.67 114.30 7.62 125.60 2.91C142.26 -4.03 158.39 2.09 167.26 17.55C179.67 39.16 178.08 76.99 153.09 89.15C144.81 93.18 135.74 93.54 126.98 90.83C111.53 86.07 99.50 73.02 88.86 61.45C85.21 57.48 81.98 53.40 77.50 50.31C74.79 53.47 71.96 56.52 69.25 59.69C56.82 74.27 35.45 99.62 13.91 87.40C8.50 84.33 4.39 79.44 2.16 73.65C-7.02 49.88 15.33 16.20 36.11 5.18C46.12 -0.13 58.60 -1.43 69.20 2.74C80.47 7.17 87.97 16.43 96.68 24.36Z" /></svg>,
  lens: <svg viewBox="0 0 40 40" fill="none" stroke="currentColor" strokeWidth="5.5"><circle cx="20" cy="20" r="15" /><circle cx="20" cy="20" r="5" fill="currentColor" stroke="none" /></svg>,
  book: <svg viewBox="0 0 40 40" fill="currentColor"><path d="M2 6h9a8 8 0 0 1 8 8v20a8 8 0 0 0-8-6H2zM38 6h-9a8 8 0 0 0-8 8v20a8 8 0 0 1 8-6h9z" /></svg>,
  stack: <svg viewBox="0 0 40 40" fill="currentColor"><rect x="4" y="5" width="32" height="8" rx="4" /><rect x="4" y="16" width="24" height="8" rx="4" /><rect x="4" y="27" width="32" height="8" rx="4" /></svg>,
  spark: <svg viewBox="0 0 40 40" fill="currentColor"><path d="M20 1c2 12 7 17 19 19-12 2-17 7-19 19-2-12-7-17-19-19C13 18 18 13 20 1z" /></svg>,
  moon: <svg viewBox="0 0 40 40" fill="currentColor"><path d="M25 3a17.5 17.5 0 1 0 12 23A15 15 0 0 1 25 3z" /></svg>,
  dots: <svg viewBox="0 0 40 40" fill="currentColor"><circle cx="11" cy="11" r="8" /><circle cx="29" cy="11" r="8" /><circle cx="11" cy="29" r="8" /><circle cx="29" cy="29" r="8" /></svg>,
  leaf: <svg viewBox="0 0 40 40" fill="currentColor"><circle cx="11" cy="20" r="9" /><circle cx="29" cy="20" r="9" /></svg>,
};

/** The face of an assistant: its photo, or its icon on its colour. Memoised for the rows of the list. */
export const BotAvatar = memo(function BotAvatar({ soul, size = 32, className }: {
  soul: Pick<Soul, "name" | "avatar_url" | "is_default" | "look"> & { id?: string };
  size?: number;
  className?: string;
}) {
  const look = lookOf(soul);
  return (
    <span
      aria-hidden="true"
      data-testid="bot-avatar"
      className={cn("grid shrink-0 place-items-center overflow-hidden rounded-[32%] text-white [&>svg]:size-[58%]", className)}
      style={{ width: size, height: size, background: look.color }}
    >
      {soul.avatar_url ? <img src={soul.avatar_url} alt="" className="size-full object-cover" draggable={false} /> : ICON[look.icon]}
    </span>
  );
});

/** Somebody who writes from a connected app: round, with the first letters of the name. */
export function PersonAvatar({ name, size = 32 }: { name: string; size?: number }) {
  const letters = name.split(/\s+/).map((word) => word.match(/[\p{L}\p{N}]/u)?.[0] ?? "").join("").slice(0, 2).toUpperCase();
  return <span aria-hidden="true" className="grid shrink-0 place-items-center rounded-full font-semibold text-white" style={{ width: size, height: size, fontSize: size * 0.38, background: personColor(name) }}>{letters || "?"}</span>;
}

/**
 * The middle square of a picture, at most 256×256, as a data URI.
 * Falls back to the raw file data URI when canvas decoding is unavailable
 * (e.g. jsdom) — the server stores either form.
 */
export async function resizeAvatar(file: File, maxPx = 256): Promise<string> {
  const readRaw = () => {
    const { promise, resolve, reject } = Promise.withResolvers<string>();
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(new Error("read failed"));
    reader.readAsDataURL(file);
    return promise;
  };
  try {
    const bitmap = await createImageBitmap(file);
    const side = Math.min(bitmap.width, bitmap.height);
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = Math.min(side, maxPx);
    const ctx = canvas.getContext("2d");
    if (!ctx) return await readRaw();
    ctx.drawImage(bitmap, (bitmap.width - side) / 2, (bitmap.height - side) / 2, side, side, 0, 0, canvas.width, canvas.height);
    bitmap.close?.();
    return canvas.toDataURL("image/webp", 0.85);
  } catch {
    return readRaw();
  }
}
