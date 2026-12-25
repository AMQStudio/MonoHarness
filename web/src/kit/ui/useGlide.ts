import { useLayoutEffect, useRef, type RefObject } from "react";
import { offsetOf, settle } from "../../lib/motion";

/**
 * When `key` changes, things that the new layout put somewhere else glide there from where they
 * were. They are marked with `data-glide="<name>"` inside `root`; a resized window does not count.
 */
export function useGlide(root: RefObject<HTMLElement | null>, axis: "x" | "y", key: string): void {
  const places = useRef(new Map<string, number>());
  const measure = useRef(() => new Map<string, number>());
  measure.current = () => {
    const base = axis === "y" ? root.current?.getBoundingClientRect().top ?? 0 : 0;
    const at = new Map<string, number>();
    for (const el of root.current?.querySelectorAll<HTMLElement>("[data-glide]") ?? []) {
      const rect = el.getBoundingClientRect();
      at.set(el.dataset.glide ?? "", (axis === "y" ? rect.top : rect.left) - base - offsetOf(el, axis));
    }
    return at;
  };
  useLayoutEffect(() => {
    const before = places.current;
    const now = measure.current();
    places.current = now;
    for (const el of root.current?.querySelectorAll<HTMLElement>("[data-glide]") ?? []) {
      const name = el.dataset.glide ?? "";
      const moved = (before.get(name) ?? Number.NaN) - (now.get(name) ?? 0);
      // Half a pixel is rounding; more than a window was never in view.
      if (Math.abs(moved) < 1 || !(Math.abs(moved) < window.innerHeight + window.innerWidth)) continue;
      const glide = settle(el, axis, 0, 0, offsetOf(el, axis) + moved);
      // What goes up in a list passes over the others, not through them.
      if (!glide || axis !== "y" || moved < 0) continue;
      el.dataset.lifted = "";
      const land = () => { if (!el.getAnimations().some((a) => a.id === "settle")) delete el.dataset.lifted; };
      glide.finished.then(land, land);
    }
  }, [root, axis, key]);
  useLayoutEffect(() => {
    const el = root.current;
    if (!el) return;
    const observer = new ResizeObserver(() => { places.current = measure.current(); });
    observer.observe(el);
    return () => observer.disconnect();
  }, [root]);
}
