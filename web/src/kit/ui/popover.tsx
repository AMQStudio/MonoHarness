import * as PopoverPrimitive from "@radix-ui/react-popover";
import type { ComponentPropsWithoutRef, ReactElement } from "react";

/** Radix popover anchored to `trigger` (portalled; Escape, outside-click, collision and focus return built in). */
export function Popover({
  open, onOpenChange, trigger, ...content
}: {
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  trigger: ReactElement;
} & ComponentPropsWithoutRef<typeof PopoverPrimitive.Content>) {
  return (
    <PopoverPrimitive.Root open={open} onOpenChange={onOpenChange}>
      <PopoverPrimitive.Trigger asChild>{trigger}</PopoverPrimitive.Trigger>
      <PopoverPrimitive.Portal>
        <PopoverPrimitive.Content role="menu" collisionPadding={8} {...content} />
      </PopoverPrimitive.Portal>
    </PopoverPrimitive.Root>
  );
}
