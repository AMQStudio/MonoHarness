import { CalendarClock, LayoutGrid, MessageCircle, Puzzle, Settings } from "lucide-react";
import { useRef, useState, type CSSProperties, type ReactNode } from "react";
import type { PluginContribution } from "../api/types";
import { PHONE, useMedia } from "../lib/useMedia";
import { cn } from "../lib/utils";
import { useStore } from "../store";
import { PluginIcon } from "./PluginIcon";
import { panelKey } from "./SidePanel";
import { Popover } from "./ui/popover";
import { MenuItem } from "./ui/row";
import { useMark } from "./ui/tabs";
import { useT } from "./useT";

/** Counts distinct conversations that have unread messages. */
export function countUnreadChats(unreadPlaces: Record<string, number>, excludePlace?: string | null): number {
  let count = 0;
  for (const [place, n] of Object.entries(unreadPlaces)) {
    if (place !== excludePlace && n > 0) count += 1;
  }
  return count;
}

const ITEM =
  "relative z-10 flex min-h-12 min-w-0 flex-col items-center justify-center gap-0.5 rounded-full px-1 py-1.5 text-center text-[11px] leading-[14px] font-medium whitespace-nowrap text-fg2 transition-colors -outline-offset-2 hover:bg-fg/6 hover:text-fg active:scale-[0.97] @min-[300px]:text-[11.5px] aria-[current=page]:font-semibold aria-[current=page]:text-fg [&>svg]:size-[19px] [&>svg]:shrink-0";

/**
 * Floating round navigation pill. On desktop it floats over the lower edge of the sidebar;
 * on phones it anchors the four app tabs across Chats, Scheduled, Apps, and Settings.
 */
export function BottomNav() {
  const t = useT();
  const phone = useMedia(PHONE);
  const contributions = useStore((s) => s.contributions);
  const panel = useStore((s) => s.panel);
  const scheduled = useStore((s) => s.scheduledPage !== null);
  const settingsOpen = useStore((s) => s.settingsOpen);
  const settingsMenu = useStore((s) => s.settingsMenu);
  const settingsSection = useStore((s) => s.settingsSection);
  const unreadCount = useStore((s) => countUnreadChats(s.unreadPlaces));
  const openScheduled = useStore((s) => s.openScheduled);
  const openPanel = useStore((s) => s.openPanel);
  const setSettings = useStore((s) => s.setSettings);
  const openSettingsMenu = useStore((s) => s.openSettingsMenu);
  const closeChat = useStore((s) => s.closeChat);
  const [more, setMore] = useState(false);
  const mark = useRef<HTMLSpanElement | null>(null);

  const views = [...(contributions?.chat_panels ?? []), ...(contributions?.sidebar_views ?? [])];
  const onApps = settingsOpen && !settingsMenu && settingsSection === "plugins";
  const onSettings = settingsOpen && (settingsMenu || settingsSection !== "plugins");
  const onChats = phone && !scheduled && !settingsOpen;
  const activeViewKey = !scheduled && !settingsOpen ? views.find((v) => panel === panelKey(v)) : undefined;

  const currentKey = onChats
    ? "chats"
    : scheduled
      ? "scheduled"
      : onApps
        ? "apps"
        : onSettings
          ? "settings"
          : activeViewKey
            ? panelKey(activeViewKey)
            : undefined;
  useMark(mark, currentKey);

  const go = (run: () => void) => () => { run(); setMore(false); };
  const labelClass = !phone && views.length > 0 ? "max-w-full truncate @max-[268px]:sr-only" : "max-w-full truncate @max-[236px]:sr-only";
  const item = (key: string, label: string, icon: ReactNode, on: boolean, run: () => void, badge?: number) => (
    <button
      key={key}
      type="button"
      title={label}
      aria-current={on ? "page" : undefined}
      onClick={go(run)}
      className={cn(ITEM, !phone && views.length > 0 ? "@max-[268px]:gap-0" : "@max-[236px]:gap-0")}
    >
      <span className="relative inline-flex items-center justify-center [&>svg]:size-[19px]">
        {icon}
        {badge && badge > 0 ? (
          <span
            aria-hidden="true"
            data-testid="nav-unread-badge"
            className="absolute -top-2 -right-3 grid h-[18px] min-w-[18px] place-items-center rounded-full bg-accent px-1 text-[11px] leading-none font-semibold text-accentfg tabular-nums"
          >
            {badge > 99 ? "99+" : badge}
          </span>
        ) : null}
      </span>
      <span className={labelClass}>{label}</span>
      {badge && badge > 0 ? <span className="sr-only">, {t.unreadChats.replace("{n}", String(badge))}</span> : null}
    </button>
  );

  const view = (v: PluginContribution) => ({
    key: panelKey(v),
    label: v.title,
    icon: <PluginIcon id={v.plugin_id} name={v.plugin_name} symbol={v.icon} size={19} />,
    on: !scheduled && !settingsOpen && panel === panelKey(v),
    run: () => openPanel(panelKey(v)),
  });
  const first = !phone && views.length === 1 ? view(views[0]) : null;
  const fadeFrom = phone && !onChats ? "var(--canvas)" : "var(--sidebar)";

  return (
    <>
      <div
        aria-hidden="true"
        style={{ "--fade-from": fadeFrom } as CSSProperties}
        className={cn(
          "mono-fade-bottom pointer-events-none inset-x-0 bottom-0",
          phone ? "fixed z-25 h-[calc(94px+env(safe-area-inset-bottom,0px))]" : "absolute z-10 h-[92px]",
        )}
      />
      <div
        role="navigation"
        aria-label={t.settings}
        data-testid="bottom-nav"
        className={cn(
          "@container mono-glass grid auto-cols-fr grid-flow-col items-center gap-0.5 rounded-full p-1",
          phone
            ? "fixed inset-x-[10px] bottom-[calc(10px+env(safe-area-inset-bottom,0px))] z-30"
            : "absolute inset-x-[10px] bottom-[10px] z-20",
        )}
      >
        <span
          ref={mark}
          hidden
          aria-hidden="true"
          className="pointer-events-none absolute origin-left rounded-full bg-fg/10 dark:bg-white/14"
        />
        {phone ? item("chats", t.chatList, <MessageCircle aria-hidden="true" />, onChats, closeChat, unreadCount) : null}
        {item("scheduled", t.scheduled, <CalendarClock aria-hidden="true" />, scheduled, () => openScheduled({}))}
        {item("apps", t.plugins, <Puzzle aria-hidden="true" />, onApps, () => setSettings(true, "plugins"))}
        {first ? item(first.key, first.label, first.icon, first.on, first.run) : !phone && views.length > 1 ? (
          <Popover
            open={more}
            onOpenChange={setMore}
            side="top"
            align="center"
            className="w-60"
            trigger={
              <button type="button" title={t.morePluginViews} aria-haspopup="menu" className={cn(ITEM, "@max-[268px]:gap-0")}>
                <LayoutGrid aria-hidden="true" />
                <span className={labelClass}>{t.morePluginViews}</span>
              </button>
            }
          >
            {views.map(view).map((v) => <MenuItem key={v.key} icon={v.icon} active={v.on} onClick={go(v.run)}>{v.label}</MenuItem>)}
          </Popover>
        ) : null}
        {item(
          "settings",
          t.settings,
          <Settings aria-hidden="true" />,
          onSettings,
          phone ? openSettingsMenu : () => setSettings(true),
        )}
      </div>
    </>
  );
}
