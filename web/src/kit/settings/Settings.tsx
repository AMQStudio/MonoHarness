import { ArrowLeft, Bot, Cpu, Puzzle, Shield, SlidersHorizontal, Terminal, type LucideIcon } from "lucide-react";
import { useEffect, useRef, type ReactNode } from "react";
import { Guard } from "../ui/guard";
import { SETTINGS_SECTIONS, useStore, type DeploymentMode, type SettingsSection } from "../../store";
import type { Dictionary } from "../../i18n";
import { Button } from "../ui/button";
import { Row } from "../ui/row";
import { useFocusReturn } from "../ui/useFocusReturn";
import { useT } from "../useT";
import { Advanced } from "./Advanced";
import { Assistants } from "./Assistants";
import { General } from "./General";
import { Models } from "./Models";
import { Permissions } from "./Permissions";
import { Plugins } from "./Plugins";

const ICONS: Record<SettingsSection, LucideIcon> = {
  general: SlidersHorizontal, models: Cpu, assistants: Bot, permissions: Shield, plugins: Puzzle, advanced: Terminal,
};
const PAGES: Record<SettingsSection, () => ReactNode> = {
  general: General, models: Models, assistants: Assistants, permissions: Permissions, plugins: Plugins, advanced: Advanced,
};

export function sectionLabel(id: SettingsSection, t: Dictionary, managed = false): string {
  const labels: Record<SettingsSection, string> = {
    general: t.setGeneral, models: managed ? t.setModels : t.setProviders, assistants: t.setAssistants, permissions: t.setPermissions, plugins: t.plugins, advanced: t.setAdvanced,
  };
  return labels[id];
}

/** On a phone the sections are a strip that scrolls sideways; the open one stays in view. */
const showInStrip = (item: HTMLLIElement | null) => item?.scrollIntoView?.({ block: "nearest", inline: "center" });

/** Settings as a page: sections beside it, or above it on phones. */
export function Settings({ visibleSections, headerSlot, deploymentMode }: {
  visibleSections?: SettingsSection[];
  headerSlot?: ReactNode;
  deploymentMode?: DeploymentMode;
}) {
  const t = useT();
  const storeMode = useStore((s) => s.deploymentMode);
  const managed = (deploymentMode ?? storeMode) === "managed";
  const open = useStore((s) => s.settingsOpen);
  const wanted = useStore((s) => s.settingsSection);
  const item = useStore((s) => s.settingsItem);
  const setSettings = useStore((s) => s.setSettings);
  const dialogOpen = useStore((s) => s.connectModelOpen || s.assistantForm !== null);
  const page = useRef<HTMLDivElement>(null);

  const sections = SETTINGS_SECTIONS.filter((id) => (!managed || id !== "advanced") && (!visibleSections || visibleSections.includes(id)));
  const current = sections.includes(wanted) ? wanted : sections[0];

  useFocusReturn(open, page);

  useEffect(() => {
    if (!open) return;
    page.current?.scrollTo?.({ top: 0 });
  }, [open, current, item]);
  useEffect(() => {
    if (!open || dialogOpen) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape" && !e.defaultPrevented) setSettings(false); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, dialogOpen, setSettings]);

  if (!open || !current) return null;
  const Current = PAGES[current];
  return (
    <div data-testid="settings-page" className="fixed inset-0 z-40 flex flex-col bg-sidebar text-fg md:flex-row md:p-2.5 md:pl-0">
      <nav aria-label={t.settings} className="shrink-0 bg-sidebar md:w-66 md:p-2">
        <div className="flex items-center gap-1 px-2 pt-2 md:block md:p-0">
          <Button variant="ghost" className="max-md:size-10 max-md:p-0 md:w-full md:justify-start md:px-2 md:font-normal" aria-label={t.setBack} onClick={() => setSettings(false)}>
            <ArrowLeft aria-hidden="true" /><span className="max-md:hidden">{t.setBack}</span>
          </Button>
          <p className="text-base font-semibold md:px-2 md:pt-3 md:pb-2.5">{t.settings}</p>
          {headerSlot}
        </div>
        <ul className="no-scrollbar flex overflow-x-auto px-2 py-1 md:block md:space-y-0 md:p-0">
          {sections.map((id) => {
            const Icon = ICONS[id];
            return (
              <li key={id} ref={id === current ? showInStrip : undefined} className="shrink-0">
                <Row icon={<Icon aria-hidden="true" />} active={id === current} aria-current={id === current ? "page" : undefined} data-testid={`settings-${id}`} onClick={() => setSettings(true, id)}>
                  {sectionLabel(id, t, managed)}
                </Row>
              </li>
            );
          })}
        </ul>
      </nav>
      <main ref={page} className="thin-scroll min-h-0 min-w-0 flex-1 overflow-y-auto bg-canvas md:rounded-2xl">
        <div className="mx-auto max-w-[688px] px-4 pt-6 pb-16 md:pt-12"><Guard of={current}><Current /></Guard></div>
      </main>
    </div>
  );
}
