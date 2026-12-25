import type { ButtonHTMLAttributes, ReactNode } from "react";
import { cn } from "../../lib/utils";

/** Shared by list rows, sidebar rows and menu items. */
export const rowClass =
  "flex min-h-[34px] w-full min-w-0 items-center gap-2.5 rounded-md px-2 py-1 text-left text-sm transition-colors max-md:min-h-11 [&_svg:not([class*='size-'])]:size-4 [&_svg]:shrink-0";

export function Row({ icon, trailing, active, danger, className, children, ...props }: ButtonHTMLAttributes<HTMLButtonElement> & {
  icon?: ReactNode;
  trailing?: ReactNode;
  active?: boolean;
  danger?: boolean;
}) {
  return (
    <button
      type="button"
      className={cn(
        rowClass,
        danger ? "text-err hover:bg-err/10 active:bg-err/20" : active ? "bg-hover font-medium text-fg" : "text-fg2 hover:bg-hover hover:text-fg active:bg-border",
        className,
      )}
      {...props}
    >
      {icon}
      <span className="min-w-0 flex-1 truncate">{children}</span>
      {trailing}
    </button>
  );
}

export function MenuItem(props: Parameters<typeof Row>[0]) {
  return <Row role="menuitem" {...props} />;
}

/** Keyboard shortcut as plain text beside its action. */
export function Shortcut({ children }: { children: string }) {
  return <kbd aria-hidden="true" className="shrink-0 font-sans text-2xs text-mutedfg max-md:hidden">{children}</kbd>;
}
