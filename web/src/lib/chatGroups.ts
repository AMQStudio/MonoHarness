import type { Session } from "../api/types";
import { displaySessionTitle } from "./utils";

export type ChatGroupId = "waiting" | "pinned" | "today" | "week" | "older";
export interface ChatGroup {
  id: ChatGroupId;
  chats: Session[];
}

const DAY_MS = 86_400_000;

/** Chats of all given assistants, newest first, in the order the list shows them. Empty chats and groups are left out. */
export function groupChats(
  sessionsBySoul: Record<string, Session[]>,
  { waiting, pinned, now = new Date() }: {
    waiting: (chat: Session) => boolean;
    pinned: Record<string, string[]>;
    now?: Date;
  },
): ChatGroup[] {
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const groups: Record<ChatGroupId, Session[]> = { waiting: [], pinned: [], today: [], week: [], older: [] };
  const chats = Object.values(sessionsBySoul).flat().sort((a, b) => (b.last_activity_ms ?? 0) - (a.last_activity_ms ?? 0));
  for (const chat of chats) {
    const at = chat.last_activity_ms ?? 0;
    // The server always lists an assistant's first chat, also before anything was said in it.
    if (!at && !displaySessionTitle(chat, "") && !waiting(chat)) continue;
    const id: ChatGroupId = waiting(chat) ? "waiting"
      : chat.pinned || pinned[chat.soul_id]?.includes(chat.place) ? "pinned"
      : at >= today ? "today"
      : at >= today - 7 * DAY_MS ? "week"
      : "older";
    groups[id].push(chat);
  }
  return (Object.keys(groups) as ChatGroupId[]).filter((id) => groups[id].length > 0).map((id) => ({ id, chats: groups[id] }));
}
