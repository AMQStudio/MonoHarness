import {
  AssistantRuntimeProvider, ComposerPrimitive, MessagePrimitive, ThreadPrimitive,
  fromThreadMessageLike, useAui, useAuiState, useExternalStoreRuntime,
  type TextMessagePartProps,
} from "@assistant-ui/react";
import { AnimatePresence, motion } from "motion/react";
import {
  AlertCircle, ArrowDown, ArrowLeft, ArrowUp, Box, Check, ChevronRight, Cpu, Download, Eye, FileArchive, FileCode, FileText, Film, Flame, FolderOpen,
  Copy, Gauge, GitBranch, HelpCircle, Image as ImageIcon, Link2, Loader2, Lock, Menu, MessageCircle, Mic, MoreHorizontal, Music, PanelRight, Paperclip, Pencil, Plus, Puzzle, RotateCcw, Send, Settings,
  Share2, ShieldAlert, Sparkles, Square, Table2, Terminal, Trash2, X,
} from "lucide-react";
import {
  createContext, memo, useCallback, useContext, useEffect, useMemo, useRef, useState, type FC, type ReactNode,
} from "react";
import { DICTS, type Dictionary } from "../i18n";
import { bucketForHour, greetingForDate } from "../lib/greetings";
import { cn, dedupeMediaItems, displaySessionTitle, effortOptionsForModel, extractDiagramTitle, extractUsageResetLabel, focusRing, formatBytes, isArtifactPresentation, isKnownEffort, isUsageWindowExceeded, mediaFilePath, mediaItemKeys, mediaPreviewPath, modShiftHintCombo } from "../lib/utils";
import { useCopyToClipboard } from "../lib/useCopyToClipboard";
import { selectIsPlaceStreaming, useStore, workspaceSurfaceAvailable } from "../store";
import { api, isMockApi } from "../api/client";
import type { Artifact, AttachmentInfo, MediaDeliveryItem, ToolCallInfo, TurnPart, TurnQuestionItem, UiMessage } from "../api/types";
import { base64ToUint8Array, classifyPreviewKind } from "./UniversalFilePreview";
import { MarkdownText } from "./assistant-ui/markdown-text";
import { BrandSymbol } from "./Brand";
import { BotAvatar } from "./BotAvatar";
import { DeleteChatModal } from "./DeleteChatModal";
import { Modal } from "./Modal";
import { InlineDiagram } from "./InlineDiagram";
import { PluginIcon, getPluginDisplayName } from "./PluginIcon";
import { SchedulesButton } from "./SchedulesMenu";
import { MessageToolbar, OrderedTurnThought, SourcePills, useElapsedSeconds, useIsMobileViewport } from "./ThinkingTimeline";
import { activeTurnTasks, isTurnActive, isTurnHalted, isToolRowVisible, isVisibleSpeech, jobOf, questionOf, toolCallOf } from "../lib/turnParts";
import { LinkedArtifactCard, TurnJobCard, TurnTaskCard, TurnToolGroup } from "./TurnActivity";
import { ModelSelect, formatProviderName, type ModelGroupOption } from "./ProviderBrand";
import { useMonoApi } from "./MonoClientProvider";
import { APPROVAL_PRESETS, detectPreset, type ApprovalPreset } from "./approvalMode";
import { useConfig } from "./useConfig";
import { useDictation } from "./useDictation";
import { Button } from "./ui/button";
import { Skeleton } from "./ui/skeleton";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

type ComposerPopoverKind = null | "add" | "model" | "effort" | "approval";

function sanitizeManagedReasonTag(raw: UiMessage): string {
  const code = (raw.error_code ?? "").toLowerCase();
  const detail = (raw.error_detail ?? "").toLowerCase();
  const msg = (raw.error ?? "").toLowerCase();
  const combined = `${code} ${detail} ${msg}`;
  if (combined.includes("budget") || combined.includes("token_limit") || combined.includes("daily_token")) {
    return "daily token budget limit";
  }
  if (combined.includes("policy") || combined.includes("safety") || combined.includes("cedar") || combined.includes("door")) {
    return "safety/policy gate";
  }
  if (combined.includes("timeout") || combined.includes("timed out")) {
    return "provider timeout";
  }
  if (combined.includes("rate") || combined.includes("429") || combined.includes("quota")) {
    return "provider rate limit";
  }
  if (combined.includes("citation")) {
    return "citation/grounding check";
  }
  return "provider or policy gate";
}

/** N8: rolling usage-window exhaustion gets a friendly message + reset time, never generic busy text. */
export function friendlyUsageWindowMessage(raw: UiMessage, t: Dictionary): string | null {
  const parts = [raw.error_code, raw.error, raw.error_detail, raw.error_upstream_status];
  if (!isUsageWindowExceeded(parts)) return null;
  const reset = extractUsageResetLabel(parts.map((p) => String(p ?? "")).join(" "));
  return reset
    ? t.usageWindowExceeded.replace("{reset}", reset)
    : t.usageWindowExceededNoReset;
}

export function friendlyManagedError(raw: UiMessage, t: Dictionary): string {
  const msg = raw.error ?? "";
  const lower = msg.toLowerCase();
  const code = (raw.error_code ?? "").toLowerCase();
  const detail = (raw.error_detail ?? "").toLowerCase();
  if (code === "provider_timeout" || /timed?\s?out/i.test(msg)) {
    return t.errorTimedOut;
  }
  const usageFriendly = friendlyUsageWindowMessage(raw, t);
  if (usageFriendly) return usageFriendly;
  // Output-format / empty-reply failures are not "model unavailable": show the
  // actual reason (the provider answered, just not with a usable reply).
  if (code === "invalid_model_output" || code === "empty_reply") {
    return msg || t.errorGeneric;
  }
  if (code === "provider_connection_failed") {
    return msg || t.managedConnectionInterrupted;
  }
  if (
    code === "daily_token_budget_exhausted" ||
    detail.includes("daily_token_budget") ||
    detail.includes("token_budget") ||
    lower.includes("daily_token_budget")
  ) {
    return t.managedDailyBudgetReached;
  }
  if (
    code === "rate_limited" ||
    raw.error_upstream_status === 429 ||
    lower.includes("rate limit") ||
    lower.includes("rate_limit") ||
    lower.includes("quota") ||
    lower.includes("429")
  ) {
    return t.managedRateLimited;
  }
  if (
    code === "model_not_found" ||
    lower.includes("not found at the provider") ||
    lower.includes("configured model") ||
    lower.includes("http://") ||
    lower.includes("https://") ||
    msg.includes("{")
  ) {
    return t.managedModelUnavailable;
  }
  if (
    code === "context_door_blocked" ||
    code === "door_refused" ||
    detail.includes("policy") ||
    detail.includes("cedar")
  ) {
    return t.managedPolicyBlocked;
  }
  if (code === "delivery_refused" || lower.includes("delivery_refused")) {
    return t.managedDeliveryRefused.replace("{reason}", sanitizeManagedReasonTag(raw));
  }
  if (code === "reply_withheld" || lower.includes("withheld")) {
    return t.managedReplyWithheldReason.replace("{reason}", sanitizeManagedReasonTag(raw));
  }
  return msg || t.errorGeneric;
}

function parseDroppedArtifact(
  dt: DataTransfer | null | undefined,
  artifacts: readonly Artifact[],
): Pick<Artifact, "id" | "title" | "kind"> | null {
  if (!dt) return null;
  const rawJson = dt.getData("application/x-mono-artifact");
  if (rawJson) {
    try {
      const parsed = JSON.parse(rawJson) as { id?: string; title?: string; kind?: string };
      if (parsed?.id) {
        const match = artifacts.find((a) => a.id === parsed.id);
        return {
          id: parsed.id,
          title: match?.title ?? parsed.title ?? parsed.id,
          kind: match?.kind ?? parsed.kind ?? "markdown",
        };
      }
    } catch { /* fallback to text/plain */ }
  }
  const plainId = dt.getData("text/plain").trim();
  if (plainId) {
    const match = artifacts.find((a) => a.id === plainId);
    if (match) return { id: match.id, title: match.title, kind: match.kind };
  }
  return null;
}

function classifyChatDrag(dt: DataTransfer | null | undefined): "artifact" | "files" | null {
  if (!dt) return null;
  const types = Array.from(dt.types ?? []);
  if (types.includes("application/x-mono-artifact")) return "artifact";
  if (types.includes("Files") || (dt.files?.length ?? 0) > 0) return "files";
  return null;
}

/** Quiet text trigger shared by the composer meta row (model · effort · approval). */
const COMPOSER_META_BUTTON = "inline-flex h-7 items-center text-[12px] text-fg2 transition-colors hover:bg-surface2 hover:text-fg";

/** Composer approval-mode dropdown: the three non-strict presets with distinct icons + short descriptions. */
function ApprovalModeSelect({
  soulId,
  open,
  onOpenChange,
}: {
  soulId?: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const t = useT();
  const toast = useStore((s) => s.toast);
  const { config, save, setConfig } = useConfig(soulId);
  const detected = detectPreset(config);
  const labels: Record<ApprovalPreset, string> = {
    request: t.approvalRequestLabel,
    auto: t.approvalAutoLabel,
    yolo: t.approvalYoloLabel,
    strict: t.approvalStrictLabel,
  };
  const descriptions: Record<Exclude<ApprovalPreset, "strict">, string> = {
    request: t.approvalRequestShort,
    auto: t.approvalAutoShort,
    yolo: t.approvalYoloShort,
  };
  const icons: Record<ApprovalPreset, React.ReactNode> = {
    request: <Lock className="size-3.5 shrink-0 text-fg2" aria-hidden="true" />,
    auto: <Sparkles className="size-3.5 shrink-0 text-ok" aria-hidden="true" />,
    yolo: <Flame className="size-3.5 shrink-0 text-warn" aria-hidden="true" />,
    strict: <ShieldAlert className="size-3.5 shrink-0 text-err" aria-hidden="true" />,
  };
  const visible = ["request", "auto", "yolo"] as const;
  const activePreset = detected ?? "request";

  function selectPreset(preset: Exclude<ApprovalPreset, "strict">) {
    const next = APPROVAL_PRESETS[preset];
    setConfig((c) => ({
      ...c,
      valve: { ...(typeof c.valve === "object" && c.valve ? (c.valve as Record<string, unknown>) : {}), ...next },
    }));
    onOpenChange(false);
    void save({ valve: { ...next } }).catch((e) => {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    });
  }

  return (
    <div className="relative inline-flex items-center">
      <button
        type="button"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={`${t.approvalModeTitle}: ${labels[activePreset]}`}
        title={t.approvalModeTitle}
        onClick={() => onOpenChange(!open)}
        className={cn(focusRing, COMPOSER_META_BUTTON, "gap-1 rounded-full border border-border px-2.5")}
      >
        {icons[activePreset]}
        <span>{labels[activePreset]}</span>
      </button>
      {open ? (
        <div
          role="menu"
          aria-label={t.approvalModeTitle}
          className="mono-pop-in absolute bottom-full right-0 z-50 mb-1 w-64 max-w-[calc(100vw-2rem)] rounded-xl border border-border bg-surface p-1 shadow-xl"
        >
          {visible.map((id) => (
            <button
              key={id}
              type="button"
              role="menuitemradio"
              aria-checked={activePreset === id}
              onClick={() => selectPreset(id)}
              className={cn(
                "flex w-full items-start gap-2 rounded-lg px-2.5 py-1.5 text-left transition-colors hover:bg-surface2",
                activePreset === id && "bg-surface2 font-medium",
              )}
            >
              <span className="mt-0.5 shrink-0">{icons[id]}</span>
              <span className="min-w-0 flex-1">
                <span className="block text-xs font-medium text-fg">{labels[id]}</span>
                <span className="block text-[11px] leading-snug text-mutedfg">{descriptions[id]}</span>
              </span>
              {activePreset === id ? <Check className="mt-0.5 size-3.5 shrink-0 text-accent" aria-hidden="true" /> : null}
            </button>
          ))}
        </div>
      ) : null}
    </div>
  );
}

/** Composer thinking-effort dropdown with concise descriptions (no icons needed), dynamically filtered per model. */
function EffortSelect({
  values,
  value,
  onChange,
  open,
  onOpenChange,
}: {
  values: string[];
  value: string;
  onChange: (effort: string) => void;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const t = useT();
  const labels: Record<string, string> = {
    off: t.effortOff,
    minimal: t.effortMinimal,
    low: t.effortLow,
    medium: t.effortMedium,
    high: t.effortHigh,
    xhigh: t.effortXHigh,
    max: t.effortMax,
  };
  const descriptions: Record<string, string> = {
    off: t.effortOffDesc,
    minimal: t.effortMinimalDesc,
    low: t.effortLowDesc,
    medium: t.effortMediumDesc,
    high: t.effortHighDesc,
    xhigh: t.effortXHighDesc,
    max: t.effortMaxDesc,
  };
  const currentLabel = labels[value] ?? value;

  return (
    <div className="relative inline-flex items-center">
      <button
        type="button"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={`${t.effort}: ${currentLabel}`}
        title={t.effort}
        onClick={() => onOpenChange(!open)}
        className={cn(focusRing, COMPOSER_META_BUTTON, "rounded-md px-1.5 text-mutedfg")}
      >
        {currentLabel}
      </button>
      {open ? (
        <div
          role="menu"
          aria-label={t.effort}
          className="mono-pop-in thin-scroll absolute bottom-full right-0 z-50 mb-1 max-h-72 w-64 max-w-[calc(100vw-2rem)] overflow-y-auto rounded-xl border border-border bg-surface p-1 shadow-xl"
        >
          {values.map((v) => {
            const selected = v === value;
            return (
              <button
                key={v}
                type="button"
                role="menuitemradio"
                aria-checked={selected}
                onClick={() => {
                  onChange(v);
                  onOpenChange(false);
                }}
                className={cn(
                  "flex w-full items-start justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left transition-colors hover:bg-surface2",
                  selected && "bg-surface2 font-medium",
                )}
              >
                <span className="min-w-0 flex-1">
                  <span className="block text-xs font-medium text-fg">{labels[v] ?? v}</span>
                  {descriptions[v] ? (
                    <span className="block text-[11px] leading-snug text-mutedfg">{descriptions[v]}</span>
                  ) : null}
                </span>
                {selected ? <Check className="mt-0.5 size-3.5 shrink-0 text-accent" aria-hidden="true" /> : null}
              </button>
            );
          })}
        </div>
      ) : null}
    </div>
  );
}

export interface ShareRequest {
  scope: "message" | "conversation";
  title: string;
  messages: Array<{ role: "user" | "assistant"; text: string }>;
}

export interface ShareResult {
  url: string;
}

interface Actions {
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
const ActionsCtx = createContext<Actions>({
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

/** Clean Markdown transcript of a chat (attachment markers stripped, pending/empty turns skipped). */
export function buildChatMarkdown(messages: readonly UiMessage[], assistantName: string, userName: string): string {
  const blocks: string[] = [];
  for (const m of messages) {
    if (m.pending) continue;
    const body = m.role === "user" ? extractAttachmentMarkers(m.text ?? "").text : (m.text ?? "");
    if (!body.trim()) continue;
    blocks.push(`**${m.role === "user" ? userName : assistantName}:**\n${body.trim()}`);
  }
  return blocks.join("\n\n");
}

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
  const menuRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!menuOpen) return;
    const onDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) setMenuOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMenuOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [menuOpen]);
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
        <div ref={menuRef} className="relative">
          <button
            type="button"
            className={btn}
            data-testid="user-toolbar-overflow"
            aria-haspopup="menu"
            aria-expanded={menuOpen}
            aria-label={t.moreActions}
            title={t.moreActions}
            onClick={() => setMenuOpen((o) => !o)}
          >
            <MoreHorizontal className="size-3.5" aria-hidden="true" />
          </button>
          {menuOpen ? (
            <div
              role="menu"
              data-testid="user-toolbar-overflow-menu"
              className="absolute right-0 bottom-full z-30 mb-1 min-w-[164px] rounded-xl border border-border bg-surface p-1 shadow-xl"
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
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

export interface WorkspaceAssetRef {
  path: string;
  name: string;
  ext: string;
  mime?: string;
  sizeBytes?: number;
  inlineContent?: string;
}

const DELIVERABLE_ASSET_EXTS = new Set([
  "mp4", "webm", "mov", "m4v", "mp3", "wav", "ogg", "m4a", "flac", "aac",
  "png", "jpg", "jpeg", "gif", "webp", "avif", "svg",
  "pdf", "docx", "pptx", "xlsx", "xls", "ods", "csv", "tsv",
  "html", "htm", "mmd", "mermaid", "obj", "stl", "gltf", "glb", "zip",
]);

const INLINE_PREVIEWABLE_ASSET_EXTS = new Set(["HTML", "HTM", "SVG", "MMD", "MERMAID"]);

function normalizeWorkspaceAssetPath(rawPath: string): string | null {
  let cleaned = rawPath.trim();
  if (!cleaned || cleaned.length > 320) return null;
  if (cleaned.startsWith("./")) cleaned = cleaned.slice(2);
  while (cleaned.startsWith("/")) cleaned = cleaned.slice(1);
  if (!cleaned || cleaned.includes("..") || cleaned.includes("://") || cleaned.startsWith("data:") || cleaned.startsWith("mailto:")) {
    return null;
  }
  if (/[\r\n<>]/.test(cleaned)) return null;
  const name = cleaned.includes("/") ? cleaned.slice(cleaned.lastIndexOf("/") + 1) : cleaned;
  const dotIdx = name.lastIndexOf(".");
  if (dotIdx <= 0 || dotIdx === name.length - 1) return null;
  const ext = name.slice(dotIdx + 1).toLowerCase();
  if (!DELIVERABLE_ASSET_EXTS.has(ext)) return null;
  return cleaned;
}

export function extractReferencedWorkspaceAssets(
  _text: string,
  toolCalls?: readonly ToolCallInfo[],
  attachments?: readonly AttachmentInfo[],
  media?: readonly MediaDeliveryItem[],
): WorkspaceAssetRef[] {
  // Files already delivered via `chat.send_media` render once, in the media
  // list — never again as inline asset cards (#18).
  const mediaKeys = new Set<string>();
  for (const item of media ?? []) {
    for (const k of mediaItemKeys(item)) {
      mediaKeys.add(k);
      const norm = normalizeWorkspaceAssetPath(k);
      if (norm) mediaKeys.add(norm);
    }
    const preview = mediaPreviewPath(item);
    if (preview) {
      mediaKeys.add(preview);
      const norm = normalizeWorkspaceAssetPath(preview);
      if (norm) mediaKeys.add(norm);
    }
  }
  const byPath = new Map<string, WorkspaceAssetRef>();
  const add = (rawPath: unknown, mime?: unknown, sizeBytes?: unknown, inlineContent?: unknown) => {
    if (typeof rawPath !== "string") return;
    const norm = normalizeWorkspaceAssetPath(rawPath);
    if (!norm) return;
    if (mediaKeys.has(norm) || mediaKeys.has(rawPath)) return;
    const baseName = norm.includes("/") ? norm.slice(norm.lastIndexOf("/") + 1) : norm;
    if (mediaKeys.has(baseName)) return;
    if ([...mediaKeys].some((k) => (k.includes("/") ? k.slice(k.lastIndexOf("/") + 1) : k) === baseName)) return;
    const name = norm.includes("/") ? norm.slice(norm.lastIndexOf("/") + 1) : norm;
    const ext = name.slice(name.lastIndexOf(".") + 1).toUpperCase();
    const existing = byPath.get(norm);
    const nextMime = typeof mime === "string" && mime ? mime : existing?.mime;
    const nextSize = typeof sizeBytes === "number" && Number.isFinite(sizeBytes) ? sizeBytes : existing?.sizeBytes;
    const nextContent =
      INLINE_PREVIEWABLE_ASSET_EXTS.has(ext) && typeof inlineContent === "string" && inlineContent.trim()
        ? inlineContent
        : existing?.inlineContent;
    byPath.set(norm, {
      path: norm,
      name,
      ext,
      mime: nextMime,
      sizeBytes: nextSize,
      ...(nextContent !== undefined ? { inlineContent: nextContent } : {}),
    });
  };

  const inspectObject = (val: unknown) => {
    if (typeof val === "string") {
      const trimmed = val.trim();
      if (trimmed.startsWith("{") || trimmed.startsWith("[")) {
        try {
          inspectObject(JSON.parse(trimmed));
          return;
        } catch { /* fallback below */ }
      }
      return;
    }
    if (Array.isArray(val)) {
      for (const item of val) inspectObject(item);
      return;
    }
    if (!val || typeof val !== "object") return;
    const obj = val as Record<string, unknown>;
    if (obj.ok === false || obj.exists === false || obj.created === false || Boolean(obj.error)) return;
    const candidatePath = obj.staged_path ?? obj.output_path ?? obj.file_path ?? obj.path ?? obj.dest;
    add(candidatePath, obj.mime ?? obj.mime_type, obj.size_bytes, obj.content ?? obj.html ?? obj.code);
    if (Array.isArray(obj.files)) inspectObject(obj.files);
  };

  // Only emit inline asset cards for files backed by verified successful tool
  // calls or explicit message attachments (never unverified prose mentions).
  for (const tc of toolCalls ?? []) {
    if (tc.is_error) continue;
    const lowerName = tc.name.toLowerCase();
    if (
      lowerName === "chat.send_media" ||
      lowerName.includes("send_media") ||
      lowerName.includes("delete") ||
      lowerName.includes("remove") ||
      lowerName.includes("rmdir") ||
      lowerName.includes("mkdir")
    ) {
      continue;
    }
    inspectObject(tc.result);
    if (
      lowerName.includes("write") ||
      lowerName.includes("create") ||
      lowerName.includes("save") ||
      lowerName.includes("stage") ||
      lowerName.includes("render") ||
      lowerName.includes("export")
    ) {
      inspectObject(tc.args);
    }
  }

  for (const att of attachments ?? []) {
    add(att.filename || att.handle, att.mime_type, att.size_bytes);
  }

  return Array.from(byPath.values()).slice(0, 8);
}

function AssetIcon({ name, mime }: { name: string; mime?: string }) {
  const kind = classifyPreviewKind(name, mime);
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  if (kind === "video") return <Film className="size-4 shrink-0 text-fg2" aria-hidden="true" />;
  if (kind === "audio") return <Music className="size-4 shrink-0 text-fg2" aria-hidden="true" />;
  if (kind === "image" || kind === "svg") return <ImageIcon className="size-4 shrink-0 text-fg2" aria-hidden="true" />;
  if (kind === "model3d") return <Box className="size-4 shrink-0 text-fg2" aria-hidden="true" />;
  if (kind === "csv" || kind === "spreadsheet") return <Table2 className="size-4 shrink-0 text-fg2" aria-hidden="true" />;
  if (ext === "zip" || ext === "tar" || ext === "gz") return <FileArchive className="size-4 shrink-0 text-fg2" aria-hidden="true" />;
  return <FileText className="size-4 shrink-0 text-fg2" aria-hidden="true" />;
}

function AssistantMediaList({
  messageId,
  items,
  isInlineHtmlActive,
}: {
  messageId: string;
  items: readonly MediaDeliveryItem[];
  isInlineHtmlActive: (key: string) => boolean;
}) {
  const t = useT();
  const api = useMonoApi();
  const activeSoulId = useStore((s) => s.activeSoulId);
  const plugins = useStore((s) => s.plugins);
  const openWorkspaceFilePreview = useStore((s) => s.openWorkspaceFilePreview);
  const createArtifactFromCode = useStore((s) => s.createArtifactFromCode);
  const [lightboxItem, setLightboxItem] = useState<{ src: string; label: string } | null>(null);
  const workspacePluginId = useMemo(
    () => plugins.find((p) => /^(plugin-|mono-)?workspace$/.test(p.id))?.id ?? "workspace",
    [plugins],
  );

  const dedupedItems = dedupeMediaItems(items);
  if (dedupedItems.length === 0) return null;

  return (
    <div className="mt-2.5 space-y-2.5" data-testid="assistant-media-list">
      {dedupedItems.map((item, idx) => {
        const previewPath = mediaPreviewPath(item);
        const rawLabel = item.filename || item.title || item.path || "";
        const label = (rawLabel.includes("/") ? rawLabel.split("/").pop() : rawLabel) || `media-${idx + 1}`;
        const lowerLabel = label.toLowerCase();
        const mime = (item.mime_type ?? "").toLowerCase();
        const resolvedHandle = item.handle || item.id;
        const src =
          item.url ??
          (resolvedHandle
            ? api.attachmentUrl(resolvedHandle)
            : item.path && typeof api.workspaceFileUrl === "function"
              ? api.workspaceFileUrl(item.path, { soulId: activeSoulId ?? undefined, pluginId: workspacePluginId })
              : undefined);
        const downloadHref =
          item.path && !isMockApi() && typeof api.workspaceFileUrl === "function"
            ? api.workspaceFileUrl(item.path, { soulId: activeSoulId ?? undefined, pluginId: workspacePluginId, download: true })
            : src;
        const key = item.id || item.path || resolvedHandle || item.blob_ref || `${idx}-${label}`;

        const isMermaid =
          (item.kind === "mermaid" || lowerLabel.endsWith(".mmd") || lowerLabel.endsWith(".mermaid")) &&
          isArtifactPresentation(item) === false &&
          Boolean(item.content);
        if (isMermaid) {
          return (
            <div key={key} className="space-y-1">
              <InlineDiagram kind="mermaid" code={item.content!} />
              {item.caption ? <p className="text-xs text-mutedfg">{item.caption}</p> : null}
            </div>
          );
        }

        const isInlineInteractive =
          (item.kind === "interactive_html" ||
            item.kind === "svg" ||
            lowerLabel.endsWith(".html") ||
            lowerLabel.endsWith(".htm") ||
            lowerLabel.endsWith(".svg")) &&
          isArtifactPresentation(item) === false &&
          Boolean(item.content);
        if (isInlineInteractive) {
          const inlineCode =
            item.kind === "svg" && !/^\s*<!doctype|^\s*<html/i.test(item.content!)
              ? `<!doctype html><html><body style="margin:0;display:flex;justify-content:center;align-items:center">${item.content!}</body></html>`
              : item.content!;
          const htmlKey = `${messageId}:media:${key}`;
          return (
            <div key={key} className="space-y-1.5" data-testid="media-inline-interactive">
              <InlineDiagram
                kind="html"
                code={inlineCode}
                deferred={!isInlineHtmlActive(htmlKey)}
              />
              <div className="flex flex-wrap items-center gap-1.5">
                {previewPath ? (
                  <Button
                    type="button"
                    size="xs"
                    variant="outline"
                    onClick={() => openWorkspaceFilePreview({ path: previewPath, name: label, mime: item.mime_type })}
                  >
                    <Eye className="size-3" aria-hidden="true" />
                    {t.expandPreview}
                  </Button>
                ) : null}
                {downloadHref ? (
                  <a
                    href={downloadHref}
                    download={label}
                    className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-surface px-2 text-xs text-fg2 hover:bg-surface2 hover:text-fg"
                  >
                    <Download className="size-3" aria-hidden="true" />
                    {t.download}
                  </a>
                ) : null}
                {item.caption ? <span className="text-xs text-mutedfg">{item.caption}</span> : null}
              </div>
            </div>
          );
        }

        const isAudio =
          item.kind === "audio" ||
          item.kind === "voice" ||
          mime.startsWith("audio/") ||
          /\.(mp3|wav|ogg|m4a|flac|aac)$/i.test(lowerLabel);
        if (isAudio && src) {
          return (
            <div key={key} data-testid="media-audio-card" className="max-w-md space-y-2 rounded-xl border border-border bg-surface2/60 p-3">
              <div className="flex items-center justify-between gap-2">
                <span className="flex min-w-0 items-center gap-1.5 text-xs font-semibold text-fg">
                  <Music className="size-3.5 shrink-0 text-fg2" aria-hidden="true" />
                  <span className="truncate">{label}</span>
                </span>
                {downloadHref ? (
                  <a href={downloadHref} download={label} className="inline-flex items-center gap-1 text-xs text-fg2 hover:text-fg">
                    <Download className="size-3" aria-hidden="true" />
                    {t.download}
                  </a>
                ) : null}
              </div>
              <audio controls preload="metadata" src={src} className="w-full" />
              {item.caption ? <p className="text-xs text-mutedfg">{item.caption}</p> : null}
            </div>
          );
        }

        const isVideo =
          item.kind === "video" ||
          mime.startsWith("video/") ||
          /\.(mp4|webm|mov|m4v)$/i.test(lowerLabel);
        if (isVideo && src) {
          return (
            <div key={key} data-testid="media-video-card" className="max-w-lg space-y-2 rounded-xl border border-border bg-surface2/60 p-3">
              <video controls preload="metadata" src={src} className="max-h-80 w-full rounded-lg bg-black" />
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                <span className="truncate font-medium text-fg">{item.caption || label}</span>
                <div className="flex items-center gap-1.5">
                  {previewPath ? (
                    <Button
                      type="button"
                      size="xs"
                      variant="outline"
                      onClick={() => openWorkspaceFilePreview({ path: previewPath, name: label, mime: item.mime_type })}
                    >
                      <Eye className="size-3" aria-hidden="true" />
                      {t.expandPreview}
                    </Button>
                  ) : null}
                  {downloadHref ? (
                    <a
                      href={downloadHref}
                      download={label}
                      className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-surface px-2 text-xs text-fg2 hover:bg-surface2 hover:text-fg"
                    >
                      <Download className="size-3" aria-hidden="true" />
                      {t.download}
                    </a>
                  ) : null}
                </div>
              </div>
            </div>
          );
        }

        const isImage =
          (item.kind === "image" || mime.startsWith("image/") || /\.(png|jpe?g|webp|gif|avif)$/i.test(lowerLabel)) &&
          Boolean(src);
        if (isImage && src) {
          return (
            <div key={key} data-testid="media-image-card" className="inline-block max-w-sm space-y-1.5">
              <button
                type="button"
                onClick={() => setLightboxItem({ src, label })}
                aria-label={label}
                className="block overflow-hidden rounded-xl border border-border bg-surface p-0"
              >
                <img src={src} alt={label} className="max-h-72 w-auto max-w-full cursor-zoom-in object-contain" />
              </button>
              <div className="flex items-center justify-between gap-2 text-xs text-mutedfg">
                <span className="truncate">{item.caption || label}</span>
                {downloadHref ? (
                  <a href={downloadHref} download={label} className="inline-flex shrink-0 items-center gap-1 hover:text-fg">
                    <Download className="size-3" aria-hidden="true" />
                    {t.download}
                  </a>
                ) : null}
              </div>
            </div>
          );
        }

        // Artifact presentation routes to the artifact pane; a workspace
        // path always wins (full path, N4) over inline content previews.
        const saveArtifact = () => {
          const filePath = mediaFilePath(item);
          if (filePath) {
            openWorkspaceFilePreview({ path: filePath, name: label, mime: item.mime_type });
          } else if (item.content) {
            const kind =
              item.kind === "mermaid" ? "mermaid"
                : item.kind === "svg" ? "svg"
                  : lowerLabel.endsWith(".html") || lowerLabel.endsWith(".htm") || item.kind === "interactive_html" ? "html"
                    : "markdown";
            void createArtifactFromCode(item.content, kind, label, { open: true, origin: "manual" });
          }
        };
        const saveToArtifactsAction = () => {
          if (!item.content) return;
          const kind =
            item.kind === "mermaid" ? "mermaid"
              : item.kind === "svg" ? "svg"
                : lowerLabel.endsWith(".html") || lowerLabel.endsWith(".htm") || item.kind === "interactive_html" ? "html"
                  : "markdown";
          void createArtifactFromCode(item.content, kind, label, { open: true, origin: "manual" });
        };

        return (
          <div
            key={key}
            data-testid="media-artifact-card"
            data-presentation="artifact"
            className="flex flex-wrap items-center gap-2.5 rounded-xl border border-border bg-surface2/60 px-3 py-2.5"
          >
            <AttachmentTypeBadge filename={label} mimeType={item.mime_type} />
            <div className="min-w-0 flex-1">
              <p className="truncate text-xs font-semibold text-fg">{item.title || label}</p>
              <p className="truncate text-[11px] text-mutedfg">
                {item.caption || previewPath || label}
                {item.size_bytes != null ? ` · ${formatBytes(item.size_bytes)}` : ""}
              </p>
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              {item.path || item.content ? (
                <Button type="button" size="xs" variant="outline" onClick={saveArtifact}>
                  <Eye className="size-3" aria-hidden="true" />
                  {t.preview}
                </Button>
              ) : null}
              {item.content ? (
                <Button type="button" size="xs" variant="outline" onClick={saveToArtifactsAction}>
                  <FolderOpen className="size-3" aria-hidden="true" />
                  {t.saveToArtifacts}
                </Button>
              ) : null}
              {downloadHref ? (
                <a
                  href={downloadHref}
                  download={label}
                  aria-label={`${t.download}: ${label}`}
                  className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-surface px-2 text-xs text-fg2 hover:bg-surface2 hover:text-fg"
                >
                  <Download className="size-3" aria-hidden="true" />
                  {t.download}
                </a>
              ) : null}
            </div>
          </div>
        );
      })}
      {lightboxItem ? (
        <div
          role="dialog"
          aria-modal="true"
          aria-label={lightboxItem.label}
          className="fixed inset-0 z-[100] flex items-center justify-center p-4"
        >
          <button type="button" aria-label={t.close} onClick={() => setLightboxItem(null)} className="fixed inset-0 cursor-default bg-black/70" />
          <div className="relative z-10 flex max-h-full max-w-full flex-col items-center gap-3">
            <img src={lightboxItem.src} alt={lightboxItem.label} className="max-h-[80vh] max-w-full rounded-xl object-contain" />
            <Button type="button" size="sm" variant="secondary" onClick={() => setLightboxItem(null)}>{t.close}</Button>
          </div>
        </div>
      ) : null}
    </div>
  );
}

function InlineAssetCards({ assets }: { assets: WorkspaceAssetRef[] }) {
  const t = useT();
  const api = useMonoApi();
  const activeSoulId = useStore((s) => s.activeSoulId);
  const plugins = useStore((s) => s.plugins);
  const openWorkspaceFilePreview = useStore((s) => s.openWorkspaceFilePreview);
  const createArtifactFromCode = useStore((s) => s.createArtifactFromCode);
  const toast = useStore((s) => s.toast);
  const [downloadingPath, setDownloadingPath] = useState<string | null>(null);
  const workspacePluginId = useMemo(
    () => plugins.find((p) => /^(plugin-|mono-)?workspace$/.test(p.id))?.id ?? "workspace",
    [plugins],
  );

  async function downloadAsset(asset: WorkspaceAssetRef) {
    if (!isMockApi() && typeof api.workspaceFileUrl === "function") {
      const a = document.createElement("a");
      a.href = api.workspaceFileUrl(asset.path, {
        soulId: activeSoulId ?? undefined,
        pluginId: workspacePluginId,
        download: true,
      });
      a.download = asset.name;
      a.click();
      return;
    }
    setDownloadingPath(asset.path);
    try {
      const data = await api.workspaceReadBinary(asset.path, activeSoulId ?? undefined, workspacePluginId);
      const bytes = base64ToUint8Array(data.content_base64);
      const blob = new Blob([bytes], { type: data.mime || asset.mime || "application/octet-stream" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = asset.name;
      a.click();
      URL.revokeObjectURL(url);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setDownloadingPath((cur) => (cur === asset.path ? null : cur));
    }
  }

  return (
    <div className="mt-2.5 flex flex-wrap gap-2" data-testid="inline-asset-cards">
      {assets.map((asset) => {
        const parentDir = asset.path.includes("/") ? asset.path.slice(0, asset.path.lastIndexOf("/")) : "";
        return (
          <div
            key={asset.path}
            data-testid="inline-asset-card"
            className="flex w-full min-w-0 max-w-full items-center gap-2.5 rounded-xl border border-border bg-surface2/60 px-3 py-2 sm:w-auto sm:min-w-[280px] sm:flex-1 sm:max-w-sm"
          >
            <div className="flex size-8 shrink-0 items-center justify-center rounded-lg border border-border bg-surface">
              <AssetIcon name={asset.name} mime={asset.mime} />
            </div>
            <div className="min-w-0 flex-1 basis-0">
              <div className="flex min-w-0 items-center gap-1.5">
                <span className="min-w-0 flex-1 truncate text-xs font-semibold text-fg" title={asset.path}>
                  {asset.name}
                </span>
                <span className="shrink-0 rounded bg-surface px-1.5 py-px font-mono text-[10px] font-medium text-mutedfg">
                  {asset.ext}
                </span>
              </div>
              {parentDir || asset.sizeBytes != null ? (
                <p className="truncate text-[11px] text-mutedfg">
                  {parentDir}
                  {parentDir && asset.sizeBytes != null ? " · " : ""}
                  {asset.sizeBytes != null ? formatBytes(asset.sizeBytes) : ""}
                </p>
              ) : null}
            </div>
            <div className="flex shrink-0 items-center gap-1">
              <Button
                type="button"
                size="xs"
                variant="outline"
                aria-label={`${t.preview}: ${asset.name}`}
                onClick={() => openWorkspaceFilePreview({ path: asset.path, name: asset.name, mime: asset.mime })}
              >
                <Eye className="size-3" aria-hidden="true" />
                <span className="hidden sm:inline">{t.preview}</span>
              </Button>
              {INLINE_PREVIEWABLE_ASSET_EXTS.has(asset.ext) ? (
                <Button
                  type="button"
                  size="xs"
                  variant="outline"
                  data-testid="inline-artifact-preview-btn"
                  onClick={() => {
                    if (asset.inlineContent) {
                      const kind = asset.ext === "MMD" || asset.ext === "MERMAID" ? "mermaid" : "html";
                      void createArtifactFromCode(asset.inlineContent, kind, asset.name, { open: true, origin: "manual" });
                    } else {
                      openWorkspaceFilePreview({ path: asset.path, name: asset.name, mime: asset.mime });
                    }
                  }}
                >
                  <FolderOpen className="size-3" aria-hidden="true" />
                  <span className="hidden sm:inline">{t.openInArtifacts}</span>
                </Button>
              ) : null}
              <Button
                type="button"
                size="xs"
                variant="outline"
                disabled={downloadingPath === asset.path}
                aria-label={`${t.download}: ${asset.name}`}
                onClick={() => void downloadAsset(asset)}
              >
                {downloadingPath === asset.path ? (
                  <Loader2 className="size-3 animate-spin" aria-hidden="true" />
                ) : (
                  <Download className="size-3" aria-hidden="true" />
                )}
                <span className="hidden sm:inline">{t.download}</span>
              </Button>
            </div>
          </div>
        );
      })}
    </div>
  );
}

function TurnQuestionCard({
  messageId,
  item,
}: {
  messageId: string;
  item: TurnQuestionItem;
}) {
  const t = useT();
  const replyQuestion = useStore((s) => s.replyQuestion);
  const dismissQuestion = useStore((s) => s.dismissQuestion);
  const [selected, setSelected] = useState<string[]>([]);
  const [customText, setCustomText] = useState("");
  const [submitting, setSubmitting] = useState(false);

  if (item.answered || item.dismissed) {
    return (
      <div
        data-testid="turn-question-card"
        data-question-id={item.id}
        className="mt-2 rounded-xl border border-border bg-surface2/40 px-3 py-2 text-xs text-fg2"
      >
        <div className="flex flex-wrap items-center gap-2">
          <span className="rounded-full border border-border bg-surface px-2 py-0.5 font-medium text-fg">
            {item.header}
          </span>
          <span className="text-mutedfg">
            {item.answered
              ? `${t.questionAnswered}: ${(item.answers ?? []).join(", ") || t.questionAnswered}`
              : t.questionSkipped}
          </span>
        </div>
      </div>
    );
  }

  const toggleOption = (label: string) => {
    setSelected((prev) => {
      if (item.multiple) {
        return prev.includes(label) ? prev.filter((x) => x !== label) : [...prev, label];
      }
      return prev.includes(label) ? [] : [label];
    });
  };

  const trimmedCustom = customText.trim();
  const finalAnswers = trimmedCustom
    ? (item.multiple ? [...selected, trimmedCustom] : [trimmedCustom])
    : selected;

  async function submit() {
    if (finalAnswers.length === 0 || submitting) return;
    setSubmitting(true);
    try {
      await replyQuestion(messageId, item.id, finalAnswers);
    } finally {
      setSubmitting(false);
    }
  }

  async function skip() {
    if (submitting) return;
    setSubmitting(true);
    try {
      await dismissQuestion(messageId, item.id);
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div
      role="region"
      aria-label={item.header}
      data-testid="turn-question-card"
      data-question-id={item.id}
      className="mt-2.5 space-y-2.5 rounded-xl border border-border bg-surface2/60 p-3 text-sm text-fg"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="rounded-full border border-border bg-surface px-2 py-0.5 text-xs font-semibold text-fg">
          {item.header}
        </span>
        <span className="text-xs font-medium text-mutedfg">{t.phaseWaitingQuestion}</span>
      </div>
      <p className="text-sm leading-relaxed text-fg">{item.question}</p>
      {item.options.length > 0 ? (
        <div className="space-y-1.5">
          {item.options.map((opt) => {
            const isSelected = selected.includes(opt.label);
            return (
              <button
                key={opt.label}
                type="button"
                aria-pressed={isSelected}
                disabled={submitting}
                onClick={() => toggleOption(opt.label)}
                className={cn(
                  focusRing,
                  "flex w-full items-start gap-2 rounded-lg border px-2.5 py-2 text-left transition-colors",
                  isSelected
                    ? "border-accent bg-surface font-medium text-fg"
                    : "border-border bg-surface/60 text-fg2 hover:bg-surface2",
                )}
              >
                <span className="min-w-0 flex-1">
                  <span className="block text-xs font-medium text-fg">{opt.label}</span>
                  {opt.description ? (
                    <span className="block text-[11px] leading-snug text-mutedfg">{opt.description}</span>
                  ) : null}
                </span>
                {isSelected ? <Check className="mt-0.5 size-3.5 shrink-0 text-accent" aria-hidden="true" /> : null}
              </button>
            );
          })}
        </div>
      ) : null}
      {item.custom !== false ? (
        <input
          type="text"
          value={customText}
          disabled={submitting}
          onChange={(e) => setCustomText(e.target.value)}
          placeholder={t.questionCustomPlaceholder}
          aria-label={t.questionCustomPlaceholder}
          className={cn(
            focusRing,
            "h-8 w-full rounded-lg border border-border bg-surface px-2.5 text-xs text-fg placeholder:text-mutedfg",
          )}
        />
      ) : null}
      <div className="flex flex-wrap items-center gap-2">
        <Button
          type="button"
          size="xs"
          disabled={submitting || finalAnswers.length === 0}
          onClick={() => void submit()}
        >
          {t.questionSubmit}
        </Button>
        <Button
          type="button"
          size="xs"
          variant="outline"
          disabled={submitting}
          onClick={() => void skip()}
        >
          {t.questionSkip}
        </Button>
      </div>
    </div>
  );
}

/** Linear-time scan for `[attachment:<handle>]` markers (no regex, no backtracking). */
export function extractAttachmentMarkers(text: string): { text: string; handles: string[] } {
  const OPEN = "[attachment:";
  const handles: string[] = [];
  let out = "";
  let i = 0;
  while (i < text.length) {
    const start = text.indexOf(OPEN, i);
    if (start < 0) break;
    const end = text.indexOf("]", start + OPEN.length);
    if (end < 0) break;
    const handle = text.slice(start + OPEN.length, end).trim();
    out += text.slice(i, start);
    if (handle && !handles.includes(handle)) handles.push(handle);
    i = end + 1;
  }
  out += text.slice(i);
  return { text: handles.length > 0 ? out.split("\n").map((line) => line.trimEnd()).join("\n").trim() : text, handles };
}

const UserText: FC<TextMessagePartProps> = ({ text }) => (
  <span className="whitespace-pre-wrap break-words">{extractAttachmentMarkers(text).text}</span>
);

function UserEditBox({ initial, onCancel, onSend }: { initial: string; onCancel: () => void; onSend: (text: string) => void }) {
  const t = useT();
  const [value, setValue] = useState(initial);
  const ref = useRef<HTMLTextAreaElement | null>(null);
  useEffect(() => { ref.current?.focus(); }, []);
  const submit = () => { if (value.trim()) onSend(value.trim()); };
  return (
    <div className="w-full min-w-[min(100%,18rem)] rounded-3xl border border-border bg-surface2 p-3" data-testid="user-edit-box">
      <textarea
        ref={ref}
        value={value}
        rows={Math.min(8, Math.max(2, value.split("\n").length))}
        aria-label={t.editMessage}
        onChange={(e) => setValue(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) { e.preventDefault(); submit(); }
          else if (e.key === "Escape") { e.preventDefault(); onCancel(); }
        }}
        className="w-full resize-none rounded-lg bg-transparent text-[15px] leading-relaxed text-fg outline-none focus-visible:ring-2 focus-visible:ring-ring"
      />
      <div className="mt-2 flex justify-end gap-2">
        <Button type="button" size="sm" variant="outline" onClick={onCancel}>{t.cancel}</Button>
        <Button type="button" size="sm" disabled={!value.trim()} onClick={submit}>{t.send}</Button>
      </div>
    </div>
  );
}

type AttachmentKindCategory = "pdf" | "code" | "sheet" | "video" | "audio" | "archive" | "doc" | "file";

const ATTACHMENT_EXT_MAP: Record<string, AttachmentKindCategory> = {
  pdf: "pdf",
  ts: "code", tsx: "code", js: "code", jsx: "code", py: "code", rs: "code", go: "code", java: "code",
  c: "code", cpp: "code", h: "code", sh: "code", json: "code", yaml: "code", yml: "code", toml: "code",
  html: "code", css: "code", sql: "code", xml: "code",
  csv: "sheet", xlsx: "sheet", xls: "sheet", ods: "sheet", tsv: "sheet",
  mp4: "video", webm: "video", mov: "video", mkv: "video",
  mp3: "audio", wav: "audio", ogg: "audio", m4a: "audio", flac: "audio",
  zip: "archive", tar: "archive", gz: "archive", tgz: "archive", "7z": "archive", rar: "archive",
  doc: "doc", docx: "doc", odt: "doc", rtf: "doc", md: "doc", txt: "doc",
};

const ATTACHMENT_CATEGORY_META: Record<AttachmentKindCategory, { typeLabel: string; badgeClass: string }> = {
  pdf: { typeLabel: "PDF", badgeClass: "bg-red-500/15 text-red-600 dark:text-red-400" },
  code: { typeLabel: "Code", badgeClass: "bg-violet-500/15 text-violet-600 dark:text-violet-400" },
  sheet: { typeLabel: "Spreadsheet", badgeClass: "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400" },
  video: { typeLabel: "Video", badgeClass: "bg-amber-500/15 text-amber-600 dark:text-amber-400" },
  audio: { typeLabel: "Audio", badgeClass: "bg-sky-500/15 text-sky-600 dark:text-sky-400" },
  archive: { typeLabel: "Archive", badgeClass: "bg-orange-500/15 text-orange-600 dark:text-orange-400" },
  doc: { typeLabel: "Document", badgeClass: "bg-blue-500/15 text-blue-600 dark:text-blue-400" },
  file: { typeLabel: "File", badgeClass: "bg-surface text-fg2" },
};

function classifyAttachmentMeta(filename: string, mimeType?: string): {
  category: AttachmentKindCategory;
  typeLabel: string;
  badgeClass: string;
} {
  const mime = (mimeType ?? "").toLowerCase();
  const dotIdx = filename.lastIndexOf(".");
  const ext = dotIdx >= 0 ? filename.slice(dotIdx + 1).toLowerCase() : "";
  let category: AttachmentKindCategory | undefined;
  if (mime === "application/pdf") category = "pdf";
  else if (mime.startsWith("video/")) category = "video";
  else if (mime.startsWith("audio/")) category = "audio";
  else if (ext && ATTACHMENT_EXT_MAP[ext]) category = ATTACHMENT_EXT_MAP[ext];
  else if (mime.startsWith("text/")) category = "doc";
  const resolved = category ?? "file";
  return { category: resolved, ...ATTACHMENT_CATEGORY_META[resolved] };
}

function AttachmentTypeBadge({ filename, mimeType }: { filename: string; mimeType?: string }) {
  const { category, badgeClass } = classifyAttachmentMeta(filename, mimeType);
  const Icon =
    category === "code" ? FileCode
      : category === "sheet" ? Table2
        : category === "video" ? Film
          : category === "audio" ? Music
            : category === "archive" ? FileArchive
              : FileText;
  return (
    <span className={cn("inline-flex size-8 shrink-0 items-center justify-center rounded-lg", badgeClass)} aria-hidden="true">
      <Icon className="size-4" />
    </span>
  );
}

function UserAttachmentView({ att }: { att: AttachmentInfo }) {
  const api = useMonoApi();
  const t = useT();
  const [failed, setFailed] = useState(false);
  const [open, setOpen] = useState(false);
  const resolvedHandle = att.handle || (att as { id?: string }).id || "";
  const src = att.url ?? (resolvedHandle ? api.attachmentUrl(resolvedHandle) : "");
  const label = att.filename || resolvedHandle;
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") setOpen(false); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open]);
  if (att.kind === "file" || failed) {
    const meta = classifyAttachmentMeta(label, att.mime_type);
    return (
      <a
        href={src}
        download={att.filename || undefined}
        data-testid="user-attachment-file"
        className="inline-flex min-w-[220px] max-w-xs items-center gap-2.5 rounded-xl border border-border bg-surface2 px-3 py-2.5 text-left transition-colors hover:bg-surface"
      >
        <AttachmentTypeBadge filename={label} mimeType={att.mime_type} />
        <span className="min-w-0 flex-1">
          <span className="block truncate text-xs font-medium text-fg">{label}</span>
          <span className="block truncate text-[11px] text-mutedfg">{meta.typeLabel}</span>
        </span>
        <Download className="size-3.5 shrink-0 text-mutedfg" aria-hidden="true" />
      </a>
    );
  }
  return (
    <>
      <button
        type="button"
        onClick={() => setOpen(true)}
        aria-label={label}
        className="block size-24 overflow-hidden rounded-xl border border-border p-0 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        <img
          src={src}
          alt={label}
          data-testid="user-attachment-image"
          onError={() => setFailed(true)}
          className="block size-24 cursor-zoom-in object-cover"
        />
      </button>
      {open ? (
        <div
          role="dialog"
          aria-modal="true"
          aria-label={label}
          data-testid="attachment-lightbox"
          className="fixed inset-0 z-[100] flex items-center justify-center p-4"
        >
          <button
            type="button"
            aria-label="Close"
            onClick={() => setOpen(false)}
            className="fixed inset-0 cursor-default bg-black/70"
          />
          <div className="relative z-10 flex max-h-full max-w-full flex-col items-center gap-3">
            <img src={src} alt={label} className="max-h-[80vh] max-w-full rounded-xl object-contain" />
            <div className="flex gap-2">
              <a href={src} download={att.filename || undefined} className="inline-flex items-center gap-1.5 rounded-full bg-surface px-3 py-1.5 text-xs text-fg">
                <Download className="size-3.5" aria-hidden="true" /> {t.download ?? "Download"}
              </a>
              <button type="button" aria-label="Close" onClick={() => setOpen(false)} className="inline-flex items-center gap-1.5 rounded-full bg-surface px-3 py-1.5 text-xs text-fg">
                <X className="size-3.5" aria-hidden="true" /> Close
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </>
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
  const hasSummary = parts.some((part) => part.kind === "summary");
  // Active or parked on approval/question/background: tasks are pinned and the live status row shows.
  const showStatus = isTurnActive(message);
  // Delivery cards (artifact + send_media) render at the bottom of the message,
  // after the chronological activity and final speech, like attachments.
  const bodyParts = parts.filter((part) => part.kind !== "artifact" && part.kind !== "media" && part.kind !== "metrics");
  const deliveryParts = parts.filter((part) => part.kind === "artifact" || part.kind === "media");
  // An artifact written with `artifact.write` and then delivered via
  // `chat.send_media` produces both an artifact part and a media part for the
  // same deliverable. Keep the richer media card (Preview + Download) and drop
  // the duplicate linked-artifact card.
  const deliveredTitles = new Set(
    deliveryParts
      .filter((part) => part.kind === "media")
      .flatMap((part) => part.items)
      .map((item) => (item.title ?? "").trim().toLowerCase())
      .filter(Boolean),
  );
  const visibleDeliveryParts = deliveryParts.filter((part) => {
    if (part.kind !== "artifact") return true;
    const title = (part.title ?? "").trim().toLowerCase();
    return !title || !deliveredTitles.has(title);
  });
  let textIndex = 0;
  const bodyNodes: ReactNode[] = [];
  // One tool-activity group per turn, anchored at the first visible tool part.
  // Card-backed tools (the Ask / media cards) do not get a duplicate row (U5).
  const toolParts = bodyParts.filter((part): part is Extract<TurnPart, { kind: "tool" }> => part.kind === "tool" && isToolRowVisible(part.name));
  const halted = isTurnHalted(message);
  for (const part of bodyParts) {
    if (part.kind === "tool") {
      if (part === toolParts[0]) {
        bodyNodes.push(<TurnToolGroup key={`tool-group:${part.id}`} tools={toolParts.map(toolCallOf)} />);
      }
      continue;
    }
    switch (part.kind) {
      case "speech": {
        if (!isVisibleSpeech(part)) break;
        // The external-store runtime can lag one commit behind raw parts;
        // never index past the message content it currently exposes.
        const index = textIndex++;
        bodyNodes.push(
          <div key={part.id} {...partAttrs(part)} data-speech-role={part.role} className="mono-committed-speech text-[15px] leading-relaxed text-fg">
            {index < contentLength ? (
              <MessagePrimitive.PartByIndex index={index} components={{ Text: MarkdownText }} />
            ) : (
              <p className="whitespace-pre-wrap">{part.text}</p>
            )}
          </div>,
        );
        break;
      }
      case "summary":
        bodyNodes.push(<OrderedTurnThought key={part.id} message={message} summary={part.text} />);
        break;
      case "tasks":
        // While the turn is active the task list is pinned above the composer;
        // once it ends it stays here, in the turn's history position.
        if (!showStatus) bodyNodes.push(<div key={part.id} {...partAttrs(part)}><TurnTaskCard tasks={part.tasks} halted={halted} /></div>);
        break;
      case "job":
        bodyNodes.push(<div key={part.id} {...partAttrs(part)}><TurnJobCard job={jobOf(part)} /></div>);
        break;
      case "question":
        bodyNodes.push(<div key={part.id} {...partAttrs(part)}><TurnQuestionCard messageId={message.id} item={questionOf(part)} /></div>);
        break;
      case "approval":
        bodyNodes.push(
          <p key={part.id} {...partAttrs(part)} className="px-1 text-xs text-mutedfg" data-testid="turn-exit-badge">
            {part.decision === "approved" ? t.approvedBadge : part.decision === "denied" ? t.deniedBadge : part.decision === "expired" ? t.deniedBadge : t.awaitingApprovalTrace}
          </p>,
        );
        break;
      case "retry":
        bodyNodes.push(
          <p key={part.id} {...partAttrs(part)} className="px-1 text-xs text-mutedfg" data-testid="turn-retry-note">
            {t.phaseRetry.replace("{n}", String(part.attempt))}
          </p>,
        );
        break;
      default:
        break;
    }
  }
  return (
    <div className="min-w-0 space-y-2" data-testid="ordered-turn-parts">
      {!showStatus && !hasSummary ? <OrderedTurnThought message={message} /> : null}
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
      {visibleDeliveryParts.map((part) => {
        if (part.kind === "artifact") {
          return <div key={part.id} {...partAttrs(part)}><LinkedArtifactCard artifact={{ id: part.artifact_id, title: part.title }} /></div>;
        }
        if (part.kind === "media") {
          return <div key={part.id} {...partAttrs(part)}><AssistantMediaList messageId={`${message.id}:${part.id}`} items={part.items} isInlineHtmlActive={isInlineHtmlActive} /></div>;
        }
        return null;
      })}
      {showStatus ? <OrderedTurnThought message={message} /> : null}
    </div>
  );
}

const MessageItem: FC = memo(function MessageItem() {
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
  const assets = useMemo(
    () => (workspaceAvailable && raw && !raw.parts ? extractReferencedWorkspaceAssets(text, raw.tool_calls, raw.attachments, raw.media) : []),
    [workspaceAvailable, raw, text],
  );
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

function toThreadParts(m: UiMessage) {
  if (m.parts) {
    const parts = m.parts.flatMap((part) => isVisibleSpeech(part) ? [{ type: "text", text: part.text }] : []);
    if (m.pending && m.preview_text) parts.push({ type: "text", text: m.preview_text });
    return parts;
  }
  // History rows without a turn (plain events) are text only.
  return [{ type: "text", text: m.text }];
}

interface AutocompleteTrigger {
  kind: "slash" | "mention";
  query: string;
  start: number;
  end: number;
}

function detectComposerTrigger(text: string, caret: number): AutocompleteTrigger | null {
  const safeCaret = Math.max(0, Math.min(caret, text.length));
  const before = text.slice(0, safeCaret);
  const slashMatch = before.match(/(?:^|\s)(\/[^\s]*)$/);
  if (slashMatch) {
    const token = slashMatch[1];
    return {
      kind: "slash",
      query: token.slice(1).toLowerCase(),
      start: safeCaret - token.length,
      end: safeCaret,
    };
  }
  const mentionMatch = before.match(/(?:^|[\s([])(@[^\s]*)$/);
  if (mentionMatch) {
    const token = mentionMatch[1];
    return {
      kind: "mention",
      query: token.slice(1).toLowerCase(),
      start: safeCaret - token.length,
      end: safeCaret,
    };
  }
  return null;
}

interface AutocompleteItem {
  id: string;
  label: string;
  description?: string;
  badge?: string;
  shortcut?: string;
  chevron?: boolean;
  testId?: string;
  icon: React.ReactNode;
  onSelect: (replaceToken: (replacement: string) => void) => void;
}

function ComposerInputArea({
  fileInputRef,
  isStreaming,
  openPopover,
  setOpenPopover,
  pluginsNeedAttention,
  attachmentsBlocked,
}: {
  fileInputRef: React.RefObject<HTMLInputElement | null>;
  isStreaming: boolean;
  openPopover: ComposerPopoverKind;
  setOpenPopover: React.Dispatch<React.SetStateAction<ComposerPopoverKind>>;
  pluginsNeedAttention: boolean;
  attachmentsBlocked: boolean;
}) {
  const plusOpen = openPopover === "add";
  const t = useT();
  const api = useMonoApi();
  const aui = useAui();
  const composerText = useAuiState((s) => s.composer.text);
  const souls = useStore((s) => s.souls);
  const activeSoulId = useStore((s) => s.activeSoulId);
  const plugins = useStore((s) => s.plugins);
  const loadPlugins = useStore((s) => s.loadPlugins);
  const artifacts = useStore((s) => s.artifacts);
  const workspaceArtifactsEnabled = useStore((s) => s.workspaceArtifactsEnabled);
  const loadArtifacts = useStore((s) => s.loadArtifacts);
  const contributions = useStore((s) => s.contributions);
  const workspaceAvailable = workspaceSurfaceAvailable(plugins, contributions, workspaceArtifactsEnabled);
  const composerModel = useStore((s) => s.composerModel);
  const composerEffort = useStore((s) => s.composerEffort);
  const setComposerEffort = useStore((s) => s.setComposerEffort);
  const startDraftSession = useStore((s) => s.startDraftSession);
  const setSettings = useStore((s) => s.setSettings);
  const setDrawer = useStore((s) => s.setDrawer);
  const setArtifactOpen = useStore((s) => s.setArtifactOpen);
  const setSetupWizardOpen = useStore((s) => s.setSetupWizardOpen);
  const setActivePluginPanel = useStore((s) => s.setActivePluginPanel);
  const toast = useStore((s) => s.toast);
  const isManagedMode = useStore((s) => s.deploymentMode) === "managed";

  const inputRef = useRef<HTMLTextAreaElement | null>(null);
  const [caret, setCaret] = useState(0);
  const [activeIdx, setActiveIdx] = useState(0);
  const [dismissedKey, setDismissedKey] = useState<string | null>(null);
  const [mentionView, setMentionView] = useState<"root" | "artifacts">("root");
  const [artifactSubQuery, setArtifactSubQuery] = useState("");

  const effectiveCaret = inputRef.current && document.activeElement === inputRef.current
    ? (inputRef.current.selectionStart ?? composerText.length)
    : Math.min(caret, composerText.length);
  const trigger = detectComposerTrigger(composerText, effectiveCaret);
  const triggerKey = trigger ? `${trigger.kind}:${trigger.start}` : null;
  const open = trigger !== null && dismissedKey !== triggerKey;
  const isArtifactsSubmenu = open && trigger?.kind === "mention" && mentionView === "artifacts" && workspaceAvailable;

  useEffect(() => {
    if (dismissedKey && dismissedKey !== triggerKey) setDismissedKey(null);
  }, [dismissedKey, triggerKey]);

  useEffect(() => {
    if (!open || trigger?.kind !== "mention") {
      setMentionView("root");
      setArtifactSubQuery("");
    }
  }, [open, trigger?.kind]);

  useEffect(() => {
    setActiveIdx(0);
  }, [trigger?.kind, trigger?.query, mentionView]);

  useEffect(() => {
    if (open && trigger?.kind === "mention" && workspaceAvailable && artifacts.length === 0) {
      void loadArtifacts();
    }
  }, [open, trigger?.kind, workspaceAvailable, artifacts.length, loadArtifacts]);

  const items = useMemo<AutocompleteItem[]>(() => {
    if (!open || !trigger) return [];
    const q = trigger.query;
    const matches = (label: string, desc?: string) =>
      !q || label.toLowerCase().includes(q) || (desc?.toLowerCase().includes(q) ?? false);

    if (trigger.kind === "slash") {
      const builtIn: AutocompleteItem[] = [
        {
          id: "cmd-model",
          label: "/model",
          description: `${t.model}: ${composerModel || t.auto}`,
          chevron: true,
          icon: <Cpu className="size-4" aria-hidden="true" />,
          onSelect: (replace) => { replace(""); setSettings(true, activeSoulId ?? "global", "model"); },
        },
        {
          id: "cmd-effort",
          label: "/effort",
          description: `${t.effort}: ${composerEffort}`,
          chevron: true,
          icon: <Gauge className="size-4" aria-hidden="true" />,
          onSelect: (replace) => {
            replace("");
            const order = ["low", "medium", "high"];
            const next = order[(order.indexOf(composerEffort) + 1) % order.length];
            setComposerEffort(next);
            toast("ok", `${t.effort}: ${next}`);
          },
        },
        {
          id: "cmd-new",
          label: "/new",
          description: t.newChat,
          icon: <Plus className="size-4" aria-hidden="true" />,
          onSelect: (replace) => { replace(""); startDraftSession(activeSoulId ?? undefined); },
        },
        {
          id: "cmd-settings",
          label: "/settings",
          description: t.settings,
          shortcut: modShiftHintCombo(),
          icon: <Settings className="size-4" aria-hidden="true" />,
          onSelect: (replace) => { replace(""); setSettings(true, activeSoulId ?? "global", "appearance"); },
        },
        {
          id: "cmd-plugins",
          label: isManagedMode ? "/connectors" : "/plugins",
          description: isManagedMode ? t.connectors : t.plugins,
          icon: <Puzzle className="size-4" aria-hidden="true" />,
          onSelect: (replace) => { replace(""); setSettings(true, "global", "plugins"); },
        },
        {
          id: "cmd-approvals",
          label: "/approvals",
          description: t.approvals,
          icon: <ShieldAlert className="size-4" aria-hidden="true" />,
          onSelect: (replace) => { replace(""); setDrawer("approvals"); },
        },
        ...(workspaceAvailable
          ? [{
              id: "cmd-artifacts",
              label: "/artifacts",
              description: t.artifacts,
              icon: <FolderOpen className="size-4" aria-hidden="true" />,
              onSelect: (replace: (replacement: string) => void) => { replace(""); setArtifactOpen(true); },
            }]
          : []),
        {
          id: "cmd-reset",
          label: "/reset",
          description: t.resetSoulButton,
          icon: <RotateCcw className="size-4" aria-hidden="true" />,
          onSelect: (replace) => { replace(""); setSettings(true, activeSoulId ?? "global", "soul"); },
        },
        {
          id: "cmd-help",
          label: "/help",
          description: t.gettingStarted,
          icon: <HelpCircle className="size-4" aria-hidden="true" />,
          onSelect: (replace) => { replace(""); setSetupWizardOpen(true); },
        },
      ];
      const pluginCmds: AutocompleteItem[] = (contributions?.commands ?? []).map((c) => {
        const slug = (c.entry || c.id).replace(/^\/+/, "");
        return {
          id: `cmd-plugin-${c.id}`,
          label: `/${slug}`,
          description: c.title,
          chevron: true,
          icon: <Terminal className="size-4" aria-hidden="true" />,
          onSelect: (replace) => {
            if (c.entry?.endsWith(".html")) {
              replace("");
              setActivePluginPanel(c);
            } else {
              replace(`/${slug} `);
            }
          },
        };
      });
      return [...builtIn, ...pluginCmds].filter((item) => matches(item.label, item.description));
    }

    const uploadItem: AutocompleteItem = {
      id: "mention-upload",
      label: t.upload,
      description: t.attachNote,
      shortcut: "Ctrl+U",
      icon: <Paperclip className="size-4" aria-hidden="true" />,
      onSelect: (replace) => { replace(""); fileInputRef.current?.click(); },
    };
    const botItems: AutocompleteItem[] = souls.map((s) => ({
      id: `mention-bot-${s.id}`,
      label: `@${s.name}`,
      description: s.bio || (s.is_default ? t.soulDefaultBadge : t.tabSoul),
      icon: <BotAvatar soul={s} size={16} />,
      onSelect: (replace) => replace(`@${s.name} `),
    }));
    const pluginItems: AutocompleteItem[] = plugins.map((p) => {
      const displayName = getPluginDisplayName(p);
      return {
        id: `mention-plugin-${p.id}`,
        label: displayName,
        description: p.status === "running"
          ? (isManagedMode ? t.activeStatus : t.running)
          : (isManagedMode ? t.inactiveStatus : t.stopped),
        icon: <PluginIcon id={p.id} name={p.name} displayName={p.display_name} iconUrl={p.icon_url} iconSvg={p.icon_svg} size={16} />,
        onSelect: (replace) => replace(`@${displayName} `),
      };
    });
    const rootItems = [uploadItem, ...botItems, ...pluginItems].filter((item) =>
      matches(item.label, item.description),
    );
    if (workspaceAvailable) {
      const matchingArtifacts = q
        ? artifacts.filter((a) => matches(a.title || a.id, `${a.kind} ${t.artifacts}`))
        : artifacts;
      if (!q || matches(t.artifacts) || matchingArtifacts.length > 0) {
        rootItems.push({
          id: "mention-category-artifacts",
          testId: "mention-category-artifacts",
          label: t.artifacts,
          description: matchingArtifacts.length === 0 ? t.noArtifacts : undefined,
          badge: String(matchingArtifacts.length),
          chevron: true,
          icon: <FolderOpen className="size-4" aria-hidden="true" />,
          onSelect: () => {
            setMentionView("artifacts");
            setArtifactSubQuery(q);
            setActiveIdx(0);
          },
        });
      }
    }
    return rootItems;
  }, [
    open, trigger, t, isManagedMode, composerModel, composerEffort, activeSoulId, contributions,
    souls, plugins, artifacts, workspaceAvailable, fileInputRef, setSettings, setComposerEffort, toast,
    startDraftSession, setDrawer, setArtifactOpen, setSetupWizardOpen, setActivePluginPanel,
  ]);

  const artifactSubItems = useMemo<AutocompleteItem[]>(() => {
    if (!isArtifactsSubmenu) return [];
    const subQ = artifactSubQuery.trim().toLowerCase();
    return artifacts
      .filter((a) => !subQ || (a.title || a.id).toLowerCase().includes(subQ) || a.kind.toLowerCase().includes(subQ))
      .map((a) => ({
        id: `mention-artifact-${a.id}`,
        label: a.title || a.id,
        description: a.kind,
        icon: <FileText className="size-4" aria-hidden="true" />,
        onSelect: (replace) => {
          setMentionView("root");
          setArtifactSubQuery("");
          replace(`@${a.title || a.id} `);
        },
      }));
  }, [isArtifactsSubmenu, artifactSubQuery, artifacts]);

  const visibleItems = isArtifactsSubmenu ? artifactSubItems : items;
  const safeIdx = visibleItems.length > 0 ? Math.min(activeIdx, visibleItems.length - 1) : 0;

  function selectItem(item: AutocompleteItem) {
    if (!trigger) return;
    const before = composerText.slice(0, trigger.start);
    const after = composerText.slice(trigger.end);
    item.onSelect((replacement) => {
      const cleanedAfter = replacement === "" ? after.replace(/^\s+/, "") : after;
      const nextText = `${before}${replacement}${cleanedAfter}`;
      const nextPos = before.length + replacement.length;
      aui.composer.setText(nextText, { origin: "user" });
      setCaret(nextPos);
      requestAnimationFrame(() => {
        inputRef.current?.focus();
        inputRef.current?.setSelectionRange(nextPos, nextPos);
      });
    });
    if (item.id !== "mention-category-artifacts") {
      setDismissedKey(null);
    }
  }

  const locale = useStore((s) => s.resolvedLocale);
  const dictationBase = useRef("");
  const dictation = useDictation({
    lang: locale,
    onText: (transcript) => {
      const base = dictationBase.current;
      const sep = base && !/\s$/.test(base) ? " " : "";
      aui.composer.setText(transcript ? `${base}${sep}${transcript}` : base, { origin: "user" });
    },
    onError: () => toast("err", t.dictationFailed),
  });

  return (
    <div className="relative flex flex-col">
      <AnimatePresence initial={false}>
        {open && (isArtifactsSubmenu || visibleItems.length > 0) ? (
          <motion.div
            key={trigger?.kind}
            role="listbox"
            aria-label={trigger?.kind === "slash" ? "Slash commands" : isArtifactsSubmenu ? t.artifacts : "Mentions"}
            data-testid={trigger?.kind === "slash" ? "composer-slash-popover" : "composer-mention-popover"}
            initial={{ opacity: 0, y: 6 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: 4 }}
            transition={{ duration: 0.14, ease: "easeOut" }}
            className="thin-scroll absolute bottom-full left-0 right-0 z-40 mb-2 max-h-72 w-full overflow-y-auto rounded-2xl border border-border bg-surface p-1.5 shadow-xl"
          >
            {isArtifactsSubmenu ? (
              <div data-testid="mention-artifacts-submenu" className="space-y-1">
                <div className="flex items-center gap-2 border-b border-border px-1.5 pb-1.5">
                  <button
                    type="button"
                    data-testid="mention-artifacts-back"
                    aria-label={t.back}
                    onMouseDown={(e) => e.preventDefault()}
                    onClick={() => {
                      setMentionView("root");
                      setArtifactSubQuery("");
                      setActiveIdx(0);
                      inputRef.current?.focus();
                    }}
                    className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs font-medium text-fg2 transition-colors hover:bg-surface2 hover:text-fg"
                  >
                    <ArrowLeft className="size-3.5" aria-hidden="true" />
                    <span>{t.back}</span>
                  </button>
                  <span className="text-xs font-semibold text-fg">{t.artifacts}</span>
                  <input
                    type="text"
                    value={artifactSubQuery}
                    onChange={(e) => {
                      setArtifactSubQuery(e.target.value);
                      setActiveIdx(0);
                    }}
                    onKeyDown={(e) => {
                      if (e.key === "Escape" || (e.key === "ArrowLeft" && e.currentTarget.selectionStart === 0)) {
                        e.preventDefault();
                        e.stopPropagation();
                        setMentionView("root");
                        setArtifactSubQuery("");
                        setActiveIdx(0);
                        inputRef.current?.focus();
                      } else if (e.key === "ArrowDown" && visibleItems.length > 0) {
                        e.preventDefault();
                        setActiveIdx((i) => (i + 1) % visibleItems.length);
                      } else if (e.key === "ArrowUp" && visibleItems.length > 0) {
                        e.preventDefault();
                        setActiveIdx((i) => (i - 1 + visibleItems.length) % visibleItems.length);
                      } else if (e.key === "Enter" && visibleItems.length > 0) {
                        e.preventDefault();
                        e.stopPropagation();
                        selectItem(visibleItems[safeIdx]);
                      }
                    }}
                    placeholder={t.searchArtifacts}
                    aria-label={t.searchArtifacts}
                    data-testid="mention-artifacts-search"
                    className="ml-auto h-7 w-44 max-w-[50%] rounded-lg border border-border bg-surface2 px-2 text-xs text-fg placeholder:text-mutedfg outline-none focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring"
                  />
                </div>
                {visibleItems.length === 0 ? (
                  <p className="px-2.5 py-2 text-xs text-mutedfg">
                    {artifacts.length === 0 ? t.noArtifacts : t.noResults}
                  </p>
                ) : null}
              </div>
            ) : null}
            {visibleItems.map((item, idx) => {
              const selected = idx === safeIdx;
              return (
                <button
                  key={item.id}
                  type="button"
                  role="option"
                  aria-selected={selected}
                  data-testid={item.testId}
                  onMouseDown={(e) => e.preventDefault()}
                  onMouseEnter={() => setActiveIdx(idx)}
                  onClick={() => selectItem(item)}
                  className={cn(
                    "flex w-full items-center gap-2.5 rounded-xl px-2.5 py-2 text-left transition-colors",
                    selected ? "bg-surface2 text-fg" : "text-fg2 hover:bg-surface2/70 hover:text-fg",
                  )}
                >
                  <span className="flex size-4 shrink-0 items-center justify-center text-mutedfg">{item.icon}</span>
                  <span className="shrink-0 text-[13px] font-medium text-fg">{item.label}</span>
                  {item.description ? (
                    <span className="min-w-0 flex-1 truncate text-xs text-mutedfg">{item.description}</span>
                  ) : (
                    <span className="flex-1" />
                  )}
                  {item.badge !== undefined ? (
                    <span
                      data-testid={item.id === "mention-category-artifacts" ? "mention-artifacts-count" : undefined}
                      className="shrink-0 rounded-full border border-border bg-surface2 px-1.5 py-0.5 font-mono text-[10px] text-mutedfg"
                    >
                      {item.badge}
                    </span>
                  ) : null}
                  {item.shortcut ? (
                    <kbd className="shrink-0 rounded border border-border bg-surface2 px-1.5 py-0.5 font-mono text-[10px] text-mutedfg">{item.shortcut}</kbd>
                  ) : item.chevron ? (
                    <ChevronRight className="size-3.5 shrink-0 text-mutedfg" aria-hidden="true" />
                  ) : null}
                </button>
              );
            })}
          </motion.div>
        ) : null}
      </AnimatePresence>

      <ComposerPrimitive.Input
        ref={inputRef}
        data-testid="chat-composer-input"
        placeholder={t.placeholder}
        aria-label={t.placeholder}
        unstable_insertNewlineOnTouchEnter
        onFocus={() => { if (plusOpen) setOpenPopover(null); }}
        onMouseDown={() => { if (plusOpen) setOpenPopover(null); }}
        onChange={(e) => setCaret(e.currentTarget.selectionStart ?? e.currentTarget.value.length)}
        onSelect={(e) => setCaret(e.currentTarget.selectionStart ?? e.currentTarget.value.length)}
        onKeyDown={(e) => {
          if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "u") {
            e.preventDefault();
            fileInputRef.current?.click();
            return;
          }
          if (e.key === "Escape") {
            setOpenPopover(null);
            if (isArtifactsSubmenu) {
              e.preventDefault();
              e.stopPropagation();
              setMentionView("root");
              setArtifactSubQuery("");
              setActiveIdx(0);
              return;
            }
            if (!open || visibleItems.length === 0) return;
            e.preventDefault();
            e.stopPropagation();
            setDismissedKey(triggerKey);
            return;
          }
          if (isArtifactsSubmenu && e.key === "ArrowLeft") {
            e.preventDefault();
            e.stopPropagation();
            setMentionView("root");
            setArtifactSubQuery("");
            setActiveIdx(0);
            return;
          }
          if (!open || visibleItems.length === 0) {
            if (e.key === "Enter" && !e.shiftKey && attachmentsBlocked) {
              e.preventDefault();
            }
            return;
          }
          if (e.key === "ArrowRight" && !isArtifactsSubmenu && visibleItems[safeIdx]?.id === "mention-category-artifacts") {
            e.preventDefault();
            e.stopPropagation();
            selectItem(visibleItems[safeIdx]);
          } else if (e.key === "ArrowDown") {
            e.preventDefault();
            setActiveIdx((i) => (i + 1) % visibleItems.length);
          } else if (e.key === "ArrowUp") {
            e.preventDefault();
            setActiveIdx((i) => (i - 1 + visibleItems.length) % visibleItems.length);
          } else if ((e.key === "Enter" && !e.shiftKey) || e.key === "Tab") {
            e.preventDefault();
            e.stopPropagation();
            selectItem(visibleItems[safeIdx]);
          }
        }}
        className="no-scrollbar max-h-60 min-h-11 w-full resize-none overflow-y-auto bg-transparent px-1.5 pt-1 pb-2 text-[15px] text-fg placeholder:text-mutedfg outline-none"
      />
      <div className="flex items-center gap-1">
        <div className="relative shrink-0">
          <Button
            variant="ghost"
            size="icon"
            className="btn-press"
            aria-label={t.addMenu}
            title={t.addMenu}
            aria-haspopup="menu"
            aria-expanded={plusOpen}
            onClick={() => setOpenPopover(plusOpen ? null : "add")}
          >
            <Plus className={cn("size-4 transition-transform duration-150", plusOpen && "rotate-45")} />
          </Button>
          {plusOpen ? (
            <div role="menu" data-testid="composer-plus-menu" className="absolute bottom-full left-0 z-30 mb-2 w-64 rounded-2xl border border-border bg-surface p-1.5 shadow-2xl">
              <button
                type="button"
                role="menuitem"
                className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-fg2 hover:bg-surface2 hover:text-fg"
                onClick={() => { setOpenPopover(null); fileInputRef.current?.click(); }}
              >
                <FileText className="size-4" aria-hidden="true" />
                <span className="flex-1">{t.upload}</span>
                <kbd aria-hidden="true" className="rounded border border-border bg-surface2 px-1 font-mono text-[10px] text-mutedfg">Ctrl+U</kbd>
              </button>
              <button
                type="button"
                role="menuitem"
                className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-fg2 hover:bg-surface2 hover:text-fg"
                onClick={() => { setOpenPopover(null); setArtifactOpen(true); }}
              >
                <PanelRight className="size-4" aria-hidden="true" />
                <span className="flex-1">{t.yourArtifacts}</span>
                <kbd aria-hidden="true" className="rounded border border-border bg-surface2 px-1 font-mono text-[10px] text-mutedfg">@</kbd>
              </button>
              <div className="mx-2.5 my-1.5 border-t border-border" role="separator" />
              <p className="flex items-center gap-2 px-2.5 pb-1 pt-1.5 text-xs font-semibold uppercase tracking-wide text-mutedfg">
                {isManagedMode ? t.connectors : t.pluginsMenu}
                {pluginsNeedAttention ? (
                  <span className="inline-flex items-center gap-1 rounded-full border border-warn/40 bg-warn/10 px-1.5 py-px text-[10px] font-medium normal-case tracking-normal text-warn" aria-label={t.needsAttention}>
                    <span className="size-1.5 rounded-full bg-warn" aria-hidden="true" />
                    {t.needsAttention}
                  </span>
                ) : null}
              </p>
              {plugins.map((p) => {
                const displayName = getPluginDisplayName(p);
                return (
                  <button
                    key={p.id}
                    type="button"
                    role="menuitemcheckbox"
                    aria-checked={p.enabled}
                    aria-label={displayName}
                    className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-fg2 hover:bg-surface2 hover:text-fg"
                    onClick={() => {
                      void api.pluginAction(p.id, p.enabled ? "disable" : "enable").then(() => loadPlugins()).catch((e) => {
                        toast("err", e instanceof Error ? e.message : t.errorGeneric);
                      });
                    }}
                  >
                    <PluginIcon id={p.id} name={p.name} displayName={p.display_name} iconUrl={p.icon_url} iconSvg={p.icon_svg} size={16} />
                    <span className="flex-1 truncate">{displayName}</span>
                    {p.enabled ? <Check className="size-4 text-ok" aria-hidden="true" /> : null}
                  </button>
                );
              })}
              <button
                type="button"
                role="menuitem"
                data-testid="composer-manage-plugins"
                className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-fg2 hover:bg-surface2 hover:text-fg"
                onClick={() => { setOpenPopover(null); setSettings(true, activeSoulId ?? "global", "plugins"); }}
              >
                <Settings className="size-4" aria-hidden="true" />
                <span className="flex-1">{isManagedMode ? t.manageConnectors : t.managePlugins}</span>
              </button>
            </div>
          ) : null}
        </div>
        <div className="flex-1" />
        {dictation.supported && !isStreaming ? (
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className={cn("btn-press rounded-full", dictation.listening && "bg-surface2 text-err")}
            aria-label={dictation.listening ? t.stopDictation : t.dictate}
            title={dictation.listening ? t.stopDictation : t.dictate}
            aria-pressed={dictation.listening}
            data-testid="composer-dictate"
            onClick={() => {
              if (dictation.listening) {
                dictation.stop();
                return;
              }
              dictationBase.current = composerText;
              dictation.start();
            }}
          >
            <Mic className="size-4" aria-hidden="true" />
          </Button>
        ) : null}
        {isStreaming ? (
          <ComposerPrimitive.Cancel asChild>
            <Button type="button" variant="secondary" size="icon" className="rounded-full" aria-label={t.stop} title={t.stop}>
              <Square className="size-3.5 fill-current" />
            </Button>
          </ComposerPrimitive.Cancel>
        ) : (
          <ComposerPrimitive.Send asChild>
            <Button type="submit" size="icon" disabled={attachmentsBlocked} aria-label={t.send} title={t.send} className="rounded-full transition-transform active:scale-90">
              <ArrowUp className="size-4" />
            </Button>
          </ComposerPrimitive.Send>
        )}
      </div>
    </div>
  );
}

function ShareChatModal({
  open,
  targetMessageId,
  targetPlace,
  activePlace,
  messages: activeMessages,
  sessionTitle,
  onShare,
  onClose,
}: {
  open: boolean;
  targetMessageId?: string;
  targetPlace?: string;
  activePlace?: string | null;
  messages: readonly UiMessage[];
  sessionTitle: string;
  onShare?: (req: ShareRequest) => Promise<ShareResult>;
  onClose: () => void;
}) {
  const t = useT();
  const toast = useStore((s) => s.toast);
  const [scope, setScope] = useState<"message" | "conversation">(targetMessageId ? "message" : "conversation");
  const [urlsByScope, setUrlsByScope] = useState<{ message?: string; conversation?: string }>({});
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState(false);
  const [fetchedMessages, setFetchedMessages] = useState<UiMessage[] | null>(null);

  useEffect(() => {
    if (!open || !targetPlace || targetPlace === activePlace) {
      setFetchedMessages(null);
      return;
    }
    let cancelled = false;
    void api.listMessages(targetPlace)
      .then((loaded) => {
        if (!cancelled) setFetchedMessages(loaded);
      })
      .catch(() => {
        if (!cancelled) setFetchedMessages([]);
      });
    return () => {
      cancelled = true;
    };
  }, [open, targetPlace, activePlace]);

  const messages = targetPlace && targetPlace !== activePlace ? (fetchedMessages ?? []) : activeMessages;

  const effectiveMessage = useMemo(() => {
    if (targetMessageId) {
      const hit = messages.find((m) => m.id === targetMessageId && !m.pending);
      if (hit) return hit;
    }
    for (let i = messages.length - 1; i >= 0; i -= 1) {
      const m = messages[i];
      if (m.role === "assistant" && !m.pending && m.text.trim()) return m;
    }
    return undefined;
  }, [messages, targetMessageId]);

  useEffect(() => {
    if (!open) return;
    setScope(targetMessageId ? "message" : "conversation");
    setUrlsByScope({});
    setBusy(false);
    setCopied(false);
  }, [open, targetMessageId]);

  const scopedMessages = useMemo<Array<{ role: "user" | "assistant"; text: string }>>(() => {
    if (scope === "message" && effectiveMessage) {
      return [{ role: effectiveMessage.role === "user" ? "user" : "assistant", text: effectiveMessage.text }];
    }
    const cutoff = effectiveMessage ? messages.findIndex((m) => m.id === effectiveMessage.id) : -1;
    const slice = cutoff >= 0 ? messages.slice(0, cutoff + 1) : messages;
    return slice
      .filter((m) => (m.role === "user" || m.role === "assistant") && !m.pending)
      .map((m) => ({
        role: m.role === "user" ? ("user" as const) : ("assistant" as const),
        text: extractAttachmentMarkers(m.text).text.trim(),
      }))
      .filter((m) => m.text.length > 0);
  }, [scope, effectiveMessage, messages]);

  const previewText = useMemo(() => {
    if (scope === "message" && scopedMessages.length === 1) {
      return scopedMessages[0].text;
    }
    return scopedMessages.map((m) => `${m.role === "user" ? "You" : "Assistant"}: ${m.text}`).join("\n\n");
  }, [scope, scopedMessages]);

  async function ensureShareUrl(nextScope: "message" | "conversation"): Promise<string | null> {
    if (!onShare) return null;
    const cached = urlsByScope[nextScope];
    if (cached) return cached;
    setBusy(true);
    try {
      const res = await onShare({ scope: nextScope, title: sessionTitle, messages: scopedMessages });
      setUrlsByScope((prev) => ({ ...prev, [nextScope]: res.url }));
      return res.url;
    } catch {
      toast("err", t.shareError);
      return null;
    } finally {
      setBusy(false);
    }
  }

  async function handleCopyLink() {
    const url = await ensureShareUrl(scope);
    if (!url) return;
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      try {
        await navigator.clipboard.writeText(url);
      } catch {
        toast("err", t.shareError);
        return;
      }
    }
    setCopied(true);
    toast("ok", t.linkCopied);
  }

  async function handleSocialShare(platform: "whatsapp" | "facebook" | "telegram") {
    const url = await ensureShareUrl(scope);
    if (!url) return;
    const encodedUrl = encodeURIComponent(url);
    const encodedTitleUrl = encodeURIComponent(`${sessionTitle} ${url}`);
    const encodedTitle = encodeURIComponent(sessionTitle);
    const target =
      platform === "whatsapp"
        ? `https://wa.me/?text=${encodedTitleUrl}`
        : platform === "facebook"
          ? `https://www.facebook.com/sharer/sharer.php?u=${encodedUrl}`
          : `https://t.me/share/url?url=${encodedUrl}&text=${encodedTitle}`;
    if (typeof window !== "undefined") {
      window.open(target, "_blank", "noopener,noreferrer");
    }
  }

  const shareCaption = scope === "message" ? t.shareCaptionMessage : t.shareCaptionConversation;
  const socialBtn =
    "inline-flex size-9 items-center justify-center rounded-full border border-border bg-surface text-fg2 transition-colors hover:bg-surface2 hover:text-fg disabled:opacity-50";

  return (
    <Modal open={open} onClose={onClose} title={t.shareTitle}>
      <div className="space-y-4 px-5 py-4" data-testid="share-chat-modal">
        <div className="max-h-44 overflow-y-auto rounded-xl border border-border bg-surface2/50 p-3 text-xs leading-relaxed text-fg2 whitespace-pre-wrap">
          {previewText}
        </div>

        <div className="grid grid-cols-2 gap-1 rounded-xl border border-border bg-surface2 p-1" role="group" aria-label={t.shareTitle}>
          <button
            type="button"
            disabled={!effectiveMessage}
            aria-pressed={scope === "message"}
            onClick={() => { setScope("message"); setCopied(false); }}
            className={cn(
              "rounded-lg px-3 py-1.5 text-xs font-medium transition-colors disabled:opacity-40",
              scope === "message" ? "bg-surface text-fg shadow-sm" : "text-mutedfg hover:text-fg",
            )}
          >
            {t.shareScopeMessage}
          </button>
          <button
            type="button"
            aria-pressed={scope === "conversation"}
            onClick={() => { setScope("conversation"); setCopied(false); }}
            className={cn(
              "rounded-lg px-3 py-1.5 text-xs font-medium transition-colors",
              scope === "conversation" ? "bg-surface text-fg shadow-sm" : "text-mutedfg hover:text-fg",
            )}
          >
            {t.shareScopeConversation}
          </button>
        </div>

        <p className="text-xs leading-relaxed text-mutedfg" data-testid="share-privacy-caption">
          {shareCaption}
        </p>

        <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
          <Button
            type="button"
            size="sm"
            disabled={busy || scopedMessages.length === 0}
            onClick={() => { void handleCopyLink(); }}
            className="rounded-full"
          >
            <Link2 className="size-3.5" aria-hidden="true" />
            {copied ? t.linkCopied : t.copyLink}
          </Button>
          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={busy || scopedMessages.length === 0}
              aria-label={t.shareViaWhatsApp}
              title={t.shareViaWhatsApp}
              onClick={() => { void handleSocialShare("whatsapp"); }}
              className={socialBtn}
            >
              <MessageCircle className="size-4" aria-hidden="true" />
            </button>
            <button
              type="button"
              disabled={busy || scopedMessages.length === 0}
              aria-label={t.shareViaFacebook}
              title={t.shareViaFacebook}
              onClick={() => { void handleSocialShare("facebook"); }}
              className={socialBtn}
            >
              <Share2 className="size-4" aria-hidden="true" />
            </button>
            <button
              type="button"
              disabled={busy || scopedMessages.length === 0}
              aria-label={t.shareViaTelegram}
              title={t.shareViaTelegram}
              onClick={() => { void handleSocialShare("telegram"); }}
              className={socialBtn}
            >
              <Send className="size-4" aria-hidden="true" />
            </button>
          </div>
        </div>
      </div>
    </Modal>
  );
}

function EmptyStarterPrompts() {
  const t = useT();
  const aui = useAui();
  return (
    <motion.div
      initial={{ opacity: 0, y: 6 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ delay: 0.22, duration: 0.2 }}
      className="mt-5 flex w-full flex-col gap-2 sm:flex-row sm:flex-wrap sm:justify-center"
      data-testid="empty-starter-prompts"
      aria-label={t.starterUsePrompt}
    >
      {[t.starterWorkspace, t.starterSchedule, t.suggestionPlan, t.suggestionCode].map((prompt) => (
        <button
          key={prompt}
          type="button"
          onClick={() => {
            aui.composer.setText(prompt, { origin: "user" });
            const textarea = document.querySelector<HTMLTextAreaElement>("textarea");
            textarea?.focus();
          }}
          className="inline-flex max-w-full items-center gap-1.5 rounded-full border border-border/80 bg-surface/80 px-3.5 py-2 text-left text-xs text-fg2 transition-colors hover:border-borderstrong hover:bg-surface2 hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          <Sparkles className="size-3.5 shrink-0 text-mutedfg" aria-hidden="true" />
          <span className="truncate">{prompt}</span>
        </button>
      ))}
    </motion.div>
  );
}

export function Chat({ onShare }: { onShare?: (req: ShareRequest) => Promise<ShareResult> } = {}) {
  const t = useT();
  const messages = useStore((s) => s.messages);
  const isStreaming = useStore((s) => selectIsPlaceStreaming(s, s.activePlace));
  // Task list of the open place's active turn, docked above the composer.
  const pinnedTasks = useMemo(() => activeTurnTasks(messages), [messages]);
  const streamingStartedAt = [...messages].reverse().find((m) => m.pending)?.started_at;
  const streamingElapsedSec = useElapsedSeconds(streamingStartedAt, undefined, isStreaming);
  const lastAssistant = [...messages].reverse().find((m) => m.role === "assistant");
  let committedAnnouncement = "";
  if (lastAssistant) {
    const speechParts = (lastAssistant.parts ?? []).filter((p) => p.kind === "speech");
    const lastSpeech = speechParts[speechParts.length - 1];
    if (lastSpeech && lastSpeech.kind === "speech") committedAnnouncement = lastSpeech.text;
  }
  const assistantDone = Boolean(lastAssistant && !lastAssistant.pending && !isStreaming);
  const liveAnnouncement = committedAnnouncement.trim()
    ? `${committedAnnouncement.trim().slice(0, 600)}${assistantDone ? ` ${t.responseComplete}` : ""}`
    : (assistantDone ? t.responseComplete : "");
  const sendMessage = useStore((s) => s.sendMessage);
  const cancelStream = useStore((s) => s.cancelStream);
  const regenerate = useStore((s) => s.regenerate);
  const createArtifactFromCode = useStore((s) => s.createArtifactFromCode);
  const artifacts = useStore((s) => s.artifacts);
  const activeSoulId = useStore((s) => s.activeSoulId);
  const souls = useStore((s) => s.souls);
  const resolvedLocale = useStore((s) => s.resolvedLocale);
  const pendingAttachments = useStore((s) => s.pendingAttachments);
  const pendingArtifactRefs = useStore((s) => s.pendingArtifactRefs);
  const addPendingFiles = useStore((s) => s.addPendingFiles);
  const retryPending = useStore((s) => s.retryPending);
  const removePending = useStore((s) => s.removePending);
  const addPendingArtifactRef = useStore((s) => s.addPendingArtifactRef);
  const removePendingArtifactRef = useStore((s) => s.removePendingArtifactRef);
  const providers = useStore((s) => s.providers);
  const modelPreferences = useStore((s) => s.modelPreferences);
  const composerModel = useStore((s) => s.composerModel);
  const setComposerModel = useStore((s) => s.setComposerModel);
  const composerEffort = useStore((s) => s.composerEffort);
  const setComposerEffort = useStore((s) => s.setComposerEffort);
  const syncComposerEffort = useStore((s) => s.syncComposerEffort);
  const error = useStore((s) => s.error);
  const initialLoading = useStore((s) => s.initialLoading);
  const loadingSessionPlace = useStore((s) => s.loadingSessionPlace);
  const setMobileSidebarOpen = useStore((s) => s.setMobileSidebarOpen);
  const gatewayOnline = useStore((s) => s.status?.gateway_online);
  const plugins = useStore((s) => s.plugins);
  const workspaceArtifactsEnabled = useStore((s) => s.workspaceArtifactsEnabled);
  const setArtifactOpen = useStore((s) => s.setArtifactOpen);
  const artifactOpen = useStore((s) => s.artifactOpen);
  const contributions = useStore((s) => s.contributions);
  const workspaceAvailable = workspaceSurfaceAvailable(plugins, contributions, workspaceArtifactsEnabled);
  const setActivePluginPanel = useStore((s) => s.setActivePluginPanel);
  const activePlace = useStore((s) => s.activePlace);
  const sessionsBySoul = useStore((s) => s.sessionsBySoul);
  const jobs = useStore((s) => s.jobs);
  const promiseAlertsByPlace = useStore((s) => s.promiseAlertsByPlace);
  const startDraftSession = useStore((s) => s.startDraftSession);
  const deleteSession = useStore((s) => s.deleteSession);
  const forkSession = useStore((s) => s.forkSession);
  const shareTarget = useStore((s) => s.shareTarget);
  const setShareTarget = useStore((s) => s.setShareTarget);
  const approvals = useStore((s) => s.approvals);
  const resolveApproval = useStore((s) => s.resolveApproval);
  const setDrawer = useStore((s) => s.setDrawer);
  const [resolvingApprovalId, setResolvingApprovalId] = useState<string | null>(null);
  const [titleMenuOpen, setTitleMenuOpen] = useState(false);
  const [panelMenuOpen, setPanelMenuOpen] = useState(false);
  const [deleteChatModalOpen, setDeleteChatModalOpen] = useState(false);
  const [openPopover, setOpenPopover] = useState<ComposerPopoverKind>(null);
  const composerRootRef = useRef<HTMLDivElement | null>(null);
  const setProviderModels = useStore((s) => s.setProviderModels);
  const isManagedMode = useStore((s) => s.deploymentMode) === "managed";
  const api = useMonoApi();

  useEffect(() => {
    if (!openPopover) return;
    const onPointerDown = (e: MouseEvent) => {
      if (composerRootRef.current && !composerRootRef.current.contains(e.target as Node)) setOpenPopover(null);
    };
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") setOpenPopover(null); };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [openPopover]);

  const requestedProviderModelsRef = useRef<Set<string>>(new Set());
  useEffect(() => {
    const activeProviders = providers.filter((p) => p.enabled !== false && (p.current || p.configured || p.managed));
    const targets = activeProviders.length > 0 ? activeProviders : providers.slice(0, 1);
    let alive = true;
    for (const p of targets) {
      if (p.models?.length || requestedProviderModelsRef.current.has(p.id)) continue;
      requestedProviderModelsRef.current.add(p.id);
      void api.listProviderModels(p.id).then((ms) => {
        if (alive && ms.length) setProviderModels(p.id, ms);
      }).catch(() => undefined);
    }
    return () => { alive = false; };
  }, [providers, api, setProviderModels]);

  const viewportRef = useRef<HTMLDivElement | null>(null);
  const [nearBottom, setNearBottom] = useState(true);
  const stickRef = useRef(true);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [dragMode, setDragMode] = useState<"artifact" | "files" | null>(null);
  const dragDepthRef = useRef(0);
  const viewportDragDepthRef = useRef(0);

  const activeSoul = souls.find((s) => s.id === activeSoulId) ?? null;
  const inheritedModel = activeSoul?.model || providers.find((p) => p.current)?.current_model;
  const greeting = useMemo(
    () => greetingForDate(resolvedLocale, bucketForHour(new Date().getHours()), new Date()),
    [resolvedLocale],
  );

  const attachmentsByMessage = useMemo(() => {
    const out: Record<string, AttachmentInfo[]> = {};
    for (const m of messages) if (m.attachments?.length) out[m.id] = m.attachments;
    return out;
  }, [messages]);

  const messageById = useMemo(() => {
    const out: Record<string, UiMessage> = {};
    for (const m of messages) out[m.id] = m;
    return out;
  }, [messages]);

  const activeSessionTitle = useMemo(() => {
    if (!activeSoulId || !activePlace) return null;
    const session = (sessionsBySoul[activeSoulId] ?? []).find((s) => s.place === activePlace);
    return session ? displaySessionTitle(session, t.untitledChat) : null;
  }, [activeSoulId, activePlace, sessionsBySoul, t.newChat]);

  const pluginsNeedAttention = plugins.some((p) => p.status === "error" || !p.enabled);

  const lastAssistantId = useMemo(() => {
    for (let i = messages.length - 1; i >= 0; i--) {
      if (messages[i].role === "assistant" && (messages[i].text || messages[i].error)) return messages[i].id;
    }
    return null;
  }, [messages]);

  const sendRef = useRef(sendMessage);
  sendRef.current = sendMessage;

  const runtime = useExternalStoreRuntime<UiMessage>({
    messages,
    convertMessage: (m) =>
      fromThreadMessageLike(
        { id: m.id, role: m.role, content: toThreadParts(m) as never },
        m.id,
        m.pending ? { type: "running" } : { type: "complete", reason: "stop" },
      ),
    isRunning: isStreaming,
    onNew: async (message) => {
      const text = message.content
        .filter((p) => p.type === "text")
        .map((p) => (p as unknown as { text: string }).text)
        .join("");
      await sendRef.current(text);
    },
    onCancel: async () => {
      await cancelStream();
    },
    onReload: async () => {
      await regenerate();
    },
  });

  const activeInlineHtmlKeys = useMemo(() => {
    const keys: string[] = [];
    for (let i = messages.length - 1; i >= 0 && keys.length < 4; i -= 1) {
      const m = messages[i];
      if (m.role !== "assistant") continue;
      if (m.media?.length) {
        for (let j = m.media.length - 1; j >= 0 && keys.length < 4; j -= 1) {
          const item = m.media[j];
          const lower = (item.filename || item.title || item.path || "").toLowerCase();
          const isHtmlLike =
            (item.kind === "interactive_html" ||
              item.kind === "svg" ||
              lower.endsWith(".html") ||
              lower.endsWith(".htm") ||
              lower.endsWith(".svg")) &&
            isArtifactPresentation(item) === false &&
            Boolean(item.content);
          if (isHtmlLike) {
            const k = item.id || item.path || item.handle || item.id || item.blob_ref || `${j}-${item.filename || item.title || ""}`;
            keys.push(`${m.id}:media:${k}`);
          }
        }
      }
      if (keys.length < 4 && !m.pending) {
        const refs = extractReferencedWorkspaceAssets(m.text, m.tool_calls, m.attachments, m.media);
        for (let j = refs.length - 1; j >= 0 && keys.length < 4; j -= 1) {
          const a = refs[j];
          if (a.inlineContent && (a.ext === "HTML" || a.ext === "HTM" || a.ext === "SVG")) {
            keys.push(`${m.id}:asset:${a.path}`);
          }
        }
      }
    }
    return new Set(keys);
  }, [messages]);

  const actions: Actions = {
    attachmentsByMessage,
    messageById,
    isLastAssistant: (id) => id === lastAssistantId,
    isInlineHtmlActive: (key) => activeInlineHtmlKeys.has(key),
    onRegenerate: () => void regenerate(),
    onEditSend: (text, attachments) => { void sendRef.current(text, { attachments }); },
    onShareMessage: onShare ? (messageId?: string) => setShareTarget({ messageId }) : undefined,
    onForkMessage: activePlace
      ? (messageId?: string) => {
          void forkSession(activePlace, {
            up_to_message_id: messageId,
            soul_id: activeSoulId ?? undefined,
          });
        }
      : undefined,
    onSwitchModel: () => {
      setOpenPopover("model");
      requestAnimationFrame(() => {
        const modelBtn = composerRootRef.current?.querySelector<HTMLButtonElement>(`button[aria-haspopup="listbox"][aria-label^="${t.model}"]`);
        modelBtn?.focus();
      });
    },
    onOpenCodeArtifact: (code, lang) => {
      const normalized = lang.toLowerCase();
      const kind =
        normalized === "mermaid"
          ? "mermaid"
          : normalized === "html" || normalized === "htm" || /^\s*<!doctype html|^\s*<html/i.test(code)
            ? "html"
            : normalized === "markdown" || normalized === "md"
              ? "markdown"
              : "code";
      const fallback = activeSoul ? `${activeSoul.name} — ${lang || "code"}` : "Artifact";
      void createArtifactFromCode(code, kind, extractDiagramTitle(code, kind, fallback), { open: true, origin: "manual" });
    },
    running: isStreaming,
  };

  const scrollToBottom = useCallback((behavior: ScrollBehavior = "auto") => {
    const el = viewportRef.current;
    if (!el) return;
    el.scrollTo({ top: el.scrollHeight, behavior });
    stickRef.current = true;
    setNearBottom(true);
  }, []);

  const restoredPlaceRef = useRef<string | null>(null);
  useEffect(() => {
    restoredPlaceRef.current = null;
  }, [activePlace]);

  const showChatSkeleton =
    !isStreaming &&
    messages.length === 0 &&
    (Boolean(loadingSessionPlace && loadingSessionPlace === activePlace) || Boolean(initialLoading));

  useEffect(() => {
    if (!activePlace || showChatSkeleton || messages.length === 0) return;
    if (restoredPlaceRef.current === activePlace) return;
    restoredPlaceRef.current = activePlace;
    const el = viewportRef.current;
    if (!el) return;
    try {
      const rawSaved = sessionStorage.getItem(`mono_scroll_${activePlace}`);
      if (rawSaved) {
        const parsed = JSON.parse(rawSaved) as { top?: number; nearBottom?: boolean };
        if (parsed && parsed.nearBottom === false && typeof parsed.top === "number" && Number.isFinite(parsed.top)) {
          el.scrollTop = parsed.top;
          stickRef.current = false;
          setNearBottom(false);
          return;
        }
      }
    } catch { /* noop */ }
    scrollToBottom("auto");
  }, [activePlace, showChatSkeleton, messages.length, scrollToBottom]);

  useEffect(() => {
    if (stickRef.current && (!activePlace || restoredPlaceRef.current === activePlace)) {
      scrollToBottom("auto");
    }
  }, [messages, activePlace, scrollToBottom]);

  function onViewportScroll() {
    const el = viewportRef.current;
    if (!el) return;
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
    const isNear = dist < 140;
    stickRef.current = isNear;
    setNearBottom(isNear);
    if (activePlace) {
      try {
        sessionStorage.setItem(`mono_scroll_${activePlace}`, JSON.stringify({ top: el.scrollTop, nearBottom: isNear }));
      } catch { /* noop */ }
    }
  }

  function handleFiles(files: FileList | null) {
    if (!files || files.length === 0) return;
    addPendingFiles(Array.from(files));
  }

  const modelGroups: ModelGroupOption[] = useMemo(() => {
    const out: ModelGroupOption[] = [];
    for (const p of providers) {
      const isEnabledProvider = p.enabled !== false && (p.current || p.configured || p.managed || (p.models?.length ?? 0) > 0);
      if (!isEnabledProvider) continue;
      const models = (p.models ?? []).filter((m) => {
        if (!isManagedMode && m.id === composerModel) return true;
        const pref = modelPreferences[`${p.id}/${m.id}`];
        const enabled = pref?.enabled_in_selector ?? m.enabled_in_selector ?? true;
        return enabled !== false;
      });
      if (models.length === 0) continue;
      out.push({
        providerId: p.id,
        providerLabel: p.display_name || formatProviderName(p.id, p.name),
        models: models.map((m) => ({ id: m.id, name: m.name })),
      });
    }
    return out;
  }, [providers, modelPreferences, composerModel, isManagedMode]);

  const modelOptions = useMemo(() => {
    const seen = new Set<string>();
    const out: { id: string; label: string }[] = [];
    for (const g of modelGroups) {
      for (const m of g.models) {
        if (!seen.has(m.id)) { seen.add(m.id); out.push({ id: m.id, label: m.name ?? m.id }); }
      }
    }
    return out;
  }, [modelGroups]);

  // Managed mode: never surface a stale/disabled model; fall back to the managed provider's default.
  const managedFallbackModel = useMemo(() => {
    if (!isManagedMode || modelOptions.length === 0) return "";
    const allowed = new Set(modelOptions.map((m) => m.id));
    const preferred = modelGroups
      .map((g) => providers.find((p) => p.id === g.providerId)?.default_model)
      .find((id): id is string => Boolean(id) && allowed.has(id as string));
    return preferred ?? modelOptions[0]?.id ?? "";
  }, [isManagedMode, modelOptions, modelGroups, providers]);
  const managedAllowedIds = useMemo(() => new Set(modelOptions.map((m) => m.id)), [modelOptions]);
  const rawInheritedModel = inheritedModel;
  const effectiveInheritedModel =
    managedFallbackModel && rawInheritedModel && !managedAllowedIds.has(rawInheritedModel)
      ? managedFallbackModel
      : rawInheritedModel;
  const effectiveComposerModel =
    managedFallbackModel && composerModel && !managedAllowedIds.has(composerModel)
      ? managedFallbackModel
      : composerModel;
  useEffect(() => {
    if (!managedFallbackModel) return;
    if (composerModel && !managedAllowedIds.has(composerModel)) {
      setComposerModel(managedFallbackModel);
    } else if (!composerModel && rawInheritedModel && !managedAllowedIds.has(rawInheritedModel)) {
      setComposerModel(managedFallbackModel);
    }
  }, [managedFallbackModel, composerModel, rawInheritedModel, managedAllowedIds, setComposerModel]);

  const handleSelectComposerModel = useCallback(
    (nextModelId: string) => {
      setComposerModel(nextModelId);
      const lookupId = nextModelId || inheritedModel;
      if (!lookupId) return;
      for (const p of providers) {
        const match = (p.models ?? []).find((m) => m.id === lookupId);
        if (match) {
          const prefEffort = modelPreferences[`${p.id}/${match.id}`]?.default_effort ?? match.default_effort;
          if (prefEffort) {
            setComposerEffort(prefEffort);
          }
          break;
        }
      }
    },
    [setComposerModel, inheritedModel, providers, modelPreferences, setComposerEffort],
  );

  const selectedModelId = effectiveComposerModel || effectiveInheritedModel;
  const selectedModelEntry = providers.flatMap((p) => p.models ?? []).find((m) => m.id === selectedModelId);
  const effortValues = useMemo(
    () => effortOptionsForModel(selectedModelEntry, composerEffort),
    [selectedModelEntry, composerEffort],
  );
  useEffect(() => {
    if (!selectedModelEntry || selectedModelEntry.supports_reasoning === false) return;
    if (selectedModelEntry.supports_reasoning !== true && !selectedModelEntry.supported_efforts?.length) return;
    const supported = effortOptionsForModel(selectedModelEntry, "");
    // Preserve a hydrated ladder value (e.g. Max) even when this model's
    // advertised list omits it — never silently downgrade to Medium (#7).
    if (composerEffort && isKnownEffort(composerEffort)) return;
    if (composerEffort && supported.length > 0 && !supported.includes(composerEffort)) {
      const firstReal = supported.find((v) => v !== "off") ?? supported[0];
      syncComposerEffort(supported.includes("medium") ? "medium" : (firstReal ?? "medium"));
    }
  }, [selectedModelEntry, composerEffort, syncComposerEffort]);

  const hasFailedUpload = pendingAttachments.some((a) => Boolean(a.error));
  const attachmentsBlocked = pendingAttachments.some((a) => a.uploading || Boolean(a.error));

  const pendingApprovals = useMemo(
    () => approvals.filter((a) => a.status === "pending"),
    [approvals],
  );
  // Single approval surface right above the composer: prioritize active chat, then active soul, then any pending approval.
  const activeApproval = useMemo(() => {
    if (pendingApprovals.length === 0) return null;
    if (activePlace) {
      const forPlace = pendingApprovals.find((a) => a.places?.includes(activePlace));
      if (forPlace) return forPlace;
    }
    if (activeSoulId) {
      const forSoul = pendingApprovals.find((a) => a.soul_id === activeSoulId);
      if (forSoul) return forSoul;
    }
    return pendingApprovals[0] ?? null;
  }, [pendingApprovals, activeSoulId, activePlace]);

  const activeSessionScheduleCount = useMemo(() => {
    if (activePlace && activeSoulId) {
      const sess = (sessionsBySoul[activeSoulId] ?? []).find((s) => s.place === activePlace);
      if (typeof sess?.active_schedule_count === "number") return sess.active_schedule_count;
      return jobs.filter((j) => j.place === activePlace && j.status !== "completed" && j.status !== "cancelled").length;
    }
    return jobs.filter((j) => (!activeSoulId || !j.soul_id || j.soul_id === activeSoulId) && j.status !== "completed" && j.status !== "cancelled").length;
  }, [activePlace, activeSoulId, sessionsBySoul, jobs]);

  async function handleBannerResolve(id: string, decision: "approved" | "denied") {
    setResolvingApprovalId(id);
    try {
      await resolveApproval(id, decision);
    } finally {
      setResolvingApprovalId(null);
    }
  }

  return (
    <AssistantRuntimeProvider runtime={runtime}>
      <ActionsCtx.Provider value={actions}>
        <main className="flex min-w-0 sm:min-w-[320px] flex-1 flex-col bg-canvas" aria-label={activeSoul?.name ?? "Mono"} aria-busy={isStreaming}>
          <div className="flex items-center gap-2 border-b border-border bg-canvas px-3 py-2.5">
            <Button variant="ghost" size="icon" className="min-h-11 min-w-11 sm:hidden" aria-label="Menu" onClick={() => setMobileSidebarOpen(true)}>
              <Menu className="size-5" />
            </Button>
            <BrandSymbol size={24} className="sm:hidden" />
            {activeSoul ? <span className="hidden shrink-0 sm:block"><BotAvatar soul={activeSoul} size={24} /></span> : null}
            <span className="min-w-0 truncate text-sm font-semibold text-fg" title={activeSessionTitle ?? activeSoul?.name}>
              {activeSessionTitle ?? activeSoul?.name ?? "Mono"}
            </span>
            <div className="relative shrink-0">
              <Button
                variant="ghost"
                size="icon-sm"
                aria-haspopup="menu"
                aria-expanded={titleMenuOpen}
                aria-label={t.moreActions}
                title={t.moreActions}
                onClick={() => setTitleMenuOpen((v) => !v)}
              >
                <MoreHorizontal className="size-4" />
              </Button>
              {titleMenuOpen ? (
                <div role="menu" className="absolute left-0 top-full z-30 mt-1 w-48 rounded-xl border border-border bg-surface p-1 shadow-xl">
                  <button type="button" role="menuitem" className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-fg2 hover:bg-surface2 hover:text-fg" onClick={() => { setTitleMenuOpen(false); startDraftSession(activeSoulId ?? undefined); }}>
                    <Plus className="size-3.5" aria-hidden="true" /> {t.newChat}
                  </button>
                  {onShare && messages.length > 0 ? (
                    <button type="button" role="menuitem" className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-fg2 hover:bg-surface2 hover:text-fg" onClick={() => { setTitleMenuOpen(false); setShareTarget({}); }}>
                      <Share2 className="size-3.5" aria-hidden="true" /> {t.shareChat}
                    </button>
                  ) : null}
                  {activePlace ? (
                    <button
                      type="button"
                      role="menuitem"
                      className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-err hover:bg-err/10"
                      onClick={() => {
                        setTitleMenuOpen(false);
                        setDeleteChatModalOpen(true);
                      }}
                    >
                      <Trash2 className="size-3.5" aria-hidden="true" />
                      {t.deleteSession}
                    </button>
                  ) : null}
                </div>
              ) : null}
            </div>
            <span className="ml-auto flex shrink-0 items-center gap-2">
              {/* Online state lives once, in the sidebar footer; the header only speaks up when degraded (U14). */}
              {gatewayOnline === false ? (
                <span className="flex shrink-0 items-center gap-1.5 text-[11px] text-fg2" title={t.gatewayOffline}>
                  <span className="size-1.5 rounded-full bg-err" />
                  <span className="hidden sm:inline">{t.gatewayOffline}</span>
                </span>
              ) : null}
            </span>
            <SchedulesButton
              place={activePlace}
              soulId={activeSoulId}
              hasAlert={Boolean(activePlace && promiseAlertsByPlace[activePlace])}
              scheduleCount={activeSessionScheduleCount}
            />
            <div className="relative shrink-0">
              <Button
                variant="ghost"
                size="icon-sm"
                className="btn-press shrink-0"
                aria-label={t.togglePanel}
                title={t.togglePanel}
                aria-haspopup="menu"
                aria-expanded={panelMenuOpen}
                aria-pressed={artifactOpen}
                data-testid="panel-picker-button"
                onClick={() => setPanelMenuOpen((open) => !open)}
              >
                <PanelRight className="size-4" />
              </Button>
              {panelMenuOpen ? (
                <div
                  role="menu"
                  aria-label={t.rightPanels}
                  data-testid="panel-picker-menu"
                  className="absolute right-0 top-full z-30 mt-1.5 min-w-52 rounded-xl border border-border bg-surface p-1.5 shadow-lg"
                >
                  <p className="px-2 py-1 text-[11px] font-medium text-mutedfg">{t.rightPanels}</p>
                  {(contributions?.right_panels ?? []).map((panel) => (
                    <button
                      key={`${panel.plugin_id}:${panel.id}`}
                      type="button"
                      role="menuitem"
                      className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-sm text-fg hover:bg-surface2"
                      onClick={() => {
                        setActivePluginPanel(panel);
                        setPanelMenuOpen(false);
                      }}
                    >
                      <PanelRight className="size-4 shrink-0" aria-hidden="true" />
                      <span className="min-w-0 flex-1 truncate">{panel.title}</span>
                      {panel.plugin_name ? <span className="shrink-0 text-[10px] text-mutedfg">{panel.plugin_name}</span> : null}
                    </button>
                  ))}
                  {workspaceAvailable ? (
                    <button
                      type="button"
                      role="menuitem"
                      className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-sm text-fg hover:bg-surface2"
                      onClick={() => {
                        setArtifactOpen(!artifactOpen);
                        setPanelMenuOpen(false);
                      }}
                    >
                      <PanelRight className="size-4 shrink-0" aria-hidden="true" />
                      <span className="min-w-0 flex-1 truncate">{t.workspaceArtifacts}</span>
                      <span className="shrink-0 text-[10px] text-mutedfg">Workspace</span>
                    </button>
                  ) : null}
                  {(contributions?.right_panels ?? []).length === 0 && !workspaceAvailable ? (
                    <p className="px-2 py-1.5 text-xs text-mutedfg">{t.noResults}</p>
                  ) : null}
                </div>
              ) : null}
            </div>
          </div>
          {error ? (
            <div role="alert" className="shrink-0 border-b border-err/30 bg-err/10 px-4 py-2 text-sm text-err">
              {error}
            </div>
          ) : null}

          <div className="relative flex min-h-0 flex-1 flex-col">
            <ThreadPrimitive.Root className="flex min-h-0 flex-1 flex-col">
              <ThreadPrimitive.Viewport
                ref={viewportRef as never}
                onScroll={onViewportScroll}
                onDragEnter={(e) => {
                  const kind = classifyChatDrag(e.dataTransfer);
                  if (!kind) return;
                  viewportDragDepthRef.current += 1;
                  setDragMode((prev) => (prev === kind ? prev : kind));
                }}
                onDragOver={(e) => {
                  const kind = classifyChatDrag(e.dataTransfer);
                  if (!kind) return;
                  e.preventDefault();
                  e.dataTransfer.dropEffect = "copy";
                  setDragMode((prev) => (prev === kind ? prev : kind));
                }}
                onDragLeave={() => {
                  viewportDragDepthRef.current = Math.max(0, viewportDragDepthRef.current - 1);
                  if (viewportDragDepthRef.current === 0 && dragDepthRef.current === 0) {
                    setDragMode(null);
                  }
                }}
                onDrop={(e) => {
                  const droppedArtifact = parseDroppedArtifact(e.dataTransfer, artifacts);
                  const droppedFiles = e.dataTransfer?.files;
                  viewportDragDepthRef.current = 0;
                  dragDepthRef.current = 0;
                  if (droppedArtifact) {
                    e.preventDefault();
                    e.stopPropagation();
                    setDragMode(null);
                    addPendingArtifactRef(droppedArtifact);
                    return;
                  }
                  if (droppedFiles && droppedFiles.length > 0) {
                    e.preventDefault();
                    e.stopPropagation();
                    setDragMode(null);
                    handleFiles(droppedFiles);
                  }
                }}
                className="thin-scroll min-h-0 flex-1 overflow-y-auto"
              >
                {showChatSkeleton ? (
                  <div className="mx-auto w-full max-w-3xl space-y-4 px-4 py-8" data-testid="chat-loading-skeleton" aria-label={t.loadingChats}>
                    <div className="ml-auto w-2/3"><Skeleton className="h-12 rounded-2xl" /></div>
                    <div className="w-4/5 space-y-2">
                      <Skeleton className="h-4 w-3/4 rounded-md" />
                      <Skeleton className="h-4 w-full rounded-md" />
                      <Skeleton className="h-4 w-5/6 rounded-md" />
                    </div>
                  </div>
                ) : messages.length === 0 ? (
                  <div className="mx-auto flex max-w-xl flex-col items-center px-4 pt-[55px] text-center sm:pt-[89px]">
                    <motion.div
                      initial={{ opacity: 0, y: 10, scale: 0.97 }} animate={{ opacity: 1, y: 0, scale: 1 }}
                      transition={{ type: "spring", stiffness: 260, damping: 26 }}
                    >
                      <BrandSymbol size={56} />
                    </motion.div>
                    <motion.h2
                      initial={{ opacity: 0, y: 8 }} animate={{ opacity: 1, y: 0 }} transition={{ delay: 0.08, duration: 0.25 }}
                      className="mt-5 text-balance text-2xl font-semibold tracking-tight text-fg"
                    >
                      {greeting}
                    </motion.h2>
                    <motion.p
                      initial={{ opacity: 0 }} animate={{ opacity: 1 }} transition={{ delay: 0.16 }}
                      className="mt-1.5 text-pretty text-sm text-mutedfg"
                    >
                      {activeSoul ? `${activeSoul.name} · ` : ""}{t.emptySubtitle}
                    </motion.p>
                    <EmptyStarterPrompts />
                  </div>
                ) : (
                  <div key={activePlace ?? "draft"} data-testid="chat-thread" className="mx-auto w-full max-w-3xl py-[21px]">
                    <ThreadPrimitive.Messages components={{ Message: MessageItem }} />
                  </div>
                )}
              </ThreadPrimitive.Viewport>

              <AnimatePresence initial={false}>
                {!nearBottom && messages.length > 0 ? (
                  <motion.button
                    type="button"
                    aria-label={t.jumpToBottom}
                    initial={{ opacity: 0, y: 6 }} animate={{ opacity: 1, y: 0 }} exit={{ opacity: 0, y: 6 }}
                    onClick={() => scrollToBottom("smooth")}
                    className="absolute bottom-36 left-1/2 z-10 flex -translate-x-1/2 items-center gap-1 rounded-full border border-border bg-surface px-3 py-1.5 text-xs font-medium text-fg shadow-md hover:bg-surface2"
                  >
                    <ArrowDown className="size-3.5" /> {t.jumpToBottom}
                  </motion.button>
                ) : null}
              </AnimatePresence>

              <div className="shrink-0 px-3 pt-[13px] pb-[21px] sm:px-4">
                <div
                  ref={composerRootRef}
                  data-testid="chat-composer-dropzone"
                  className={cn(
                    "mx-auto w-full max-w-3xl rounded-[28px] border-2 border-dashed transition-[opacity,border-color] duration-150 ease-out",
                    dragMode === "artifact" && "border-accent px-5 pt-2.5 pb-1",
                    dragMode === "files" && "border-silver px-5 pt-2.5 pb-1",
                    !dragMode && "border-transparent",
                  )}
                  onDragEnter={(e) => {
                    const kind = classifyChatDrag(e.dataTransfer) ?? "files";
                    dragDepthRef.current += 1;
                    setDragMode((prev) => (prev === kind ? prev : kind));
                  }}
                  onDragOver={(e) => {
                    e.preventDefault();
                    e.dataTransfer.dropEffect = "copy";
                    const kind = classifyChatDrag(e.dataTransfer) ?? "files";
                    setDragMode((prev) => (prev === kind ? prev : kind));
                  }}
                  onDragLeave={() => {
                    dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
                    if (dragDepthRef.current === 0) {
                      setDragMode(null);
                    }
                  }}
                  onDrop={(e) => {
                    e.preventDefault();
                    e.stopPropagation();
                    dragDepthRef.current = 0;
                    viewportDragDepthRef.current = 0;
                    setDragMode(null);
                    const droppedArtifact = parseDroppedArtifact(e.dataTransfer, artifacts);
                    if (droppedArtifact) {
                      addPendingArtifactRef(droppedArtifact);
                      return;
                    }
                    handleFiles(e.dataTransfer.files);
                  }}
                  onPaste={(e) => {
                    const files = Array.from(e.clipboardData.files);
                    if (files.length) handleFiles(e.clipboardData.files);
                  }}
                >
                  {pinnedTasks ? <TurnTaskCard tasks={pinnedTasks} pinned /> : null}
                  {activeApproval ? (
                    <div
                      role="region"
                      aria-label={t.pendingApprovalBanner}
                      data-testid="composer-approval-bar"
                      className="mb-2 flex flex-wrap items-center gap-2 rounded-2xl border border-warn/40 bg-warn/10 px-3 py-2 text-xs text-fg"
                    >
                      <ShieldAlert className="size-4 shrink-0 text-warn" aria-hidden="true" />
                      <span className="rounded-full border border-warn/30 bg-surface px-2 py-0.5 font-semibold text-fg">
                        {activeApproval.soul_name?.trim() || activeApproval.soul_id?.trim() || "Mono"}
                      </span>
                      <span className="min-w-0 flex-1 truncate font-medium text-fg">
                        {activeApproval.human_prompt
                          || activeApproval.summary
                          || t.approvalPermissionFallback
                            .replace("{bot}", activeApproval.soul_name?.trim() || activeApproval.soul_id?.trim() || "Mono")
                            .replace("{action}", activeApproval.action ?? "action")}
                      </span>
                      <div className="flex shrink-0 items-center gap-1.5">
                        <Button
                          type="button"
                          size="xs"
                          disabled={resolvingApprovalId === activeApproval.id}
                          onClick={() => void handleBannerResolve(activeApproval.id, "approved")}
                        >
                          <Check className="size-3" aria-hidden="true" />
                          {t.approve}
                        </Button>
                        <Button
                          type="button"
                          size="xs"
                          variant="destructive"
                          disabled={resolvingApprovalId === activeApproval.id}
                          onClick={() => void handleBannerResolve(activeApproval.id, "denied")}
                        >
                          <X className="size-3" aria-hidden="true" />
                          {t.denyAction}
                        </Button>
                        {pendingApprovals.length > 1 ? (
                          <Button
                            type="button"
                            size="xs"
                            variant="outline"
                            onClick={() => setDrawer("approvals")}
                          >
                            {t.pendingApprovalsMore.replace("{n}", String(pendingApprovals.length - 1))}
                          </Button>
                        ) : null}
                      </div>
                    </div>
                  ) : null}
                  {dragMode === "artifact" ? (
                    <p className="mb-1.5 px-5 pt-2.5 pb-1 text-xs font-medium text-fg transition-opacity duration-150 ease-out" data-testid="artifact-drop-hint">{t.dropArtifactHint}</p>
                  ) : null}
                  {pendingArtifactRefs.length > 0 ? (
                    <div className="mb-2 flex flex-wrap gap-1.5" data-testid="pending-artifact-refs">
                      {pendingArtifactRefs.map((art) => (
                        <span
                          key={art.id}
                          className="inline-flex items-center gap-1.5 rounded-full border border-borderstrong bg-surface2 px-2.5 py-1 text-xs text-fg"
                        >
                          <FolderOpen className="size-3.5 shrink-0 text-fg2" aria-hidden="true" />
                          <span className="max-w-48 truncate font-medium">{art.title}</span>
                          <span className="text-mutedfg">{art.kind}</span>
                          <button
                            type="button"
                            aria-label={`${t.removeArtifactRef}: ${art.title}`}
                            onClick={() => removePendingArtifactRef(art.id)}
                            className="text-mutedfg hover:text-fg"
                          >
                            <X className="size-3" />
                          </button>
                        </span>
                      ))}
                    </div>
                  ) : null}
                  {pendingAttachments.length > 0 ? (
                    <div className="mb-2 flex flex-wrap gap-2" data-testid="pending-attachments">
                      {pendingAttachments.map((a, i) => {
                        const isImage = Boolean(a.previewUrl && a.file.type.startsWith("image/"));
                        return (
                          <div
                            key={i}
                            data-testid="pending-attachment-tile"
                            className={cn(
                              "group relative flex w-24 h-24 shrink-0 flex-col overflow-hidden rounded-xl border bg-surface2 text-xs text-fg2",
                              a.error ? "border-err/60 bg-err/10" : "border-border",
                            )}
                          >
                            {isImage ? (
                              <img src={a.previewUrl} alt={a.file.name} className="size-full object-cover" />
                            ) : (
                              <div className="flex flex-1 flex-col items-center justify-between p-2">
                                <div className="flex flex-1 items-center justify-center">
                                  <AttachmentTypeBadge filename={a.file.name} mimeType={a.file.type} />
                                </div>
                                <div className="w-full text-center">
                                  <span className="block truncate text-[11px] font-medium text-fg">{a.file.name}</span>
                                  <span className="block text-[10px] text-mutedfg">{formatBytes(a.file.size)}</span>
                                </div>
                              </div>
                            )}
                            {a.uploading ? (
                              <span className="absolute inset-0 flex items-center justify-center bg-surface/70">
                                <Loader2 className="size-4 animate-spin text-fg" aria-hidden="true" />
                              </span>
                            ) : null}
                            {a.error ? (
                              <div className="absolute inset-x-1 bottom-1 flex flex-col items-center gap-1 rounded-lg bg-surface/95 px-1 py-1 text-center shadow-sm">
                                <span className="line-clamp-1 text-[10px] text-err">{a.error}</span>
                                <button
                                  type="button"
                                  onClick={() => retryPending(i)}
                                  className="inline-flex items-center gap-1 rounded-full border border-err/40 bg-surface px-1.5 py-0.5 text-[10px] font-medium text-fg hover:bg-surface2"
                                >
                                  <RotateCcw className="size-2.5" aria-hidden="true" />
                                  {t.retryUpload}
                                </button>
                              </div>
                            ) : null}
                            <button
                              type="button"
                              aria-label={`${t.removeAttachment}: ${a.file.name}`}
                              onClick={() => removePending(i)}
                              className="absolute right-1 top-1 inline-flex size-5 items-center justify-center rounded-full bg-surface/90 text-mutedfg shadow-sm transition-opacity hover:text-fg sm:opacity-0 sm:group-hover:opacity-100 focus-visible:opacity-100"
                            >
                              <X className="size-3" />
                            </button>
                          </div>
                        );
                      })}
                    </div>
                  ) : null}
                  {hasFailedUpload ? (
                    <p className="mb-1.5 px-2 text-xs text-err" role="status">{t.uploadBlockedHint}</p>
                  ) : null}

                  <ComposerPrimitive.Root className="relative flex flex-col rounded-[24px] border border-border bg-surface px-2.5 pt-2.5 pb-2 shadow-[0_2px_16px_rgba(17,17,17,0.06)] transition-colors dark:shadow-none focus-within:border-borderstrong">
                    <input
                      ref={fileInputRef}
                      type="file"
                      multiple
                      className="hidden"
                      aria-label={t.attach}
                      onChange={(e) => { handleFiles(e.target.files); e.target.value = ""; }}
                    />
                    <ComposerInputArea
                      fileInputRef={fileInputRef}
                      isStreaming={isStreaming}
                      openPopover={openPopover}
                      setOpenPopover={setOpenPopover}
                      pluginsNeedAttention={pluginsNeedAttention}
                      attachmentsBlocked={attachmentsBlocked}
                    />
                  </ComposerPrimitive.Root>
                  <div className="mt-1.5 flex flex-wrap items-center justify-end gap-x-1 gap-y-1 px-1" data-testid="composer-meta">
                    {pendingAttachments.length > 0 ? (
                      <span className="mr-auto text-[11px] text-mutedfg">{t.attachNote}</span>
                    ) : null}
                    <ModelSelect
                      compact
                      models={modelOptions.map((m) => ({ id: m.id, name: m.label }))}
                      groups={modelGroups}
                      value={effectiveComposerModel}
                      onChange={handleSelectComposerModel}
                      ariaLabel={t.model}
                      emptyLabel={t.auto}
                      emptyHint={isManagedMode ? undefined : t.noEnabledModelsHint}
                      inheritedModel={effectiveInheritedModel}
                      className="w-auto min-w-0"
                      open={openPopover === "model"}
                      onOpenChange={(o) => setOpenPopover(o ? "model" : null)}
                    />
                    {effortValues.length > 0 ? (
                      <EffortSelect
                        values={effortValues}
                        value={composerEffort}
                        onChange={setComposerEffort}
                        open={openPopover === "effort"}
                        onOpenChange={(o) => setOpenPopover(o ? "effort" : null)}
                      />
                    ) : null}
                    <ApprovalModeSelect
                      soulId={activeSoulId ?? undefined}
                      open={openPopover === "approval"}
                      onOpenChange={(o) => setOpenPopover(o ? "approval" : null)}
                    />
                  </div>
                  {isStreaming ? (
                    <p className="mt-1.5 px-2 text-[11px] tabular-nums text-mutedfg" aria-live="polite">
                      {t.thinkingLabel} · {streamingElapsedSec ?? 0}s
                    </p>
                  ) : null}
                </div>
              </div>
            </ThreadPrimitive.Root>
          </div>
          <div className="sr-only" aria-live="polite" aria-atomic="true" data-testid="assistant-live-region">
            {liveAnnouncement}
          </div>
          <DeleteChatModal
            open={deleteChatModalOpen}
            sessionTitle={activeSessionTitle ?? undefined}
            onClose={() => setDeleteChatModalOpen(false)}
            onConfirm={async (deleteFiles) => {
              if (activePlace && activeSoulId) {
                await deleteSession(activePlace, activeSoulId, { deleteFiles });
              }
            }}
          />
          <ShareChatModal
            open={Boolean(onShare && shareTarget)}
            targetMessageId={shareTarget?.messageId}
            targetPlace={shareTarget?.place}
            activePlace={activePlace}
            messages={messages}
            sessionTitle={
              (shareTarget?.place
                ? (() => {
                    const hit = Object.values(sessionsBySoul).flat().find((s) => s.place === shareTarget.place);
                    return hit ? displaySessionTitle(hit, t.untitledChat) : null;
                  })()
                : null) ??
              activeSessionTitle ??
              activeSoul?.name ??
              "Mono"
            }
            onShare={onShare}
            onClose={() => setShareTarget(null)}
          />
        </main>
      </ActionsCtx.Provider>
    </AssistantRuntimeProvider>
  );
}

export { useT as useChatT };
