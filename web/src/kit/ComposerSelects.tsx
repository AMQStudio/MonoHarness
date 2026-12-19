import { Check, Flame, Lock, ShieldAlert, Sparkles } from "lucide-react";
import { cn, focusRing } from "../lib/utils";
import { useStore } from "../store";
import { APPROVAL_PRESETS, detectPreset, type ApprovalPreset } from "./approvalMode";
import { useConfig } from "./useConfig";
import { Popover } from "./ui/popover";
import { useT } from "./useT";

/** Quiet text trigger shared by the composer meta row (model · effort · approval). */
export const COMPOSER_META_BUTTON = "inline-flex h-7 items-center text-[12px] text-fg2 transition-colors hover:bg-surface2 hover:text-fg";

/** Composer approval-mode dropdown: the three non-strict presets with distinct icons + short descriptions. */
export function ApprovalModeSelect({
  soulId,
  open,
  onOpenChange,
}: {
  soulId?: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const t = useT();
  const toast = useStore((s) => s.toast);
  const { config, save, setConfig } = useConfig(soulId);
  const detected = detectPreset(config);
  const labels: Record<ApprovalPreset, string> = {
    request: t.approvalRequestLabel,
    auto: t.approvalAutoLabel,
    yolo: t.approvalYoloLabel,
    strict: t.approvalStrictLabel,
  };
  const descriptions: Record<Exclude<ApprovalPreset, "strict">, string> = {
    request: t.approvalRequestShort,
    auto: t.approvalAutoShort,
    yolo: t.approvalYoloShort,
  };
  const icons: Record<ApprovalPreset, React.ReactNode> = {
    request: <Lock className="size-3.5 shrink-0 text-fg2" aria-hidden="true" />,
    auto: <Sparkles className="size-3.5 shrink-0 text-ok" aria-hidden="true" />,
    yolo: <Flame className="size-3.5 shrink-0 text-warn" aria-hidden="true" />,
    strict: <ShieldAlert className="size-3.5 shrink-0 text-err" aria-hidden="true" />,
  };
  const visible = ["request", "auto", "yolo"] as const;
  const activePreset = detected ?? "request";

  function selectPreset(preset: Exclude<ApprovalPreset, "strict">) {
    const next = APPROVAL_PRESETS[preset];
    setConfig((c) => ({
      ...c,
      valve: { ...(typeof c.valve === "object" && c.valve ? (c.valve as Record<string, unknown>) : {}), ...next },
    }));
    onOpenChange(false);
    void save({ valve: { ...next } }).catch((e) => {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    });
  }

  return (
    <div className="inline-flex items-center">
      <Popover
        open={open}
        onOpenChange={onOpenChange}
        side="top"
        align="end"
        sideOffset={4}
        aria-label={t.approvalModeTitle}
        className="mono-pop-in z-50 w-64 max-w-[calc(100vw-2rem)] rounded-xl border border-border bg-surface p-1 shadow-xl"
        trigger={
          <button
            type="button"
            aria-haspopup="menu"
            aria-label={`${t.approvalModeTitle}: ${labels[activePreset]}`}
            title={t.approvalModeTitle}
            className={cn(focusRing, COMPOSER_META_BUTTON, "gap-1 rounded-full border border-border px-2.5")}
          >
            {icons[activePreset]}
            <span>{labels[activePreset]}</span>
          </button>
        }
      >
          {visible.map((id) => (
            <button
              key={id}
              type="button"
              role="menuitemradio"
              aria-checked={activePreset === id}
              onClick={() => selectPreset(id)}
              className={cn(
                "flex w-full items-start gap-2 rounded-lg px-2.5 py-1.5 text-left transition-colors hover:bg-surface2",
                activePreset === id && "bg-surface2 font-medium",
              )}
            >
              <span className="mt-0.5 shrink-0">{icons[id]}</span>
              <span className="min-w-0 flex-1">
                <span className="block text-xs font-medium text-fg">{labels[id]}</span>
                <span className="block text-[11px] leading-snug text-mutedfg">{descriptions[id]}</span>
              </span>
              {activePreset === id ? <Check className="mt-0.5 size-3.5 shrink-0 text-accent" aria-hidden="true" /> : null}
            </button>
          ))}
      </Popover>
    </div>
  );
}

/** Composer thinking-effort dropdown with concise descriptions (no icons needed), dynamically filtered per model. */
export function EffortSelect({
  values,
  value,
  onChange,
  open,
  onOpenChange,
}: {
  values: string[];
  value: string;
  onChange: (effort: string) => void;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const t = useT();
  const labels: Record<string, string> = {
    off: t.effortOff,
    minimal: t.effortMinimal,
    low: t.effortLow,
    medium: t.effortMedium,
    high: t.effortHigh,
    xhigh: t.effortXHigh,
    max: t.effortMax,
  };
  const descriptions: Record<string, string> = {
    off: t.effortOffDesc,
    minimal: t.effortMinimalDesc,
    low: t.effortLowDesc,
    medium: t.effortMediumDesc,
    high: t.effortHighDesc,
    xhigh: t.effortXHighDesc,
    max: t.effortMaxDesc,
  };
  const currentLabel = labels[value] ?? value;

  return (
    <div className="inline-flex items-center">
      <Popover
        open={open}
        onOpenChange={onOpenChange}
        side="top"
        align="end"
        sideOffset={4}
        aria-label={t.effort}
        className="mono-pop-in thin-scroll z-50 max-h-72 w-64 max-w-[calc(100vw-2rem)] overflow-y-auto rounded-xl border border-border bg-surface p-1 shadow-xl"
        trigger={
          <button
            type="button"
            aria-haspopup="menu"
            aria-label={`${t.effort}: ${currentLabel}`}
            title={t.effort}
            className={cn(focusRing, COMPOSER_META_BUTTON, "rounded-md px-1.5 text-mutedfg")}
          >
            {currentLabel}
          </button>
        }
      >
          {values.map((v) => {
            const selected = v === value;
            return (
              <button
                key={v}
                type="button"
                role="menuitemradio"
                aria-checked={selected}
                onClick={() => {
                  onChange(v);
                  onOpenChange(false);
                }}
                className={cn(
                  "flex w-full items-start justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left transition-colors hover:bg-surface2",
                  selected && "bg-surface2 font-medium",
                )}
              >
                <span className="min-w-0 flex-1">
                  <span className="block text-xs font-medium text-fg">{labels[v] ?? v}</span>
                  {descriptions[v] ? (
                    <span className="block text-[11px] leading-snug text-mutedfg">{descriptions[v]}</span>
                  ) : null}
                </span>
                {selected ? <Check className="mt-0.5 size-3.5 shrink-0 text-accent" aria-hidden="true" /> : null}
              </button>
            );
          })}
      </Popover>
    </div>
  );
}
