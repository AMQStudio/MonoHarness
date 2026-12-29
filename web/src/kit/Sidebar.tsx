import { ChevronDown, Hash, MoreVertical, PanelLeft, Plus, Search, UserPlus } from "lucide-react";
import { memo, useMemo, useRef, useState, type ReactNode } from "react";
import type { Conversation, PluginContribution } from "../api/types";
import { chatName, sortChats } from "../lib/chats";
import { PHONE, useMedia } from "../lib/useMedia";
import { useStay } from "./ui/stay";
import { useGlide } from "./ui/useGlide";
import { cn, modHintCombo } from "../lib/utils";
import { chatsOf } from "../lib/requests";
import { useStore } from "../store";
import { AssistantForm } from "./AssistantForm";
import { AwayNote } from "./AwayNote";
import { BotAvatar } from "./BotAvatar";
import { BottomNav } from "./BottomNav";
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

/** Host-provided action rendered inside the Left Sidebar's single `+` Popover menu. */
export interface AddMenuItem {
  id: string;
  label: string;
  icon?: ReactNode;
  onSelect: () => void;
}

export function Sidebar({
  canShare = false,
  sidebarExtra,
  topChatsExtra,
  peerAssistantsExtra,
  sidebarFooterExtra,
  hasCustomMainView = false,
  addMenuItems,
  onSelectNativeChat,
}: {
  canShare?: boolean;
  sidebarExtra?: ReactNode;
  topChatsExtra?: ReactNode;
  peerAssistantsExtra?: ReactNode;
  sidebarFooterExtra?: ReactNode;
  hasCustomMainView?: boolean;
  addMenuItems?: AddMenuItem[];
  onSelectNativeChat?: () => void;
} = {}) {
  const t = useT();
  const phone = useMedia(PHONE);
  const collapsed = useStore((s) => s.sidebarCollapsed);
  const toggleSidebar = useStore((s) => s.toggleSidebar);
  const setPaneWidth = useStore((s) => s.setPaneWidth);
  const setQuickSearchOpen = useStore((s) => s.setQuickSearchOpen);
  const activePlace = useStore((s) => s.activePlace);
  const scheduled = useStore((s) => s.scheduledPage !== null);
  const settingsOpen = useStore((s) => s.settingsOpen);
  const chatOpen = phone && (hasCustomMainView || Boolean(activePlace)) && !scheduled && !settingsOpen;
  const visible = phone || !collapsed;
  const pane = useRef<HTMLElement | null>(null);
  const stay = useStay(visible, pane);
  const showFab = phone && !chatOpen && !scheduled && !settingsOpen;
  const hasFooterExtra = sidebarFooterExtra != null;
  // Keep phone controls mounted with `hidden` so returning from a chat mid-slide never stalls on remount.

  return (
    <>
      {stay.shown ? (
        <aside
          ref={pane}
          inert={phone ? chatOpen || scheduled || settingsOpen : stay.leaving}
          data-side="left"
          data-phone-list={phone ? "" : undefined}
          data-chat-open={chatOpen || undefined}
          data-leaving={phone ? undefined : stay.leaving}
          data-still={stay.still}
          data-testid="sidebar"
          aria-label={t.sidebarNav}
          className="mono-pane mono-phone-list relative flex h-full w-[var(--left-w,312px)] shrink-0 flex-col bg-sidebar px-2 pt-3 pb-0 text-fg max-md:fixed max-md:inset-0 max-md:z-10 max-md:w-full max-md:pt-[calc(12px+env(safe-area-inset-top,0px))] max-md:pr-[calc(8px+env(safe-area-inset-right,0px))] max-md:pl-[calc(8px+env(safe-area-inset-left,0px))] md:absolute md:inset-y-2.5 md:left-0 md:z-20 md:h-auto md:pt-1"
        >
          <div className="flex min-h-11 items-center gap-1.5 pr-1 pb-2.5 pl-2">
            <BrandLockup width={150} />
            <span className="ml-auto flex items-center gap-1.5">
              {phone
                ? <PluginViewsMenu />
                : <IconButton label={t.hideChatList} onClick={toggleSidebar}><PanelLeft /></IconButton>}
            </span>
          </div>
          <div className="flex items-center gap-2 px-1 pb-1">
            <button
              type="button"
              onClick={() => setQuickSearchOpen(true)}
              className="mono-glass flex h-10 min-w-0 flex-1 items-center gap-2.5 rounded-full px-3.5 text-sm text-fg2 transition-colors hover:text-fg max-md:h-11 [&>svg]:size-4"
            >
              <Search aria-hidden="true" /><span className="flex-1 truncate text-left">{t.searchShort}</span><Shortcut>{modHintCombo()}</Shortcut>
            </button>
            {phone ? null : <AddNew addMenuItems={addMenuItems} />}
          </div>
          <Chats
            canShare={canShare}
            phone={phone}
            sidebarExtra={sidebarExtra}
            topChatsExtra={topChatsExtra}
            peerAssistantsExtra={peerAssistantsExtra}
            hasFooterExtra={hasFooterExtra}
            hasCustomMainView={hasCustomMainView}
            onSelectNativeChat={onSelectNativeChat}
          />
          {hasFooterExtra ? (
            <div
              data-testid="sidebar-footer-extra"
              className="relative z-20 shrink-0 px-1 pt-1 pb-[74px] max-md:pb-[calc(82px+env(safe-area-inset-bottom,0px))]"
            >
              {sidebarFooterExtra}
            </div>
          ) : null}
          {phone ? null : <BottomNav />}
          {phone ? null : <ResizeHandle edge="right" label={t.resizeChatList} min={240} max={440} onDrag={(w) => dragPane("--left-w", w)} onResize={(w) => setPaneWidth("sidebar", w)} onClose={toggleSidebar} className="inset-y-0" />}
        </aside>
      ) : null}
      {phone ? (
        <div
          aria-hidden="true"
          data-phone-scrim=""
          data-chat-open={chatOpen || undefined}
          className="mono-phone-scrim pointer-events-none fixed inset-0 z-[15] bg-black"
        />
      ) : null}
      {phone ? (
        <div
          inert={!showFab}
          aria-hidden={!showFab || undefined}
          className={cn(!showFab && (scheduled || settingsOpen) && "pointer-events-none opacity-0")}
        >
          <AddNew fab addMenuItems={addMenuItems} />
        </div>
      ) : null}
      <AssistantForm />
      <ChannelForm />
    </>
  );
}

/** On phones, plugin views live behind a round menu button in the list header (hidden when empty). */
function PluginViewsMenu() {
  const t = useT();
  const contributions = useStore((s) => s.contributions);
  const panel = useStore((s) => s.panel);
  const openPanel = useStore((s) => s.openPanel);
  const [open, setOpen] = useState(false);
  const views = [...(contributions?.chat_panels ?? []), ...(contributions?.sidebar_views ?? [])];
  if (views.length === 0) return null;
  const item = (v: PluginContribution) => {
    const key = panelKey(v);
    return (
      <MenuItem
        key={key}
        icon={<PluginIcon id={v.plugin_id} name={v.plugin_name} symbol={v.icon} size={18} />}
        active={panel === key}
        onClick={() => { setOpen(false); openPanel(key); }}
      >
        {v.title}
      </MenuItem>
    );
  };
  return (
    <Popover
      open={open}
      onOpenChange={setOpen}
      align="end"
      className="w-60"
      trigger={
        <IconButton
          label={t.morePluginViews}
          aria-haspopup="menu"
          className="mono-glass size-11 text-fg2 hover:text-fg"
        >
          <MoreVertical aria-hidden="true" />
        </IconButton>
      }
    >
      {views.map(item)}
    </Popover>
  );
}

/** The plus button: beside search on desktop, or floating accent button on phones. */
function AddNew({ fab = false, addMenuItems }: { fab?: boolean; addMenuItems?: AddMenuItem[] }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const setAssistantForm = useStore((s) => s.setAssistantForm);
  const setChannelForm = useStore((s) => s.setChannelForm);
  const choose = (run: () => void) => () => { setOpen(false); run(); };
  const trigger = fab ? (
    <IconButton
      variant="default"
      label={t.addNew}
      aria-haspopup="menu"
      data-testid="phone-add-fab"
      className="size-14 border-0 bg-who text-white shadow-overlay hover:bg-who/90 max-md:size-14 [&_svg]:size-6!"
    >
      <Plus aria-hidden="true" />
    </IconButton>
  ) : (
    <IconButton label={t.addNew} aria-haspopup="menu" className="mono-glass size-10 text-fg2 hover:text-fg">
      <Plus aria-hidden="true" />
    </IconButton>
  );
  const pop = (
    <Popover
      open={open}
      onOpenChange={setOpen}
      side={fab ? "top" : "bottom"}
      align="end"
      className="w-52"
      trigger={trigger}
    >
      <MenuItem icon={<UserPlus />} onClick={choose(() => setAssistantForm("new"))}>{t.newBot}</MenuItem>
      <MenuItem icon={<Hash />} onClick={choose(() => setChannelForm(true))}>{t.newChannel}</MenuItem>
      {addMenuItems?.map((item) => (
        <MenuItem key={item.id} icon={item.icon} onClick={choose(item.onSelect)}>
          {item.label}
        </MenuItem>
      ))}
    </Popover>
  );
  if (!fab) return pop;
  return (
    <div className="fixed right-[calc(16px+env(safe-area-inset-right,0px))] bottom-[calc(86px+env(safe-area-inset-bottom,0px))] z-30">
      {pop}
    </div>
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

const COLLAPSED_GROUPS_KEY = "mono.sidebar.collapsedGroups";

function readCollapsedGroups(): string[] {
  try {
    const raw = window.localStorage.getItem(COLLAPSED_GROUPS_KEY);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.filter((item): item is string => typeof item === "string") : [];
  } catch {
    return [];
  }
}

function writeCollapsedGroups(keys: readonly string[]): void {
  try {
    window.localStorage.setItem(COLLAPSED_GROUPS_KEY, JSON.stringify(keys));
  } catch {
    /* private browsing or storage quota full */
  }
}

function useChatGroups(chats: Conversation[], topChatsExtra: ReactNode, peerAssistantsExtra: ReactNode): ChatGroup[] {
  const t = useT();
  const souls = useStore((s) => s.souls);
  const plugins = useStore((s) => s.plugins);
  return useMemo(() => SECTIONS.flatMap(([kind, title]): ChatGroup[] => {
    const here = chats.filter((c) => c.kind === kind);
    if (kind !== "app") {
      const keepEmpty = (kind === "contact" && topChatsExtra != null) || (kind === "pair" && peerAssistantsExtra != null);
      return here.length || keepEmpty ? [{ key: kind, kind, title: t[title], chats: here }] : [];
    }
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
  }), [chats, plugins, souls, t, topChatsExtra, peerAssistantsExtra]);
}

/** Leaf subscriber so collapsed unread counts update without re-rendering the whole chat list. */
function CollapsedGroupBadge({ groupKey, chats }: { groupKey: string; chats: readonly Conversation[] }) {
  const t = useT();
  const locale = useStore((s) => s.resolvedLocale);
  const unread = useStore((s) => {
    let total = 0;
    for (const c of chats) {
      if (s.activePlace !== c.place) total += s.unreadPlaces[c.place] ?? 0;
    }
    return total;
  });
  const totalLabel = chats.length > 0 ? chats.length.toLocaleString(locale === "id" ? "id-ID" : "en-US") : null;
  if (unread <= 0 && !totalLabel) return null;
  return (
    <span className="ml-auto flex shrink-0 items-center gap-1.5">
      {unread > 0 ? (
        <span
          data-testid={`group-unread-${groupKey}`}
          className="inline-flex h-5 min-w-5 items-center justify-center gap-1 rounded-full bg-accent px-1.5 text-xs font-semibold text-accentfg tabular-nums"
        >
          <span className="size-1.5 rounded-full bg-accentfg" aria-hidden="true" />
          {unread}
          <span className="sr-only"> {t.unreadChats.replace("{n}", String(unread))}</span>
        </span>
      ) : null}
      {totalLabel ? (
        <span
          data-testid={`group-count-${groupKey}`}
          className="rounded-full bg-surface2 px-1.5 py-0.5 text-xs font-medium text-mutedfg tabular-nums"
        >
          {totalLabel}
        </span>
      ) : null}
    </span>
  );
}

const SECTIONS = [
  ["contact", "assistants"],
  ["channel", "channels"],
  ["pair", "betweenAssistants"],
  ["app", "fromApps"],
  ["other", "otherChats"],
] as const;
/** Earlier chats that are listed before "Show more". */
const LISTED = { app: 12, other: 5 } as const;

/** Everybody one can talk to, as in a messenger: assistants, channels, what they say to each other, and earlier chats. */
const Chats = memo(function Chats({
  canShare,
  phone,
  sidebarExtra,
  topChatsExtra,
  peerAssistantsExtra,
  hasFooterExtra,
  hasCustomMainView,
  onSelectNativeChat,
}: {
  canShare: boolean;
  phone: boolean;
  sidebarExtra?: ReactNode;
  topChatsExtra?: ReactNode;
  peerAssistantsExtra?: ReactNode;
  hasFooterExtra: boolean;
  hasCustomMainView: boolean;
  onSelectNativeChat?: () => void;
}) {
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
  const selectNativeRef = useRef(onSelectNativeChat);
  selectNativeRef.current = onSelectNativeChat;
  const [onMenu] = useState(() => (...args: Parameters<typeof chatMenu.toggle>) => menuRef.current.toggle(...args));
  const [onRenamed] = useState(() => () => menuRef.current.stopRenaming());
  const [onSelectNative] = useState(() => () => selectNativeRef.current?.());
  const [all, setAll] = useState<readonly string[]>([]);
  const [collapsedGroups, setCollapsedGroups] = useState<string[]>(() => readCollapsedGroups());
  const toggleGroup = (key: string) => {
    setCollapsedGroups((prev) => {
      const next = prev.includes(key) ? prev.filter((k) => k !== key) : [...prev, key];
      writeCollapsedGroups(next);
      return next;
    });
  };
  const chats = useMemo(() => sortChats(conversations, pinned), [conversations, pinned]);
  const groups = useChatGroups(chats, topChatsExtra, peerAssistantsExtra);
  const waiting = useMemo(() => {
    const asked = new Set(approvals.flatMap(chatsOf));
    return new Set(chats.filter((c) => waitingPlaces[c.place] || asked.has(c.place)).map((c) => c.place));
  }, [chats, waitingPlaces, approvals]);
  const list = useRef<HTMLElement | null>(null);
  useGlide(list, "y", `${chats.map((c) => c.place).join("|")} ${waiting.size} ${all.join()} ${collapsedGroups.join()}`);

  return (
    <nav
      ref={list}
      className={cn(
        "thin-scroll mt-1 min-h-0 flex-1 overflow-x-clip overflow-y-auto px-1",
        hasFooterExtra ? "pb-2 max-md:pb-3" : "pb-[90px] max-md:pb-[calc(152px+env(safe-area-inset-bottom,0px))]",
      )}
      aria-label={t.chatList}
    >
      {loading ? (
        <div className="space-y-1 pt-3" data-testid="sidebar-skeleton" role="status" aria-label={t.loadingChats}>
          {["w-4/5", "w-3/5", "w-2/3"].map((w) => (
            <div key={w} className="flex h-15 items-center gap-3 px-2.5"><div className="mono-late size-11 rounded-[32%] bg-surface2" /><div className={cn("mono-late h-3 rounded-md bg-surface2", w)} /></div>
          ))}
        </div>
      ) : (
        <>
          <AwayNote />
          <NeedsYou chats={chats.filter((c) => waiting.has(c.place))} onSelectNativeChat={onSelectNative} />
          {groups.map(({ key, kind, title, icon, chats: here }) => {
            const isCollapsed = collapsedGroups.includes(key);
            const shown = (kind === "other" || kind === "app") && !all.includes(key) ? here.slice(0, LISTED[kind]) : here;
            const slotExtra = kind === "contact" ? topChatsExtra : kind === "pair" ? peerAssistantsExtra : null;
            return (
              <section key={key} aria-label={title} data-testid={`chats-${kind}`}>
                <h2 data-glide={`title-${key}`} className="pt-2 pb-0.5">
                  <button
                    type="button"
                    data-testid={`group-toggle-${key}`}
                    aria-expanded={!isCollapsed}
                    onClick={() => toggleGroup(key)}
                    className="flex min-h-9 w-full items-center gap-1.5 rounded-lg px-2 py-1 text-left text-sm font-medium text-mutedfg transition-colors hover:bg-hover/60 hover:text-fg max-md:min-h-11"
                  >
                    <ChevronDown
                      aria-hidden="true"
                      className={cn("size-3.5 shrink-0 transition-transform duration-150", isCollapsed && "-rotate-90")}
                    />
                    {icon}
                    <span className="min-w-0 truncate">{title}</span>
                    {isCollapsed ? <CollapsedGroupBadge groupKey={key} chats={here} /> : null}
                  </button>
                </h2>
                {isCollapsed ? null : (
                  <>
                    {shown.length > 0 ? (
                      <ul>
                        {shown.map((chat) => (
                          <ChatRow
                            key={chat.place} chat={chat} souls={souls} waiting={waiting.has(chat.place)} pinned={pinned.includes(chat.place)}
                            renaming={chatMenu.renaming?.place === chat.place} phone={phone} hasCustomMainView={hasCustomMainView}
                            onMenu={onMenu} onRenamed={onRenamed} onSelectNativeChat={onSelectNative}
                          />
                        ))}
                      </ul>
                    ) : null}
                    {slotExtra}
                    {(kind === "other" || kind === "app") && here.length > LISTED[kind] ? (
                      <Row
                        className="min-h-11 text-[15px] text-mutedfg"
                        onClick={() => setAll(all.includes(key) ? all.filter((k) => k !== key) : [...all, key])}
                      >
                        {all.includes(key) ? t.showLess : t.showMoreChats.replace("{n}", String(here.length - LISTED[kind]))}
                      </Row>
                    ) : null}
                  </>
                )}
              </section>
            );
          })}
          {sidebarExtra}
        </>
      )}
      {chatMenu.menu}
    </nav>
  );
});

/** What waits for the person, from every conversation, before anything else. */
function NeedsYou({ chats, onSelectNativeChat }: { chats: Conversation[]; onSelectNativeChat?: () => void }) {
  const t = useT();
  const souls = useStore((s) => s.souls);
  const approvals = useStore((s) => s.approvals);
  const active = useStore((s) => s.activePlace);
  const selectSession = useStore((s) => s.selectSession);
  const elsewhere = chats.filter((c) => c.place !== active);
  if (elsewhere.length === 0) return null;
  return (
    <section aria-label={t.needsYou} data-testid="needs-you" className="space-y-1.5 pb-1">
      <h2 className="px-2.5 pt-3 text-sm font-medium text-mutedfg">{t.needsYou}</h2>
      {elsewhere.map((chat) => {
        const request = approvals.find((a) => chatsOf(a).includes(chat.place));
        const asker = souls.find((x) => x.id === request?.soul_id) ?? souls.find((x) => x.id === chat.main);
        return (
          <button key={chat.place} type="button" onClick={() => { onSelectNativeChat?.(); void selectSession(chat.place); }} className="mono-rise flex w-full items-center gap-3 rounded-xl bg-canvas px-2.5 py-2.5 text-left hover:bg-hover">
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
