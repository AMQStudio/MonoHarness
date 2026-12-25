import type { Conversation, Soul, UiMessage } from "../api/types";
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

/** What two assistants say to each other and a chat of a connected app can be read, not written in. */
export const isOnlyRead = (chat: Conversation) => chat.kind === "pair" || chat.kind === "app";

/** The last message of a chat, in one line. A sticker comes as a sign that is made for the assistants. */
export function lastLine(chat: Conversation, t: Dictionary): string {
  return (chat.last_message?.text ?? "").replace(/^\[sticker\]/, t.appSticker);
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

/** The day of `ms` in words, for the line between the messages of two days. */
export function dayWords(ms: number, locale: string, now = Date.now()): string {
  const day = new Date(ms).setHours(0, 0, 0, 0);
  const ago = Math.round((new Date(now).setHours(0, 0, 0, 0) - day) / DAY);
  if (ago === 0 || ago === 1) {
    const word = new Intl.RelativeTimeFormat(locale, { numeric: "auto" }).format(-ago, "day");
    return word.charAt(0).toUpperCase() + word.slice(1);
  }
  if (ago > 1 && ago < 7) return new Intl.DateTimeFormat(locale, { weekday: "long" }).format(ms);
  const thisYear = new Date(ms).getFullYear() === new Date(now).getFullYear();
  return new Intl.DateTimeFormat(locale, { day: "numeric", month: "long", ...(thisYear ? {} : { year: "numeric" }) }).format(ms);
}

/** How a message stands to the one before it. */
export interface Standing {
  /** It is the first of this day (ms). */
  day?: number;
  /** The same person in a connected app goes on. */
  goesOn?: boolean;
}

/** Where a new day begins, and where somebody goes on without a new name. */
export function standings(messages: readonly UiMessage[]): Record<string, Standing> {
  const out: Record<string, Standing> = {};
  let last: { day: number; message: UiMessage } | undefined;
  for (const message of messages) {
    const at = message.sent_at ?? Date.parse(message.created_at ?? message.started_at ?? "");
    const day = Number.isNaN(at) ? last?.day : new Date(at).setHours(0, 0, 0, 0);
    if (day === undefined) continue;
    const sameDay = last?.day === day;
    out[message.id] = {
      ...(sameDay ? {} : { day }),
      goesOn: sameDay && Boolean(message.app && last?.message.app) && message.sender === last?.message.sender,
    };
    last = { day, message };
  }
  return out;
}
