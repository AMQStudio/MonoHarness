import { MessagePrimitive, useAuiState } from "@assistant-ui/react";
import { AlertCircle, Check, Cpu, FolderOpen, Copy, GitBranch, MoreHorizontal, Pencil, RotateCcw, Settings, Share2 } from "lucide-react";
import { createContext, memo, useContext, useMemo, useState, type FC } from "react";
import { type Dictionary } from "../i18n";
import { cn } from "../lib/utils";
import { useCopyToClipboard } from "../lib/useCopyToClipboard";
import { useStore, workspaceSurfaceAvailable } from "../store";
import { type AttachmentInfo, type TurnPart, type UiMessage } from "../api/types";
import { MarkdownText } from "./assistant-ui/markdown-text";
import { InlineDiagram } from "./InlineDiagram";
import { MessageToolbar, OrderedTurnThought, SourcePills, useIsMobileViewport } from "./ThinkingTimeline";
import { changedFiles, isTurnActive, isTurnHalted, headerMode, segments, questionOf, toolCallsOf } from "../lib/turnParts";
import { LinkedArtifactCard, TurnTaskCard, ActivityGroup, TurnChangesCard } from "./TurnActivity";
import { Button } from "./ui/button";
import { Popover } from "./ui/popover";
import { extractAttachmentMarkers } from "./attachmentMarkers";
import { useT } from "./useT";
import { TurnQuestionCard } from "./TurnQuestionCard";
import { INLINE_PREVIEWABLE_ASSET_EXTS, extractReferencedWorkspaceAssets } from "./workspaceAssets";
import { AssistantMediaList } from "./AssistantMedia";
import { UserText, UserEditBox, UserAttachmentView } from "./UserMessageParts";
import { InlineAssetCards } from "./InlineAssetCards";
import { friendlyUsageWindowMessage, friendlyManagedError } from "./managedErrors";

export interface Actions {
  attachmentsByMessage: Record<string, AttachmentInfo[]>;
  messageById: Record<string, UiMessage>;
  isLastAssistant: (id: string) => boolean;
  isInlineHtmlActive: (key: string) => boolean;
  onRegenerate: () => void;
  onSwitchModel: () => void;
  onOpenCodeArtifact: (code: string, lang: string) => void;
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
  onOpenCodeArtifact: () => undefined,
  onShareMessage: undefined,
  onForkMessage: undefined,
  onEditSend: () => undefined,
  running: false,
});

function UserMessageActions({
  text,
  onEdit,
  onShare,
  onFork,
  editDisabled,
}: {
  text: string;
  onEdit: () => void;
  onShare?: () => void;
  onFork?: () => void;
  editDisabled: boolean;
}) {
  const t = useT();
  const { isCopied, copyToClipboard } = useCopyToClipboard();
  const mobile = useIsMobileViewport();
  const [menuOpen, setMenuOpen] = useState(false);
  const btn = "inline-flex size-7 items-center justify-center rounded-full text-mutedfg transition-colors hover:bg-surface2 hover:text-fg";
  const hasSecondary = Boolean(onShare || onFork);
  return (
    <div className="mono-hover-actions mt-1 flex justify-end gap-0.5" data-testid="user-message-actions">
      {text.trim() ? (
        <button type="button" className={btn} aria-label={isCopied ? t.copied : t.copyMessage} title={t.copyMessage} onClick={() => copyToClipboard(text)}>
          {isCopied ? <Check className="size-3.5" aria-hidden="true" /> : <Copy className="size-3.5" aria-hidden="true" />}
        </button>
      ) : null}
      <button type="button" className={cn(btn, editDisabled && "pointer-events-none opacity-40")} aria-label={t.editMessage} title={t.editMessage} disabled={editDisabled} onClick={onEdit}>
        <Pencil className="size-3.5" aria-hidden="true" />
      </button>
      {!mobile ? (
        <>
          {onShare ? (
            <button
              type="button"
              className={btn}
              data-testid="user-share-btn"
              aria-label={t.sharePrompt}
              title={t.sharePrompt}
              onClick={onShare}
            >
              <Share2 className="size-3.5" aria-hidden="true" />
            </button>
          ) : null}
          {onFork ? (
            <button
              type="button"
              className={cn(btn, editDisabled && "pointer-events-none opacity-40")}
              data-testid="user-fork-btn"
              aria-label={t.forkFromHere}
              title={t.forkFromHere}
              disabled={editDisabled}
              onClick={onFork}
            >
              <GitBranch className="size-3.5" aria-hidden="true" />
            </button>
          ) : null}
        </>
      ) : hasSecondary ? (
        <div className="relative">
          <Popover
            open={menuOpen}
            onOpenChange={setMenuOpen}
            side="top"
            align="end"
            sideOffset={4}
            data-testid="user-toolbar-overflow-menu"
            className="z-30 min-w-[164px] rounded-xl border border-border bg-surface p-1 shadow-xl"
            trigger={
              <button type="button" className={btn} data-testid="user-toolbar-overflow" aria-haspopup="menu" aria-label={t.moreActions} title={t.moreActions}>
                <MoreHorizontal className="size-3.5" aria-hidden="true" />
              </button>
            }
          >
              {onShare ? (
                <button
                  type="button"
                  role="menuitem"
                  data-testid="user-share-btn"
                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs text-fg hover:bg-surface2"
                  onClick={() => { setMenuOpen(false); onShare(); }}
                >
                  <Share2 className="size-3.5 text-mutedfg" aria-hidden="true" />
                  <span>{t.sharePrompt}</span>
                </button>
              ) : null}
              {onFork ? (
                <button
                  type="button"
                  role="menuitem"
                  data-testid="user-fork-btn"
                  disabled={editDisabled}
                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs text-fg hover:bg-surface2 disabled:opacity-40"
                  onClick={() => { setMenuOpen(false); onFork(); }}
                >
                  <GitBranch className="size-3.5 text-mutedfg" aria-hidden="true" />
                  <span>{t.forkFromHere}</span>
                </button>
              ) : null}
          </Popover>
        </div>
      ) : null}
    </div>
  );
}

/** Concise error-card title: what happened and whether the turn's progress is kept (U16). */
function errorCardTitle(raw: UiMessage, hasRenderedText: boolean, t: Dictionary): string {
  if (raw.error_code === "delivery_refused" || raw.error_code === "final_delivery_failed") return t.deliveryNoticeTitle;
  if (friendlyUsageWindowMessage(raw, t)) return t.replyInterruptedTitle;
  return hasRenderedText || (raw.parts?.length ?? 0) > 0 ? t.providerErrorSaved : t.providerErrorTitle;
}

function getText(message: { content: readonly { type: string }[] }): string {
  return message.content
    .filter((p) => p.type === "text")
    .map((p) => (p as unknown as { text: string }).text)
    .join("");
}

/** Stable DOM identity of a part: live and reload must produce identical `[id, kind, status]`. */
function partAttrs(part: TurnPart) {
  return { "data-part-id": part.id, "data-part-kind": part.kind, "data-part-status": part.kind === "tool" ? part.state : part.status };
}

function OrderedAssistantParts({
  message,
  contentLength,
  isInlineHtmlActive,
}: {
  message: UiMessage;
  contentLength: number;
  isInlineHtmlActive: (key: string) => boolean;
}) {
  const t = useT();
  const parts = message.parts ?? [];
  const showStatus = isTurnActive(message);
  const deliveredTitles = new Set(
    parts
      .filter((part) => part.kind === "media")
      .flatMap((part) => part.items)
      .map((item) => (item.title ?? "").trim().toLowerCase())
      .filter(Boolean),
  );
  const timeline = segments(parts.filter((part) => {
    if (part.kind === "tasks") return !showStatus;
    if (part.kind !== "artifact" || part.inline?.eligible) return true;
    const title = (part.title ?? "").trim().toLowerCase();
    return !title || !deliveredTitles.has(title);
  }));
  const mode = headerMode(timeline);
  let textIndex = 0;
  const bodyNodes = timeline.map((segment) => {
    if (segment.type === "activity") return <ActivityGroup key={segment.parts[0].id} segment={segment} mode={mode} />;
    const { part } = segment;
    switch (part.kind) {
      case "speech": {
        // The external-store runtime can lag one commit behind raw parts;
        // never index past the message content it currently exposes.
        const index = textIndex++;
        return (
          <div key={part.id} {...partAttrs(part)} data-speech-role={part.role} className="mono-committed-speech text-[15px] leading-relaxed text-fg">
            {index < contentLength ? (
              <MessagePrimitive.PartByIndex index={index} components={{ Text: MarkdownText }} />
            ) : (
              <p className="whitespace-pre-wrap">{part.text}</p>
            )}
          </div>
        );
      }
      case "tasks":
        return <div key={part.id} {...partAttrs(part)}><TurnTaskCard tasks={part.tasks} halted={isTurnHalted(message)} /></div>;
      case "artifact":
        return <div key={part.id} {...partAttrs(part)}><LinkedArtifactCard artifact={part} /></div>;
      case "media":
        return <div key={part.id} {...partAttrs(part)}><AssistantMediaList messageId={message.id} items={part.items} isInlineHtmlActive={isInlineHtmlActive} /></div>;
      case "question":
        return <div key={part.id} {...partAttrs(part)}><TurnQuestionCard messageId={message.id} item={questionOf(part)} /></div>;
      case "approval":
        return (
          <p key={part.id} {...partAttrs(part)} className="px-1 text-xs text-mutedfg" data-testid="turn-exit-badge">
            {part.decision === "approved" ? t.approvedBadge : part.decision === "denied" ? t.deniedBadge : part.decision === "expired" ? t.deniedBadge : t.awaitingApprovalTrace}
          </p>
        );
      default:
        return null;
    }
  });
  return (
    <div className="min-w-0 space-y-2" data-testid="ordered-turn-parts">
      {bodyNodes}
      {message.pending && message.preview_text ? (
        <div className="text-[15px] leading-relaxed text-fg" data-streaming="true">
          {textIndex < contentLength ? (
            <MessagePrimitive.PartByIndex index={textIndex} components={{ Text: MarkdownText }} />
          ) : (
            <p className="whitespace-pre-wrap">{message.preview_text}</p>
          )}
          <span data-testid="streaming-caret" aria-hidden="true" className="mono-streaming-caret" />
        </div>
      ) : null}
      {showStatus ? <OrderedTurnThought message={message} /> : <TurnChangesCard paths={changedFiles(parts)} />}
    </div>
  );
}

export const MessageItem: FC = memo(function MessageItem() {
  const t = useT();
  const message = useAuiState((s) => s.message);
  const actions = useContext(ActionsCtx);
  // Code→artifact is a workspace-plugin capability, not a chat primitive.
  const workspaceAvailable = useStore((s) =>
    workspaceSurfaceAvailable(s.plugins, s.contributions, s.workspaceArtifactsEnabled),
  );
  const isUser = message.role === "user";
  const [editing, setEditing] = useState(false);
  const raw = actions.messageById[String(message.id)];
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
  const blocks = useMemo(() => {
    if (isUser) return [] as { lang: string; code: string }[];
    const out: { lang: string; code: string }[] = [];
    const re = /```(\w*)\n([\s\S]*?)```/g;
    let m: RegExpExecArray | null;
    while ((m = re.exec(text)) !== null && out.length < 5) {
      out.push({ lang: m[1] || "", code: m[2].replace(/\n$/, "") });
    }
    return out;
  }, [text, isUser]);

  if (isUser) {
    const rawUser = actions.messageById[String(message.id)];
    const artifactIds = rawUser?.artifact_ids ?? [];
    return (
      <div className="mono-msg flex w-full justify-end px-4 py-2">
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
            <div className="inline-block rounded-3xl border border-border bg-surface2 px-4 py-2.5 text-[15px] leading-relaxed text-fg">
              <MessagePrimitive.Parts components={{ Text: UserText }} />
            </div>
          ) : null}
          {editing ? null : (
            <UserMessageActions
              text={markers.text}
              onEdit={() => setEditing(true)}
              onShare={actions.onShareMessage ? () => actions.onShareMessage?.(rawUser?.id || String(message.id)) : undefined}
              onFork={actions.onForkMessage ? () => actions.onForkMessage?.(rawUser?.id || String(message.id)) : undefined}
              editDisabled={actions.running}
            />
          )}
          {artifactIds.length > 0 ? (
            <div className="mt-1.5 flex flex-wrap justify-end gap-1.5">
              {artifactIds.map((id) => (
                <span key={id} className="inline-flex items-center gap-1.5 rounded-full border border-border bg-surface px-2 py-0.5 text-xs text-mutedfg">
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
  const isManagedMode = useStore((s) => s.deploymentMode) === "managed";
  const assets = useMemo(() => {
    if (!workspaceAvailable || !raw) return [];
    const completed = toolCallsOf(raw.parts ?? []).filter((call) => call.status === "completed");
    return extractReferencedWorkspaceAssets(text, completed, raw.attachments, raw.media);
  }, [workspaceAvailable, raw, text]);
  const previewBlocks = useMemo(
    () =>
      workspaceAvailable
        ? blocks
        : blocks.filter((b) => /^(html?|mermaid)$/i.test(b.lang)),
    [workspaceAvailable, blocks],
  );
  const hasRenderedText = Boolean(text.trim());
  // INLINE fenced blocks render in-chat only. They are NOT auto-archived
  // into the Artifacts Auto list — only content explicitly delivered as an
  // artifact (presentation artifact / artifact records) enters Auto, and
  // the explicit "Open as artifact" action below creates a manual record.
  return (
    <div className="mono-msg w-full px-4 py-2">
      {raw?.parts || raw?.pending ? (
        <OrderedAssistantParts
          message={raw}
          contentLength={Array.isArray(message.content) ? message.content.length : 0}
          isInlineHtmlActive={actions.isInlineHtmlActive}
        />
      ) : null}
      {!raw?.parts && text ? (
        <div
          className="text-[15px] leading-relaxed text-fg"
          data-streaming={raw?.pending ? "true" : undefined}
        >
          <MessagePrimitive.Parts components={{ Text: MarkdownText }} />
          {raw?.pending ? (
            <span data-testid="streaming-caret" aria-hidden="true" className="mono-streaming-caret" />
          ) : null}
        </div>
      ) : null}
      {raw ? <SourcePills message={raw} /> : null}
      {raw?.error ? (
        <div
          role="alert"
          data-testid="chat-inline-error"
          data-notice-kind={hasRenderedText ? "auxiliary-warning" : "turn-error"}
          className={cn(
            "mt-2 rounded-xl border p-3 text-sm text-fg",
            hasRenderedText
              ? "border-warn/40 bg-warn/10"
              : isManagedMode
                ? "border-border bg-surface2/70"
                : "border-err/40 bg-err/10",
          )}
        >
          <div className="flex items-start gap-2">
            <AlertCircle className={cn("mt-0.5 size-4 shrink-0", hasRenderedText ? "text-warn" : "text-err")} aria-hidden="true" />
            <div className="min-w-0 flex-1 space-y-2">
              <p className="font-medium text-fg">{errorCardTitle(raw, hasRenderedText, t)}</p>
              <p className="text-[13px] leading-relaxed text-fg2">
                {friendlyUsageWindowMessage(raw, t) ?? (isManagedMode ? friendlyManagedError(raw, t) : raw.error)}
              </p>
              <div className="flex flex-wrap gap-2">
                <Button size="xs" variant="outline" onClick={() => actions.onRegenerate()}>
                  <RotateCcw className="size-3" aria-hidden="true" />
                  {t.retry}
                </Button>
                <Button size="xs" variant="outline" onClick={() => actions.onSwitchModel()}>
                  <Cpu className="size-3" aria-hidden="true" />
                  {t.switchModel}
                </Button>
                {isManagedMode ? null : (
                  <Button
                    size="xs"
                    variant="ghost"
                    onClick={() => useStore.getState().setSettings(true, "global", "providers")}
                  >
                    <Settings className="size-3" aria-hidden="true" />
                    {t.openAiProviders}
                  </Button>
                )}
              </div>
              {!isManagedMode && (raw.error_detail || raw.error_code || raw.error_upstream_status !== undefined) ? (
                <details className="mt-1">
                  <summary className="cursor-pointer text-xs font-medium text-fg2 hover:text-fg">{t.technicalDetails}</summary>
                  <div className="mt-1.5 space-y-0.5 font-mono text-[11px] leading-relaxed text-fg2">
                    {raw.error_code ? <p className="break-words">code: {raw.error_code}</p> : null}
                    {raw.error_upstream_status !== undefined ? <p>upstream_status: {raw.error_upstream_status}</p> : null}
                    {raw.error_detail ? <p className="whitespace-pre-wrap break-words">{raw.error_detail}</p> : null}
                  </div>
                </details>
              ) : null}
            </div>
          </div>
        </div>
      ) : null}
      {!raw?.parts && raw?.media?.length ? (
        <AssistantMediaList
          messageId={raw.id}
          items={raw.media}
          isInlineHtmlActive={actions.isInlineHtmlActive}
        />
      ) : null}
      {assets
        .filter((a) => a.inlineContent && INLINE_PREVIEWABLE_ASSET_EXTS.has(a.ext) && blocks.length === 0)
        .map((a) => (
          <InlineDiagram
            key={`inline-${a.path}`}
            kind={a.ext === "MMD" || a.ext === "MERMAID" ? "mermaid" : "html"}
            code={a.inlineContent!}
            deferred={a.ext !== "MMD" && a.ext !== "MERMAID" && !actions.isInlineHtmlActive(`${raw?.id ?? message.id}:asset:${a.path}`)}
          />
        ))}
      {assets.length > 0 ? <InlineAssetCards assets={assets} /> : null}
      {previewBlocks.length > 0 ? (
        <div className="mt-1 flex flex-wrap items-center gap-1.5">
          {previewBlocks.map((b, i) => (
            <Button
              key={i}
              variant="outline"
              size="xs"
              onClick={() => actions.onOpenCodeArtifact(b.code, b.lang)}
            >
              {t.openAsArtifact}
              {b.lang ? <span className="font-mono text-[10px] opacity-70">{b.lang}</span> : null}
            </Button>
          ))}
        </div>
      ) : null}
      {raw && (text || raw.parts) && !raw.pending ? (
        <MessageToolbar
          text={text}
          createdAt={raw.created_at ?? raw.finished_at}
          running={actions.running}
          messageId={raw.id}
          onShare={actions.onShareMessage ? () => actions.onShareMessage?.(raw.id) : undefined}
          onFork={actions.onForkMessage ? () => actions.onForkMessage?.(raw.id) : undefined}
          onRegenerate={isLast ? () => actions.onRegenerate() : undefined}
          revealOnHover={!isLast}
        />
      ) : null}
    </div>
  );
});
