import { cn } from "../../lib/utils";

/** On/off control; `label` is its accessible name. */
export function Switch({ id, checked, label, onChange, disabled, testId, className }: {
  id?: string;
  checked: boolean;
  label: string;
  onChange: () => void;
  disabled?: boolean;
  testId?: string;
  className?: string;
}) {
  return (
    <button
      type="button"
      id={id}
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      data-testid={testId}
      onClick={onChange}
      className={cn("inline-flex h-6 w-[38px] shrink-0 items-center rounded-full p-1 transition-colors disabled:opacity-50", checked ? "bg-accent" : "bg-control hover:bg-mutedfg", className)}
    >
      <span className={cn("size-4 rounded-full transition-transform", checked ? "translate-x-3.5 bg-accentfg" : "bg-surface")} />
    </button>
  );
}
