import {
  AssistantRuntimeProvider, ComposerPrimitive, MessagePrimitive, ThreadPrimitive,
  fromThreadMessageLike, useAui, useAuiState, useExternalStoreRuntime,
  type TextMessagePartProps,
} from "@assistant-ui/react";
import { AnimatePresence, motion } from "motion/react";
import {
  AlertCircle, ArrowDown, ArrowLeft, ArrowUp, Box, Check, ChevronDown, ChevronRight, Cpu, Download, Eye, FileArchive, FileText, Film, Flame, FolderOpen,
  Copy, Gauge, HelpCircle, Image as ImageIcon, Loader2, Lock, Menu, MoreHorizontal, Music, PanelRight, Paperclip, Pencil, Plus, Puzzle, RotateCcw, Settings,
  Share2, ShieldAlert, Sparkles, Square, Table2, Terminal, Trash2, X,
} from "lucide-react";
import {
  createContext, memo, useCallback, useContext, useEffect, useMemo, useRef, useState, type FC,
} from "react";
import { DICTS, type Dictionary } from "../i18n";
import { bucketForHour, greetingForDate } from "../lib/greetings";
import { cn, displaySessionTitle, effortOptionsForModel, extractDiagramTitle, focusRing, formatBytes, modShiftHintCombo } from "../lib/utils";
import { useCopyToClipboard } from "../lib/useCopyToClipboard";
import { useStore, workspaceSurfaceAvailable } from "../store";
import { isMockApi } from "../api/client";
import type { Artifact, AttachmentInfo, ToolCallInfo, UiMessage } from "../api/types";
import { base64ToUint8Array, classifyPreviewKind } from "./UniversalFilePreview";
import { MarkdownText } from "./assistant-ui/markdown-text";
import { BrandSymbol } from "./Brand";
import { BotAvatar } from "./BotAvatar";
import { DeleteChatModal } from "./DeleteChatModal";
import { PluginIcon, getPluginDisplayName } from "./PluginIcon";
import { MessageToolbar, SourcePills, ThinkingTimeline } from "./ThinkingTimeline";
import { ModelSelect, formatProviderName, type ModelGroupOption } from "./ProviderBrand";
import { useMonoApi } from "./MonoClientProvider";
import { APPROVAL_PRESETS, detectPreset, type ApprovalPreset } from "./approvalMode";
import { useConfig } from "./useConfig";
import { Button } from "./ui/button";
import { Skeleton } from "./ui/skeleton";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

type ComposerPopoverKind = null | "add" | "model" | "effort" | "approval" | "connectors";

function friendlyManagedError(raw: UiMessage, t: Dictionary): string {
  const msg = raw.error ?? "";
  const lower = msg.toLowerCase();
  if (raw.error_code === "provider_timeout" || /timed?\s?out/i.test(msg)) {
    return t.errorTimedOut;
  }
  if (
    raw.error_code === "rate_limited" ||
    raw.error_upstream_status === 429 ||
    lower.includes("rate limit") ||
    lower.includes("rate_limit") ||
    lower.includes("quota") ||
    lower.includes("429")
  ) {
    return t.managedRateLimited;
  }
  if (
    raw.error_code === "model_not_found" ||
    lower.includes("ai providers") ||
    lower.includes("not found at the provider") ||
    lower.includes("configured model") ||
    lower.includes("upstream") ||
    lower.includes("provider") ||
    lower.includes("http://") ||
    lower.includes("https://") ||
    msg.includes("{")
  ) {
    return t.managedModelUnavailable;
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
    <div className="relative inline-flex items-center gap-1.5 text-[11px] text-mutedfg">
      <span className="hidden lg:inline">{t.approvalModeTitle}</span>
      <button
        type="button"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={t.approvalModeTitle}
        onClick={() => onOpenChange(!open)}
        className={cn(focusRing, "inline-flex h-6 items-center gap-1 rounded-full border border-border bg-surface2 px-2 text-[11px] text-fg")}
      >
        {icons[activePreset]}
        <span>{labels[activePreset]}</span>
        <ChevronDown className={cn("size-3 shrink-0 text-mutedfg transition-transform duration-150", open && "rotate-180")} aria-hidden="true" />
      </button>
      {open ? (
        <div
          role="menu"
          aria-label={t.approvalModeTitle}
          className="mono-pop-in absolute bottom-full left-0 z-50 mb-1 w-64 max-w-[calc(100vw-2rem)] rounded-xl border border-border bg-surface p-1 shadow-xl"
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
    <div className="relative inline-flex items-center gap-1.5 text-[11px] text-mutedfg">
      <span>{t.effort}</span>
      <button
        type="button"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={t.effort}
        onClick={() => onOpenChange(!open)}
        className={cn(focusRing, "inline-flex h-6 items-center gap-1 rounded-full border border-border bg-surface2 px-2 text-[11px] text-fg")}
      >
        <span>{currentLabel}</span>
        <ChevronDown className={cn("size-3 shrink-0 text-mutedfg transition-transform duration-150", open && "rotate-180")} aria-hidden="true" />
      </button>
      {open ? (
        <div
          role="menu"
          aria-label={t.effort}
          className="mono-pop-in thin-scroll absolute bottom-full left-0 z-50 mb-1 max-h-72 w-64 max-w-[calc(100vw-2rem)] overflow-y-auto rounded-xl border border-border bg-surface p-1 shadow-xl"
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

/** Quick-toggle Connectors popover in the composer for managed mode. */
function ConnectorsSelect({
  open,
  onOpenChange,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const t = useT();
  const api = useMonoApi();
  const plugins = useStore((s) => s.plugins);
  const loadPlugins = useStore((s) => s.loadPlugins);
  const activeSoulId = useStore((s) => s.activeSoulId);
  const setSettings = useStore((s) => s.setSettings);
  const enabledCount = plugins.filter((p) => p.enabled).length;

  return (
    <div className="relative inline-flex items-center gap-1.5 text-[11px] text-mutedfg">
      <button
        type="button"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={t.connectors}
        data-testid="composer-connectors-button"
        onClick={() => onOpenChange(!open)}
        className={cn(focusRing, "inline-flex h-6 items-center gap-1.5 rounded-full border border-border bg-surface2 px-2 text-[11px] text-fg")}
      >
        <Puzzle className="size-3 shrink-0 text-fg2" aria-hidden="true" />
        <span>{t.connectors}</span>
        {plugins.length > 0 ? (
          <span className="rounded-full bg-surface px-1.5 py-px font-mono text-[10px] text-mutedfg">
            {enabledCount}/{plugins.length}
          </span>
        ) : null}
        <ChevronDown className={cn("size-3 shrink-0 text-mutedfg transition-transform duration-150", open && "rotate-180")} aria-hidden="true" />
      </button>
      {open ? (
        <div
          role="menu"
          aria-label={t.connectors}
          data-testid="composer-connectors-popover"
          className="mono-pop-in thin-scroll absolute bottom-full left-0 z-50 mb-1 max-h-72 w-64 max-w-[calc(100vw-2rem)] overflow-y-auto rounded-xl border border-border bg-surface p-1 shadow-xl"
        >
          {plugins.length === 0 ? (
            <p className="px-2.5 py-2 text-xs text-mutedfg">{t.noConnectors}</p>
          ) : (
            plugins.map((p) => {
              const displayName = getPluginDisplayName(p);
              return (
                <button
                  key={p.id}
                  type="button"
                  role="menuitemcheckbox"
                  aria-checked={p.enabled}
                  aria-label={displayName}
                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs text-fg2 transition-colors hover:bg-surface2 hover:text-fg"
                  onClick={() => {
                    void api.pluginAction(p.id, p.enabled ? "disable" : "enable").then(() => loadPlugins()).catch(() => undefined);
                  }}
                >
                  <PluginIcon id={p.id} name={p.name} displayName={p.display_name} iconUrl={p.icon_url} iconSvg={p.icon_svg} size={15} />
                  <span className="min-w-0 flex-1 truncate font-medium text-fg">{displayName}</span>
                  <span className="shrink-0 text-[10px] text-mutedfg">
                    {p.enabled ? t.activeStatus : t.inactiveStatus}
                  </span>
                  {p.enabled ? <Check className="size-3.5 shrink-0 text-ok" aria-hidden="true" /> : null}
                </button>
              );
            })
          )}
          <div className="my-1 border-t border-border" role="separator" />
          <button
            type="button"
            role="menuitem"
            className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs font-medium text-fg2 hover:bg-surface2 hover:text-fg"
            onClick={() => {
              onOpenChange(false);
              setSettings(true, activeSoulId ?? "global", "plugins");
            }}
          >
            <Settings className="size-3.5 shrink-0" aria-hidden="true" />
            <span>{t.manageConnectors}</span>
          </button>
        </div>
      ) : null}
    </div>
  );
}

interface Actions {
  attachmentsByMessage: Record<string, AttachmentInfo[]>;
  messageById: Record<string, UiMessage>;
  isLastAssistant: (id: string) => boolean;
  onRegenerate: () => void;
  onSwitchModel: () => void;
  onOpenCodeArtifact: (code: string, lang: string) => void;
  onShareChat: () => void;
  onEditSend: (text: string, attachments: AttachmentInfo[]) => void;
  running: boolean;
}
const ActionsCtx = createContext<Actions>({
  attachmentsByMessage: {},
  messageById: {},
  isLastAssistant: () => false,
  onRegenerate: () => undefined,
  onSwitchModel: () => undefined,
  onOpenCodeArtifact: () => undefined,
  onShareChat: () => undefined,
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

function UserMessageActions({ text, onShare, onEdit, editDisabled }: { text: string; onShare: () => void; onEdit: () => void; editDisabled: boolean }) {
  const t = useT();
  const { isCopied, copyToClipboard } = useCopyToClipboard();
  const btn = "inline-flex size-7 items-center justify-center rounded-full text-mutedfg transition-colors hover:bg-surface2 hover:text-fg";
  return (
    <div className="mt-1 flex justify-end gap-0.5" data-testid="user-message-actions">
      {text.trim() ? (
        <button type="button" className={btn} aria-label={isCopied ? t.copied : t.copyMessage} title={t.copyMessage} onClick={() => copyToClipboard(text)}>
          {isCopied ? <Check className="size-3.5" aria-hidden="true" /> : <Copy className="size-3.5" aria-hidden="true" />}
        </button>
      ) : null}
      <button type="button" className={cn(btn, editDisabled && "pointer-events-none opacity-40")} aria-label={t.editMessage} title={t.editMessage} disabled={editDisabled} onClick={onEdit}>
        <Pencil className="size-3.5" aria-hidden="true" />
      </button>
      <button type="button" className={btn} aria-label={t.shareChat} title={t.shareChat} onClick={onShare}>
        <Share2 className="size-3.5" aria-hidden="true" />
      </button>
    </div>
  );
}

export interface WorkspaceAssetRef {
  path: string;
  name: string;
  ext: string;
  mime?: string;
  sizeBytes?: number;
}

const DELIVERABLE_ASSET_EXTS = new Set([
  "mp4", "webm", "mov", "m4v", "mp3", "wav", "ogg", "m4a", "flac", "aac",
  "png", "jpg", "jpeg", "gif", "webp", "avif", "svg",
  "pdf", "docx", "pptx", "xlsx", "xls", "ods", "csv", "tsv",
  "html", "obj", "stl", "gltf", "glb", "zip",
]);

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

function scanDelimitedSpans(text: string, openDelim: string, closeDelim: string, out: string[]): void {
  let pos = 0;
  while (pos < text.length) {
    const start = text.indexOf(openDelim, pos);
    if (start < 0) break;
    const valStart = start + openDelim.length;
    const end = text.indexOf(closeDelim, valStart);
    if (end < 0) break;
    out.push(text.slice(valStart, end));
    pos = end + closeDelim.length;
  }
}

export function extractReferencedWorkspaceAssets(
  text: string,
  toolCalls?: readonly ToolCallInfo[],
): WorkspaceAssetRef[] {
  const byPath = new Map<string, WorkspaceAssetRef>();
  const add = (rawPath: unknown, mime?: unknown, sizeBytes?: unknown) => {
    if (typeof rawPath !== "string") return;
    const norm = normalizeWorkspaceAssetPath(rawPath);
    if (!norm) return;
    const name = norm.includes("/") ? norm.slice(norm.lastIndexOf("/") + 1) : norm;
    const ext = name.slice(name.lastIndexOf(".") + 1).toUpperCase();
    const existing = byPath.get(norm);
    const nextMime = typeof mime === "string" && mime ? mime : existing?.mime;
    const nextSize = typeof sizeBytes === "number" && Number.isFinite(sizeBytes) ? sizeBytes : existing?.sizeBytes;
    byPath.set(norm, { path: norm, name, ext, mime: nextMime, sizeBytes: nextSize });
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
    const candidatePath = obj.staged_path ?? obj.output_path ?? obj.file_path ?? obj.path ?? obj.dest;
    add(candidatePath, obj.mime ?? obj.mime_type, obj.size_bytes);
    if (Array.isArray(obj.files)) inspectObject(obj.files);
  };

  for (const tc of toolCalls ?? []) {
    if (tc.is_error) continue;
    inspectObject(tc.result);
    const lowerName = tc.name.toLowerCase();
    if (
      (lowerName.includes("write") || lowerName.includes("create") || lowerName.includes("save") || lowerName.includes("stage") || lowerName.includes("render") || lowerName.includes("export")) &&
      !lowerName.includes("delete") &&
      !lowerName.includes("remove")
    ) {
      inspectObject(tc.args);
    }
  }

  if (text) {
    const candidates: string[] = [];
    scanDelimitedSpans(text, "path=\"", "\"", candidates);
    scanDelimitedSpans(text, "`", "`", candidates);
    scanDelimitedSpans(text, "](", ")", candidates);
    for (const c of candidates) {
      const clean = c.split(/\s+/)[0] ?? "";
      add(clean);
    }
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

function InlineAssetCards({ assets }: { assets: WorkspaceAssetRef[] }) {
  const t = useT();
  const api = useMonoApi();
  const activeSoulId = useStore((s) => s.activeSoulId);
  const plugins = useStore((s) => s.plugins);
  const openWorkspaceFilePreview = useStore((s) => s.openWorkspaceFilePreview);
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
            className="flex min-w-[240px] max-w-full flex-1 items-center gap-2.5 rounded-xl border border-border bg-surface2/60 px-3 py-2 sm:max-w-sm"
          >
            <div className="flex size-8 shrink-0 items-center justify-center rounded-lg border border-border bg-surface">
              <AssetIcon name={asset.name} mime={asset.mime} />
            </div>
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1.5">
                <span className="truncate text-xs font-semibold text-fg" title={asset.path}>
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
        className="w-full resize-none bg-transparent text-[15px] leading-relaxed text-fg outline-none"
      />
      <div className="mt-2 flex justify-end gap-2">
        <Button type="button" size="sm" variant="outline" onClick={onCancel}>{t.cancel}</Button>
        <Button type="button" size="sm" disabled={!value.trim()} onClick={submit}>{t.send}</Button>
      </div>
    </div>
  );
}

function UserAttachmentView({ att }: { att: AttachmentInfo }) {
  const api = useMonoApi();
  const t = useT();
  const [failed, setFailed] = useState(false);
  const [open, setOpen] = useState(false);
  const src = att.url ?? api.attachmentUrl(att.handle);
  const label = att.filename || att.handle;
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") setOpen(false); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open]);
  if (att.kind === "file" || failed) {
    return (
      <a
        href={src}
        download={att.filename || undefined}
        data-testid="user-attachment-file"
        className="inline-flex max-w-64 items-center gap-1.5 rounded-full border border-border bg-surface px-3 py-1.5 text-xs text-fg2 hover:bg-surface2"
      >
        <FileText className="size-3.5 shrink-0" aria-hidden="true" />
        <span className="truncate">{label}</span>
        <Download className="size-3 shrink-0" aria-hidden="true" />
      </a>
    );
  }
  return (
    <>
      <button
        type="button"
        onClick={() => setOpen(true)}
        aria-label={label}
        className="block overflow-hidden rounded-2xl border border-border p-0 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        <img
          src={src}
          alt={label}
          data-testid="user-attachment-image"
          onError={() => setFailed(true)}
          className="block max-h-56 max-w-64 cursor-zoom-in object-cover"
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

function getText(message: { content: readonly { type: string }[] }): string {
  return message.content
    .filter((p) => p.type === "text")
    .map((p) => (p as unknown as { text: string }).text)
    .join("");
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
  const text = getText(message);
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
      <div className="flex w-full justify-end px-4 py-2">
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
          {editing ? null : <UserMessageActions text={markers.text} onShare={actions.onShareChat} onEdit={() => setEditing(true)} editDisabled={actions.running} />}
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

  const raw = actions.messageById[String(message.id)];
  const isLast = actions.isLastAssistant(String(message.id));
  const isManagedMode = useStore((s) => s.deploymentMode) === "managed";
  const createArtifactFromCode = useStore((s) => s.createArtifactFromCode);
  const assets = useMemo(
    () => (workspaceAvailable && raw && !raw.pending ? extractReferencedWorkspaceAssets(text, raw.tool_calls) : []),
    [workspaceAvailable, raw, text],
  );
  const autoArchivedRef = useRef<Set<string>>(new Set());
  useEffect(() => {
    if (!workspaceAvailable || !raw || raw.pending || blocks.length === 0) return;
    for (const b of blocks) {
      const lang = b.lang.toLowerCase();
      if (lang !== "mermaid" && lang !== "html" && lang !== "htm") continue;
      const sig = `${raw.id}:${lang}:${b.code.slice(0, 64)}:${b.code.length}`;
      if (autoArchivedRef.current.has(sig)) continue;
      autoArchivedRef.current.add(sig);
      const kind = lang === "mermaid" ? "mermaid" : "html";
      const title = extractDiagramTitle(b.code, kind, kind === "mermaid" ? "Diagram" : "HTML Preview");
      void createArtifactFromCode(b.code, kind, title, { open: false, origin: "auto" });
    }
  }, [workspaceAvailable, raw, blocks, createArtifactFromCode]);
  return (
    <div className="w-full px-4 py-2">
      {raw ? <ThinkingTimeline message={raw} running={raw.pending ?? false} /> : null}
      {text ? (
        <div className="text-[15px] leading-relaxed text-fg">
          <MessagePrimitive.Parts components={{ Text: MarkdownText }} />
        </div>
      ) : null}
      {raw?.error ? (
        <div
          role="alert"
          data-testid="chat-inline-error"
          className={cn(
            "mt-2 rounded-xl border p-3 text-sm text-fg",
            isManagedMode ? "border-border bg-surface2/70" : "border-err/40 bg-err/10",
          )}
        >
          <div className="flex items-start gap-2">
            <AlertCircle className="mt-0.5 size-4 shrink-0 text-err" aria-hidden="true" />
            <div className="min-w-0 flex-1 space-y-2">
              <p className="leading-relaxed text-fg">
                {isManagedMode ? friendlyManagedError(raw, t) : raw.error}
              </p>
              <div className="flex flex-wrap gap-2">
                <Button size="xs" variant="outline" onClick={() => actions.onRegenerate()}>
                  <RotateCcw className="size-3" aria-hidden="true" />
                  {t.retry}
                </Button>
                {isManagedMode ? (
                  <Button
                    size="xs"
                    variant="outline"
                    onClick={() => actions.onSwitchModel()}
                  >
                    <Cpu className="size-3" aria-hidden="true" />
                    {t.switchModel}
                  </Button>
                ) : (
                  <Button
                    size="xs"
                    variant="outline"
                    onClick={() => useStore.getState().setSettings(true, "global", "providers")}
                  >
                    <Settings className="size-3" aria-hidden="true" />
                    {t.openAiProviders}
                  </Button>
                )}
              </div>
              {!isManagedMode && (raw.error_detail || raw.error_code || raw.error_upstream_status !== undefined) ? (
                <details className="mt-1">
                  <summary className="cursor-pointer text-xs font-medium text-mutedfg hover:text-fg">{t.technicalDetails}</summary>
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
      {raw ? <SourcePills message={raw} /> : null}
      {assets.length > 0 ? <InlineAssetCards assets={assets} /> : null}
      {workspaceAvailable && blocks.length > 0 ? (
        <div className="mt-1 flex flex-wrap items-center gap-1.5">
          {blocks.map((b, i) => (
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
      {raw && text && !raw.pending ? (
        <MessageToolbar
          text={text}
          createdAt={raw.created_at ?? raw.finished_at}
          running={actions.running}
          onRegenerate={isLast ? () => actions.onRegenerate() : undefined}
        />
      ) : null}
    </div>
  );
});

function toThreadParts(m: UiMessage) {
  // Reasoning/tool calls render through ThinkingTimeline (raw message via
  // ActionsCtx), so the thread parts carry text only.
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

  return (
    <div
      className="relative flex items-end gap-1"
    >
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
                    className="ml-auto h-7 w-44 max-w-[50%] rounded-lg border border-border bg-surface2 px-2 text-xs text-fg placeholder:text-mutedfg outline-none focus-visible:border-ring"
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
                    void api.pluginAction(p.id, p.enabled ? "disable" : "enable").then(() => loadPlugins()).catch(() => undefined);
                  }}
                >
                  <PluginIcon id={p.id} name={p.name} displayName={p.display_name} iconUrl={p.icon_url} iconSvg={p.icon_svg} size={16} />
                  <span className="flex-1 truncate">{displayName}</span>
                  {p.enabled ? <Check className="size-4 text-ok" aria-hidden="true" /> : null}
                </button>
              );
            })}
          </div>
        ) : null}
      </div>
      <ComposerPrimitive.Input
        ref={inputRef}
        placeholder={t.placeholder}
        aria-label={t.placeholder}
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
        className="max-h-40 min-w-0 flex-1 resize-none bg-transparent px-1 py-2 text-[15px] text-fg placeholder:text-mutedfg outline-none"
      />
      {isStreaming ? (
        <ComposerPrimitive.Cancel asChild>
          <Button type="button" variant="secondary" size="icon" aria-label={t.stop} title={t.stop}>
            <Square className="size-4" />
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
  );
}

export function Chat() {
  const t = useT();
  const messages = useStore((s) => s.messages);
  const isStreaming = useStore((s) => s.isStreaming);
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
  const startDraftSession = useStore((s) => s.startDraftSession);
  const deleteSession = useStore((s) => s.deleteSession);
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
  const toast = useStore((s) => s.toast);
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
    return session ? displaySessionTitle(session, t.newChat) : null;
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

  const actions: Actions = {
    attachmentsByMessage,
    messageById,
    isLastAssistant: (id) => id === lastAssistantId,
    onRegenerate: () => void regenerate(),
    onEditSend: (text, attachments) => { void sendRef.current(text, { attachments }); },
    onShareChat: () => {
      const md = buildChatMarkdown(messages, activeSoul?.name ?? "Mono", t.chatShareYou);
      if (!md) return;
      const toClipboard = () => {
        if (typeof navigator === "undefined" || !navigator.clipboard) return;
        navigator.clipboard.writeText(md).then(
          () => toast("ok", t.chatCopied),
          () => toast("err", t.errorGeneric),
        );
      };
      if (typeof navigator !== "undefined" && typeof navigator.share === "function") {
        navigator.share({ text: md }).then(
          () => undefined,
          (e: unknown) => { if (!(e instanceof DOMException && e.name === "AbortError")) toClipboard(); },
        );
      } else {
        toClipboard();
      }
    },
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
    Boolean(loadingSessionPlace && loadingSessionPlace === activePlace) ||
    Boolean(initialLoading && messages.length === 0);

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
    if (composerEffort && supported.length > 0 && !supported.includes(composerEffort)) {
      const firstReal = supported.find((v) => v !== "off") ?? supported[0];
      setComposerEffort(supported.includes("medium") ? "medium" : (firstReal ?? "medium"));
    }
  }, [selectedModelEntry, composerEffort, setComposerEffort]);

  const hasFailedUpload = pendingAttachments.some((a) => Boolean(a.error));
  const attachmentsBlocked = pendingAttachments.some((a) => a.uploading || Boolean(a.error));

  const pendingApprovals = useMemo(
    () => approvals.filter((a) => a.status === "pending"),
    [approvals],
  );
  const bannerApproval = useMemo(() => {
    if (pendingApprovals.length === 0) return null;
    return (
      pendingApprovals.find((a) => {
        if (a.soul_id && activeSoulId && a.soul_id !== activeSoulId) return true;
        if (a.places?.length && activePlace && !a.places.includes(activePlace)) return true;
        return false;
      }) ?? null
    );
  }, [pendingApprovals, activeSoulId, activePlace]);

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
        <main className="flex min-w-0 flex-1 flex-col bg-canvas" aria-label={activeSoul?.name ?? "Mono"}>
          <div className="flex items-center gap-2 border-b border-border bg-canvas px-3 py-2.5">
            <Button variant="ghost" size="icon" className="min-h-11 min-w-11 sm:hidden" aria-label="Menu" onClick={() => setMobileSidebarOpen(true)}>
              <Menu className="size-5" />
            </Button>
            <BrandSymbol size={24} className={cn("sm:hidden", isStreaming && "animate-pulse")} />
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
                  {messages.length > 0 ? (
                    <button type="button" role="menuitem" className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-fg2 hover:bg-surface2 hover:text-fg" onClick={() => { setTitleMenuOpen(false); actions.onShareChat(); }}>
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
            <span className="ml-auto flex shrink-0 items-center gap-1.5 text-[11px] text-mutedfg" title={gatewayOnline ? t.gatewayOnline : t.gatewayOffline}>
              <span className={cn("size-1.5 rounded-full", gatewayOnline ? "bg-ok" : "bg-silver")} />
              <span className="hidden sm:inline">{gatewayOnline ? t.gatewayOnline : t.gatewayOffline}</span>
            </span>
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
          {bannerApproval ? (
            <div
              role="region"
              aria-label={t.pendingApprovalBanner}
              data-testid="global-approval-banner"
              className="flex shrink-0 flex-wrap items-center gap-2 border-b border-warn/35 bg-warn/10 px-3 py-2 text-xs text-fg"
            >
              <ShieldAlert className="size-4 shrink-0 text-warn" aria-hidden="true" />
              <span className="rounded-full border border-warn/30 bg-surface px-2 py-0.5 font-semibold text-fg">
                {bannerApproval.soul_name?.trim() || bannerApproval.soul_id?.trim() || "Mono"}
              </span>
              <span className="min-w-0 flex-1 truncate font-medium text-fg">
                {bannerApproval.human_prompt
                  || bannerApproval.summary
                  || t.approvalPermissionFallback
                    .replace("{bot}", bannerApproval.soul_name?.trim() || bannerApproval.soul_id?.trim() || "Mono")
                    .replace("{action}", bannerApproval.action ?? "action")}
              </span>
              <div className="flex shrink-0 items-center gap-1.5">
                <Button
                  type="button"
                  size="xs"
                  disabled={resolvingApprovalId === bannerApproval.id}
                  onClick={() => void handleBannerResolve(bannerApproval.id, "approved")}
                >
                  <Check className="size-3" aria-hidden="true" />
                  {t.approve}
                </Button>
                <Button
                  type="button"
                  size="xs"
                  variant="destructive"
                  disabled={resolvingApprovalId === bannerApproval.id}
                  onClick={() => void handleBannerResolve(bannerApproval.id, "denied")}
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
                      className="mt-5 text-2xl font-semibold tracking-tight text-fg"
                    >
                      {greeting}
                    </motion.h2>
                    <motion.p
                      initial={{ opacity: 0 }} animate={{ opacity: 1 }} transition={{ delay: 0.16 }}
                      className="mt-1.5 text-sm text-mutedfg"
                    >
                      {activeSoul ? `${activeSoul.name} · ` : ""}{t.emptySubtitle}
                    </motion.p>
                    <div className="mt-6 flex flex-wrap justify-center gap-2">
                      {[t.suggestionPlan, t.suggestionCode, t.suggestionTool].map((sug) => (
                        <button
                          key={sug}
                          type="button"
                          onClick={() => void sendMessage(sug)}
                          className="rounded-full border border-border bg-surface px-3 py-1.5 text-sm text-fg2 shadow-sm transition-transform duration-150 hover:-translate-y-0.5 hover:bg-surface2 hover:text-fg"
                        >
                          {sug}
                        </button>
                      ))}
                    </div>
                  </div>
                ) : (
                  <div className="mx-auto w-full max-w-3xl py-[21px]">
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
                    <div className="mb-2 flex flex-wrap gap-1.5" data-testid="pending-attachments">
                      {pendingAttachments.map((a, i) => (
                        <span
                          key={i}
                          className={cn(
                            "inline-flex items-center gap-1.5 rounded-full border py-0.5 pl-1 pr-2 text-xs text-fg2",
                            a.error ? "border-err/50 bg-err/10" : "border-border bg-surface",
                          )}
                        >
                          {a.handle && a.previewUrl ? (
                            <img src={a.previewUrl} alt="" className="size-6 rounded-full object-cover" />
                          ) : (
                            <FileText className="size-3.5 shrink-0" />
                          )}
                          {a.uploading ? <Loader2 className="size-3.5 shrink-0 animate-spin" aria-hidden="true" /> : null}
                          <span className="inline-flex min-w-0 flex-col">
                            <span className="max-w-40 truncate">{a.file.name}</span>
                            {a.error ? <span className="text-err">{a.error}</span> : null}
                          </span>
                          <span className="text-mutedfg">{formatBytes(a.file.size)}</span>
                          {a.error ? (
                            <button
                              type="button"
                              onClick={() => retryPending(i)}
                              className="inline-flex items-center gap-1 rounded-full border border-err/40 bg-surface px-1.5 py-0.5 text-[11px] font-medium text-fg hover:bg-surface2"
                            >
                              <RotateCcw className="size-3" aria-hidden="true" />
                              {t.retryUpload}
                            </button>
                          ) : null}
                          <button type="button" aria-label={`${t.removeAttachment}: ${a.file.name}`} onClick={() => removePending(i)} className="text-mutedfg hover:text-fg">
                            <X className="size-3" />
                          </button>
                        </span>
                      ))}
                    </div>
                  ) : null}
                  {hasFailedUpload ? (
                    <p className="mb-1.5 px-2 text-xs text-err" role="status">{t.uploadBlockedHint}</p>
                  ) : null}

                  <ComposerPrimitive.Root className="relative flex flex-col gap-1 rounded-[28px] border border-border bg-surface p-2 shadow-[0_2px_16px_rgba(17,17,17,0.06)] dark:shadow-none focus-within:border-borderstrong">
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
                    <div className="flex flex-wrap items-center gap-2 px-2 pb-0.5">
                      <div className="inline-flex items-center gap-1.5 text-[11px] text-mutedfg">
                        <span>{t.model}</span>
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
                          className="w-auto"
                          open={openPopover === "model"}
                          onOpenChange={(o) => setOpenPopover(o ? "model" : null)}
                        />
                      </div>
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
                      {isManagedMode ? (
                        <ConnectorsSelect
                          open={openPopover === "connectors"}
                          onOpenChange={(o) => setOpenPopover(o ? "connectors" : null)}
                        />
                      ) : null}
                      {pendingAttachments.length > 0 ? (
                        <span className="text-[11px] text-mutedfg">{t.attachNote}</span>
                      ) : null}
                    </div>
                  </ComposerPrimitive.Root>
                  {isStreaming ? (
                    <p className="mt-1.5 flex items-center gap-1 px-2 text-[11px] text-mutedfg" aria-live="polite">
                      <Check className="size-3 animate-pulse" /> {t.streaming}
                    </p>
                  ) : null}
                </div>
              </div>
            </ThreadPrimitive.Root>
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
        </main>
      </ActionsCtx.Provider>
    </AssistantRuntimeProvider>
  );
}

export { useT as useChatT };
