import * as PopoverPrimitive from "@radix-ui/react-popover";
import { useLayoutEffect, useRef, type ComponentPropsWithoutRef, type ReactElement, type RefObject } from "react";
import { cn } from "../../lib/utils";
import { moveFocus } from "./keys";
import { Inside, useStay } from "./stay";

const MENU_ITEMS = "[role^=menuitem]:not(:disabled)";

/**
 * Menu or panel anchored to `trigger` (portalled; Escape, outside click, collision and focus return built in).
 * A list with one menu for many rows passes the pressed button as `anchor` instead.
 */
export function Popover({
  open, onOpenChange, trigger, anchor, className, children, ...content
}: {
  open: boolean;
  onOpenChange?: (open: boolean) => void;
  trigger?: ReactElement;
  anchor?: HTMLElement | null;
} & ComponentPropsWithoutRef<typeof PopoverPrimitive.Content>) {
  // Still known while the menu closes, when the owner has already dropped them.
  const at = useRef<HTMLElement | null>(null);
  if (anchor) at.current = anchor;
  const last = useRef(children);
  if (open) last.current = children;
  const ref = useRef<HTMLDivElement | null>(null);
  const { shown, leaving } = useStay(open, ref);
  useLayoutEffect(() => {
    if (leaving && ref.current?.contains(document.activeElement)) at.current?.focus();
  }, [leaving]);
  return (
    <PopoverPrimitive.Root open={open} onOpenChange={onOpenChange}>
      {trigger ? <PopoverPrimitive.Trigger asChild ref={at as RefObject<HTMLButtonElement | null>}>{trigger}</PopoverPrimitive.Trigger> : <PopoverPrimitive.Anchor virtualRef={at as { current: HTMLElement }} />}
      {shown ? (
        <PopoverPrimitive.Portal forceMount>
          <PopoverPrimitive.Content
            ref={ref}
            forceMount
            inert={leaving}
            data-leaving={leaving}
            role="menu"
            collisionPadding={8}
            sideOffset={6}
            onKeyDown={(e) => { moveFocus(e, MENU_ITEMS); }}
            onInteractOutside={(e) => { if (at.current?.contains(e.target as Node)) e.preventDefault(); }}
            onCloseAutoFocus={(e) => e.preventDefault()}
            className={cn("mono-float z-50 max-w-[calc(100vw-1rem)] rounded-xl border border-border bg-surface p-1.5 text-fg shadow-overlay outline-none", className)}
            {...content}
          ><Inside>{last.current}</Inside></PopoverPrimitive.Content>
        </PopoverPrimitive.Portal>
      ) : null}
    </PopoverPrimitive.Root>
  );
}
