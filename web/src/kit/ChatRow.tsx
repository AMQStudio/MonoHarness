import { MoreHorizontal } from "lucide-react";
import { memo } from "react";
import type { Session, Soul } from "../api/types";
import { cn, displaySessionTitle } from "../lib/utils";
import { useStore } from "../store";
import { BotAvatar } from "./BotAvatar";
import { RenameChat, type ChatRef } from "./ChatMenu";
import { Button } from "./ui/button";
import { rowClass } from "./ui/row";
import { useT } from "./useT";

type ChatState = "waiting" | "working" | "new" | null;

/** One mark per row; its words are read out and shown as a tooltip. */
function StateMark({ state }: { state: ChatState }) {
  const t = useT();
  if (!state) return null;
  const label = { waiting: t.waitingForYou, working: t.chatWorking, new: t.unreadReply }[state];
  return (
    <span className="grid size-4 shrink-0 place-items-center" title={label} data-testid={`chat-state-${state}`}>
      {state === "waiting" ? <span className="size-2.5 rounded-full border-2 border-fg" />
        : state === "working" ? <span className="mono-working h-[3px] w-3 rounded-full bg-fg2" />
        : <span className="size-[7px] rounded-full bg-fg" />}
      <span className="sr-only">{label}</span>
    </span>
  );
}

/** A chat in the list. It re-renders only when its own data or state changes. */
export const ChatRow = memo(function ChatRow({ chat, waiting, soul, renaming, menuOpen, onMenu, onRenamed }: {
  chat: Session;
  waiting: boolean;
  /** Shown as a small avatar while chats of several assistants are listed. */
  soul?: Soul;
  renaming: boolean;
  menuOpen: boolean;
  onMenu: (chat: ChatRef, anchor: HTMLElement) => void;
  onRenamed: () => void;
}) {
  const t = useT();
  const active = useStore((s) => s.activePlace === chat.place && s.activeSoulId === chat.soul_id);
  const state = useStore((s): ChatState => (
    waiting ? "waiting"
      : s.processingPlaces[chat.place] ? "working"
      : !active && (s.unreadPlaces[chat.place] || s.promiseAlertsByPlace[chat.place]) ? "new"
      : null
  ));
  const selectSession = useStore((s) => s.selectSession);
  const setMobileSidebarOpen = useStore((s) => s.setMobileSidebarOpen);
  const title = displaySessionTitle(chat, t.untitledChat);
  const ref = { place: chat.place, soulId: chat.soul_id, title };

  if (renaming) return <li className="py-0.5"><RenameChat chat={ref} onDone={onRenamed} /></li>;
  return (
    <li
      data-testid={`session-row-${chat.place}`}
      data-glide={chat.place}
      className="group relative flex items-center [contain-intrinsic-size:auto_34px] [content-visibility:auto]"
      onContextMenu={(e) => {
        const button = e.currentTarget.querySelector<HTMLElement>("[aria-haspopup]");
        if (button) { e.preventDefault(); onMenu(ref, button); }
      }}
    >
      <button
        type="button"
        aria-current={active ? "true" : undefined}
        title={title}
        onClick={() => { void selectSession(chat.place, chat.soul_id); setMobileSidebarOpen(false); }}
        className={cn(rowClass, "-outline-offset-2 group-hover:bg-hover max-md:pr-11", active ? "bg-hover font-medium text-fg" : "text-fg2 group-hover:text-fg")}
      >
        {soul ? <BotAvatar soul={soul} size={16} /> : null}
        <span className="min-w-0 flex-1 truncate">{title}</span>
        {/* The menu button takes this place while the row is pointed at. */}
        <span className={cn("flex md:group-focus-within:invisible md:group-hover:invisible", menuOpen && "md:invisible")}><StateMark state={state} /></span>
      </button>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-haspopup="menu"
        aria-expanded={menuOpen}
        aria-label={`${t.moreActions}: ${title}`}
        title={t.moreActions}
        onClick={(e) => onMenu(ref, e.currentTarget)}
        className={cn("!absolute right-0.5 -outline-offset-2 max-md:size-10", menuOpen ? "" : "md:opacity-0 md:group-focus-within:opacity-100 md:group-hover:opacity-100")}
      >
        <MoreHorizontal />
      </Button>
    </li>
  );
});
