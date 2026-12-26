import { Check, ChevronDown } from "lucide-react";
import { useState, type ReactNode } from "react";
import { cn } from "../../lib/utils";
import { Reveal } from "./stay";

/** Cells that belong together, on one raised ground. */
export function List({ title, action, children, testId }: { title?: string; action?: ReactNode; children: ReactNode; testId?: string }) {
  return (
    <section data-testid={testId} className="pt-4 first:pt-0">
      {title ? <div className="flex min-h-8 items-center justify-between gap-2 px-3"><h3 className="text-sm font-medium text-mutedfg">{title}</h3>{action}</div> : null}
      <div className="overflow-clip rounded-2xl bg-surface2">{children}</div>
    </section>
  );
}

const CELL = "flex min-h-12 w-full min-w-0 items-center gap-3 px-4 py-2.5 text-left text-sm [&>svg]:size-4.5 [&>svg]:shrink-0 [&>svg]:text-mutedfg";

/** One line of a list. With `onClick` all of it is a button. */
export function Cell({ icon, title, hint, value, children, onClick, label, testId }: { icon?: ReactNode; title: ReactNode; hint?: ReactNode; value?: ReactNode; children?: ReactNode; onClick?: () => void; label?: string; testId?: string }) {
  const inner = (
    <>
      {icon}
      <span className="min-w-0 flex-1"><span className="block break-words text-fg">{title}</span>{hint ? <span className="line-clamp-2 text-xs text-mutedfg">{hint}</span> : null}</span>
      {value ? <span className="max-w-1/2 truncate text-mutedfg">{value}</span> : null}
    </>
  );
  if (!onClick) return <div data-testid={testId} className={CELL}>{inner}{children}</div>;
  return children
    ? <div className="flex items-center pr-4"><button type="button" data-testid={testId} aria-label={label} onClick={onClick} className={cn(CELL, "transition-colors hover:bg-hover")}>{inner}</button>{children}</div>
    : <button type="button" data-testid={testId} aria-label={label} onClick={onClick} className={cn(CELL, "transition-colors hover:bg-hover")}>{inner}</button>;
}

export interface Option<T extends string> { id: T; label: string; hint?: string; icon?: ReactNode }

/** A choice whose options unfold below it. */
export function Choice<T extends string>({ icon, title, value, options, onPick, testId }: { icon?: ReactNode; title: string; value: T | undefined; options: Option<T>[]; onPick: (value: T) => void; testId?: string }) {
  const [open, setOpen] = useState(false);
  return (
    <div data-testid={testId}>
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className={cn(CELL, "transition-colors hover:bg-hover")}>
        {icon}
        <span className="shrink-0 text-fg">{title}</span>
        <span className="min-w-0 flex-1 truncate text-right text-mutedfg">{options.find((o) => o.id === value)?.label ?? value}</span>
        <ChevronDown aria-hidden="true" className={cn("transition-transform duration-200", open && "rotate-180")} />
      </button>
      <Reveal>{open ? (
        <div role="radiogroup" aria-label={title} className="px-2 pb-2">
          {options.map((o) => (
            <button key={o.id} type="button" role="radio" aria-checked={o.id === value} onClick={() => { onPick(o.id); setOpen(false); }} className="flex w-full items-center gap-2.5 rounded-md px-2 py-2 text-left text-sm transition-colors hover:bg-hover [&>svg]:size-4 [&>svg]:shrink-0">
              {o.icon}
              <span className="min-w-0 flex-1"><span className="block truncate text-fg">{o.label}</span>{o.hint ? <span className="block text-xs text-mutedfg">{o.hint}</span> : null}</span>
              {o.id === value ? <Check aria-hidden="true" /> : null}
            </button>
          ))}
        </div>
      ) : null}</Reveal>
    </div>
  );
}
