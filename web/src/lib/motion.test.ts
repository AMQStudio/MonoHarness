import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { SPRINGS, Velocity, resist, springCurve } from "./motion";

const points = (easing: string) => easing.slice(7, -1).split(", ").map(Number);

describe("springs", () => {
  it("are the same in the stylesheet", () => {
    const css = readFileSync("src/kit/styles.css", "utf8");
    for (const [name, spring] of Object.entries(SPRINGS)) {
      const { ms, easing } = springCurve(spring);
      expect(css).toContain(`--${name}-ms: ${ms}ms;`);
      expect(css).toContain(`--${name}: ${easing};`);
    }
  });

  it("start where they are, arrive, and overshoot by less than one percent", () => {
    for (const spring of Object.values(SPRINGS)) {
      const p = points(springCurve(spring).easing);
      expect(p[0]).toBe(0);
      expect(p.at(-1)).toBe(1);
      expect(Math.max(...p)).toBeLessThan(1.01);
    }
  });

  it("go on with the speed of the finger", () => {
    expect(points(springCurve(SPRINGS.sheet, 10).easing)[2]).toBeGreaterThan(points(springCurve(SPRINGS.sheet).easing)[2]);
    expect(points(springCurve(SPRINGS.sheet, -5).easing)[1]).toBeLessThan(0.01);
  });
});

it("a dragged thing follows less and less past its end", () => {
  expect(resist(0)).toBe(0);
  expect(resist(20)).toBeLessThan(20);
  expect(resist(1000)).toBeLessThan(56);
});

it("speed is that of the last moment, and nothing after a rest", () => {
  const v = new Velocity();
  for (let i = 0; i <= 10; i++) v.add(i < 5 ? 0 : (i - 5) * 20, i * 20);
  expect(v.get(200)).toBeCloseTo(1000, 0);
  expect(v.get(400)).toBe(0);
});
