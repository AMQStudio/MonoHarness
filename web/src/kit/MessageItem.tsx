import { MessagePrimitive, useAuiState } from "@assistant-ui/react";
import { CalendarClock, FolderOpen } from "lucide-react";
import { createContext, memo, useContext, useMemo, useState, type FC } from "react";
import type { AttachmentInfo, UiMessage } from "../api/types";
import { hasChanges } from "../lib/steps";
import { isTurnActive } from "../lib/turnParts";
import { useStore } from "../store";
import { MarkdownText } from "./assistant-ui/markdown-text";
import { AssistantMediaList } from "./AssistantMedia";
import { extractAttachmentMarkers } from "./attachmentMarkers";
import { MessageToolbar } from "./MessageToolbar";
import { Turn } from "./Turn";
import { TurnFailure } from "./TurnFailure";
import { Button } from "./ui/button";
import { UserAttachmentView, UserEditBox, UserText } from "./UserMessageParts";
import { cn } from "../lib/utils";
import { useT } from "./useT";

export interface Actions {
  attachmentsByMessage: Record<string, AttachmentInfo[]>;
  messageById: Record<string, UiMessage>;
  isLastAssistant: (id: string) => boolean;
  isInlineHtmlActive: (key: string) => boolean;
  onRegenerate: () => void;
  onSwitchModel: () => void;
  onShareMessage?: (messageId?: string) => void;
  onForkMessage?: (messageId?: string) => void;
  onEditSend: (text: string, attachments: AttachmentInfo[]) => void;
  running: boolean;
}
export const ActionsCtx = createContext<Actions>({
  attachmentsByMessage: {},
  messageById: {},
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

/** Says why Mono wrote on its own, in place of the instruction it was given. */
function ScheduleLine({ name }: { name: string }) {
  const t = useT();
  const place = useStore((s) => s.activePlace);
  const openScheduled = useStore((s) => s.openScheduled);
  return (
    <div className="mono-msg flex w-full items-center gap-2 px-4 pt-4 text-xs text-mutedfg" data-testid="schedule-line">
      <CalendarClock className="size-4 shrink-0" aria-hidden="true" />
      <span className="min-w-0 truncate" title={name}>{t.fromSchedule.replace("{name}", name)}</span>
      <Button variant="ghost" size="xs" onClick={() => openScheduled({ place: place ?? undefined, name })}>{t.scheduleChange}</Button>
    </div>
  );
}

export const MessageItem: FC = memo(function MessageItem() {
  const t = useT();
  const message = useAuiState((s) => s.message);
  const actions = useContext(ActionsCtx);
  const isUser = message.role === "user";
  const [editing, setEditing] = useState(false);
  const raw = actions.messageById[String(message.id)];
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

  if (isUser) {
    const rawUser = actions.messageById[String(message.id)];
    if (rawUser?.schedule) return <ScheduleLine name={rawUser.schedule} />;
    const artifactIds = rawUser?.artifact_ids ?? [];
    return (
      <div className={cn("mono-msg flex w-full justify-end px-4 py-2", justSent && "mono-sent")}>
        <div className="max-w-[85%] sm:max-w-[75%]">
          {atts.length > 0 ? (
            <div className="mb-1.5 flex flex-wrap justify-end gap-1.5" data-testid="user-attachments">
              {atts.map((a) => (
                <UserAttachmentView key={a.handle} att={a} />
              ))}
            </div>
          ) : null}
          {editing ? (
            <UserEditBox
              initial={markers.text}
              onCancel={() => setEditing(false)}
              onSend={(next) => { setEditing(false); actions.onEditSend(next, atts); }}
            />
          ) : markers.text.trim() || atts.length === 0 ? (
            <div className="ms-auto w-fit rounded-xl bg-surface2 px-3.5 py-2.5 text-base leading-relaxed text-fg">
              <MessagePrimitive.Parts components={{ Text: UserText }} />
            </div>
          ) : null}
          {editing ? null : (
            <MessageToolbar
              revealOnHover
              align="end"
              text={markers.text}
              running={actions.running}
              onEdit={() => setEditing(true)}
              onShare={actions.onShareMessage ? () => actions.onShareMessage?.(rawUser?.id || String(message.id)) : undefined}
              onFork={actions.onForkMessage ? () => actions.onForkMessage?.(rawUser?.id || String(message.id)) : undefined}
            />
          )}
          {artifactIds.length > 0 ? (
            <div className="mt-1.5 flex flex-wrap justify-end gap-1.5">
              {artifactIds.map((id) => (
                <span key={id} className="inline-flex items-center gap-1.5 rounded-md border border-border bg-surface px-2 py-0.5 text-xs text-mutedfg">
                  <FolderOpen className="size-3" aria-hidden="true" />
                  {id}
                </span>
              ))}
            </div>
          ) : null}
        </div>
      </div>
    );
  }

  const isLast = actions.isLastAssistant(String(message.id));
  return (
    <div className="mono-msg w-full px-4 py-2">
      {raw?.parts || raw?.pending ? (
        <Turn
          message={raw}
          contentLength={Array.isArray(message.content) ? message.content.length : 0}
          isInlineHtmlActive={actions.isInlineHtmlActive}
        />
      ) : null}
      {!raw?.parts && text ? (
        <div
          className="text-base leading-relaxed text-fg"
          data-streaming={raw?.pending ? "true" : undefined}
        >
          <MessagePrimitive.Parts components={{ Text: MarkdownText }} />
        </div>
      ) : null}
      {raw?.status === "interrupted" ? (
        <p className="mt-3 flex flex-wrap items-center gap-x-3 text-sm text-mutedfg" data-testid="turn-stopped">
          {hasChanges(raw.parts ?? []) ? t.stoppedKept : t.stoppedClean}
          {isLast ? <Button size="xs" variant="ghost" onClick={() => void useStore.getState().sendMessage(t.continueMessage)}>{t.continueTurn}</Button> : null}
        </p>
      ) : null}
      {raw?.error ? <TurnFailure message={raw} onSwitchModel={actions.onSwitchModel} /> : null}
      {!raw?.parts && raw?.media?.length ? (
        <AssistantMediaList
          messageId={raw.id}
          items={raw.media}
          isInlineHtmlActive={actions.isInlineHtmlActive}
        />
      ) : null}
      {raw && (text || raw.parts) && !isTurnActive(raw) ? (
        <MessageToolbar
          text={text}
          createdAt={raw.created_at ?? raw.finished_at}
          running={actions.running}
          feedbackFor={raw.id}
          onShare={actions.onShareMessage ? () => actions.onShareMessage?.(raw.id) : undefined}
          onFork={actions.onForkMessage ? () => actions.onForkMessage?.(raw.id) : undefined}
          onRegenerate={isLast ? () => actions.onRegenerate() : undefined}
          revealOnHover={!isLast}
        />
      ) : null}
    </div>
  );
});
