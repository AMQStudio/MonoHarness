import { ArrowLeft, Bot, ChevronRight, Cpu, Puzzle, Shield, SlidersHorizontal, Terminal, type LucideIcon } from "lucide-react";
import { useEffect, useRef, type ReactNode } from "react";
import { PHONE, useMedia } from "../../lib/useMedia";
import { SETTINGS_SECTIONS, useStore, type DeploymentMode, type SettingsSection } from "../../store";
import type { Dictionary } from "../../i18n";
import type { SettingsLink } from "../index";
import { Button, IconButton } from "../ui/button";
import { Guard } from "../ui/guard";
import { Cell, List } from "../ui/list";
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

/** Settings as a full page on desktop; on phones, grouped rows and section sub-pages above the tab bar. */
export function Settings({ visibleSections, links = [], deploymentMode }: {
  visibleSections?: SettingsSection[];
  links?: SettingsLink[];
  deploymentMode?: DeploymentMode;
}) {
  const t = useT();
  const phone = useMedia(PHONE);
  const storeMode = useStore((s) => s.deploymentMode);
  const managed = (deploymentMode ?? storeMode) === "managed";
  const open = useStore((s) => s.settingsOpen);
  const menu = useStore((s) => s.settingsMenu);
  const wanted = useStore((s) => s.settingsSection);
  const item = useStore((s) => s.settingsItem);
  const setSettings = useStore((s) => s.setSettings);
  const openSettingsMenu = useStore((s) => s.openSettingsMenu);
  const dialogOpen = useStore((s) => s.connectModelOpen || s.assistantForm !== null);
  const page = useRef<HTMLDivElement>(null);

  const sections = SETTINGS_SECTIONS.filter((id) => (!managed || id !== "advanced") && (!visibleSections || visibleSections.includes(id)));
  const current = sections.includes(wanted) ? wanted : sections[0];

  useFocusReturn(open && !phone, page);

  useEffect(() => {
    if (!open) return;
    page.current?.scrollTo?.({ top: 0 });
  }, [open, menu, current, item]);
  useEffect(() => {
    if (!open || dialogOpen || phone) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape" && !e.defaultPrevented) setSettings(false); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, dialogOpen, phone, setSettings]);

  if (!open || !current) return null;
  const Current = PAGES[current];

  if (phone) {
    if (menu) {
      const mainSections = sections.filter((id) => id !== "plugins" && id !== "advanced");
      const extraSections = sections.filter((id) => id === "advanced");
      const row = (id: SettingsSection) => {
        const Icon = ICONS[id];
        return (
          <Cell
            key={id}
            testId={`settings-${id}`}
            icon={<Icon aria-hidden="true" />}
            title={sectionLabel(id, t, managed)}
            value={<ChevronRight className="size-4 text-mutedfg" aria-hidden="true" />}
            onClick={() => setSettings(true, id)}
          />
        );
      };
      return (
        <div data-testid="settings-page" className="fixed inset-0 z-20 flex flex-col bg-canvas text-fg">
          <main
            ref={page}
            className="thin-scroll min-h-0 flex-1 overflow-y-auto pt-[calc(18px+env(safe-area-inset-top,0px))] pr-[calc(16px+env(safe-area-inset-right,0px))] pb-[calc(96px+env(safe-area-inset-bottom,0px))] pl-[calc(16px+env(safe-area-inset-left,0px))]"
          >
            <div className="mx-auto max-w-[688px] space-y-5">
              <h1 className="px-1 text-[22px] leading-7 font-semibold text-fg">{t.settings}</h1>
              {mainSections.length > 0 ? <List testId="settings-groups-main">{mainSections.map(row)}</List> : null}
              {extraSections.length > 0 ? <List testId="settings-groups-extra">{extraSections.map(row)}</List> : null}
              {links.length > 0 ? (
                <List testId="settings-links">
                  {links.map((link) => <Cell key={link.label} icon={link.icon} title={link.label} value={<ChevronRight className="size-4 text-mutedfg" aria-hidden="true" />} onClick={link.onOpen} />)}
                </List>
              ) : null}
            </div>
          </main>
        </div>
      );
    }

    const showBack = current !== "plugins" && !item;
    return (
      <div data-testid="settings-page" className="fixed inset-0 z-20 flex flex-col bg-canvas text-fg">
        {showBack ? (
          <div className="pointer-events-none fixed inset-x-0 top-0 z-30 flex items-center pt-[calc(10px+env(safe-area-inset-top,0px))] pb-2 pl-[calc(12px+env(safe-area-inset-left,0px))]">
            <div aria-hidden="true" className="mono-fade-top pointer-events-none absolute inset-x-0 top-0 -z-10 h-[calc(100%+18px)]" />
            <IconButton
              label={t.backToSettings}
              onClick={openSettingsMenu}
              className="mono-glass pointer-events-auto size-11 text-fg2 hover:text-fg"
            >
              <ArrowLeft aria-hidden="true" />
            </IconButton>
          </div>
        ) : null}
        <main
          ref={page}
          className={`thin-scroll min-h-0 flex-1 overflow-y-auto pr-[calc(16px+env(safe-area-inset-right,0px))] pb-[calc(96px+env(safe-area-inset-bottom,0px))] pl-[calc(16px+env(safe-area-inset-left,0px))] ${showBack ? "pt-[calc(68px+env(safe-area-inset-top,0px))]" : "pt-[calc(18px+env(safe-area-inset-top,0px))]"}`}
        >
          <div className="mx-auto max-w-[688px]"><Guard of={current}><Current /></Guard></div>
        </main>
      </div>
    );
  }

  return (
    <div data-testid="settings-page" className="fixed inset-0 z-40 flex bg-sidebar p-2.5 pl-0 text-fg">
      <nav aria-label={t.settings} className="w-66 shrink-0 bg-sidebar p-2">
        <div className="block">
          <Button variant="ghost" className="w-full justify-start px-2 font-normal" aria-label={t.setBack} onClick={() => setSettings(false)}>
            <ArrowLeft aria-hidden="true" /><span>{t.setBack}</span>
          </Button>
          <p className="px-2 pt-3 pb-2.5 text-base font-semibold">{t.settings}</p>
        </div>
        <ul className="space-y-0">
          {sections.map((id) => {
            const Icon = ICONS[id];
            return (
              <li key={id} className="shrink-0">
                <Row icon={<Icon aria-hidden="true" />} active={id === current} aria-current={id === current ? "page" : undefined} data-testid={`settings-${id}`} onClick={() => setSettings(true, id)}>
                  {sectionLabel(id, t, managed)}
                </Row>
              </li>
            );
          })}
        </ul>
        {links.length > 0 ? (
          <ul className="mt-3 border-t border-border pt-3" data-testid="settings-links">
            {links.map((link) => <li key={link.label}><Row icon={link.icon} onClick={link.onOpen}>{link.label}</Row></li>)}
          </ul>
        ) : null}
      </nav>
      <main ref={page} className="thin-scroll min-h-0 min-w-0 flex-1 overflow-y-auto rounded-2xl bg-canvas">
        <div className="mx-auto max-w-[688px] px-4 pt-12 pb-16"><Guard of={current}><Current /></Guard></div>
      </main>
    </div>
  );
}
