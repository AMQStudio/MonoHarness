import { X } from "lucide-react";
import { useLayoutEffect, useRef, type ReactNode, type RefObject } from "react";
import { SPRINGS, reducedMotion, springCurve } from "../../lib/motion";
import { cn } from "../../lib/utils";
import { moveFocus } from "./keys";

interface ChoiceProps<T extends string> {
  label: string;
  value: T | undefined;
  onChange: (value: T) => void;
  /** `close` puts a cross on the tab; the Delete key does the same. */
  items: { id: T; label: string; icon?: ReactNode; close?: { label: string; run: () => void } }[];
  className?: string;
  compact?: boolean;
}

/** Puts `mark` behind the selected item; after a choice it slides there from where it is. */
export function useMark(mark: RefObject<HTMLSpanElement | null>, value: string | undefined): void {
  const placed = useRef(value);
  const place = () => {
    const el = mark.current;
    const on = el?.parentElement?.querySelector<HTMLElement>("[aria-selected=true], [aria-checked=true], [aria-current=page]");
    if (!el) return;
    const was = el.getBoundingClientRect();
    el.hidden = !on;
    if (!on) { placed.current = value; return; }
    const chosen = placed.current !== value;
    placed.current = value;
    if (chosen) for (const running of el.getAnimations?.() ?? []) running.cancel();
    Object.assign(el.style, { left: `${on.offsetLeft}px`, top: `${on.offsetTop}px`, width: `${on.offsetWidth}px`, height: `${on.offsetHeight}px` });
    const is = el.getBoundingClientRect();
    if (!chosen || !was.width || !is.width || !el.animate || reducedMotion()) return;
    const { ms, easing } = springCurve(SPRINGS.snappy);
    el.animate([{ translate: `${was.left - is.left}px ${was.top - is.top}px`, scale: `${was.width / is.width} 1` }, { translate: "0 0", scale: "1 1" }], { duration: ms, easing });
  };
  const latest = useRef(place);
  latest.current = place;
  useLayoutEffect(() => { latest.current(); });
  useLayoutEffect(() => {
    const list = mark.current?.parentElement;
    if (!list) return;
    const observer = new ResizeObserver(() => latest.current());
    observer.observe(list);
    return () => observer.disconnect();
  }, [mark]);
}

/** One tab stop; arrow keys choose. */
function Choice<T extends string>({ label, value, onChange, items, className, tabs, itemClass, markClass }: ChoiceProps<T> & { tabs: boolean; itemClass: (selected: boolean) => string; markClass: string }) {
  const mark = useRef<HTMLSpanElement | null>(null);
  useMark(mark, value);
  const stop = items.some((x) => x.id === value) ? value : items[0]?.id;
  return (
    <div role={tabs ? "tablist" : "radiogroup"} aria-label={label} className={cn("relative", className)} onKeyDown={(e) => moveFocus(e, "[role=tab], [role=radio]")?.click()}>
      <span ref={mark} hidden aria-hidden="true" className={cn("pointer-events-none absolute origin-left", markClass)} />
      {items.map((item) => {
        const selected = item.id === value;
        const { close } = item;
        const tab = (
          <button
            key={item.id}
            type="button"
            role={tabs ? "tab" : "radio"}
            aria-selected={tabs ? selected : undefined}
            aria-checked={tabs ? undefined : selected}
            tabIndex={item.id === stop ? 0 : -1}
            onClick={() => onChange(item.id)}
            onKeyDown={close ? (e) => { if (e.key === "Delete" || e.key === "Backspace") { e.preventDefault(); close.run(); } } : undefined}
            className={cn("relative flex min-w-0 items-center gap-2 whitespace-nowrap transition-colors", itemClass(selected), close && "pr-9")}
          >
            {item.icon}
            <span className="truncate">{item.label}</span>
          </button>
        );
        if (!close) return tab;
        // A tab may hold no button of its own, so the cross lies beside it, over its end.
        return (
          <span key={item.id} role="none" className="flex shrink-0 items-center">
            {tab}
            <span aria-hidden="true" title={close.label} data-testid={`close-${item.id}`} onClick={close.run} className="relative -ml-8 grid size-7 shrink-0 cursor-pointer place-items-center rounded-full text-mutedfg transition-colors hover:bg-borderstrong hover:text-fg max-md:size-8"><X className="size-4" /></span>
          </span>
        );
      })}
    </div>
  );
}

export function Tabs<T extends string>({ className, compact, ...props }: ChoiceProps<T>) {
  return (
    <Choice
      {...props}
      tabs
      markClass="rounded-md bg-hover"
      className={cn("no-scrollbar flex min-w-0 gap-0.5 overflow-x-auto p-0.5", className)}
      itemClass={(on) => cn(
        compact ? "h-8 shrink-0 max-w-40 rounded-md px-1.5 text-[13px] max-md:h-11 max-md:px-2" : "h-8 shrink-0 max-w-48 rounded-md px-2.5 text-sm max-md:h-11",
        on ? "font-medium text-fg" : "text-mutedfg hover:bg-hover hover:text-fg",
      )}
    />
  );
}

/** A choice between two to four short values, all visible. */
export function Segmented<T extends string>({ className, ...props }: ChoiceProps<T>) {
  return (
    <Choice
      {...props}
      tabs={false}
      markClass="rounded-[4px] bg-surface shadow-[0_1px_2px_rgb(17_17_17/0.16)] dark:bg-borderstrong"
      className={cn("inline-flex flex-wrap gap-0.5 rounded-md bg-surface2 p-[3px] dark:bg-canvas", className)}
      itemClass={(on) => cn("h-7 flex-auto justify-center rounded-[4px] px-2.5 text-sm max-md:h-11", on ? "font-medium text-fg" : "text-fg2 hover:text-fg")}
    />
  );
}
