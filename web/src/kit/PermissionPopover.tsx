import { Check, Shield, ShieldOff } from "lucide-react";
import { useStore } from "../store";
import { cn, focusRing } from "../lib/utils";
import { APPROVAL_PRESETS, detectPreset, presetText, type ApprovalPreset } from "./approvalMode";
import { Button } from "./ui/button";
import { Popover } from "./ui/popover";
import { useConfig } from "./useConfig";
import { useT } from "./useT";

const OFFERED: ApprovalPreset[] = ["request", "auto", "never_ask"];

/** When the assistant stops to ask. The words say what the server does in each mode. */
export function PermissionPopover({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const t = useT();
  const soulId = useStore((s) => s.activeSoulId) ?? undefined;
  const toast = useStore((s) => s.toast);
  const { config, save, setConfig } = useConfig(soulId);
  const current = detectPreset(config) ?? "request";
  const text = presetText(t);
  const Icon = current === "never_ask" ? ShieldOff : Shield;
  const choose = (preset: ApprovalPreset) => {
    onOpenChange(false);
    const valve = APPROVAL_PRESETS[preset];
    const before = config;
    setConfig((c) => ({ ...c, valve: { ...(c.valve as object | undefined), ...valve } }));
    void save({ valve }).catch((e: unknown) => {
      setConfig(() => before);
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    });
  };
  return (
    <Popover
      open={open}
      onOpenChange={onOpenChange}
      side="top"
      align="start"
      aria-label={t.permissionTitle}
      data-testid="permission-popover"
      className="thin-scroll max-h-(--radix-popover-content-available-height) w-80 overflow-y-auto"
      trigger={
        <Button variant="ghost" size="sm" data-testid="permission-button" aria-haspopup="menu" aria-label={`${t.permissionTitle}: ${text[current].label}`} className="px-2 font-normal">
          <Icon className={cn(current === "never_ask" && "text-warn")} aria-hidden="true" />
          <span className="max-md:hidden">{text[current].label}</span>
          <span className="md:hidden">{text[current].short}</span>
        </Button>
      }
    >
      <p className="px-2 pt-1.5 pb-1 text-xs text-mutedfg">{t.permissionTitle}</p>
      {OFFERED.map((preset) => (
        <button key={preset} type="button" role="menuitemradio" aria-checked={preset === current} onClick={() => choose(preset)} className={cn(focusRing, "flex w-full items-center gap-2 rounded-md px-2 py-2 text-left hover:bg-hover")}>
          <span className="min-w-0 flex-1">
            <span className="block text-sm text-fg">{text[preset].label}</span>
            <span className="block text-xs text-mutedfg">{text[preset].hint}</span>
          </span>
          {preset === current ? <Check className="size-4 shrink-0" aria-hidden="true" /> : null}
        </button>
      ))}
    </Popover>
  );
}
