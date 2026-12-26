import { CalendarClock, Hash, LayoutGrid, PanelLeft, Plus, Puzzle, Search, Settings, UserPlus, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { Conversation, PluginContribution } from "../api/types";
import { chatName, sortChats } from "../lib/chats";
import { PHONE, useMedia } from "../lib/useMedia";
import { useStay } from "./ui/stay";
import { useGlide } from "./ui/useGlide";
import { useListSwipe } from "./ui/useSwipe";
import { cn, modHintCombo } from "../lib/utils";
import { chatsOf } from "../lib/requests";
import { useStore } from "../store";
import { AssistantForm } from "./AssistantForm";
import { AwayNote } from "./AwayNote";
import { BotAvatar } from "./BotAvatar";
import { BrandLockup } from "./Brand";
import { ChannelForm } from "./ChannelForm";
import { useChatMenu } from "./ChatMenu";
import { ChatRow } from "./ChatRow";
import { PluginIcon, getPluginDisplayName } from "./PluginIcon";
import { ResizeHandle } from "./ResizeHandle";
import { dragPane, panelKey } from "./SidePanel";
import { IconButton } from "./ui/button";
import { Popover } from "./ui/popover";
import { MenuItem, Row, Shortcut } from "./ui/row";
import { useT } from "./useT";

export function Sidebar({ headerActionsSlot, footerSlot, canShare = false }: {
  headerActionsSlot?: ReactNode;
  footerSlot?: ReactNode;
  canShare?: boolean;
} = {}) {
  const t = useT();
  const phone = useMedia(PHONE);
  const collapsed = useStore((s) => s.sidebarCollapsed);
  const toggleSidebar = useStore((s) => s.toggleSidebar);
  const setPaneWidth = useStore((s) => s.setPaneWidth);
  const layerOpen = useStore((s) => s.mobileSidebarOpen);
  const setLayerOpen = useStore((s) => s.setMobileSidebarOpen);
  const setQuickSearchOpen = useStore((s) => s.setQuickSearchOpen);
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
          onKeyDown={(e) => { if (phone && e.key === "Escape" && !e.defaultPrevented) setLayerOpen(false); }}
          className="mono-pane relative flex h-full w-[var(--left-w,312px)] shrink-0 flex-col bg-sidebar px-2 pt-3 pb-1 md:absolute md:inset-y-2.5 md:left-0 md:z-20 md:h-auto md:pt-1 md:pb-0 text-fg max-md:fixed max-md:inset-0 max-md:z-40 max-md:w-full"
        >
          <div className="flex min-h-8 items-center gap-1 pb-3 pl-2">
            <BrandLockup width={150} />
            <span className="ml-auto flex items-center gap-1">
              {headerActionsSlot}
              {phone
                ? <IconButton ref={closeRef} label={t.close} onClick={() => setLayerOpen(false)}><X /></IconButton>
                : <IconButton label={t.hideChatList} onClick={toggleSidebar}><PanelLeft /></IconButton>}
            </span>
          </div>
          <div className="flex items-center gap-1 px-1">
            <button type="button" onClick={() => setQuickSearchOpen(true)} className="flex h-10 min-w-0 flex-1 items-center gap-2.5 rounded-lg bg-canvas px-3 text-sm text-mutedfg transition-colors hover:text-fg [&>svg]:size-4">
              <Search aria-hidden="true" /><span className="flex-1 text-left">{t.searchShort}</span><Shortcut>{modHintCombo()}</Shortcut>
            </button>
            <AddNew />
          </div>
          <Chats canShare={canShare} />
          {footerSlot}
          <BottomNav />
          {phone ? null : <ResizeHandle edge="right" label={t.resizeChatList} min={240} max={440} onDrag={(w) => dragPane("--left-w", w)} onResize={(w) => setPaneWidth("sidebar", w)} onClose={toggleSidebar} className="inset-y-0" />}
        </aside>
      ) : null}
      <AssistantForm />
      <ChannelForm />
    </>
  );
}

/** The plus beside the search: a new assistant or a new channel. */
function AddNew() {
  const t = useT();
  const [open, setOpen] = useState(false);
  const setAssistantForm = useStore((s) => s.setAssistantForm);
  const setChannelForm = useStore((s) => s.setChannelForm);
  const choose = (run: () => void) => () => { setOpen(false); run(); };
  return (
    <Popover open={open} onOpenChange={setOpen} align="end" className="w-52" trigger={<IconButton label={t.addNew} aria-haspopup="menu"><Plus /></IconButton>}>
      <MenuItem icon={<UserPlus />} onClick={choose(() => setAssistantForm("new"))}>{t.newBot}</MenuItem>
      <MenuItem icon={<Hash />} onClick={choose(() => setChannelForm(true))}>{t.newChannel}</MenuItem>
    </Popover>
  );
}

/** The chats under one title. Those of connected apps stand under the app and the assistant that it is linked to. */
interface ChatGroup {
  key: string;
  kind: Conversation["kind"];
  title: string;
  icon?: ReactNode;
  chats: Conversation[];
}

function useChatGroups(chats: Conversation[]): ChatGroup[] {
  const t = useT();
  const souls = useStore((s) => s.souls);
  const plugins = useStore((s) => s.plugins);
  return useMemo(() => SECTIONS.flatMap(([kind, title]): ChatGroup[] => {
    const here = chats.filter((c) => c.kind === kind);
    if (kind !== "app") return here.length ? [{ key: kind, kind, title: t[title], chats: here }] : [];
    const links = [...new Set(here.map((c) => `${c.plugin ?? ""}@${c.main}`))];
    return links.map((link) => {
      const mine = here.filter((c) => `${c.plugin ?? ""}@${c.main}` === link);
      const plugin = plugins.find((p) => p.id === mine[0].plugin);
      const assistant = souls.find((x) => x.id === mine[0].main)?.name;
      return {
        key: `app-${link}`, kind, chats: mine,
        title: [plugin ? getPluginDisplayName(plugin) : t.fromApps, assistant].filter(Boolean).join(" · "),
        icon: plugin ? <PluginIcon id={plugin.id} name={plugin.name} displayName={plugin.display_name} iconUrl={plugin.icon_url} iconSvg={plugin.icon_svg} size={16} /> : undefined,
      };
    });
  }), [chats, plugins, souls, t]);
}

const SECTIONS = [["contact", "assistants"], ["channel", "channels"], ["app", "fromApps"], ["pair", "betweenAssistants"], ["other", "otherChats"]] as const;
/** Earlier chats that are listed before "Show more". */
const LISTED = { app: 12, other: 5 } as const;

/** Everybody one can talk to, as in a messenger: assistants, channels, what they say to each other, and earlier chats. */
function Chats({ canShare }: { canShare: boolean }) {
  const t = useT();
  const souls = useStore((s) => s.souls);
  const conversations = useStore((s) => s.conversations);
  const loading = useStore((s) => s.initialLoading && s.conversations.length === 0);
  const waitingPlaces = useStore((s) => s.waitingPlaces);
  const approvals = useStore((s) => s.approvals);
  const pinned = useStore((s) => s.pinnedPlaces);
  const chatMenu = useChatMenu(canShare);
  // Rows are memoised, so what they receive must not change with every render.
  const menuRef = useRef(chatMenu);
  menuRef.current = chatMenu;
  const [onMenu] = useState(() => (...args: Parameters<typeof chatMenu.toggle>) => menuRef.current.toggle(...args));
  const [onRenamed] = useState(() => () => menuRef.current.stopRenaming());
  const [all, setAll] = useState<readonly string[]>([]);
  const chats = useMemo(() => sortChats(conversations, pinned), [conversations, pinned]);
  const groups = useChatGroups(chats);
  const waiting = useMemo(() => {
    const asked = new Set(approvals.flatMap(chatsOf));
    return new Set(chats.filter((c) => waitingPlaces[c.place] || asked.has(c.place)).map((c) => c.place));
  }, [chats, waitingPlaces, approvals]);
  const list = useRef<HTMLElement | null>(null);
  useGlide(list, "y", `${chats.map((c) => c.place).join("|")} ${waiting.size} ${all.join()}`);

  return (
    <nav ref={list} className="thin-scroll mt-1 min-h-0 flex-1 overflow-y-auto overflow-x-clip px-1" aria-label={t.chatList}>
      {loading ? (
        <div className="space-y-1 pt-3" data-testid="sidebar-skeleton" role="status" aria-label={t.loadingChats}>
          {["w-4/5", "w-3/5", "w-2/3"].map((w) => (
            <div key={w} className="flex h-15 items-center gap-3 px-2.5"><div className="mono-late size-11 rounded-[32%] bg-surface2" /><div className={cn("mono-late h-3 rounded-md bg-surface2", w)} /></div>
          ))}
        </div>
      ) : (
        <>
          <AwayNote />
          <NeedsYou chats={chats.filter((c) => waiting.has(c.place))} />
          {groups.map(({ key, kind, title, icon, chats: here }) => {
            const shown = (kind === "other" || kind === "app") && !all.includes(key) ? here.slice(0, LISTED[kind]) : here;
            return (
              <section key={key} aria-label={title} data-testid={`chats-${kind}`}>
                <h2 data-glide={`title-${key}`} className="flex items-center gap-1.5 px-2.5 pt-3 pb-1 text-sm font-medium text-mutedfg">{icon}<span className="min-w-0 truncate">{title}</span></h2>
                <ul>
                  {shown.map((chat) => (
                    <ChatRow
                      key={chat.place} chat={chat} souls={souls} waiting={waiting.has(chat.place)} pinned={pinned.includes(chat.place)}
                      renaming={chatMenu.renaming?.place === chat.place} onMenu={onMenu} onRenamed={onRenamed}
                    />
                  ))}
                </ul>
                {(kind === "other" || kind === "app") && here.length > LISTED[kind] ? <Row className="text-mutedfg" onClick={() => setAll(all.includes(key) ? all.filter((k) => k !== key) : [...all, key])}>{all.includes(key) ? t.showLess : t.showMoreChats.replace("{n}", String(here.length - LISTED[kind]))}</Row> : null}
              </section>
            );
          })}
        </>
      )}
      {chatMenu.menu}
    </nav>
  );
}

/** What waits for the person, from every conversation, before anything else. */
function NeedsYou({ chats }: { chats: Conversation[] }) {
  const t = useT();
  const souls = useStore((s) => s.souls);
  const approvals = useStore((s) => s.approvals);
  const active = useStore((s) => s.activePlace);
  const selectSession = useStore((s) => s.selectSession);
  const setLayerOpen = useStore((s) => s.setMobileSidebarOpen);
  const elsewhere = chats.filter((c) => c.place !== active);
  if (elsewhere.length === 0) return null;
  return (
    <section aria-label={t.needsYou} data-testid="needs-you" className="space-y-1.5 pb-1">
      <h2 className="px-2.5 pt-3 text-sm font-medium text-mutedfg">{t.needsYou}</h2>
      {elsewhere.map((chat) => {
        const request = approvals.find((a) => chatsOf(a).includes(chat.place));
        const asker = souls.find((x) => x.id === request?.soul_id) ?? souls.find((x) => x.id === chat.main);
        return (
          <button key={chat.place} type="button" onClick={() => { void selectSession(chat.place); setLayerOpen(false); }} className="mono-rise flex w-full items-center gap-3 rounded-xl bg-canvas px-2.5 py-2.5 text-left hover:bg-hover">
            {asker ? <BotAvatar soul={asker} size={30} /> : null}
            <span className="min-w-0 flex-1">
              <span className="block truncate text-sm font-semibold">{asker?.name}{chat.kind === "contact" ? "" : ` · ${chatName(chat, souls, t)}`}</span>
              <span className="line-clamp-2 text-sm text-mutedfg">{request?.summary || request?.human_prompt || t.waitingForYou}</span>
            </span>
            <span className="size-2.5 shrink-0 rounded-full bg-warn" aria-hidden="true" />
          </button>
        );
      })}
    </section>
  );
}

/** The places beside the conversations: schedule, plugins, what plugins bring, and settings. */
function BottomNav() {
  const t = useT();
  const contributions = useStore((s) => s.contributions);
  const panel = useStore((s) => s.panel);
  const scheduled = useStore((s) => s.scheduledPage !== null);
  const settings = useStore((s) => (s.settingsOpen ? s.settingsSection : null));
  const openScheduled = useStore((s) => s.openScheduled);
  const openPanel = useStore((s) => s.openPanel);
  const setSettings = useStore((s) => s.setSettings);
  const setLayerOpen = useStore((s) => s.setMobileSidebarOpen);
  const [more, setMore] = useState(false);
  const views = [...(contributions?.chat_panels ?? []), ...(contributions?.sidebar_views ?? [])];
  const go = (run: () => void) => () => { run(); setMore(false); setLayerOpen(false); };
  const item = (label: string, icon: ReactNode, on: boolean, run: () => void) => (
    <button key={label} type="button" aria-current={on ? "page" : undefined} onClick={go(run)} className={cn(NAV, on && "bg-canvas text-fg")}>{icon}<span className="max-w-full truncate">{label}</span></button>
  );
  const view = (v: PluginContribution) => ({ label: v.title, icon: <PluginIcon id={v.plugin_id} name={v.plugin_name} symbol={v.icon} size={20} />, on: panel === panelKey(v), run: () => openPanel(panelKey(v)) });
  const first = views.length === 1 ? view(views[0]) : null;
  return (
    <div role="navigation" aria-label={t.settings} className="@container grid auto-cols-fr grid-flow-col gap-0.5 px-1 pt-2">
      {item(t.scheduled, <CalendarClock />, scheduled, () => openScheduled({}))}
      {item(t.plugins, <Puzzle />, settings === "plugins", () => setSettings(true, "plugins"))}
      {first ? item(first.label, first.icon, first.on, first.run) : views.length > 1 ? (
        <Popover open={more} onOpenChange={setMore} side="top" align="center" className="w-60" trigger={<button type="button" aria-haspopup="menu" className={NAV}><LayoutGrid /><span className="max-w-full truncate">{t.morePluginViews}</span></button>}>
          {views.map(view).map((v) => <MenuItem key={v.label} icon={v.icon} active={v.on} onClick={go(v.run)}>{v.label}</MenuItem>)}
        </Popover>
      ) : null}
      {item(t.settings, <Settings />, settings !== null && settings !== "plugins", () => setSettings(true))}
    </div>
  );
}

const NAV = "flex min-w-0 flex-col items-center justify-center gap-1 rounded-lg px-0.5 py-2 text-center text-[11px] leading-4 font-medium whitespace-nowrap text-mutedfg transition-[color,background-color,scale] @max-[250px]:px-0 @max-[250px]:text-[9.5px] @max-[250px]:tracking-[-0.02em] @min-[280px]:text-[11.5px] hover:bg-canvas hover:text-fg active:scale-95 [&>svg]:size-5";
