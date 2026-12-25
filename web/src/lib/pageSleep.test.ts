import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { onPageSleep, pageAsleep, turnToListen } from "./pageSleep";

const look = (hidden: boolean) => {
  Object.defineProperty(document, "hidden", { configurable: true, value: hidden });
  document.dispatchEvent(new Event("visibilitychange"));
};

beforeEach(() => { vi.useFakeTimers(); });
afterEach(() => { look(false); vi.useRealTimers(); vi.unstubAllGlobals(); });

it("falls asleep only when nobody looks for a while", () => {
  const heard: boolean[] = [];
  const off = onPageSleep((asleep) => heard.push(asleep));
  look(true);
  vi.advanceTimersByTime(5_000);
  look(false);
  vi.advanceTimersByTime(60_000);
  expect(heard).toEqual([]);
  look(true);
  vi.advanceTimersByTime(20_000);
  expect(pageAsleep()).toBe(true);
  look(false);
  expect(heard).toEqual([true, false]);
  off();
});

it("lets one sleeping page listen, and every page that is looked at", async () => {
  let grant: (() => Promise<void>) | undefined;
  vi.stubGlobal("navigator", { locks: { request: (_: string, __: unknown, run: () => Promise<void>) => { grant = run; return Promise.resolve(); } } });
  const never = new AbortController().signal;
  expect((await turnToListen(never)).leads).toBe(false);
  look(true);
  vi.advanceTimersByTime(20_000);
  const chosen = turnToListen(never);
  void grant?.();
  expect((await chosen).leads).toBe(true);
  const passedOver = turnToListen(never);
  look(false);
  expect((await passedOver).leads).toBe(false);
});
