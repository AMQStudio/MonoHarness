import { ArrowLeft, CornerUpLeft, Hand, MoreHorizontal, MoreVertical, NotebookTabs, PanelLeft, PanelRight } from "lucide-react";
import { chatName } from "../lib/chats";
import { chatsOf } from "../lib/requests";
import { useTakeoverCountdown } from "../lib/takeover";
import { PHONE, useMedia } from "../lib/useMedia";
import { BOARD_TAB, PROFILE_TAB, TASKS_TAB, chatAt, takeoverAt, useStore } from "../store";
import { useBoard } from "./boardStore";
import { countUnreadChats } from "./BottomNav";
import { RenameChat, useChatMenu } from "./ChatMenu";
import { ChatFace } from "./ChatRow";
import { panelKey } from "./SidePanel";
import { Button, IconButton } from "./ui/button";
import { MenuItem } from "./ui/row";
import { useT } from "./useT";

/** Floating header pills: back button (phone), face/name/status pill, chat menu and side panel button. */
export function ChatHeader({ canShare, displayPlace }: { canShare: boolean; displayPlace?: string | null }) {
  const t = useT();
  const phone = useMedia(PHONE);
  const place = useStore((s) => displayPlace ?? s.activePlace);
  const chat = useStore((s) => chatAt(s, place));
  const souls = useStore((s) => s.souls);
  const working = useStore((s) => Boolean(place && s.processingPlaces[place]));
  const waiting = useStore((s) => Boolean(place && (s.waitingPlaces[place] || s.approvals.some((a) => chatsOf(a).includes(place)))));
  const otherUnread = useStore((s) => countUnreadChats(s.unreadPlaces, place));
  const listHidden = useStore((s) => s.sidebarCollapsed);
  const toggleSidebar = useStore((s) => s.toggleSidebar);
  const closeChat = useStore((s) => s.closeChat);
  const statusItems = useStore((s) => s.contributions?.status_bar);
  const panel = useStore((s) => s.panel);
  const openPanel = useStore((s) => s.openPanel);
  const board = useBoard(chat?.main, chat?.place);
  const boardOpen = panel === BOARD_TAB;
  const boardLabel = board.items.length > 0
    ? t.boardCountLabel.replace("{n}", String(board.items.length))
    : t.boardTitle;
  const toggleBoard = () => openPanel(boardOpen ? null : BOARD_TAB);
  const takeover = useStore((s) => (chat?.kind === "app" ? takeoverAt(s, chat.place) : undefined));
  const takeoverPending = useStore((s) => Boolean(chat?.kind === "app" && s.takeoverPendingByPlace[chat.place]));
  const loadTakeover = useStore((s) => s.loadTakeover);
  const takeoverChat = useStore((s) => s.takeoverChat);
  const returnToAssistant = useStore((s) => s.returnToAssistant);
  const takeoverCountdown = useTakeoverCountdown(takeover, () => {
    if (chat?.kind === "app") void loadTakeover(chat.place);
  });
  const assistantName = souls.find((x) => x.id === chat?.main)?.name ?? "Mono";
  const chatMenu = useChatMenu(canShare, {
    align: phone ? "end" : "start",
    extraItems: phone
      ? (close) => (
          <>
            {chat?.kind === "app" ? (
              <MenuItem
                icon={takeoverCountdown.active ? <CornerUpLeft /> : <Hand />}
                disabled={takeoverPending}
                onClick={() => {
                  close();
                  if (takeoverCountdown.active) void returnToAssistant(chat.place);
                  else void takeoverChat(chat.place);
                }}
              >
                {takeoverCountdown.active
                  ? t.takeoverReturn.replace("{assistant}", assistantName)
                  : t.takeoverStart}
              </MenuItem>
            ) : null}
            <MenuItem
              icon={<PanelRight />}
              onClick={() => { close(); openPanel(panel ? null : TASKS_TAB); }}
            >
              {t.sidePanel}
            </MenuItem>
          </>
        )
      : undefined,
  });
  const name = chatName(chat, souls, t);
  const people = chat?.members.map((id) => souls.find((x) => x.id === id)?.name ?? id) ?? [];
  const appAbout = chat?.kind === "app"
    ? takeoverCountdown.active
      ? phone
        ? `${t.you}, ${t.takeoverRemaining.replace("{time}", takeoverCountdown.formatted)}`
        : t.takeoverYouAnswering
      : t.takeoverAssistantAnswering.replace("{assistant}", assistantName)
    : undefined;
  const about = chat?.kind === "app" && takeoverCountdown.active
    ? appAbout
    : waiting
      ? t.waitingForYou
      : working
        ? `${t.chatWorking}…`
        : chat?.kind === "app"
          ? appAbout
          : chat?.kind === "channel"
            ? people.join(", ")
            : chat?.kind === "contact"
              ? souls.find((x) => x.id === chat.main)?.bio
              : undefined;

  return (
    <header
      className="pointer-events-none relative flex items-center gap-2 pt-[calc(10px+env(safe-area-inset-top,0px))] pb-2 max-md:pr-[calc(10px+env(safe-area-inset-right,0px))] max-md:pl-[calc(10px+env(safe-area-inset-left,0px))]"
      style={phone ? undefined : { paddingLeft: "calc(var(--settled-l, 0px) + 12px)", paddingRight: "calc(var(--settled-r, 0px) + 12px)" }}
    >
      <div aria-hidden="true" className="mono-fade-top pointer-events-none absolute inset-x-0 top-0 -z-10 h-[calc(100%+20px)]" />
      <div className="mono-edge-left flex min-w-0 flex-1 items-center gap-2">
        {phone ? (
          <IconButton
            label={otherUnread > 0 ? `${t.showChatList}, ${t.unreadChats.replace("{n}", String(otherUnread))}` : t.showChatList}
            onClick={closeChat}
            className="mono-glass pointer-events-auto size-11 text-fg2 hover:text-fg"
          >
            <ArrowLeft aria-hidden="true" />
            {otherUnread > 0 ? (
              <span
                data-testid="back-unread-badge"
                aria-hidden="true"
                className="absolute -top-1 -right-1 grid h-[18px] min-w-[18px] place-items-center rounded-full bg-accent px-1 text-[11px] leading-none font-semibold text-accentfg tabular-nums"
              >
                {otherUnread > 99 ? "99+" : otherUnread}
              </span>
            ) : null}
          </IconButton>
        ) : listHidden ? (
          <IconButton
            label={t.showChatList}
            onClick={toggleSidebar}
            className="mono-glass pointer-events-auto size-10 text-fg2 hover:text-fg"
          >
            <PanelLeft aria-hidden="true" />
          </IconButton>
        ) : null}
        {!chat ? null
          : chatMenu.renaming ? (
            <div className="mono-glass pointer-events-auto flex max-w-md flex-1 items-center rounded-full px-2 py-1">
              <RenameChat chat={chatMenu.renaming} onDone={chatMenu.stopRenaming} />
            </div>
          ) : (
            <div key={chat.place} data-glide="title" className="mono-place flex min-w-0 items-center gap-2">
              <button
                type="button"
                title={t.profile}
                onClick={() => openPanel(panel === PROFILE_TAB ? null : PROFILE_TAB)}
                className="mono-glass pointer-events-auto flex h-12 min-w-0 items-center gap-2.5 rounded-full py-1 pr-4 pl-1.5 text-left transition-colors hover:text-fg max-md:h-[46px]"
              >
                <ChatFace chat={chat} souls={souls} size={36} />
                <span className="min-w-0">
                  <h1 className="truncate text-[15px] leading-tight font-semibold text-fg">{name}</h1>
                  {about ? (
                    <span
                      data-testid={chat.kind === "app" ? "header-takeover-status" : undefined}
                      className="flex min-w-0 items-center gap-1.5 text-xs leading-tight text-fg2"
                    >
                      {chat.kind === "app" && takeoverCountdown.active ? (
                        <span className="size-1.5 shrink-0 rounded-full bg-warn" aria-hidden="true" />
                      ) : null}
                      <span className="truncate tabular-nums">{about}</span>
                    </span>
                  ) : null}
                </span>
              </button>
              {phone ? null : (
                <IconButton
                  label={t.moreActions}
                  aria-haspopup="menu"
                  aria-expanded={chatMenu.openPlace !== null}
                  onClick={(e) => chatMenu.toggle({ place: chat.place, title: name }, e.currentTarget)}
                  className="mono-glass pointer-events-auto size-10 text-fg2 hover:text-fg"
                >
                  <MoreHorizontal aria-hidden="true" />
                </IconButton>
              )}
            </div>
          )}
      </div>
      <span data-glide="actions" className="mono-edge-right ml-auto flex min-w-0 shrink-0 items-center gap-1.5">
        {phone ? (
          chat && !chatMenu.renaming ? (
            <>
              <IconButton
                label={boardLabel}
                aria-expanded={boardOpen}
                data-testid="board-toggle-button"
                onClick={toggleBoard}
                className="mono-glass pointer-events-auto size-11 text-fg2 hover:text-fg"
              >
                <NotebookTabs aria-hidden="true" />
                {board.items.length > 0 ? (
                  <span
                    data-testid="board-count-dot"
                    aria-hidden="true"
                    className="absolute top-2.5 right-2.5 size-1.5 rounded-full bg-who"
                  />
                ) : null}
              </IconButton>
              <IconButton
                label={t.moreActions}
                aria-haspopup="menu"
                aria-expanded={chatMenu.openPlace !== null}
                data-testid="chat-header-menu-button"
                onClick={(e) => chatMenu.toggle({ place: chat.place, title: name }, e.currentTarget)}
                className="mono-glass pointer-events-auto size-11 text-fg2 hover:text-fg"
              >
                <MoreVertical aria-hidden="true" />
              </IconButton>
            </>
          ) : null
        ) : (
          <>
            {chat?.kind === "app" && !chatMenu.renaming ? (
              takeoverCountdown.active ? (
                <div
                  data-testid="header-takeover-pill"
                  className="mono-glass pointer-events-auto flex h-10 items-center gap-2 rounded-full pr-1.5 pl-3 text-xs"
                >
                  <span className="size-2 shrink-0 rounded-full bg-warn" aria-hidden="true" />
                  <span data-testid="header-takeover-countdown" className="font-medium text-fg tabular-nums">
                    {t.takeoverRemaining.replace("{time}", takeoverCountdown.formatted)}
                  </span>
                  <Button
                    variant="outline"
                    size="xs"
                    data-testid="header-return-btn"
                    disabled={takeoverPending}
                    onClick={() => void returnToAssistant(chat.place)}
                    className="h-7 px-2.5"
                  >
                    <CornerUpLeft aria-hidden="true" />
                    <span>{takeoverPending ? t.takeoverReturning : t.takeoverReturn.replace("{assistant}", assistantName)}</span>
                  </Button>
                </div>
              ) : (
                <Button
                  variant="ghost"
                  size="sm"
                  data-testid="header-takeover-btn"
                  disabled={takeoverPending}
                  onClick={() => void takeoverChat(chat.place)}
                  className="mono-glass pointer-events-auto h-10 px-3.5 text-fg hover:bg-hover"
                >
                  <Hand aria-hidden="true" />
                  <span>{takeoverPending ? t.takeoverStarting : t.takeoverStart}</span>
                </Button>
              )
            ) : null}
            {statusItems?.map((c) => (
              c.entry
                ? <Button key={panelKey(c)} variant="ghost" size="sm" className="mono-glass pointer-events-auto max-w-40 text-fg2 hover:text-fg" onClick={() => openPanel(panelKey(c))}><span className="truncate">{c.title}</span></Button>
                : <span key={panelKey(c)} className="mono-glass pointer-events-auto max-w-40 truncate rounded-full px-3 py-1.5 text-xs text-fg2">{c.title}</span>
            ))}
            {chat && !chatMenu.renaming ? (
              <IconButton
                label={boardLabel}
                aria-expanded={boardOpen}
                data-testid="board-toggle-button"
                onClick={toggleBoard}
                className="mono-glass pointer-events-auto size-10 text-fg2 hover:text-fg"
              >
                <NotebookTabs aria-hidden="true" />
                {board.items.length > 0 ? (
                  <span
                    data-testid="board-count-dot"
                    aria-hidden="true"
                    className="absolute top-2 right-2 size-1.5 rounded-full bg-who"
                  />
                ) : null}
              </IconButton>
            ) : null}
            <IconButton
              label={t.sidePanel}
              aria-expanded={panel !== null}
              data-testid="side-panel-button"
              onClick={() => openPanel(panel ? null : TASKS_TAB)}
              className="mono-glass pointer-events-auto size-10 text-fg2 hover:text-fg"
            >
              <PanelRight aria-hidden="true" />
            </IconButton>
          </>
        )}
      </span>
      {chatMenu.menu}
    </header>
  );
}
