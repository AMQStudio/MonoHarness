import { renderHook, waitFor } from "@testing-library/react";
import { beforeEach, expect, it } from "vitest";
import { countEmoji, findEmoji, oftenUsed, useEmoji } from "./emoji";

beforeEach(() => localStorage.clear());

it("has every emoji, named and found in the language of the person and in English", async () => {
  const { result } = renderHook(() => useEmoji("id"));
  await waitFor(() => expect(result.current).not.toBeNull(), { timeout: 5000 });
  const groups = result.current!;
  expect(groups.flatMap((g) => g.list).length).toBeGreaterThan(1800);
  expect(findEmoji(groups, "kopi").map((e) => e.emoji)).toContain("☕");
  expect(findEmoji(groups, "coffee").map((e) => e.emoji)).toContain("☕");
  expect(findEmoji(groups, "jepang")[0].emoji).toBe("🇯🇵");
  expect(findEmoji(groups, "zzz-nothing")).toEqual([]);
});

it("puts first what the person picks most", () => {
  countEmoji("🥭"); countEmoji("🥭"); countEmoji("☕");
  expect(oftenUsed().slice(0, 3)).toEqual(["🥭", "☕", "👍"]);
});
