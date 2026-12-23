import { useLayoutEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import { cn } from "../lib/utils";

const STEP = 16;
/** How far below its smallest width a pane is dragged before it closes. */
const CLOSE_BELOW = 72;

export interface PaneLimits { min: number; max: number }

export function clampWidth(width: number, { min, max }: PaneLimits): number {
  return Math.round(Math.max(min, Math.min(Math.max(min, max), width)));
}

/**
 * The edge between the chat and the pane it is placed in: drag it, use the arrow keys, Home and
 * End, or double-click for the usual width. The pane reads its width from `--pane-width`.
 */
export function ResizeHandle({ label, edge, min, max, keep = 0, onResize, onClose, className }: {
  label: string;
  /** The side of the pane this edge is on. */
  edge: "left" | "right";
  min: number;
  max?: number;
  /** Width that stays free for the chat beside the pane. */
  keep?: number;
  /** `null` is the usual width. */
  onResize: (width: number | null) => void;
  /** Called when the pane is dragged well below its smallest width. */
  onClose?: () => void;
  className?: string;
}) {
  const ref = useRef<HTMLDivElement | null>(null);
  const drag = useRef<{ x: number; width: number; now: number; limits: PaneLimits } | null>(null);
  const [size, setSize] = useState({ now: min, max: max ?? min });
  const [dragging, setDragging] = useState(false);

  const measure = () => {
    const pane = ref.current?.parentElement;
    const room = pane?.parentElement ? pane.parentElement.clientWidth - keep : Number.POSITIVE_INFINITY;
    return { now: Math.round(pane?.getBoundingClientRect().width ?? min), max: Math.max(min, Math.min(max ?? room, room)) };
  };
  const measureRef = useRef(measure);
  measureRef.current = measure;

  useLayoutEffect(() => {
    const pane = ref.current?.parentElement;
    if (!pane?.parentElement) return;
    const update = () => setSize((old) => {
      const next = measureRef.current();
      return old.now === next.now && old.max === next.max ? old : next;
    });
    update();
    const observer = new ResizeObserver(update);
    observer.observe(pane);
    observer.observe(pane.parentElement);
    return () => observer.disconnect();
  }, []);

  const end = () => {
    drag.current = null;
    setDragging(false);
    delete document.documentElement.dataset.resizing;
  };
  useLayoutEffect(() => () => { delete document.documentElement.dataset.resizing; }, []);

  const onPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    const { now, max: most } = measure();
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { x: e.clientX, width: now, now, limits: { min, max: most } };
    // Frames beside the edge must not take the pointer, and no text is selected.
    document.documentElement.dataset.resizing = "";
    setDragging(true);
  };
  const onPointerMove = (e: PointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d) return;
    const wanted = d.width + (e.clientX - d.x) * (edge === "right" ? 1 : -1);
    if (onClose && wanted < min - CLOSE_BELOW) {
      ref.current?.parentElement?.style.setProperty("--pane-width", `${d.width}px`);
      end();
      onClose();
      return;
    }
    d.now = clampWidth(wanted, d.limits);
    // Straight to the element: the chat does not render again for every step of the pointer.
    ref.current?.parentElement?.style.setProperty("--pane-width", `${d.now}px`);
  };
  const onPointerUp = () => {
    const d = drag.current;
    if (!d) return;
    end();
    if (d.now !== d.width) onResize(d.now);
  };
  const onPointerCancel = () => {
    const d = drag.current;
    if (!d) return;
    end();
    ref.current?.parentElement?.style.setProperty("--pane-width", `${d.width}px`);
  };
  const onKeyDown = (e: KeyboardEvent) => {
    const { now, max: most } = measure();
    const grow = edge === "right" ? "ArrowRight" : "ArrowLeft";
    const shrink = edge === "right" ? "ArrowLeft" : "ArrowRight";
    const next = { [grow]: now + STEP, [shrink]: now - STEP, Home: min, End: most }[e.key];
    if (next === undefined) return;
    e.preventDefault();
    onResize(clampWidth(next, { min, max: most }));
  };

  return (
    <div
      ref={ref}
      role="separator"
      aria-orientation="vertical"
      aria-label={label}
      aria-valuenow={size.now}
      aria-valuemin={min}
      aria-valuemax={Math.round(size.max)}
      tabIndex={0}
      data-dragging={dragging || undefined}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerCancel}
      onDoubleClick={() => onResize(null)}
      onKeyDown={onKeyDown}
      className={cn("group/edge absolute z-10 w-6 cursor-col-resize touch-none outline-none select-none", edge === "right" ? "-right-5" : "-left-1", className)}
    >
      <span aria-hidden="true" className="absolute inset-y-0 left-[3px] w-0.5 bg-borderstrong opacity-0 group-hover/edge:opacity-100 group-focus-visible/edge:bg-ring group-focus-visible/edge:opacity-100 group-data-[dragging]/edge:bg-ring group-data-[dragging]/edge:opacity-100" />
    </div>
  );
}
