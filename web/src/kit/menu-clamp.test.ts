import { afterEach, describe, expect, it } from "vitest";
import { clampMenuCoords } from "./MultiBotSidebar";

const realInnerWidth = window.innerWidth;
const realInnerHeight = window.innerHeight;

function setViewport(w: number, h: number) {
  Object.defineProperty(window, "innerWidth", { value: w, configurable: true });
  Object.defineProperty(window, "innerHeight", { value: h, configurable: true });
}

afterEach(() => setViewport(realInnerWidth, realInnerHeight));

describe("clampMenuCoords", () => {
  it("keeps the menu inside the viewport with an 8px margin", () => {
    setViewport(400, 600);
    expect(clampMenuCoords(390, 590, 176, 140)).toEqual({ x: 400 - 176 - 8, y: 600 - 140 - 8 });
    expect(clampMenuCoords(-20, -5, 176, 140)).toEqual({ x: 8, y: 8 });
  });

  it("leaves in-bounds positions untouched (measured re-clamp converges)", () => {
    setViewport(1280, 800);
    expect(clampMenuCoords(100, 120, 224, 160)).toEqual({ x: 100, y: 120 });
  });
});
