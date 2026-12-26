/**
 * Movement follows springs named by how fast they answer (`response`, seconds) and how they settle
 * (`damping`, 1 = no overshoot). The same three are CSS variables in `kit/styles.css`; `motion.test.ts`
 * keeps both equal. CSS moves everything that has two states; this file adds what CSS cannot do:
 * staying until an exit has finished, and going on with the speed of a finger.
 */
export const SPRINGS = {
  /** Press, switch, tabs. */
  snappy: { response: 0.25, damping: 1 },
  /** Menus, disclosures, status, cards. */
  smooth: { response: 0.35, damping: 1 },
  /** Panels, dialogs, sheets: settles with an overshoot of less than one percent. */
  sheet: { response: 0.45, damping: 0.86 },
} as const;

const REST = 0.001;
const POINTS = 24;

/** The spring as a CSS timing function. `velocity` is the speed at the start in distances per second. */
export function springCurve({ response, damping }: { response: number; damping: number }, velocity = 0): { ms: number; easing: string } {
  const w = (2 * Math.PI) / response;
  const fade = damping * w;
  // How far is left to go, from 1 to 0.
  const left = damping < 1
    ? (t: number) => {
        const wd = w * Math.sqrt(1 - damping * damping);
        return Math.exp(-fade * t) * (Math.cos(wd * t) + ((fade - velocity) / wd) * Math.sin(wd * t));
      }
    : (t: number) => Math.exp(-w * t) * (1 + (w - velocity) * t);
  let end = 0;
  for (let t = 0; t < 2; t += 0.005) if (Math.abs(left(t)) > REST * 4) end = t + 0.005;
  const points = Array.from({ length: POINTS + 1 }, (_, i) => (i === POINTS ? 1 : Number((1 - left((end * i) / POINTS)).toFixed(3))));
  return { ms: Math.round(end * 1000), easing: `linear(${points.join(", ")})` };
}

export function reducedMotion(): boolean {
  return typeof matchMedia === "function" && matchMedia("(prefers-reduced-motion: reduce)").matches;
}

/** Moves `el` to `to` (a `translate` value in px) from `from`, or from where it is on screen. */
export function settle(el: HTMLElement, axis: "x" | "y", to: number, velocity = 0, from = offsetOf(el, axis)): Animation | null {
  const at = (px: number) => (axis === "x" ? `${px}px 0` : `0 ${px}px`);
  el.style.translate = to === 0 ? "" : at(to);
  for (const running of el.getAnimations?.() ?? []) if (running.id === "settle") running.cancel();
  // The new place is taken over now, so that no CSS transition goes there as well.
  offsetOf(el, axis);
  if (from === to || !el.animate || reducedMotion()) return null;
  const limit = (2 * Math.PI) / SPRINGS.sheet.response;
  // A throw home may not carry a sheet past its edge; one that leaves may be as fast as the finger.
  const speed = Math.min(velocity / (to - from), to === 0 ? limit / 2 : limit * 3);
  const { ms, easing } = springCurve(SPRINGS.sheet, speed);
  return el.animate([{ translate: at(from) }, { translate: at(to) }], { duration: ms, easing, id: "settle" });
}

/** Where a transition or a drag has moved `el` to right now. */
export function offsetOf(el: HTMLElement, axis: "x" | "y"): number {
  const [x = "0", y = "0"] = getComputedStyle(el).translate.split(" ");
  return Number.parseFloat(axis === "x" ? x : y) || 0;
}

/** Past the end of its way a dragged thing follows less and less. */
export function resist(over: number, room = 56): number {
  return room * (1 - 1 / (over / room + 1));
}

/** Speed of the last tenth of a second of a drag, in px per second. */
export class Velocity {
  private points: { at: number; px: number }[] = [];
  add(px: number, at: number): void {
    this.points.push({ at, px });
    while (this.points.length > 2 && at - this.points[0].at > 100) this.points.shift();
  }
  get(now: number): number {
    const first = this.points[0];
    const last = this.points.at(-1);
    // A finger that rests before it lets go throws nothing.
    if (!first || !last || last.at === first.at || now - last.at > 80) return 0;
    return ((last.px - first.px) / (last.at - first.at)) * 1000;
  }
}
