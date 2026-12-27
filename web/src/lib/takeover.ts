import { useEffect, useRef, useState } from "react";
import type { TakeoverState } from "../api/types";

/** Whole seconds remaining on an active takeover, clamped to zero. */
export function remainingTakeoverSeconds(takeover: TakeoverState | undefined, nowMs = Date.now()): number {
  if (!takeover?.active) return 0;
  if (typeof takeover.expires_at_ms === "number" && Number.isFinite(takeover.expires_at_ms)) {
    return Math.max(0, Math.ceil((takeover.expires_at_ms - nowMs) / 1000));
  }
  return Math.max(0, Math.round(takeover.remaining_seconds));
}

/** Formats remaining seconds as `MM:SS` (or `H:MM:SS` when an hour or longer). */
export function formatCountdown(seconds: number): string {
  const safe = Math.max(0, Math.floor(seconds));
  const hours = Math.floor(safe / 3600);
  const mins = Math.floor((safe % 3600) / 60);
  const secs = safe % 60;
  const mm = String(mins).padStart(2, "0");
  const ss = String(secs).padStart(2, "0");
  return hours > 0 ? `${hours}:${mm}:${ss}` : `${mm}:${ss}`;
}

export interface TakeoverCountdown {
  active: boolean;
  remainingSeconds: number;
  formatted: string;
}

/**
 * Live 1-second countdown for an active owner takeover.
 * Stops ticking immediately when inactive and invokes `onExpire` once when a live timer reaches zero.
 */
export function useTakeoverCountdown(
  takeover: TakeoverState | undefined,
  onExpire?: () => void,
): TakeoverCountdown {
  const [nowMs, setNowMs] = useState(() => Date.now());
  const expiredForRef = useRef<number | null>(null);
  const onExpireRef = useRef(onExpire);
  onExpireRef.current = onExpire;

  const isActive = Boolean(takeover?.active);
  const expiresAt = takeover?.expires_at_ms ?? null;

  useEffect(() => {
    setNowMs(Date.now());
    if (!isActive) {
      expiredForRef.current = null;
      return;
    }
    const timer = window.setInterval(() => {
      setNowMs(Date.now());
    }, 1000);
    return () => window.clearInterval(timer);
  }, [isActive, expiresAt, takeover?.remaining_seconds]);

  const remainingSeconds = remainingTakeoverSeconds(takeover, nowMs);
  const active = isActive && (expiresAt === null ? remainingSeconds > 0 : remainingSeconds > 0);

  useEffect(() => {
    if (!isActive || remainingSeconds > 0) return;
    const key = expiresAt ?? -1;
    if (expiredForRef.current === key) return;
    expiredForRef.current = key;
    onExpireRef.current?.();
  }, [isActive, remainingSeconds, expiresAt]);

  return {
    active,
    remainingSeconds,
    formatted: formatCountdown(remainingSeconds),
  };
}
