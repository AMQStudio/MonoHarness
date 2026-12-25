import type { KeyboardEvent } from "react";

/** Arrow keys, Home and End move focus among the `selector` elements of the current target. Returns the newly focused one. */
export function moveFocus(e: KeyboardEvent<HTMLElement>, selector: string): HTMLElement | undefined {
  const step = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[e.key];
  if (!step && e.key !== "Home" && e.key !== "End") return undefined;
  const items = Array.from(e.currentTarget.querySelectorAll<HTMLElement>(selector));
  if (items.length === 0) return undefined;
  const at = items.indexOf(document.activeElement as HTMLElement);
  const next = e.key === "Home" ? 0 : e.key === "End" ? items.length - 1 : at < 0 ? (step === 1 ? 0 : items.length - 1) : (at + step! + items.length) % items.length;
  e.preventDefault();
  items[next].focus();
  return items[next];
}
