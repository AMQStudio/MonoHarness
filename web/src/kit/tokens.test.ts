import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { THEME } from "./tokens";

const css = readFileSync("src/kit/styles.css", "utf8");
const VARS: Record<string, string> = { surface2: "surface-2", fg2: "fg-2", mutedfg: "muted-fg", borderstrong: "border-strong", accentfg: "accent-fg", diffadd: "diff-add", diffremove: "diff-remove" };

function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5].map((i) => {
    const c = Number.parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
function contrast(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

describe.each(["light", "dark"] as const)("%s colours", (mode) => {
  const c = THEME[mode];
  const surfaces = ["canvas", "sidebar", "surface", "surface2", "hover"] as const;

  it("are the values of styles.css", () => {
    const at = css.indexOf(mode === "light" ? ":root {" : "\n.dark {");
    const block = css.slice(at, css.indexOf("\n}", at));
    for (const [name, value] of Object.entries(c)) expect(block).toContain(`--${VARS[name] ?? name}: ${value};`);
  });

  it.each(["fg", "fg2", "mutedfg", "ok", "warn", "err"] as const)("%s text is readable (4.5:1) on every surface", (text) => {
    for (const s of surfaces) expect(contrast(c[text], c[s]), `${text} on ${s}`).toBeGreaterThanOrEqual(4.5);
  });

  it("text on the primary action and on diff lines is readable; control outlines are visible (3:1)", () => {
    expect(contrast(c.accentfg, c.accent)).toBeGreaterThanOrEqual(4.5);
    for (const line of [c.diffadd, c.diffremove]) expect(contrast(c.fg, line)).toBeGreaterThanOrEqual(4.5);
    for (const s of ["canvas", "sidebar", "surface", "surface2"] as const) expect(contrast(c.control, c[s]), `control on ${s}`).toBeGreaterThanOrEqual(3);
  });
});
