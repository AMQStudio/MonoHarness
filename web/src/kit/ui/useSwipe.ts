import { useEffect, useRef, type RefObject } from "react";
import { PHONE } from "../../lib/useMedia";
import { Velocity, offsetOf, resist, settle } from "../../lib/motion";

/** How long a thrown thing would still go on (seconds): where that ends decides where it settles. */
const CARRY = 0.2;
/** The browser's own back swipe starts at the edge; ours begins beside it. */
const EDGE = { from: 16, to: 72 };
/** How far the list behind the open chat steps back, as a fraction of the screen width. */
const LIST_SHIFT = 0.24;
/** Resting opacity of the dim overlay over the list when a chat covers it. */
const SCRIM_OPACITY = 0.35;

interface Swipe {
  axis: "x" | "y";
  /** Whether a touch that starts here may move the thing. */
  begins: (e: TouchEvent) => boolean;
  /** 1 or -1: the direction of the first movement that counts. */
  direction: 1 | -1;
  start?: () => void;
  move: (px: number) => void;
  /** Distance moved and speed in px per second, both along `axis`. */
  end: (px: number, speed: number) => void;
}

/** Follows one finger 1:1 once it moves along the axis; until then the touch scrolls as usual. */
function follow(target: HTMLElement | Document, swipe: Swipe): () => void {
  let touch: { x: number; y: number; moving: boolean; speed: Velocity } | null = null;
  const along = (e: TouchEvent) => (touch ? (swipe.axis === "x" ? e.touches[0].clientX - touch.x : e.touches[0].clientY - touch.y) : 0);
  const onStart = (e: TouchEvent) => {
    touch = e.touches.length === 1 && swipe.begins(e) ? { x: e.touches[0].clientX, y: e.touches[0].clientY, moving: false, speed: new Velocity() } : null;
  };
  const onMove = (e: TouchEvent) => {
    if (!touch) return;
    const px = along(e);
    if (!touch.moving) {
      const across = swipe.axis === "x" ? e.touches[0].clientY - touch.y : e.touches[0].clientX - touch.x;
      if (Math.max(Math.abs(px), Math.abs(across)) < 6) return;
      if (Math.abs(across) >= Math.abs(px) || Math.sign(px) !== swipe.direction) { touch = null; return; }
      touch.moving = true;
      swipe.start?.();
    }
    if (e.cancelable) e.preventDefault();
    touch.speed.add(px, e.timeStamp);
    swipe.move(px);
  };
  const onEnd = (e: TouchEvent) => {
    const ended = touch;
    touch = null;
    if (!ended?.moving) return;
    const last = e.changedTouches[0];
    swipe.end(swipe.axis === "x" ? last.clientX - ended.x : last.clientY - ended.y, e.type === "touchcancel" ? 0 : ended.speed.get(e.timeStamp));
  };
  const on = target as HTMLElement;
  on.addEventListener("touchstart", onStart, { passive: true });
  on.addEventListener("touchmove", onMove, { passive: false });
  on.addEventListener("touchend", onEnd);
  on.addEventListener("touchcancel", onEnd);
  return () => {
    on.removeEventListener("touchstart", onStart);
    on.removeEventListener("touchmove", onMove);
    on.removeEventListener("touchend", onEnd);
    on.removeEventListener("touchcancel", onEnd);
  };
}

/** Whether something between the touch and `root` can still scroll the way the finger pulls. */
function scrolls(e: TouchEvent, root: HTMLElement | null, axis: "x" | "y"): boolean {
  for (let el = e.target as HTMLElement | null; el && el !== root; el = el.parentElement) {
    if (axis === "y" ? el.scrollTop > 0 : el.scrollWidth > el.clientWidth && getComputedStyle(el).overflowX !== "visible" && getComputedStyle(el).overflowX !== "hidden") return true;
  }
  return false;
}

const phone = () => window.matchMedia(PHONE).matches;

/** A sheet on a phone follows the finger down and closes when it is thrown or let go far enough. */
export function useSheetDrag(el: HTMLElement | null, open: boolean, onClose: () => void): void {
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    if (!open || !el) return;
    let from = 0;
    const undo = follow(el, {
      axis: "y",
      direction: 1,
      // A finger in a scrolled list, a field or a slider means that thing.
      begins: (e) => phone() && !scrolls(e, el, "y") && !(e.target as HTMLElement).closest("textarea, input, select, iframe"),
      start: () => { from = offsetOf(el, "y"); el.dataset.dragging = ""; },
      move: (px) => {
        const at = from + px;
        el.style.translate = `0 ${at < 0 ? -resist(-at) : at}px`;
      },
      end: (px, speed) => {
        const height = el.offsetHeight;
        const goes = from + px + speed * CARRY > height / 2;
        settle(el, "y", goes ? height : 0, speed);
        delete el.dataset.dragging;
        if (goes) close.current();
      },
    });
    return undo;
  }, [el, open]);
}

/** On a phone a swipe from the left edge pulls the open chat back to reveal the list underneath. */
export function useChatBackSwipe(chatRef: RefObject<HTMLElement | null>, open: boolean, onClose: () => void): void {
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    if (!open) return;
    let from = 0;
    let listEl: HTMLElement | null = null;
    let scrimEl: HTMLElement | null = null;
    const width = () => window.innerWidth || 1;
    const shift = (at: number) => {
      const w = width();
      const progress = Math.max(0, Math.min(1, at / w));
      if (chatRef.current) chatRef.current.style.translate = `${at}px 0`;
      if (listEl) listEl.style.translate = `${-Math.round(w * LIST_SHIFT * (1 - progress))}px 0`;
      if (scrimEl) scrimEl.style.opacity = String(SCRIM_OPACITY * (1 - progress));
    };
    const clearDrag = () => {
      if (chatRef.current) delete chatRef.current.dataset.dragging;
      if (listEl) delete listEl.dataset.dragging;
      if (scrimEl) {
        delete scrimEl.dataset.dragging;
        scrimEl.style.opacity = "";
      }
    };
    const undo = follow(document, {
      axis: "x",
      direction: 1,
      begins: (e) => {
        const el = chatRef.current;
        if (!phone() || !el) return false;
        const target = e.target as Element | null;
        if (!target || !el.contains(target) || target.closest("input, textarea, select, iframe, [role=dialog]")) return false;
        const x = e.touches[0].clientX;
        return x >= EDGE.from && x <= EDGE.to && !scrolls(e, el, "x");
      },
      start: () => {
        const el = chatRef.current;
        if (!el) return;
        listEl = document.querySelector<HTMLElement>("[data-phone-list]");
        scrimEl = document.querySelector<HTMLElement>("[data-phone-scrim]");
        for (const a of el.getAnimations?.() ?? []) if (a.id === "settle") a.cancel();
        for (const a of listEl?.getAnimations?.() ?? []) if (a.id === "settle") a.cancel();
        from = offsetOf(el, "x");
        el.dataset.dragging = "";
        if (listEl) listEl.dataset.dragging = "";
        if (scrimEl) scrimEl.dataset.dragging = "";
      },
      move: (px) => {
        const at = from + px;
        shift(at < 0 ? -resist(-at, 28) : Math.min(width(), at));
      },
      end: (px, speed) => {
        const el = chatRef.current;
        const w = width();
        const raw = from + px;
        const at = Math.max(0, Math.min(w, raw));
        const goes = at + speed * CARRY > w / 2;
        if (el) settle(el, "x", goes ? w : 0, speed, raw);
        if (listEl) {
          const listFrom = -Math.round(w * LIST_SHIFT * (1 - at / w));
          settle(listEl, "x", goes ? 0 : -Math.round(w * LIST_SHIFT), speed * LIST_SHIFT, listFrom);
        }
        clearDrag();
        if (goes) close.current();
      },
    });
    return () => {
      undo();
      clearDrag();
    };
  }, [chatRef, open]);
}
