import { describe, expect, it } from "vitest";
import type { TakeoverState } from "../api/types";
import { formatCountdown, remainingTakeoverSeconds } from "./takeover";

describe("formatCountdown", () => {
  it("formats zero and sub-minute durations with leading zeroes", () => {
    expect(formatCountdown(-5)).toBe("00:00");
    expect(formatCountdown(0)).toBe("00:00");
    expect(formatCountdown(9)).toBe("00:09");
    expect(formatCountdown(59)).toBe("00:59");
  });

  it("formats standard takeover durations as MM:SS and hour+ durations as H:MM:SS", () => {
    expect(formatCountdown(872)).toBe("14:32");
    expect(formatCountdown(900)).toBe("15:00");
    expect(formatCountdown(3600)).toBe("1:00:00");
    expect(formatCountdown(3665)).toBe("1:01:05");
  });
});

describe("remainingTakeoverSeconds", () => {
  const base: TakeoverState = {
    place: "bridge:dm:1",
    active: true,
    holder: "owner",
    expires_at_ms: 1_700_000_900_000,
    remaining_seconds: 900,
    duration_minutes: 15,
    can_reply: true,
    started_at_ms: 1_700_000_000_000,
    source: "explicit",
  };

  it("returns 0 when inactive or missing", () => {
    expect(remainingTakeoverSeconds(undefined, 1_700_000_000_000)).toBe(0);
    expect(remainingTakeoverSeconds({ ...base, active: false }, 1_700_000_000_000)).toBe(0);
  });

  it("computes remaining seconds from expires_at_ms and clamps at zero", () => {
    expect(remainingTakeoverSeconds(base, 1_700_000_028_000)).toBe(872);
    expect(remainingTakeoverSeconds(base, 1_700_000_900_500)).toBe(0);
  });

  it("falls back to remaining_seconds when expires_at_ms is null", () => {
    expect(remainingTakeoverSeconds({ ...base, expires_at_ms: null, remaining_seconds: 420 })).toBe(420);
  });
});
