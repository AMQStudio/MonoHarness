import { ArrowLeft } from "lucide-react";
import { useCallback, useState, type ReactNode } from "react";
import type { PluginInfo } from "../../api/types";
import type { Dictionary } from "../../i18n";
import { cn } from "../../lib/utils";
import { useStore } from "../../store";
import { Button } from "../ui/button";
import { Switch } from "../ui/switch";
import { useT } from "../useT";

export function errorText(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

/** Plugins that give abilities, and those that link one account to one assistant. */
export function byKind(plugins: PluginInfo[], t: Dictionary) {
  const links = plugins.filter((p) => (p.kind ? p.kind === "link" : p.assistant_scope === "per_assistant"));
  return [
    { title: t.abilities, hint: t.abilitiesHint, plugins: plugins.filter((p) => !links.includes(p)) },
    { title: t.links, hint: t.linksHint, plugins: links },
  ].filter((group) => group.plugins.length > 0);
}

/** Title and lead of a settings page. `back` leads from the page of one thing to its list. */
export function Page({ title, lead, icon, back, children }: {
  title: string;
  lead?: string;
  icon?: ReactNode;
  back?: { label: string; onClick: () => void };
  children: ReactNode;
}) {
  return (
    <div className="space-y-5">
      <header>
        {back ? (
          <Button variant="ghost" size="sm" className="mb-3 -ml-2.5" onClick={back.onClick}>
            <ArrowLeft aria-hidden="true" />{back.label}
          </Button>
        ) : null}
        <h1 className="flex items-center gap-3 text-[22px] leading-7 font-semibold text-fg">{icon}<span className="min-w-0 break-words">{title}</span></h1>
        {lead ? <p className="mt-2 text-mutedfg">{lead}</p> : null}
      </header>
      {children}
    </div>
  );
}

export function Section({ title, hint, action, children, testId }: { title: string; hint?: string; action?: ReactNode; children: ReactNode; testId?: string }) {
  return (
    <section data-testid={testId} className="pt-4 first:pt-0">
      <div className="flex min-h-8 items-center justify-between gap-3 px-3 pb-1">
        <h2 className="text-sm font-medium text-mutedfg">{title}</h2>
        {action}
      </div>
      {hint ? <p className="mb-2 px-3 text-xs leading-[18px] text-mutedfg">{hint}</p> : null}
      <div className="rounded-2xl bg-surface2 px-4 empty:hidden">{children}</div>
    </section>
  );
}

/**
 * One setting or one thing in a list. The control moves below the text on phones when `stack` is
 * set, and wherever too little room is left for the text.
 */
export function SettingRow({ icon, label, hint, error, stack, children, testId }: {
  icon?: ReactNode;
  label: ReactNode;
  hint?: ReactNode;
  error?: ReactNode;
  stack?: boolean;
  children?: ReactNode;
  testId?: string;
}) {
  return (
    <div data-testid={testId} className={cn("flex min-h-13 gap-x-4 gap-y-2.5 py-2.5", stack ? "flex-col md:flex-row md:items-center" : "flex-wrap items-center")}>
      {icon ? <span className="flex size-7 shrink-0 items-center justify-center">{icon}</span> : null}
      <div className="min-w-16 flex-1">
        <div className="break-words text-fg">{label}</div>
        {error ? <p role="alert" className="mt-0.5 text-xs leading-[18px] break-words text-err">{error}</p> : null}
        {hint ? <div className="mt-0.5 text-xs leading-[18px] break-words text-mutedfg">{hint}</div> : null}
      </div>
      {children ? <div className={cn("flex items-center gap-3", stack ? "min-w-0 md:max-w-[60%] md:shrink-0" : "shrink-0")}>{children}</div> : null}
    </div>
  );
}

/**
 * Runs one change at a time. The control keeps showing the value in force: a wanted value is shown
 * only while its request runs, and a failure takes it back and leaves the reason.
 */
export function useChange<T>() {
  const t = useT();
  const [wanted, setWanted] = useState<{ value: T } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const run = useCallback(async (value: T, save: () => Promise<unknown>): Promise<boolean> => {
    setWanted({ value });
    setError(null);
    try {
      await save();
      return true;
    } catch (e) {
      setError(t.setNotSaved.replace("{reason}", errorText(e, t.errorGeneric)));
      return false;
    } finally {
      setWanted(null);
    }
  }, [t]);
  return { wanted, error, busy: wanted !== null, run };
}

/** A switch that saves at once. `error` of a blocked switch says why it cannot be used. */
export function SwitchRow({ checked, onSave, label, hint, icon, disabled, blocked, name, testId, extra }: {
  checked: boolean;
  onSave: (next: boolean) => Promise<unknown>;
  label: ReactNode;
  /** Accessible name when `label` is not plain text. */
  name?: string;
  hint?: ReactNode;
  icon?: ReactNode;
  disabled?: boolean;
  blocked?: string;
  testId?: string;
  extra?: ReactNode;
}) {
  const { wanted, error, busy, run } = useChange<boolean>();
  const shown = wanted ? wanted.value : checked;
  return (
    <SettingRow icon={icon} label={label} hint={blocked ?? hint} error={error} testId={testId ? `${testId}-row` : undefined}>
      {extra}
      <Switch checked={shown} label={name ?? String(label)} disabled={disabled || busy || blocked !== undefined} testId={testId} onChange={() => void run(!shown, () => onSave(!shown))} />
    </SettingRow>
  );
}

export function useManaged(): boolean {
  return useStore((s) => s.deploymentMode) === "managed";
}

export function Empty({ children }: { children: ReactNode }) {
  return <p className="py-4 text-sm text-mutedfg">{children}</p>;
}
