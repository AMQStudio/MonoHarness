import type { InputHTMLAttributes, ReactNode, Ref, SelectHTMLAttributes, TextareaHTMLAttributes } from "react";
import { cn } from "../../lib/utils";

/** Look of every text field and select: 3:1 outline, ink when focused, red when invalid. */
const box =
  "w-full min-w-0 rounded-md border border-control bg-surface text-fg transition-colors outline-none placeholder:text-mutedfg hover:border-fg2 focus-visible:border-fg focus-visible:ring-1 focus-visible:ring-fg disabled:pointer-events-none disabled:opacity-50 aria-invalid:border-err aria-invalid:ring-err";
/** 16 px text on phones keeps iOS from zooming into the field. */
const line = "h-9 px-3 text-sm max-md:h-10 max-md:text-[16px]";

export function Input({ className, ...props }: InputHTMLAttributes<HTMLInputElement> & { ref?: Ref<HTMLInputElement> }) {
  return <input data-slot="input" className={cn(box, line, className)} {...props} />;
}

export function Textarea({ className, ...props }: TextareaHTMLAttributes<HTMLTextAreaElement>) {
  return <textarea data-slot="textarea" className={cn(box, "field-sizing-content min-h-16 px-3 py-2 text-sm max-md:text-[16px]", className)} {...props} />;
}

export function Select({ className, ...props }: SelectHTMLAttributes<HTMLSelectElement>) {
  return <select data-slot="select" className={cn(box, line, "cursor-pointer", className)} {...props} />;
}

/** Label, control, and one line below it: the error when there is one, else the hint. */
export function Field({ label, hint, error, children }: { label: string; hint?: ReactNode; error?: ReactNode; children: ReactNode }) {
  return (
    <label className="block min-w-0 space-y-1.5">
      <span className="block text-sm font-medium wrap-anywhere text-fg">{label}</span>
      {children}
      {error ? <span role="alert" className="block text-xs wrap-anywhere text-err">{error}</span> : hint ? <span className="block text-xs wrap-anywhere text-mutedfg">{hint}</span> : null}
    </label>
  );
}
