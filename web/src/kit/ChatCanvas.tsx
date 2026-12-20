import { AssistantRuntimeProvider, ComposerPrimitive, ThreadPrimitive, fromThreadMessageLike, useAui, useExternalStoreRuntime } from "@assistant-ui/react";
import { AnimatePresence, motion } from "motion/react";
import { ArrowDown, Check, FolderOpen, Loader2, Menu, MoreHorizontal, PanelRight, Plus, RotateCcw, Share2, ShieldAlert, Sparkles, Trash2, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { bucketForHour, greetingForDate } from "../lib/greetings";
import { cn, displaySessionTitle, effortOptionsForModel, extractDiagramTitle, formatBytes, isArtifactPresentation, isKnownEffort, mediaFilePath, nearestSupportedEffort } from "../lib/utils";
import { selectIsPlaceStreaming, useStore, workspaceSurfaceAvailable } from "../store";
import type { Artifact, AttachmentInfo, UiMessage } from "../api/types";
import { BrandSymbol } from "./Brand";
import { BotAvatar } from "./BotAvatar";
import { DeleteChatModal } from "./DeleteChatModal";
import { SchedulesButton } from "./SchedulesMenu";
import { toolStepLabel, useElapsedSeconds } from "./ThinkingTimeline";
import { activeTurnTasks, isVisibleSpeech, runningPartOf, toolCallOf, toolCallsOf } from "../lib/turnParts";
import { TurnTaskCard } from "./TurnActivity";
import { ModelSelect } from "./ProviderBrand";
import { Button } from "./ui/button";
import { Popover } from "./ui/popover";
import { Skeleton } from "./ui/skeleton";
import { ShareChatModal, type ShareRequest, type ShareResult } from "./ShareChatModal";
import { useT } from "./useT";
import { extractReferencedWorkspaceAssets } from "./workspaceAssets";
import { AttachmentTypeBadge } from "./AttachmentTypeBadge";
import { isHtmlMedia } from "./AssistantMedia";
import { ApprovalModeSelect, EffortSelect } from "./ComposerSelects";
import { ComposerInputArea, type ComposerPopoverKind } from "./ComposerInputArea";
import { friendlyUsageWindowMessage, friendlyManagedError } from "./managedErrors";
import { type Actions, ActionsCtx, MessageItem } from "./MessageItem";

export type { ShareRequest, ShareResult };
export { extractReferencedWorkspaceAssets, friendlyManagedError, friendlyUsageWindowMessage };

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

function toThreadParts(m: UiMessage) {
  if (m.parts) {
    const parts = m.parts.flatMap((part) => isVisibleSpeech(part) ? [{ type: "text", text: part.text }] : []);
    if (m.pending && m.preview_text) parts.push({ type: "text", text: m.preview_text });
    return parts;
  }
  // History rows without a turn (plain events) are text only.
  return [{ type: "text", text: m.text }];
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
  const streamingMessage = [...messages].reverse().find((m) => m.pending);
  const runningPart = runningPartOf(streamingMessage?.parts);
  const streamingStartedMs = streamingMessage?.started_at ? Date.parse(streamingMessage.started_at) : Number.NaN;
  const sinceMs = runningPart && runningPart.t0 > 0
    ? (Number.isFinite(streamingStartedMs) ? Math.max(streamingStartedMs, runningPart.t0) : runningPart.t0)
    : (Number.isFinite(streamingStartedMs) ? streamingStartedMs : undefined);
  const streamingStartedAt = sinceMs != null ? new Date(sinceMs).toISOString() : undefined;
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
  const models = useStore((s) => s.models);
  const updateSoul = useStore((s) => s.updateSoul);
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
  const isManagedMode = useStore((s) => s.deploymentMode) === "managed";

  const viewportRef = useRef<HTMLDivElement | null>(null);
  const [nearBottom, setNearBottom] = useState(true);
  const stickRef = useRef(true);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [dragMode, setDragMode] = useState<"artifact" | "files" | null>(null);
  const dragDepthRef = useRef(0);
  const viewportDragDepthRef = useRef(0);

  const activeSoul = souls.find((s) => s.id === activeSoulId) ?? null;
  const inheritedModel = activeSoul?.model || models.find((m) => m.current)?.alias;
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
          if (isHtmlMedia(item) && !isArtifactPresentation(item) && item.content && !mediaFilePath(item)) {
            const k = item.id || item.path || item.handle || item.id || item.blob_ref || `${j}-${item.filename || item.title || ""}`;
            keys.push(`${m.id}:media:${k}`);
          }
        }
      }
      if (keys.length < 4 && !m.pending) {
        const refs = extractReferencedWorkspaceAssets(m.text, toolCallsOf(m.parts ?? []), m.attachments, m.media);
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

  // Retired aliases are never offered; a soul still pinned to one shows it as its current value.
  const modelOptions = useMemo(
    () => models.filter((m) => !m.retired).map((m) => ({ id: m.alias, name: m.display_name })),
    [models],
  );

  // Managed mode: never surface a stale/unentitled alias; fall back to the current (or first) entitled one.
  const managedFallbackModel = useMemo(() => {
    if (!isManagedMode || modelOptions.length === 0) return "";
    return models.find((m) => m.current && !m.retired)?.alias ?? modelOptions[0].id;
  }, [isManagedMode, modelOptions, models]);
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

  // The picker pins the alias on the active soul, so the choice survives a reload.
  const handleSelectComposerModel = useCallback(
    (alias: string) => {
      setComposerModel(alias);
      if (alias && activeSoulId && alias !== activeSoul?.model) void updateSoul(activeSoulId, { model: alias });
    },
    [setComposerModel, activeSoulId, activeSoul?.model, updateSoul],
  );

  const selectedModelId = effectiveComposerModel || effectiveInheritedModel;
  const selectedModelEntry = models.find((m) => m.alias === selectedModelId);
  const effortValues = useMemo(
    () => effortOptionsForModel(selectedModelEntry, composerEffort),
    [selectedModelEntry, composerEffort],
  );
  useEffect(() => {
    if (!selectedModelEntry || selectedModelEntry.supports_reasoning === false) return;
    const supported = effortOptionsForModel(selectedModelEntry, "");
    if (supported.length === 0) return;
    if (selectedModelEntry.efforts && selectedModelEntry.efforts.length > 0) {
      const nearest = nearestSupportedEffort(composerEffort, supported);
      if (nearest && nearest !== composerEffort) {
        syncComposerEffort(nearest);
      }
      return;
    }
    if (selectedModelEntry.supports_reasoning !== true) return;
    // Preserve a hydrated ladder value (e.g. Max) when the model has no explicit effort list.
    if (composerEffort && isKnownEffort(composerEffort)) return;
    if (composerEffort && !supported.includes(composerEffort)) {
      syncComposerEffort(nearestSupportedEffort(composerEffort, supported));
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

  const streamingToolLabel = runningPart?.kind === "tool" ? toolStepLabel(toolCallOf(runningPart), plugins, resolvedLocale) : undefined;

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
              <Popover
                open={titleMenuOpen}
                onOpenChange={setTitleMenuOpen}
                side="bottom"
                align="start"
                sideOffset={4}
                className="z-30 w-48 rounded-xl border border-border bg-surface p-1 shadow-xl"
                trigger={
                  <Button variant="ghost" size="icon-sm" aria-haspopup="menu" aria-label={t.moreActions} title={t.moreActions}>
                    <MoreHorizontal className="size-4" />
                  </Button>
                }
              >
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
              </Popover>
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
              <Popover
                open={panelMenuOpen}
                onOpenChange={setPanelMenuOpen}
                side="bottom"
                align="end"
                sideOffset={6}
                aria-label={t.rightPanels}
                data-testid="panel-picker-menu"
                className="z-30 min-w-52 rounded-xl border border-border bg-surface p-1.5 shadow-lg"
                trigger={
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    className="btn-press shrink-0"
                    aria-label={t.togglePanel}
                    title={t.togglePanel}
                    aria-haspopup="menu"
                    aria-pressed={artifactOpen}
                    data-testid="panel-picker-button"
                  >
                    <PanelRight className="size-4" />
                  </Button>
                }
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
              </Popover>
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
                      models={modelOptions}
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
                      {streamingToolLabel ?? t.thinkingLabel} · {streamingElapsedSec ?? 0}s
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

