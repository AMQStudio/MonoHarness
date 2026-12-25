import { expect, it } from "vitest";
import { fewAtOnce } from "./fewAtOnce";

it("runs only a few jobs together and all of them in the end", async () => {
  const run = fewAtOnce(2);
  let now = 0;
  let most = 0;
  const job = async (n: number) => {
    now += 1;
    most = Math.max(most, now);
    await new Promise((r) => setTimeout(r, 1));
    now -= 1;
    if (n === 1) throw new Error("gone");
    return n;
  };
  const all = await Promise.allSettled([0, 1, 2, 3, 4].map((n) => run(() => job(n))));
  expect(most).toBe(2);
  expect(all.filter((r) => r.status === "fulfilled")).toHaveLength(4);
});
