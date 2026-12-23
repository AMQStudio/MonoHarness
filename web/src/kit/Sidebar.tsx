import { CalendarClock, Check, ChevronsUpDown, LogOut, MoreHorizontal, PanelLeft, Plug, Plus, Puzzle, Search, Settings, SlidersHorizontal, SquarePen, Users, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from "react";
import type { PluginContribution, Session, Soul } from "../api/types";
import { groupChats } from "../lib/chatGroups";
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
import { useChatMenu } from "./ChatMenu";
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

export function Sidebar({ headerActionsSlot, footerSlot, canShare = false, brandVariant = "mono" }: {
  headerActionsSlot?: ReactNode;
  footerSlot?: ReactNode;
  canShare?: boolean;
  brandVariant?: "harness" | "mono";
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
  const startDraftSession = useStore((s) => s.startDraftSession);
  const setSettings = useStore((s) => s.setSettings);
  const [soulFilter, setSoulFilter] = useState<string | null>(null);
  const filter = useStore((s) => (s.souls.length > 1 && s.souls.some((x) => x.id === soulFilter) ? soulFilter : null));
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
            <BrandLockup variant={brandVariant} width={96} />
            <span className="ml-auto flex items-center gap-1">
              {headerActionsSlot}
              {phone
                ? <IconButton ref={closeRef} label={t.close} onClick={() => setLayerOpen(false)}><X /></IconButton>
                : <IconButton label={t.hideChatList} onClick={toggleSidebar}><PanelLeft /></IconButton>}
            </span>
          </div>
          <Row icon={<SquarePen />} onClick={() => { startDraftSession(filter ?? undefined); setLayerOpen(false); }}>{t.newChat}</Row>
          <Row icon={<Search />} trailing={<Shortcut>{modHintCombo()}</Shortcut>} onClick={() => setQuickSearchOpen(true)}>{t.searchShort}</Row>
          <ScheduledEntry />
          <PluginViews />
          <Row icon={<Puzzle />} onClick={() => { setSettings(true, "plugins"); setLayerOpen(false); }}>{t.plugins}</Row>
          <AssistantPicker value={filter} onChange={setSoulFilter} />
          <ChatList filter={filter} canShare={canShare} />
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

/** Shown once something is scheduled. */
function ScheduledEntry() {
  const t = useT();
  const shown = useStore((s) => s.schedules.length > 0 || s.scheduledPage !== null);
  const active = useStore((s) => s.scheduledPage !== null);
  const openScheduled = useStore((s) => s.openScheduled);
  return shown ? <Row icon={<CalendarClock />} active={active} onClick={() => openScheduled({})}>{t.scheduled}</Row> : null;
}

function PluginViews() {
  const t = useT();
  const views = useStore((s) => s.contributions?.sidebar_views);
  const panel = useStore((s) => s.panel);
  const openPanel = useStore((s) => s.openPanel);
  const setLayerOpen = useStore((s) => s.setMobileSidebarOpen);
  const [moreOpen, setMoreOpen] = useState(false);
  if (!views?.length) return null;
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

/** Chooses the assistant: whose chats are listed and who gets the next new chat. */
function AssistantPicker({ value, onChange }: { value: string | null; onChange: (soulId: string | null) => void }) {
  const t = useT();
  const souls = useStore((s) => s.souls);
  const setAssistantForm = useStore((s) => s.setAssistantForm);
  const setSettings = useStore((s) => s.setSettings);
  const startDraftSession = useStore((s) => s.startDraftSession);
  const atNewChat = useStore((s) => s.messages.length === 0);
  const [open, setOpen] = useState(false);
  const single = souls.length === 1;
  const chosen = single ? souls[0] : souls.find((x) => x.id === value);
  const choose = (run: () => void) => () => { run(); setOpen(false); };
  const pick = (soul: Soul) => choose(() => {
    if (single) return;
    onChange(soul.id);
    if (atNewChat) startDraftSession(soul.id);
  });
  if (souls.length === 0) return null;
  return (
    <div className="pt-3">
      <Popover
        open={open}
        onOpenChange={setOpen}
        align="start"
        aria-label={t.assistant}
        className="thin-scroll max-h-[60vh] w-64 overflow-y-auto"
        trigger={(
          <Row
            aria-haspopup="menu"
            aria-label={`${t.assistant}: ${chosen?.name ?? t.scopeGlobal}`}
            icon={chosen ? <BotAvatar soul={chosen} size={16} /> : <Users />}
            trailing={<ChevronsUpDown />}
            className="font-medium"
          >
            {chosen?.name ?? t.scopeGlobal}
          </Row>
        )}
      >
        <p className="px-2.5 pt-1.5 pb-2 text-xs leading-[18px] text-mutedfg">{t.pickAssistantHint}</p>
        {single ? null : <MenuItem role="menuitemradio" aria-checked={!chosen} icon={<Users />} trailing={chosen ? null : <Check />} onClick={choose(() => onChange(null))}>{t.scopeGlobal}</MenuItem>}
        {souls.map((soul) => (
          <MenuItem key={soul.id} role="menuitemradio" aria-checked={soul === chosen} icon={<BotAvatar soul={soul} size={16} />} trailing={soul === chosen ? <Check /> : null} onClick={pick(soul)}>
            {soul.name}
          </MenuItem>
        ))}
        <div role="separator" className="my-1.5 border-t border-border" />
        <MenuItem icon={<Plus />} onClick={choose(() => setAssistantForm("new"))}>{t.newBot}</MenuItem>
        <MenuItem icon={<SlidersHorizontal />} onClick={choose(() => setSettings(true, "assistants"))}>{t.manageAssistants}</MenuItem>
      </Popover>
    </div>
  );
}

function ChatList({ filter, canShare }: { filter: string | null; canShare: boolean }) {
  const t = useT();
  const souls = useStore((s) => s.souls);
  const sessionsBySoul = useStore((s) => s.sessionsBySoul);
  const waitingPlaces = useStore((s) => s.waitingPlaces);
  const approvals = useStore((s) => s.approvals);
  const pinnedPlaces = useStore((s) => s.pinnedPlaces);
  const loading = useStore((s) => s.initialLoading && s.souls.length === 0);
  const chatMenu = useChatMenu(canShare);
  const { renaming } = chatMenu;
  // Rows are memoised, so what they receive must not change with every render.
  const toggleRef = useRef(chatMenu);
  toggleRef.current = chatMenu;
  const [onMenu] = useState(() => (...args: Parameters<typeof chatMenu.toggle>) => toggleRef.current.toggle(...args));
  const [onRenamed] = useState(() => () => toggleRef.current.stopRenaming());

  const groups = useMemo(() => {
    const asked = new Set(approvals.flatMap(chatsOf));
    const shown: Record<string, Session[]> = filter ? { [filter]: sessionsBySoul[filter] ?? [] } : sessionsBySoul;
    return groupChats(shown, { waiting: (c) => Boolean(waitingPlaces[c.place]) || asked.has(c.place), pinned: pinnedPlaces });
  }, [sessionsBySoul, waitingPlaces, approvals, pinnedPlaces, filter]);
  const list = useRef<HTMLDivElement | null>(null);
  useGlide(list, "y", groups.map((g) => [g.id, ...g.chats.map((c) => c.place)].join()).join("|"));
  const names = { waiting: t.waitingForYou, pinned: t.pinnedSection, today: t.today, week: t.last7Days, older: t.older };

  return (
    <nav className="thin-scroll -mx-2 min-h-0 flex-1 overflow-y-auto px-2" aria-label={t.chatList}>
      {loading ? (
        <div className="space-y-1.5 pt-10" data-testid="sidebar-skeleton" role="status" aria-label={t.loadingChats}>
          {["w-4/5", "w-3/5", "w-2/3", "w-1/2"].map((w) => <div key={w} className="flex h-[34px] items-center px-2"><div className={cn("mono-late h-3 rounded-md bg-surface2", w)} /></div>)}
        </div>
      ) : groups.length === 0 ? (
        <p className="px-2 pt-5 text-xs text-mutedfg">{t.noChatsYet}</p>
      ) : <div ref={list}>{groups.map((group) => (
        <section key={group.id} aria-label={names[group.id]}>
          <h2 className="px-2 pt-[18px] pb-1.5 text-2xs font-medium text-mutedfg">{names[group.id]}</h2>
          <ul>
            {group.chats.map((chat) => (
              <ChatRow
                key={`${chat.soul_id}|${chat.place}`}
                chat={chat}
                waiting={group.id === "waiting"}
                soul={souls.length > 1 && !filter ? souls.find((x) => x.id === chat.soul_id) : undefined}
                renaming={renaming?.place === chat.place && renaming.soulId === chat.soul_id}
                menuOpen={chatMenu.openPlace === chat.place}
                onMenu={onMenu}
                onRenamed={onRenamed}
              />
            ))}
          </ul>
        </section>
      ))}</div>}
      {chatMenu.menu}
    </nav>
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
