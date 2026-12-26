import { ArrowLeft, MoreHorizontal, PanelLeft, PanelRight } from "lucide-react";
import { chatName } from "../lib/chats";
import { chatsOf } from "../lib/requests";
import { PROFILE_TAB, TASKS_TAB, chatAt, useStore } from "../store";
import { RenameChat, useChatMenu } from "./ChatMenu";
import { ChatFace } from "./ChatRow";
import { panelKey } from "./SidePanel";
import { Button, IconButton } from "./ui/button";
import { useT } from "./useT";

/** Who one talks to, plugin status items and the side panel button. */
export function ChatHeader({ canShare }: { canShare: boolean }) {
  const t = useT();
  const place = useStore((s) => s.activePlace);
  const chat = useStore((s) => chatAt(s, s.activePlace));
  const souls = useStore((s) => s.souls);
  const working = useStore((s) => Boolean(place && s.processingPlaces[place]));
  const waiting = useStore((s) => Boolean(place && (s.waitingPlaces[place] || s.approvals.some((a) => chatsOf(a).includes(place)))));
  const listHidden = useStore((s) => s.sidebarCollapsed);
  const toggleSidebar = useStore((s) => s.toggleSidebar);
  const setLayerOpen = useStore((s) => s.setMobileSidebarOpen);
  const statusItems = useStore((s) => s.contributions?.status_bar);
  const panel = useStore((s) => s.panel);
  const openPanel = useStore((s) => s.openPanel);
  const chatMenu = useChatMenu(canShare);
  const name = chatName(chat, souls, t);
  const people = chat?.members.map((id) => souls.find((x) => x.id === id)?.name ?? id) ?? [];
  const about = waiting ? t.waitingForYou : working ? `${t.chatWorking}…` : chat?.kind === "channel" ? people.join(", ") : chat?.kind === "contact" ? souls.find((x) => x.id === chat.main)?.bio : undefined;

  return (
    <header
      className="flex h-[66px] shrink-0 items-center gap-1 pr-3 pl-4 max-md:h-15 max-md:!px-2"
      style={{ paddingLeft: "calc(var(--settled-l, 0px) + 16px)", paddingRight: "calc(var(--settled-r, 0px) + 12px)" }}
    >
      <div className="mono-edge-left flex min-w-0 flex-1 items-center gap-1">
        <IconButton label={t.showChatList} className="md:hidden" onClick={() => setLayerOpen(true)}><ArrowLeft /></IconButton>
        {listHidden ? <IconButton label={t.showChatList} className="max-md:hidden" onClick={toggleSidebar}><PanelLeft /></IconButton> : null}
        {!chat ? null
          : chatMenu.renaming ? <div className="flex max-w-md flex-1"><RenameChat chat={chatMenu.renaming} onDone={chatMenu.stopRenaming} /></div>
          : (
            <div key={chat.place} data-glide="title" className="mono-place flex min-w-0 items-center gap-3">
              <button type="button" title={t.profile} onClick={() => openPanel(panel === PROFILE_TAB ? null : PROFILE_TAB)} className="-m-1.5 flex min-w-0 items-center gap-3 rounded-lg p-1.5 text-left transition-colors hover:bg-hover">
                <ChatFace chat={chat} souls={souls} size={38} />
                <span className="min-w-0">
                  <h1 className="truncate text-base leading-tight font-semibold text-fg">{name}</h1>
                  {about ? <span className="block truncate text-sm leading-tight text-mutedfg">{about}</span> : null}
                </span>
              </button>
              <IconButton label={t.moreActions} aria-haspopup="menu" aria-expanded={chatMenu.openPlace !== null} onClick={(e) => chatMenu.toggle({ place: chat.place, title: name }, e.currentTarget)}>
                <MoreHorizontal />
              </IconButton>
            </div>
          )}
      </div>
      <span data-glide="actions" className="mono-edge-right ml-auto flex min-w-0 shrink-0 items-center gap-1">
        {statusItems?.map((c) => (
          c.entry
            ? <Button key={panelKey(c)} variant="ghost" size="sm" className="max-w-40 max-md:hidden" onClick={() => openPanel(panelKey(c))}><span className="truncate">{c.title}</span></Button>
            : <span key={panelKey(c)} className="max-w-40 truncate px-2 text-xs text-mutedfg max-md:hidden">{c.title}</span>
        ))}
        <IconButton label={t.sidePanel} aria-expanded={panel !== null} data-testid="side-panel-button" onClick={() => openPanel(panel ? null : TASKS_TAB)}><PanelRight /></IconButton>
      </span>
      {chatMenu.menu}
    </header>
  );
}
