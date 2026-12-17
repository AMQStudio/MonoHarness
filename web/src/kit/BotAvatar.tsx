import { memo, useMemo } from "react";
import type { Soul } from "../api/types";
import { cn } from "../lib/utils";
import { BrandSymbol } from "./Brand";

const IDENTICON_PALETTE = [
  "#4F8A6E",
  "#5B7DB1",
  "#C07850",
  "#8C6BB1",
  "#3F8E9B",
  "#B56576",
  "#6B8E4E",
  "#C48B3B",
];

function hashSeed(seed: string): number {
  let h = 2166136261;
  for (let i = 0; i < seed.length; i += 1) {
    h ^= seed.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

/** Deterministic 5×5 GitHub-style symmetric identicon SVG for non-Mono bots without an uploaded photo. */
export const BotIdenticon = memo(function BotIdenticon({
  seed,
  size = 32,
  className,
}: {
  seed: string;
  size?: number;
  className?: string;
}) {
  const { color, cells } = useMemo(() => {
    const h = hashSeed(seed || "bot");
    const chosen = IDENTICON_PALETTE[h % IDENTICON_PALETTE.length];
    const grid: { x: number; y: number }[] = [];
    for (let row = 0; row < 5; row += 1) {
      for (let col = 0; col < 3; col += 1) {
        const bit = ((h >>> (row * 3 + col)) & 1) === 1;
        if (bit) {
          grid.push({ x: col, y: row });
          if (col !== 2) {
            grid.push({ x: 4 - col, y: row });
          }
        }
      }
    }
    if (grid.length === 0) {
      grid.push({ x: 2, y: 1 }, { x: 1, y: 2 }, { x: 2, y: 2 }, { x: 3, y: 2 }, { x: 2, y: 3 });
    }
    return { color: chosen, cells: grid };
  }, [seed]);

  return (
    <svg
      viewBox="0 0 7 7"
      width={size}
      height={size}
      aria-hidden="true"
      data-testid="bot-identicon"
      style={{ width: size, height: size }}
      className={cn(
        "shrink-0 rounded-lg border border-border bg-surface2",
        className,
      )}
    >
      {cells.map((cell) => (
        <rect
          key={`${cell.x}-${cell.y}`}
          x={cell.x + 1}
          y={cell.y + 1}
          width={1}
          height={1}
          rx={0.18}
          fill={color}
        />
      ))}
    </svg>
  );
});

/**
 * Bot avatar: uploaded photo when present, Mono symbol for default soul,
 * or deterministic GitHub-style identicon for custom bots. Memoized so
 * sidebar rows skip re-renders while typing in the composer.
 */
export const BotAvatar = memo(function BotAvatar({
  soul, size = 32, className,
}: {
  soul: Pick<Soul, "name" | "avatar_url" | "is_default"> & { id?: string };
  size?: number;
  className?: string;
}) {
  if (soul.avatar_url) {
    return (
      <img
        src={soul.avatar_url}
        alt=""
        aria-hidden="true"
        width={size}
        height={size}
        className={cn("shrink-0 rounded-full object-cover", className)}
        style={{ width: size, height: size }}
        draggable={false}
      />
    );
  }
  if (soul.is_default) {
    return <BrandSymbol size={size} className={cn("shrink-0", className)} />;
  }
  return <BotIdenticon seed={soul.id || soul.name} size={size} className={className} />;
});

/**
 * Resize an uploaded image to a ≤256×256 data URI (client-side).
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
    const scale = Math.min(1, maxPx / Math.max(bitmap.width, bitmap.height));
    if (scale >= 1 && bitmap.width <= maxPx) return await readRaw();
    const canvas = document.createElement("canvas");
    canvas.width = Math.round(bitmap.width * scale);
    canvas.height = Math.round(bitmap.height * scale);
    const ctx = canvas.getContext("2d");
    if (!ctx) return await readRaw();
    ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    bitmap.close?.();
    return canvas.toDataURL("image/png");
  } catch {
    return readRaw();
  }
}
