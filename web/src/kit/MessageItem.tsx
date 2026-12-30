import { MessagePrimitive, useAuiState } from "@assistant-ui/react";
import { FolderOpen, Hash } from "lucide-react";
import { createContext, memo, useContext, useMemo, useState, type FC, type ReactNode } from "react";
import type { AttachmentInfo, UiMessage } from "../api/types";
import { hasChanges } from "../lib/steps";
import { hasActiveTurnBody, hasTurnBody, isTurnActive, isVisibleSpeech, splitTurnSegments } from "../lib/turnParts";
import { tint } from "../lib/look";
import { chatAt, useStore } from "../store";
import { MarkdownText } from "./assistant-ui/markdown-text";
import { AssistantMediaList } from "./AssistantMedia";
import { extractAttachmentMarkers } from "./attachmentMarkers";
import { AppMessage, Reactions } from "./AppMessage";
import { BotAvatar } from "./BotAvatar";
import { AboutNote, AskedNote, KeptNote, ProposalCard, quoteOf, QuoteLine, Reaction, RouteNote } from "./MessageNotes";
import { MessageToolbar } from "./MessageToolbar";
import { BUBBLE, JoinedMessage, Turn } from "./Turn";
import { ScheduleLine } from "./ScheduleLine";
import { TurnFailure } from "./TurnFailure";
import { Button } from "./ui/button";
import { UserAttachmentView, UserEditBox, UserText } from "./UserMessageParts";
import { dayWords, type Standing } from "../lib/chats";
import { cn } from "../lib/utils";
import { useT } from "./useT";

export interface Actions {
  attachmentsByMessage: Record<string, AttachmentInfo[]>;
  messageById: Record<string, UiMessage>;
  standing: Record<string, Standing>;
  isLastAssistant: (id: string) => boolean;
  isInlineHtmlActive: (key: string) => boolean;
  onRegenerate: () => void;
  onSwitchModel: () => void;
  onShareMessage?: (messageId?: string) => void;
  onForkMessage?: (messageId?: string) => void;
  onEditSend: (text: string, attachments: AttachmentInfo[]) => void;
  running: boolean;
  /** Nobody writes here, so nothing is answered, changed or asked for again. */
  readOnly?: boolean;
}
export const ActionsCtx = createContext<Actions>({
  attachmentsByMessage: {},
  messageById: {},
  standing: {},
  isLastAssistant: () => false,
  isInlineHtmlActive: () => true,
  onRegenerate: () => undefined,
  onSwitchModel: () => undefined,
  onShareMessage: undefined,
  onForkMessage: undefined,
  onEditSend: () => undefined,
  running: false,
});

function getText(message: { content: readonly { type: string }[] }): string {
  return message.content
    .filter((p) => p.type === "text")
    .map((p) => (p as unknown as { text: string }).text)
    .join("");
}

/** What belongs to an answer besides its words: whom it asked, what it suggests to change, what it remembered. */
function Notes({ message }: { message: UiMessage }) {
  if (!message.asked && !message.proposal && !message.kept) return null;
  return (
    <div className="grid min-w-0 grid-cols-[minmax(0,1fr)] gap-1 pt-1.5 pl-1">
      {message.asked?.map((a) => <AskedNote key={`${a.pair_place} ${a.message_ids[0]}`} asked={a} />)}
      {message.proposal ? <ProposalCard messageId={message.id} proposal={message.proposal} /> : null}
      <KeptNote message={message} />
    </div>
  );
}

/** Says that a message went on in another conversation, and leads there. */
function LinkedLine({ text, linked }: { text: string; linked: { place: string; title: string } }) {
  const t = useT();
  const selectSession = useStore((s) => s.selectSession);
  return (
    <div className="mono-msg outline-none flex w-full justify-center px-4 py-2" data-testid="linked-line">
      <Button variant="ghost" size="xs" className="text-mutedfg" title={text} onClick={() => void selectSession(linked.place)}><Hash aria-hidden="true" />{t.movedToChannel.replace("{name}", linked.title)}</Button>
    </div>
  );
}

/** Leads to the chat of a connected app in which somebody asked this. */
function AskedIn({ place }: { place: string }) {
  const t = useT();
  const chat = useStore((s) => s.conversations.find((c) => c.place === place));
  const selectSession = useStore((s) => s.selectSession);
  if (!chat) return null;
  return <Button variant="outline" size="xs" className="mt-1.5" onClick={() => void selectSession(place)}>{t.openChatWith.replace("{name}", chat.title)}</Button>;
}

/** What an assistant said. Where several can speak, its face and name say who it was. */
function Spoken({ id, by, children }: { id: string; by?: string; children: ReactNode }) {
  const chat = useStore((s) => chatAt(s, s.activePlace));
  const soul = useStore((s) => s.souls.find((x) => x.id === (by ?? chat?.main)));
  if (!soul || !chat || chat.kind === "contact" || chat.kind === "other") return <div tabIndex={-1} data-message-id={id} className="mono-msg outline-none w-full px-4 py-1.5"><div className="relative min-w-0">{children}</div></div>;
  return (
    <div tabIndex={-1} data-message-id={id} className="mono-msg outline-none flex w-full items-start gap-2.5 px-4 py-1.5" style={tint(soul)}>
      <BotAvatar soul={soul} size={30} />
      <div className="relative min-w-0 flex-1">
        <p className="mb-1.5 flex h-[30px] items-center text-sm font-semibold text-whotext"><span className="truncate">{soul.name}</span></p>
        {children}
      </div>
    </div>
  );
}

/** The day on which the messages below it were written. */
function DayLine({ day }: { day: number }) {
  const locale = useStore((s) => s.resolvedLocale);
  return <p data-testid="day-line" className="mx-auto w-fit px-4 pt-5 pb-2 text-xs font-medium text-mutedfg">{dayWords(day, locale)}</p>;
}

export const MessageItem: FC = memo(function MessageItem() {
  const id = useAuiState((s) => String(s.message.id));
  const day = useContext(ActionsCtx).standing[id]?.day;
  return <>{day === undefined ? null : <DayLine day={day} />}<OneMessage /></>;
});

const OneMessage: FC = memo(function OneMessage() {
  const t = useT();
  const message = useAuiState((s) => s.message);
  const actions = useContext(ActionsCtx);
  const isUser = message.role === "user";
  const [editing, setEditing] = useState(false);
  const raw = actions.messageById[String(message.id)];
  const contact = useStore((s) => { const chat = chatAt(s, s.activePlace); return chat?.kind === "contact" ? chat.place : null; });
  const onMove = contact ? () => void useStore.getState().channelFrom(contact, raw?.id ?? String(message.id)) : undefined;
  const onReply = (words: string) => {
    const quoted = raw && !actions.readOnly && quoteOf(raw, words);
    return quoted ? () => { useStore.getState().setReplyTo(quoted); document.getElementById("message")?.focus(); } : undefined;
  };
  // Only what was sent just now comes up from the composer, not a chat that is opened again.
  const [justSent] = useState(() => Date.now() - (raw?.sent_at ?? 0) < 1000);
  const text = raw?.parts ? raw.text : getText(message);
  const markers = useMemo(() => (isUser ? extractAttachmentMarkers(text) : { text, handles: [] as string[] }), [isUser, text]);
  const atts = useMemo(() => {
    const known = actions.attachmentsByMessage[String(message.id)] ?? [];
    const seen = new Set(known.map((a) => a.handle));
    const extra: AttachmentInfo[] = markers.handles
      .filter((h) => !seen.has(h))
      .map((h) => ({ handle: h, filename: h, mime_type: "", size_bytes: 0, kind: "image" as const }));
    return [...known, ...extra];
  }, [actions.attachmentsByMessage, message.id, markers.handles]);

  if (message.role === "system") {
    if (raw?.linked) return <LinkedLine text={text} linked={raw.linked} />;
    return raw ? <Spoken id={raw.id} by={raw.soul_id}><Notes message={raw} /></Spoken> : null;
  }
  if (isUser) {
    const rawUser = actions.messageById[String(message.id)];
    if (rawUser?.schedule) return <ScheduleLine name={rawUser.schedule} className="mono-msg px-4 pt-4" />;
    if (rawUser?.app) return <AppMessage message={rawUser} atts={atts} goesOn={actions.standing[rawUser.id]?.goesOn} />;
    const artifactIds = rawUser?.artifact_ids ?? [];
    return (
      <div tabIndex={-1} data-message-id={message.id} className={cn("mono-msg outline-none flex w-full justify-end px-4 py-1.5", justSent && "mono-sent")}>
        <div className={cn("relative min-w-0 max-w-[85%] sm:max-w-[76%]", editing && "w-full")}>
          {atts.length > 0 ? (
            <div className="mb-1.5 flex max-w-full flex-wrap justify-end gap-1.5" data-testid="user-attachments">
              {atts.map((a) => (
                <UserAttachmentView key={a.handle} att={a} />
              ))}
            </div>
          ) : null}
          {rawUser?.reply_to ? <div className="flex min-w-0 max-w-full justify-end"><QuoteLine quoted={rawUser.reply_to} /></div> : null}
          {editing ? (
            <UserEditBox
              initial={markers.text}
              onCancel={() => setEditing(false)}
              onSend={(next) => { setEditing(false); actions.onEditSend(next, atts); }}
            />
          ) : markers.text.trim() || atts.length === 0 ? (
            <div className="mono-who ms-auto w-fit max-w-full rounded-2xl rounded-br-[7px] bg-who px-4 py-2.5 text-base text-white [&_a]:text-white [&_code]:bg-white/20">
              <MessagePrimitive.Parts components={{ Text: UserText }} />
            </div>
          ) : null}
          {rawUser?.react ? <div className="flex justify-end pr-3"><Reaction react={rawUser.react} /></div> : null}
          {editing ? null : (
            <MessageToolbar
              revealOnHover
              align="end"
              text={markers.text}
              running={actions.running}
              onReply={onReply(markers.text)}
              onEdit={actions.readOnly ? undefined : () => setEditing(true)}
              onShare={actions.onShareMessage ? () => actions.onShareMessage?.(rawUser?.id || String(message.id)) : undefined}
              onFork={actions.onForkMessage ? () => actions.onForkMessage?.(rawUser?.id || String(message.id)) : undefined}
              onMove={onMove}
            />
          )}
          {rawUser && (rawUser.route !== undefined || rawUser.about) ? <div className="flex justify-end pt-1"><RouteNote message={rawUser} /><AboutNote message={rawUser} /></div> : null}
          {artifactIds.length > 0 ? (
            <div className="mt-1.5 flex max-w-full flex-wrap justify-end gap-1.5">
              {artifactIds.map((id) => (
                <span key={id} className="inline-flex max-w-full items-center gap-1.5 rounded-md border border-border bg-surface px-2 py-0.5 text-xs text-mutedfg">
                  <FolderOpen className="size-3 shrink-0" aria-hidden="true" />
                  <span className="min-w-0 truncate">{id}</span>
                </span>
              ))}
            </div>
          ) : null}
        </div>
      </div>
    );
  }

  const isLast = actions.isLastAssistant(String(message.id));
  const contentLength = Array.isArray(message.content) ? message.content.length : 0;
  if (raw ? !hasTurnBody(raw) : !text.trim()) return null;
  const tailExtras = (
    <>
      {raw?.asked_in ? <AskedIn place={raw.asked_in} /> : null}
      {raw?.status === "interrupted" ? (
        <p className="mt-3 flex flex-wrap items-center gap-x-3 text-sm text-mutedfg" data-testid="turn-stopped">
          {hasChanges(raw.parts ?? []) ? t.stoppedKept : t.stoppedClean}
          {isLast && !actions.readOnly ? <Button size="xs" variant="ghost" onClick={() => void useStore.getState().sendMessage(t.continueMessage)}>{t.continueTurn}</Button> : null}
        </p>
      ) : null}
      {raw?.error ? <TurnFailure message={raw} onSwitchModel={actions.onSwitchModel} readOnly={actions.readOnly} /> : null}
      {!raw?.parts && raw?.media?.length ? (
        <AssistantMediaList
          messageId={raw.id}
          items={raw.media}
          isInlineHtmlActive={actions.isInlineHtmlActive}
        />
      ) : null}
      {raw?.react ? <div className="pl-3"><Reaction react={raw.react} /></div> : null}
      {raw ? <Reactions message={raw} /> : null}
      {raw ? <Notes message={raw} /> : null}
      {raw && (text || raw.parts) && !isTurnActive(raw) && (text.trim() || raw.media?.length || raw.parts?.some((p) => p.kind !== "message" && p.kind !== "notice" && p.kind !== "metrics")) ? (
        <MessageToolbar
          text={text}
          onReply={onReply(text)}
          createdAt={raw.created_at ?? raw.finished_at}
          running={actions.running}
          feedbackFor={raw.id}
          onShare={actions.onShareMessage ? () => actions.onShareMessage?.(raw.id) : undefined}
          onFork={actions.onForkMessage ? () => actions.onForkMessage?.(raw.id) : undefined}
          onMove={onMove}
          onRegenerate={isLast && !actions.readOnly ? () => actions.onRegenerate() : undefined}
          revealOnHover={!isLast}
        />
      ) : null}
    </>
  );

  // Split around joined person messages so a person's message never sits between an assistant's
  // name and its own state (live or after reload).
  if (raw?.parts?.some((p) => p.kind === "message")) {
    const segments = splitTurnSegments(raw.parts);
    let textOffset = 0;
    let firstAssistant = true;
    return (
      <>
        {segments.map((seg, i) => {
          if (seg.type === "message") {
            return <JoinedMessage key={seg.part.id} part={seg.part} />;
          }
          const start = textOffset;
          textOffset += seg.parts.filter(isVisibleSpeech).length;
          const isFirst = firstAssistant;
          firstAssistant = false;
          const hasTail = seg.tail && (
            hasActiveTurnBody(raw) || Boolean(raw.error) || raw.status === "interrupted"
            || Boolean(raw.asked_in) || Boolean(raw.asked?.length) || Boolean(raw.proposal)
            || Boolean(raw.kept) || Boolean(raw.preview_text) || Boolean(raw.media?.length)
            || seg.parts.some((p) => p.kind !== "notice" && p.kind !== "metrics")
          );
          if (!hasTail && seg.parts.length === 0) return null;
          return (
            <Spoken key={`${message.id}-seg-${i}`} id={String(message.id)} by={raw.soul_id}>
              {isFirst && raw.reply_to ? <QuoteLine quoted={raw.reply_to} /> : null}
              <Turn
                message={raw}
                parts={seg.parts}
                showTail={seg.tail}
                textOffset={start}
                contentLength={contentLength}
                isInlineHtmlActive={actions.isInlineHtmlActive}
              />
              {seg.tail ? tailExtras : null}
            </Spoken>
          );
        })}
      </>
    );
  }

  return (
    <Spoken id={String(message.id)} by={raw?.soul_id}>
      {raw?.reply_to ? <QuoteLine quoted={raw.reply_to} /> : null}
      {raw?.parts || (raw && hasActiveTurnBody(raw)) ? (
        <Turn
          message={raw}
          contentLength={contentLength}
          isInlineHtmlActive={actions.isInlineHtmlActive}
        />
      ) : null}
      {!raw?.parts && text ? (
        <div
          className={cn(BUBBLE, "text-base text-fg")}
          data-streaming={raw?.pending ? "true" : undefined}
        >
          <MessagePrimitive.Parts components={{ Text: MarkdownText }} />
        </div>
      ) : null}
      {tailExtras}
    </Spoken>
  );
});
