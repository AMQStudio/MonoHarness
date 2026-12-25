import type { Approval, Conversation } from "../api/types";

/** Chats where an open request is shown and answered. */
export function chatsOf(request: Approval): readonly string[] {
  if (request.status !== "pending") return [];
  return request.chat ? [request.chat] : request.places ?? [];
}

/** Open requests of one chat, the first asked first. */
export function requestsOf(approvals: readonly Approval[], place: string | null): Approval[] {
  return approvals.filter((a) => place !== null && chatsOf(a).includes(place));
}

/**
 * Requests to show at the composer: those of the open chat, else the ones that belong to no
 * listed chat, which could not be answered anywhere else.
 */
export function requestsAt(approvals: readonly Approval[], place: string | null, conversations: readonly Conversation[]): Approval[] {
  const here = requestsOf(approvals, place);
  if (here.length > 0) return here;
  const listed = new Set(conversations.map((c) => c.place));
  return approvals.filter((a) => a.status === "pending" && !chatsOf(a).some((p) => listed.has(p)));
}
