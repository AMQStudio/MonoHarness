import { memo } from "react";
import type { Soul } from "../api/types";
import { cn } from "@/lib/utils";
import { BrandSymbol } from "./Brand";

/**
 * Bot avatar: uploaded photo when present, otherwise a clean initial
 * monogram (default soul keeps the Mono symbol). Memoized so sidebar rows
 * skip re-renders while typing in the composer.
 */
export const BotAvatar = memo(function BotAvatar({
  soul, size = 32, className,
}: {
  soul: Pick<Soul, "name" | "avatar_url" | "is_default">;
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
  return (
    <span
      aria-hidden="true"
      className={cn(
        "flex shrink-0 items-center justify-center rounded-full border border-border bg-surface font-semibold text-carbon dark:border-0 dark:bg-graphite dark:text-paper",
        className,
      )}
      style={{ width: size, height: size, fontSize: Math.max(11, Math.round(size * 0.42)) }}
    >
      {soul.name.slice(0, 1).toUpperCase()}
    </span>
  );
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
