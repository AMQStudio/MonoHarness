import { CalendarClock, ChevronDown, LogOut, MoreHorizontal, PanelLeft, Pencil, Plug, Plus, Puzzle, Search, Settings, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from "react";
import type { PluginContribution, Soul } from "../api/types";
import { listChats } from "../lib/chatGroups";
import { PHONE, useMedia } from "../lib/useMedia";
import { useStay } from "./ui/stay";
import { useGlide } from "./ui/useGlide";
import { useListSwipe } from "./ui/useSwipe";
import { cn, modHintCombo, modShiftHintCombo } from "../lib/utils";
import { chatsOf } from "../lib/requests";
import { useStore } from "../store";
import { AssistantForm } from "./AssistantForm";
import { BotAvatar } from "./BotAvatar";
import { BrandLockup } from "./Brand";
import { useChatMenu, type ChatRef } from "./ChatMenu";
import { ChatRow } from "./ChatRow";
import { PluginIcon } from "./PluginIcon";
import { ResizeHandle } from "./ResizeHandle";
import { panelKey } from "./SidePanel";
import { IconButton } from "./ui/button";
import { Popover } from "./ui/popover";
import { MenuItem, Row, Shortcut } from "./ui/row";
import { Segmented } from "./ui/tabs";
import { useT } from "./useT";

/** Plugin views beyond this many are under More. */
const MAX_PLUGIN_VIEWS = 4;

export function Sidebar({ headerActionsSlot, footerSlot, canShare = false }: {
  headerActionsSlot?: ReactNode;
  footerSlot?: ReactNode;
  canShare?: boolean;
} = {}) {
  const t = useT();
  const phone = useMedia(PHONE);
  const collapsed = useStore((s) => s.sidebarCollapsed);
  const toggleSidebar = useStore((s) => s.toggleSidebar);
  const width = useStore((s) => s.paneWidths.sidebar);
  const setPaneWidth = useStore((s) => s.setPaneWidth);
  const layerOpen = useStore((s) => s.mobileSidebarOpen);
  const setLayerOpen = useStore((s) => s.setMobileSidebarOpen);
  const setQuickSearchOpen = useStore((s) => s.setQuickSearchOpen);
  const setSettings = useStore((s) => s.setSettings);
  const visible = phone ? layerOpen : !collapsed;
  const closeRef = useRef<HTMLButtonElement | null>(null);
  const pane = useRef<HTMLElement | null>(null);
  const stay = useStay(visible, pane);
  useListSwipe(pane, layerOpen, setLayerOpen);

  useEffect(() => { if (!phone) setLayerOpen(false); }, [phone, setLayerOpen]);
  useEffect(() => {
    if (!phone || !layerOpen) return;
    const opener = document.activeElement;
    closeRef.current?.focus({ preventScroll: true });
    return () => { if (opener instanceof HTMLElement) requestAnimationFrame(() => opener.focus()); };
  }, [phone, layerOpen]);

  return (
    <>
      {stay.shown ? (
        <aside
          ref={pane}
          inert={stay.leaving}
          data-side="left"
          data-leaving={stay.leaving}
          data-still={stay.still}
          data-testid="sidebar"
          aria-label={t.chatList}
          onKeyDown={(e) => { if (phone && e.key === "Escape") setLayerOpen(false); }}
          className="mono-pane relative flex h-full w-[var(--pane-width,264px)] shrink-0 flex-col bg-sidebar px-2 pt-3 pb-2 text-fg max-md:fixed max-md:inset-0 max-md:z-40 max-md:w-full"
          style={width ? { "--pane-width": `${width}px` } as CSSProperties : undefined}
        >
          <div className="flex min-h-8 items-center gap-1 pb-3 pl-2">
            <BrandLockup width={96} />
            <span className="ml-auto flex items-center gap-1">
              {headerActionsSlot}
              {phone
                ? <IconButton ref={closeRef} label={t.close} onClick={() => setLayerOpen(false)}><X /></IconButton>
                : <IconButton label={t.hideChatList} onClick={toggleSidebar}><PanelLeft /></IconButton>}
            </span>
          </div>
          <Row icon={<Search />} trailing={<Shortcut>{modHintCombo()}</Shortcut>} onClick={() => setQuickSearchOpen(true)}>{t.searchShort}</Row>
          <ScheduledEntry />
          <PluginViews />
          <Row icon={<Puzzle />} onClick={() => { setSettings(true, "plugins"); setLayerOpen(false); }}>{t.plugins}</Row>
          <Assistants canShare={canShare} />
          <div className="-mx-2 border-t border-border px-2 pt-2">
            {footerSlot}
            <AccountRow />
          </div>
          {phone ? null : <ResizeHandle edge="right" label={t.resizeChatList} min={220} max={420} onResize={(w) => setPaneWidth("sidebar", w)} onClose={toggleSidebar} className="inset-y-0" />}
        </aside>
      ) : null}
      <AssistantForm />
    </>
  );
}

function ScheduledEntry() {
  const t = useT();
  const active = useStore((s) => s.scheduledPage !== null);
  const openScheduled = useStore((s) => s.openScheduled);
  return <Row icon={<CalendarClock />} active={active} onClick={() => openScheduled({})}>{t.scheduled}</Row>;
}

/** What plugins show: their panels beside the chat and their own pages. */
function PluginViews() {
  const t = useT();
  const contributions = useStore((s) => s.contributions);
  const panel = useStore((s) => s.panel);
  const openPanel = useStore((s) => s.openPanel);
  const setLayerOpen = useStore((s) => s.setMobileSidebarOpen);
  const [moreOpen, setMoreOpen] = useState(false);
  if (!contributions) return null;
  const views = [...contributions.chat_panels, ...contributions.sidebar_views];
  const props = (view: PluginContribution) => ({
    icon: <PluginIcon id={view.plugin_id} name={view.plugin_name} size={16} />,
    active: panel === panelKey(view),
    children: view.title,
    onClick: () => { openPanel(panelKey(view)); setMoreOpen(false); setLayerOpen(false); },
  });
  return (
    <>
      {views.slice(0, MAX_PLUGIN_VIEWS).map((view) => <Row key={panelKey(view)} {...props(view)} />)}
      {views.length > MAX_PLUGIN_VIEWS ? (
        <Popover open={moreOpen} onOpenChange={setMoreOpen} align="start" className="w-60" trigger={<Row icon={<MoreHorizontal />} aria-haspopup="menu">{t.morePluginViews}</Row>}>
          {views.slice(MAX_PLUGIN_VIEWS).map((view) => <MenuItem key={panelKey(view)} {...props(view)} />)}
        </Popover>
      ) : null}
    </>
  );
}

/** Chats of one section that are listed before "Show more". */
const LISTED = 8;
const CLOSED_KEY = "mono_closed_assistants";

/** Every assistant with its own chats below it; a section can be closed. */
function Assistants({ canShare }: { canShare: boolean }) {
  const t = useT();
  const souls = useStore((s) => s.souls);
  const loading = useStore((s) => s.initialLoading && s.souls.length === 0);
  const setAssistantForm = useStore((s) => s.setAssistantForm);
  const chatMenu = useChatMenu(canShare);
  // Rows are memoised, so what they receive must not change with every render.
  const menuRef = useRef(chatMenu);
  menuRef.current = chatMenu;
  const [onMenu] = useState(() => (...args: Parameters<typeof chatMenu.toggle>) => menuRef.current.toggle(...args));
  const [onRenamed] = useState(() => () => menuRef.current.stopRenaming());

  return (
    <nav className="thin-scroll -mx-2 mt-2 min-h-0 flex-1 overflow-y-auto border-t border-border px-2 pt-2" aria-label={t.chatList}>
      {loading ? (
        <div className="space-y-1.5 pt-2" data-testid="sidebar-skeleton" role="status" aria-label={t.loadingChats}>
          {["w-4/5", "w-3/5", "w-2/3", "w-1/2"].map((w) => <div key={w} className="flex h-[34px] items-center px-2"><div className={cn("mono-late h-3 rounded-md bg-surface2", w)} /></div>)}
        </div>
      ) : (
        <>
          {souls.map((soul) => (
            <AssistantSection key={soul.id} soul={soul} openMenu={chatMenu.openPlace} renaming={chatMenu.renaming} onMenu={onMenu} onRenamed={onRenamed} />
          ))}
          <Row icon={<Plus />} className="mt-1" onClick={() => setAssistantForm("new")}>{t.newBot}</Row>
        </>
      )}
      {chatMenu.menu}
    </nav>
  );
}

function useClosed(id: string): [boolean, () => void] {
  const read = () => { try { return JSON.parse(localStorage.getItem(CLOSED_KEY) ?? "[]") as string[]; } catch { return []; } };
  const [closed, setClosed] = useState(() => read().includes(id));
  return [closed, () => {
    const others = read().filter((x) => x !== id);
    try { localStorage.setItem(CLOSED_KEY, JSON.stringify(closed ? others : [...others, id])); } catch { /* noop */ }
    setClosed(!closed);
  }];
}

function AssistantSection({ soul, openMenu, renaming, onMenu, onRenamed }: {
  soul: Soul;
  openMenu: string | null;
  renaming: ChatRef | null;
  onMenu: (chat: ChatRef, anchor: HTMLElement) => void;
  onRenamed: () => void;
}) {
  const t = useT();
  const sessions = useStore((s) => s.sessionsBySoul[soul.id]);
  const waitingPlaces = useStore((s) => s.waitingPlaces);
  const approvals = useStore((s) => s.approvals);
  const pinned = useStore((s) => s.pinnedPlaces[soul.id]);
  const active = useStore((s) => s.activeSoulId === soul.id);
  const atNewChat = useStore((s) => s.activeSoulId === soul.id && !s.activePlace && !s.scheduledPage);
  const startDraftSession = useStore((s) => s.startDraftSession);
  const setAssistantForm = useStore((s) => s.setAssistantForm);
  const setLayerOpen = useStore((s) => s.setMobileSidebarOpen);
  const several = useStore((s) => s.souls.length > 1);
  const [closed, toggle] = useClosed(soul.id);
  const [all, setAll] = useState(false);
  const chats = useMemo(() => {
    const asked = new Set(approvals.flatMap(chatsOf));
    return listChats(sessions ?? [], { waiting: (c) => Boolean(waitingPlaces[c.place]) || asked.has(c.place), pinned: pinned ?? [] });
  }, [sessions, waitingPlaces, approvals, pinned]);
  const shown = all ? chats : chats.slice(0, LISTED);
  const list = useRef<HTMLUListElement | null>(null);
  useGlide(list, "y", shown.map((x) => x.chat.place).join("|"));

  return (
    <section aria-label={soul.name} className="pb-2">
      <div className="group/soul relative flex items-center">
        <Row
          aria-expanded={!closed}
          icon={<BotAvatar soul={soul} size={20} />}
          trailing={(
            <>
              {closed && chats.some((x) => x.waiting) ? <span className="size-2.5 shrink-0 rounded-full border-2 border-fg" role="img" aria-label={t.waitingForYou} /> : null}
              <ChevronDown className={cn("transition-transform duration-200", closed && "-rotate-90")} />
            </>
          )}
          className={cn("pr-2 font-medium", active && "text-fg")}
          onClick={toggle}
        >
          {soul.name}
        </Row>
        <IconButton size="icon-sm" label={`${t.editBot}: ${soul.name}`} className="absolute! right-8 md:opacity-0 md:group-focus-within/soul:opacity-100 md:group-hover/soul:opacity-100" onClick={() => setAssistantForm(soul.id)}><Pencil /></IconButton>
      </div>
      {closed ? null : (
        <div className="ml-[17px] border-l border-border pl-1.5">
          <Row icon={<Plus />} active={atNewChat} aria-label={several ? `${t.newChat}: ${soul.name}` : undefined} onClick={() => { startDraftSession(soul.id); setLayerOpen(false); }}>{t.newChat}</Row>
          <ul ref={list}>
            {shown.map(({ chat, waiting, pinned: isPinned }) => (
              <ChatRow
                key={chat.place}
                chat={chat}
                waiting={waiting}
                pinned={isPinned}
                renaming={renaming?.place === chat.place && renaming.soulId === chat.soul_id}
                menuOpen={openMenu === chat.place}
                onMenu={onMenu}
                onRenamed={onRenamed}
              />
            ))}
          </ul>
          {chats.length > LISTED ? <Row className="text-xs text-mutedfg" onClick={() => setAll(!all)}>{all ? t.showLess : t.showMoreChats.replace("{n}", String(chats.length - LISTED))}</Row> : null}
        </div>
      )}
    </section>
  );
}

/** The person: settings, language, theme, model connection and log out. */
function AccountRow() {
  const t = useT();
  const name = useStore((s) => s.auth?.username) ?? t.owner;
  const managed = useStore((s) => s.deploymentMode === "managed");
  const localeSetting = useStore((s) => s.localeSetting);
  const setLocale = useStore((s) => s.setLocale);
  const theme = useStore((s) => s.theme);
  const setTheme = useStore((s) => s.setTheme);
  const setSettings = useStore((s) => s.setSettings);
  const setConnectModelOpen = useStore((s) => s.setConnectModelOpen);
  const logout = useStore((s) => s.logout);
  const [open, setOpen] = useState(false);
  const choose = (run: () => void) => () => { setOpen(false); run(); };
  const openSettings = () => setSettings(true);
  return (
    <div className="flex items-center gap-0.5">
      <Popover
        open={open}
        onOpenChange={setOpen}
        side="top"
        align="start"
        role="dialog"
        aria-label={t.accountMenu}
        data-testid="owner-popover"
        className="w-64"
        trigger={(
          <Row
            aria-haspopup="dialog"
            title={t.accountMenu}
            icon={<span aria-hidden="true" className="grid size-[22px] shrink-0 place-items-center rounded-full bg-accent text-2xs font-semibold text-accentfg">{name.slice(0, 1).toUpperCase()}</span>}
          >
            {name}<span className="sr-only"> · {t.accountMenu}</span>
          </Row>
        )}
      >
        <Row icon={<Settings />} trailing={<Shortcut>{modShiftHintCombo()}</Shortcut>} onClick={choose(openSettings)}>{t.settings}</Row>
        {managed ? null : <Row icon={<Plug />} onClick={choose(() => setConnectModelOpen(true))}>{t.connectTitle}</Row>}
        <div className="space-y-3 px-2 py-2.5">
          <div className="space-y-1.5">
            <p className="text-2xs font-medium text-mutedfg">{t.language}</p>
            <Segmented className="w-full" label={t.language} value={localeSetting} onChange={setLocale} items={[{ id: "auto", label: t.auto }, { id: "en", label: "EN" }, { id: "id", label: "ID" }]} />
          </div>
          <div className="space-y-1.5">
            <p className="text-2xs font-medium text-mutedfg">{t.theme}</p>
            <Segmented className="w-full" label={t.theme} value={theme} onChange={setTheme} items={[{ id: "light", label: t.light }, { id: "dark", label: t.dark }, { id: "system", label: t.system }]} />
          </div>
        </div>
        <div role="separator" className="my-1.5 border-t border-border" />
        <Row icon={<LogOut />} onClick={choose(() => void logout())}>{t.logOut}</Row>
      </Popover>
      <IconButton label={t.settings} onClick={openSettings}><Settings /></IconButton>
    </div>
  );
}
