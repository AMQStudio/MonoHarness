import { Check, ChevronDown } from "lucide-react";
import { effortInUse, modelInUse } from "../lib/models";
import { cn } from "../lib/utils";
import { useStore } from "../store";
import type { Dictionary } from "../i18n";
import { ProviderLogo, formatModelName, formatProviderName } from "./ProviderBrand";
import { Button } from "./ui/button";
import { Popover } from "./ui/popover";
import { MenuItem } from "./ui/row";
import { Segmented } from "./ui/tabs";
import { useT } from "./useT";

/** The level most models start with; the button names only another one. */
const USUAL_EFFORT = "medium";

export function effortLabel(level: string, t: Dictionary): string {
  const labels: Record<string, string> = {
    off: t.effortOff, none: t.effortOff, minimal: t.effortMinimal, low: t.effortLow, medium: t.effortMedium,
    high: t.effortHigh, xhigh: t.effortXHigh, max: t.effortMax,
  };
  return labels[level] ?? level;
}

/** Model and thinking level of the next message. The model stays with the assistant. */
export function ModelPopover({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const t = useT();
  const models = useStore((s) => s.models);
  const providers = useStore((s) => s.providers);
  const alias = useStore((s) => modelInUse(s).alias);
  const model = models.find((m) => m.alias === alias);
  const effort = useStore(effortInUse);
  const setComposerModel = useStore((s) => s.setComposerModel);
  const setComposerEffort = useStore((s) => s.setComposerEffort);
  const updateSoul = useStore((s) => s.updateSoul);
  const activeSoul = useStore((s) => s.souls.find((x) => x.id === s.activeSoulId));

  const levels = model?.efforts ?? [];
  const name = alias ? model?.display_name || formatModelName(alias) : t.chooseModel;
  const level = effort && effort !== USUAL_EFFORT ? effortLabel(effort, t) : "";
  const groups = Map.groupBy(models.filter((m) => !m.retired || m.alias === alias), (m) => m.provider ?? "");
  const choose = (next: string) => {
    onOpenChange(false);
    setComposerModel(next);
    if (activeSoul && next !== activeSoul.model) void updateSoul(activeSoul.id, { model: next });
  };
  return (
    <Popover
      open={open}
      onOpenChange={onOpenChange}
      side="top"
      align="end"
      aria-label={t.model}
      data-testid="model-popover"
      className="flex max-h-(--radix-popover-content-available-height) w-80 flex-col"
      trigger={
        <Button variant="ghost" size="sm" data-testid="model-button" aria-haspopup="menu" aria-label={`${t.model}: ${[name, level].filter(Boolean).join(", ")}`} className="min-w-0 shrink! px-2 font-normal">
          <span className="truncate">{name}</span>
          {level ? <span className="shrink-0 text-mutedfg max-md:hidden">{level}</span> : null}
          <ChevronDown aria-hidden="true" />
        </Button>
      }
    >
      <div className="thin-scroll min-h-0 overflow-y-auto">
        {models.length === 0 ? <p className="px-2 py-1.5 text-sm text-mutedfg">{t.noModels}</p> : null}
        {[...groups].map(([provider, list]) => (
          <div key={provider} role="group" aria-label={provider ? formatProviderName(provider, providers.find((p) => p.id === provider)?.name) : t.model}>
            <p className="px-2 pt-1.5 pb-1 text-xs text-mutedfg">{provider ? formatProviderName(provider, providers.find((p) => p.id === provider)?.name) : t.model}</p>
            {list.map((m) => (
              <MenuItem
                key={m.alias}
                role="menuitemradio"
                aria-checked={m.alias === alias}
                icon={<ProviderLogo id={m.alias} size={16} />}
                trailing={m.alias === alias ? <Check aria-hidden="true" /> : null}
                className={cn("text-fg", m.alias === alias && "font-medium")}
                onClick={() => choose(m.alias)}
              >{m.display_name || formatModelName(m.alias)}</MenuItem>
            ))}
          </div>
        ))}
      </div>
      {levels.length > 0 ? (
        <div className="mt-1 shrink-0 border-t border-border px-2 pt-2 pb-1.5">
          <p className="pb-1.5 text-xs text-mutedfg">{t.effort}</p>
          <Segmented label={t.effort} value={effort} onChange={setComposerEffort} items={levels.map((id) => ({ id, label: effortLabel(id, t) }))} className="flex flex-wrap" />
        </div>
      ) : null}
    </Popover>
  );
}
