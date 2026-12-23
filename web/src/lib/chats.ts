import type { Conversation, Soul } from "../api/types";
import type { Dictionary } from "../i18n/en";
import { displaySessionTitle } from "./utils";

/** What a conversation is called: a contact by its assistant, a pair by both. */
export function chatName(chat: Conversation | undefined, souls: readonly Soul[], t: Dictionary): string {
  if (!chat) return "";
  const names = () => chat.members.map((id) => souls.find((x) => x.id === id)?.name ?? id);
  if (chat.kind === "contact") return names()[0] ?? chat.title;
  if (chat.kind === "pair") return names().join(" & ");
  return displaySessionTitle(chat, chat.kind === "channel" ? names().join(", ") : t.untitledChat);
}

/** Pinned ones first, then the one with the newest message. Assistants nobody wrote to yet keep their order. */
export function sortChats(chats: readonly Conversation[], pinned: readonly string[]): Conversation[] {
  const at = (c: Conversation) => c.last_message?.timestamp_ms ?? 0;
  const pin = (c: Conversation) => Number(pinned.includes(c.place));
  return [...chats].sort((a, b) => pin(b) - pin(a) || at(b) - at(a));
}

const DAY = 86_400_000;

/** The time of a message as a list shows it: the hour today, then the day, then the date. */
export function shortWhen(ms: number, locale: string, now = Date.now()): string {
  const midnight = new Date(now).setHours(0, 0, 0, 0);
  if (ms >= midnight) return new Intl.DateTimeFormat(locale, { hour: "2-digit", minute: "2-digit" }).format(ms);
  if (ms >= midnight - DAY) {
    const word = new Intl.RelativeTimeFormat(locale, { numeric: "auto" }).format(-1, "day");
    return word.charAt(0).toUpperCase() + word.slice(1);
  }
  if (ms >= midnight - 6 * DAY) return new Intl.DateTimeFormat(locale, { weekday: "short" }).format(ms);
  return new Intl.DateTimeFormat(locale, { day: "numeric", month: "short" }).format(ms);
}
