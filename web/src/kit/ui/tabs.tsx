import type { ReactNode } from "react";
import { cn } from "../../lib/utils";
import { moveFocus } from "./keys";

interface ChoiceProps<T extends string> {
  label: string;
  value: T | undefined;
  onChange: (value: T) => void;
  items: { id: T; label: string; icon?: ReactNode }[];
  className?: string;
}

/** One tab stop; arrow keys choose. */
function Choice<T extends string>({ label, value, onChange, items, className, tabs, itemClass }: ChoiceProps<T> & { tabs: boolean; itemClass: (selected: boolean) => string }) {
  const stop = items.some((x) => x.id === value) ? value : items[0]?.id;
  return (
    <div role={tabs ? "tablist" : "radiogroup"} aria-label={label} className={className} onKeyDown={(e) => moveFocus(e, "button")?.click()}>
      {items.map((item) => {
        const selected = item.id === value;
        return (
          <button
            key={item.id}
            type="button"
            role={tabs ? "tab" : "radio"}
            aria-selected={tabs ? selected : undefined}
            aria-checked={tabs ? undefined : selected}
            tabIndex={item.id === stop ? 0 : -1}
            onClick={() => onChange(item.id)}
            className={cn("flex min-w-0 items-center gap-2 whitespace-nowrap transition-colors", itemClass(selected))}
          >
            {item.icon}
            <span className="truncate">{item.label}</span>
          </button>
        );
      })}
    </div>
  );
}

export function Tabs<T extends string>({ className, ...props }: ChoiceProps<T>) {
  return (
    <Choice
      {...props}
      tabs
      className={cn("no-scrollbar flex min-w-0 gap-0.5 overflow-x-auto p-0.5", className)}
      itemClass={(on) => cn("h-8 shrink-0 max-w-48 rounded-md px-2.5 text-sm max-md:h-10", on ? "bg-hover font-medium text-fg" : "text-mutedfg hover:bg-hover hover:text-fg")}
    />
  );
}

/** A choice between two to four short values, all visible. */
export function Segmented<T extends string>({ className, ...props }: ChoiceProps<T>) {
  return (
    <Choice
      {...props}
      tabs={false}
      className={cn("inline-flex gap-0.5 rounded-md bg-surface2 p-[3px] dark:bg-canvas", className)}
      itemClass={(on) => cn("h-7 flex-auto justify-center rounded-[4px] px-2.5 text-sm max-md:h-10", on ? "bg-surface font-medium text-fg shadow-[0_1px_2px_rgb(17_17_17/0.16)] dark:bg-borderstrong" : "text-fg2 hover:text-fg")}
    />
  );
}
