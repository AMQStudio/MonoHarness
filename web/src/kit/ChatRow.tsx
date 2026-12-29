import { CalendarClock, Hash, Pin } from "lucide-react";
import { memo, useEffect, useRef } from "react";
import type { Conversation, Soul } from "../api/types";
import { chatName, lastLine, shortWhen } from "../lib/chats";
import { tint } from "../lib/look";
import { cn } from "../lib/utils";
import { useStore } from "../store";
import { BotAvatar, PersonAvatar } from "./BotAvatar";
import { RenameChat, type ChatRef } from "./ChatMenu";
import { PluginIcon } from "./PluginIcon";
import { useT } from "./useT";

/** Somebody in a connected app, with the sign of that app in the corner. */
function AppFace({ chat, size }: { chat: Conversation; size: number }) {
  const plugin = useStore((s) => s.plugins.find((p) => p.id === chat.plugin));
  return (
    <span className="relative shrink-0" style={{ width: size, height: size }}>
      <PersonAvatar name={chat.title} size={size} />
      {plugin ? (
        <span title={plugin.display_name || plugin.name} data-testid="app-badge" className="absolute -right-0.5 -bottom-0.5 grid place-items-center overflow-hidden rounded-full border-2 border-bg bg-surface text-fg" style={{ width: size * 0.48, height: size * 0.48 }}>
          <PluginIcon id={plugin.id} name={plugin.name} displayName={plugin.display_name} iconUrl={plugin.icon_url} iconSvg={plugin.icon_svg} size={Math.round(size * 0.48) - 4} />
        </span>
      ) : null}
    </span>
  );
}

/** The picture of a conversation: its assistant, two of them, or the sign of a channel. */
export function ChatFace({ chat, souls, size = 44 }: { chat: Conversation; souls: readonly Soul[]; size?: number }) {
  const [first, second] = chat.members.map((id) => souls.find((x) => x.id === id));
  if (chat.kind === "channel") {
    return <span aria-hidden="true" className="grid shrink-0 place-items-center rounded-[32%] bg-fg/8 text-mutedfg [&>svg]:size-[46%]" style={{ width: size, height: size }}><Hash /></span>;
  }
  if (chat.kind === "app") return <AppFace chat={chat} size={size} />;
  if (chat.kind === "pair" && first && second) {
    return (
      <span aria-hidden="true" className="relative shrink-0" style={{ width: size, height: size }}>
        <BotAvatar soul={first} size={size * 0.68} className="absolute top-0 left-0" />
        <BotAvatar soul={second} size={size * 0.68} className="absolute right-0 bottom-0" />
      </span>
    );
  }
  return first ? <BotAvatar soul={first} size={size} /> : <span className="shrink-0 rounded-[32%] bg-surface2" style={{ width: size, height: size }} />;
}

/** How long a finger holds a chat row before its menu opens. */
const LONG_PRESS_MS = 480;

/** A conversation in the list. It re-renders only when its own data or state changes. */
export const ChatRow = memo(function ChatRow({
  chat, souls, waiting, pinned, renaming, phone = false, hasCustomMainView = false, onMenu, onRenamed, onSelectNativeChat,
}: {
  chat: Conversation;
  souls: readonly Soul[];
  waiting: boolean;
  pinned: boolean;
  renaming: boolean;
  phone?: boolean;
  hasCustomMainView?: boolean;
  onMenu: (chat: ChatRef, anchor: HTMLElement) => void;
  onRenamed: () => void;
  onSelectNativeChat?: () => void;
}) {
  const t = useT();
  const locale = useStore((s) => s.resolvedLocale);
  const active = useStore((s) => !phone && !hasCustomMainView && s.activePlace === chat.place && !s.scheduledPage);
  const working = useStore((s) => Boolean(s.processingPlaces[chat.place]));
  const takenOver = useStore((s) => chat.kind === "app" && Boolean(s.takeoverByPlace[chat.place]?.active ?? chat.takeover?.active));
  const unread = useStore((s) => (active ? 0 : s.unreadPlaces[chat.place] ?? 0));
  const promise = useStore((s) => !active && Boolean(s.promiseAlertsByPlace[chat.place]));
  const draft = useStore((s) => (active ? "" : s.drafts[chat.place]?.trim() ?? ""));
  const selectSession = useStore((s) => s.selectSession);
  const name = chatName(chat, souls, t);
  const ref = { place: chat.place, title: name };
  const press = useRef<{ timer: number; x: number; y: number } | null>(null);
  const heldRef = useRef(false);
  const cancelPress = () => {
    if (press.current) {
      window.clearTimeout(press.current.timer);
      press.current = null;
    }
  };
  useEffect(() => cancelPress, []);
  const last = chat.last_message;
  const preview = last ? lastLine(chat, t).trim() : "";
  const troubled = Boolean(chat.trouble) || (chat.kind === "contact" && Boolean(souls.find((x) => x.id === chat.main)?.trouble));
  const speaker = last?.from === "person" ? t.you : chat.kind === "app" ? souls.find((x) => x.id === last?.from)?.name : chat.kind === "contact" || chat.kind === "other" ? "" : souls.find((x) => x.id === last?.from)?.name;
  const coloured = active && chat.kind === "contact";

  if (renaming) return <li className="px-1 py-1.5"><RenameChat chat={ref} onDone={onRenamed} /></li>;
  return (
    <li data-testid={`session-row-${chat.place}`} data-glide={chat.place} className="rounded-xl data-lifted:relative data-lifted:z-1 data-lifted:bg-sidebar">
      <button
        type="button"
        aria-current={active ? "true" : undefined}
        onClick={() => {
          if (heldRef.current) { heldRef.current = false; return; }
          onSelectNativeChat?.();
          void selectSession(chat.place);
        }}
        onContextMenu={(e) => { e.preventDefault(); onMenu(ref, e.currentTarget); }}
        onPointerDown={(e) => {
          if (e.pointerType !== "touch") return;
          const anchor = e.currentTarget;
          heldRef.current = false;
          cancelPress();
          const timer = window.setTimeout(() => {
            press.current = null;
            heldRef.current = true;
            navigator.vibrate?.(10);
            onMenu(ref, anchor);
          }, LONG_PRESS_MS);
          press.current = { timer, x: e.clientX, y: e.clientY };
        }}
        onPointerMove={(e) => {
          const p = press.current;
          if (p && Math.hypot(e.clientX - p.x, e.clientY - p.y) > 8) cancelPress();
        }}
        onPointerUp={cancelPress}
        onPointerCancel={cancelPress}
        onPointerLeave={cancelPress}
        onKeyDown={(e) => { if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) { e.preventDefault(); onMenu(ref, e.currentTarget); } }}
        style={tint(souls.find((x) => x.id === chat.main))}
        className={cn(
          "group/row flex min-h-11 w-full min-w-0 items-center gap-3 rounded-xl px-2.5 py-2 text-left -outline-offset-2 transition-colors max-md:select-none max-md:[-webkit-touch-callout:none]",
          coloured ? "bg-who text-white" : active ? "bg-canvas" : "hover:bg-canvas/55 active:bg-hover",
        )}
      >
        <ChatFace chat={chat} souls={souls} />
        <span className="min-w-0 flex-1">
          <span className="flex items-center gap-1.5">
            <span className="min-w-0 flex-1 truncate text-[15px] font-semibold">{name}</span>
            {pinned ? <Pin className="size-3 shrink-0 rotate-45" role="img" aria-label={t.pinnedSection} /> : null}
            {chat.active_schedule_count > 0 ? <CalendarClock className="size-3.5 shrink-0" role="img" aria-label={t.scheduled} /> : null}
            {last ? <time className={cn("shrink-0 text-xs", coloured ? "text-white/95" : "text-mutedfg")}>{shortWhen(last.timestamp_ms, locale)}</time> : null}
          </span>
          <span className="flex min-h-5 items-center gap-2">
            <span className={cn("min-w-0 flex-1 truncate text-sm", coloured ? "text-white/95" : waiting || takenOver ? "font-medium text-warn" : "text-mutedfg")}>
              {waiting ? <span data-testid="chat-state-waiting">{t.waitingForYou}</span>
                : working ? <span data-testid="chat-state-working">{t.chatWorking}…</span>
                : takenOver ? <span data-testid="chat-state-takeover" className="inline-flex items-center gap-1.5"><span className="size-1.5 shrink-0 rounded-full bg-warn" aria-hidden="true" />{t.takeoverYouAnswering}</span>
                : troubled ? <span className={coloured ? "" : "text-err"}>{t.cannotAnswer}</span>
                : draft ? <><span className="text-err">{t.draft}: </span>{draft}</>
                : preview ? <>{speaker ? `${speaker}: ` : ""}{preview}</> : chat.kind === "contact" ? souls.find((x) => x.id === chat.main)?.bio ?? t.noMessages : t.noMessages}
            </span>
            {unread > 0 || promise ? (
              <span data-testid="chat-state-new" className="grid h-5 min-w-5 shrink-0 place-items-center rounded-full bg-accent px-1.5 text-xs font-semibold text-accentfg">
                {unread > 0 ? unread : "!"}<span className="sr-only"> {t.unreadReply}</span>
              </span>
            ) : null}
          </span>
        </span>
      </button>
    </li>
  );
});
