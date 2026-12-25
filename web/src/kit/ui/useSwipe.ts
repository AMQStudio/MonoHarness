import { useEffect, useRef, type RefObject } from "react";
import { PHONE } from "../../lib/useMedia";
import { Velocity, offsetOf, resist, settle } from "../../lib/motion";

/** How long a thrown thing would still go on (seconds): where that ends decides where it settles. */
const CARRY = 0.2;
/** The browser's own back swipe starts at the edge; ours begins beside it. */
const EDGE = { from: 22, to: 72 };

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

/** On a phone the chat list opens with a swipe from beside the left edge and closes with one back. */
export function useListSwipe(ref: RefObject<HTMLElement | null>, open: boolean, setOpen: (open: boolean) => void): void {
  const state = useRef({ open, setOpen });
  state.current = { open, setOpen };
  useEffect(() => {
    let from = 0;
    const width = () => window.innerWidth;
    const place = (at: number) => {
      const el = ref.current;
      if (el) el.style.translate = `${at > 0 ? resist(at) : Math.max(-width(), at)}px 0`;
    };
    const release = (speed: number, opens: boolean) => {
      const el = ref.current;
      if (!el) return;
      settle(el, "x", opens ? 0 : -width(), speed);
      delete el.dataset.dragging;
      if (!opens) state.current.setOpen(false);
    };
    const away = (at: number, speed: number) => at + speed * CARRY < -width() / 2;
    const undoOpen = follow(document, {
      axis: "x",
      direction: 1,
      begins: (e) => phone() && !state.current.open && Boolean((e.target as Element).closest(".mono-page:not([inert])")) && !(e.target as Element).closest(".mono-pane")
        && e.touches[0].clientX >= EDGE.from && e.touches[0].clientX <= EDGE.to && !scrolls(e, null, "x"),
      start: () => { from = -width(); state.current.setOpen(true); },
      move: (px) => { if (ref.current) ref.current.dataset.dragging = ""; place(from + px); },
      end: (px, speed) => release(speed, !away(from + px, speed)),
    });
    const undoClose = follow(document, {
      axis: "x",
      direction: -1,
      begins: (e) => phone() && state.current.open && Boolean(ref.current?.contains(e.target as Node)) && !scrolls(e, ref.current, "x"),
      start: () => { from = ref.current ? offsetOf(ref.current, "x") : 0; if (ref.current) ref.current.dataset.dragging = ""; },
      move: (px) => place(from + px),
      end: (px, speed) => release(speed, !away(from + px, speed)),
    });
    return () => { undoOpen(); undoClose(); };
  }, [ref]);
}
