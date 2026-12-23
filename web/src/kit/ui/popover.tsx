import * as PopoverPrimitive from "@radix-ui/react-popover";
import { useRef, type ComponentPropsWithoutRef, type ReactElement } from "react";
import { cn } from "../../lib/utils";
import { moveFocus } from "./keys";

const MENU_ITEMS = "[role^=menuitem]:not(:disabled)";

/**
 * Menu or panel anchored to `trigger` (portalled; Escape, outside click, collision and focus return built in).
 * A list with one menu for many rows passes the pressed button as `anchor` instead.
 */
export function Popover({
  open, onOpenChange, trigger, anchor, className, ...content
}: {
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  trigger?: ReactElement;
  anchor?: HTMLElement | null;
} & ComponentPropsWithoutRef<typeof PopoverPrimitive.Content>) {
  // Still known while the menu closes, when the owner has already dropped it.
  const at = useRef<HTMLElement | null>(null);
  if (anchor) at.current = anchor;
  return (
    <PopoverPrimitive.Root open={open} onOpenChange={onOpenChange}>
      {trigger ? <PopoverPrimitive.Trigger asChild>{trigger}</PopoverPrimitive.Trigger> : <PopoverPrimitive.Anchor virtualRef={at as { current: HTMLElement }} />}
      <PopoverPrimitive.Portal>
        <PopoverPrimitive.Content
          role="menu"
          collisionPadding={8}
          sideOffset={6}
          onKeyDown={(e) => { moveFocus(e, MENU_ITEMS); }}
          onInteractOutside={(e) => { if (at.current?.contains(e.target as Node)) e.preventDefault(); }}
          onCloseAutoFocus={(e) => { if (at.current) { e.preventDefault(); at.current.focus(); } }}
          className={cn("mono-pop-in z-50 max-w-[calc(100vw-1rem)] rounded-xl border border-border bg-surface p-1.5 text-fg shadow-overlay outline-none", className)}
          {...content}
        />
      </PopoverPrimitive.Portal>
    </PopoverPrimitive.Root>
  );
}
