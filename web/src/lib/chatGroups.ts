import type { Session } from "../api/types";
import { displaySessionTitle } from "./utils";

export interface ListedChat {
  chat: Session;
  waiting: boolean;
  pinned: boolean;
}

/** The chats of one assistant as its section lists them: those that wait for an answer, the pinned ones, then the newest. */
export function listChats(sessions: Session[], { waiting, pinned }: { waiting: (chat: Session) => boolean; pinned: string[] }): ListedChat[] {
  const rank = (x: ListedChat) => (x.waiting ? 0 : x.pinned ? 1 : 2);
  return sessions
    .map((chat) => ({ chat, waiting: waiting(chat), pinned: Boolean(chat.pinned) || pinned.includes(chat.place) }))
    // The server always lists an assistant's first chat, also before anything was said in it.
    .filter((x) => x.waiting || x.chat.last_activity_ms || displaySessionTitle(x.chat, ""))
    .sort((a, b) => rank(a) - rank(b) || (b.chat.last_activity_ms ?? 0) - (a.chat.last_activity_ms ?? 0));
}
