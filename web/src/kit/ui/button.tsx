import { cva, type VariantProps } from "class-variance-authority";
import type { ButtonHTMLAttributes, Ref } from "react";
import { cn } from "../../lib/utils";

export const buttonVariants = cva(
  // The ::after box widens the touch target of small buttons without moving the layout.
  "relative inline-flex shrink-0 items-center justify-center gap-1.5 rounded-full border text-sm font-medium whitespace-nowrap transition-[color,background-color,border-color,opacity,scale] active:scale-[0.97] select-none disabled:pointer-events-none disabled:opacity-50 pointer-coarse:after:absolute pointer-coarse:after:-inset-x-0.5 pointer-coarse:after:-inset-y-1.5 [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4",
  {
    variants: {
      variant: {
        default: "border-transparent bg-accent text-accentfg hover:bg-accent/85 active:bg-accent/75",
        outline: "border-transparent bg-fg/8 text-fg hover:bg-fg/14 active:bg-fg/20",
        ghost: "border-transparent text-fg2 hover:bg-hover hover:text-fg active:bg-border aria-expanded:bg-hover aria-expanded:text-fg",
        destructive: "border-err/40 text-err hover:bg-err/10 active:bg-err/20",
      },
      size: {
        default: "h-9 px-3.5 max-md:h-11",
        sm: "h-8 px-3 max-md:h-11",
        xs: "h-7 px-2.5 text-xs [&_svg:not([class*='size-'])]:size-3.5",
        icon: "size-8 max-md:size-11",
        "icon-sm": "size-7",
      },
    },
    defaultVariants: { variant: "default", size: "default" },
  },
);

export type ButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & VariantProps<typeof buttonVariants> & { ref?: Ref<HTMLButtonElement> };

export function Button({ className, variant, size, type = "button", ...props }: ButtonProps) {
  return <button type={type} data-slot="button" className={cn(buttonVariants({ variant, size, className }))} {...props} />;
}

/** A button that shows only an icon: `label` is its accessible name and tooltip. */
export function IconButton({ label, variant = "ghost", size = "icon", ...props }: ButtonProps & { label: string }) {
  return <Button variant={variant} size={size} aria-label={label} title={label} {...props} />;
}
