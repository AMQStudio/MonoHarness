import {
  Camera, Check, ChevronDown, FolderOpen, GitBranch, History, Loader2, LogOut, Moon, MoreHorizontal,
  Pencil, Pin, Plus, Puzzle, Search, Settings as SettingsIcon, Settings2, Share2, ShieldAlert, Sparkles, Sun, Trash2, X,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState, type FormEvent, type MouseEvent as ReactMouseEvent, type PointerEvent as ReactPointerEvent } from "react";
import { createPortal } from "react-dom";
import { DICTS } from "../i18n";
import { useStore, workspaceSurfaceAvailable } from "../store";
import type { Soul } from "../api/types";
import { cn, displaySessionTitle, effortOptionsForModel, focusRing, modHintCombo, modShiftHintCombo, sortSessionsRecentFirst } from "../lib/utils";
import { BrandLockup, BrandSymbol } from "./Brand";
import { BotAvatar, resizeAvatar } from "./BotAvatar";
import { DeleteChatModal } from "./DeleteChatModal";
import { useMonoApi } from "./MonoClientProvider";
import { SchedulesButton } from "./SchedulesMenu";
import { GOLDEN } from "./tokens";
import { Modal } from "./Modal";
import { TimezonePicker } from "./TimezonePicker";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { Popover } from "./ui/popover";
import { Textarea } from "./ui/textarea";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

export function NewBotModal({
  open, onClose, editing,
}: {
  open: boolean;
  onClose: () => void;
  editing?: Soul | null;
}) {
  const t = useT();
  const api = useMonoApi();
  const createSoul = useStore((s) => s.createSoul);
  const updateSoul = useStore((s) => s.updateSoul);
  const toast = useStore((s) => s.toast);
  const providers = useStore((s) => s.providers);
  const setSettings = useStore((s) => s.setSettings);
  const [name, setName] = useState("");
  const [bio, setBio] = useState("");
  const [instructions, setInstructions] = useState("");
  const [model, setModel] = useState("");
  const [effort, setEffort] = useState("");
  const [timezone, setTimezone] = useState("");
  const [avatarUrl, setAvatarUrl] = useState<string | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const fileRef = useRef<HTMLInputElement | null>(null);

  // Seed form when opened for editing (keyed by open+editing id via effect-free render sync).
  const seedKey = `${open ? "1" : "0"}:${editing?.id ?? "new"}`;
  const [lastSeed, setLastSeed] = useState(seedKey);
  if (seedKey !== lastSeed) {
    setLastSeed(seedKey);
    setName(editing?.name ?? "");
    setBio(editing?.bio ?? "");
    setInstructions(editing?.instructions ?? "");
    setModel(editing?.model ?? "");
    setEffort(editing?.effort ?? "");
    setTimezone(editing?.timezone ?? "");
    setAvatarUrl(editing?.avatar_url);
  }

  const modelEntries = useMemo(() => {
    const seen = new Set<string>();
    const out: { id: string; supports_reasoning?: boolean; supported_efforts?: string[] }[] = [];
    for (const p of providers) for (const m of p.models ?? []) {
      if (!seen.has(m.id)) { seen.add(m.id); out.push(m); }
    }
    return out;
  }, [providers]);
  const modelOptions = useMemo(() => modelEntries.map((m) => m.id), [modelEntries]);
  const selectedModelMeta = useMemo(() => modelEntries.find((m) => m.id === model), [modelEntries, model]);
  const effortOptions = useMemo(() => effortOptionsForModel(selectedModelMeta, effort), [selectedModelMeta, effort]);

  async function onPhoto(file: File | undefined) {
    if (!file) return;
    try {
      const dataUri = await resizeAvatar(file);
      setAvatarUrl(dataUri);
      try {
        const att = await api.uploadAttachment(file);
        if (att.handle) setAvatarUrl(api.attachmentUrl(att.handle));
      } catch { /* data URI fallback stays */ }
    } catch { /* keep current photo */ }
  }

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!name.trim() || busy) return;
    setBusy(true);
    try {
      const body = {
        name: name.trim(), bio: bio.trim() || undefined, instructions,
        avatar_url: avatarUrl, model: model || undefined,
        effort: effort || undefined, timezone: timezone || undefined,
      };
      if (editing) {
        await updateSoul(editing.id, body);
        toast("ok", t.saved);
      } else {
        const soul = await createSoul(body);
        if (soul) toast("ok", t.created);
      }
      onClose();
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal open={open} onClose={onClose} title={editing ? t.editBotTitle : t.createBotTitle}>
      <form onSubmit={(e) => void submit(e)} className="space-y-4 px-5 py-5">
        <div className="flex items-center gap-4">
          <BotAvatar soul={{ name: name || editing?.name || "?", avatar_url: avatarUrl, is_default: editing?.is_default ?? false }} size={64} />
          <div className="space-y-1.5">

            <div className="flex gap-2">
              <Button type="button" size="sm" variant="outline" onClick={() => fileRef.current?.click()}>
                <Camera className="size-3.5" aria-hidden="true" /> {avatarUrl ? t.changePhoto : t.profilePhoto}
              </Button>
              {avatarUrl ? (
                <Button type="button" size="sm" variant="ghost" onClick={() => setAvatarUrl(undefined)}>{t.removePhoto}</Button>
              ) : null}
            </div>

          </div>
          <input
            ref={fileRef}
            type="file"
            accept="image/*"
            className="hidden"
            aria-label={t.profilePhoto}
            data-testid="bot-avatar-input"
            onChange={(e) => { void onPhoto(e.target.files?.[0]); e.target.value = ""; }}
          />
        </div>
        <button
          type="button"
          aria-label={t.profilePhoto}
          onClick={() => fileRef.current?.click()}
          className="w-full rounded-xl border border-dashed border-borderstrong px-3 py-2.5 text-center text-[13px] text-mutedfg transition-colors hover:border-ring hover:text-fg focus-visible:outline-2 focus-visible:outline-ring"
          onDragOver={(e) => e.preventDefault()}
          onDrop={(e) => { e.preventDefault(); void onPhoto(e.dataTransfer.files?.[0]); }}
        >
          {t.dropPhoto}
        </button>
        <label className="block space-y-1.5">
          <span className="text-sm font-medium">{t.botName}</span>
          <Input value={name} onChange={(e) => setName(e.target.value)} required autoFocus placeholder="Sushi" data-testid="bot-name" />
        </label>
        <label className="block space-y-1.5">
          <span className="text-sm font-medium">{t.bio}</span>
          <Input value={bio} onChange={(e) => setBio(e.target.value)} placeholder={t.bioPlaceholder} data-testid="bot-bio" />
          <span className="block text-xs text-mutedfg">{t.bioHint}</span>
        </label>
        <label className="block space-y-1.5">
          <span className="text-sm font-medium">{t.botInstructions}</span>
          <Textarea value={instructions} onChange={(e) => setInstructions(e.target.value)} rows={4} placeholder={t.botInstructionsHint} />
        </label>
        <div className="grid gap-3 sm:grid-cols-2">
          <label className="block space-y-1.5">
            <span className="text-sm font-medium">{t.modelOverride}</span>
            <select
              value={model}
              onChange={(e) => setModel(e.target.value)}
              className="h-8 w-full rounded-lg border border-border bg-surface px-2 text-sm outline-none focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring"
              aria-label={t.modelOverride}
              data-testid="bot-model"
            >
              <option value="">{t.auto}</option>
              {model && !modelOptions.includes(model) ? <option value={model}>{model}</option> : null}
              {modelOptions.map((m) => <option key={m} value={m}>{m}</option>)}
            </select>
          </label>
          <label className="block space-y-1.5">
            <span className="text-sm font-medium">{t.effortOverride}</span>
            <select value={effort} onChange={(e) => setEffort(e.target.value)} className="h-8 w-full rounded-lg border border-border bg-surface px-2 text-sm outline-none focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring">
              <option value="">{t.auto}</option>
              {effortOptions.map((opt) => (
                <option key={opt} value={opt}>
                  {({ off: t.effortOff, minimal: t.effortMinimal, low: t.effortLow, medium: t.effortMedium, high: t.effortHigh, xhigh: t.effortXHigh, max: t.effortMax } as Record<string, string>)[opt] ?? opt}
                </option>
              ))}
            </select>
          </label>
        </div>
        <div className="space-y-1.5">
          <span className="block text-sm font-medium">{t.timezone}</span>
          <TimezonePicker value={timezone} onChange={setTimezone} ariaLabel={t.timezone} />
        </div>
        {editing ? (
          <button
            type="button"
            className="text-sm font-medium text-accent underline-offset-4 hover:underline"
            onClick={() => { onClose(); setSettings(true, editing.id, "valve"); }}
          >
            {t.advancedSettings} →
          </button>
        ) : null}
        <div className="flex justify-end gap-2 pt-1">
          <Button type="button" variant="outline" onClick={onClose}>{t.cancel}</Button>
          <Button type="submit" disabled={busy || !name.trim()}>{editing ? t.save : t.create}</Button>
        </div>
      </form>
    </Modal>
  );
}

export function EditBotModal({
  open, onClose, editing,
}: {
  open: boolean;
  onClose: () => void;
  editing?: Soul | null;
}) {
  return <NewBotModal open={open} onClose={onClose} editing={editing} />;
}

/**
 * Session accordion with CSS grid-rows transition (no JS animation loop):
 * mounts on open (after a frame, so the enter transition runs), animates
 * closed over 300ms, then unmounts. Deterministic in browsers and jsdom.
 */
function SoulSessionList({ open, children }: { open: boolean; children: React.ReactNode }) {
  const [mounted, setMounted] = useState(open);
  const [shown, setShown] = useState(open);
  useEffect(() => {
    if (open) {
      setMounted(true);
      const t = setTimeout(() => setShown(true), 20);
      return () => clearTimeout(t);
    }
    setShown(false);
    const t = setTimeout(() => setMounted(false), 210);
    return () => clearTimeout(t);
  }, [open]);
  if (!mounted) return null;
  return (
    <div
      aria-hidden={!open}
      className={cn(
        "grid transition-[grid-template-rows,opacity] duration-200 ease-out motion-reduce:transition-none",
        shown && open ? "grid-rows-[1fr] opacity-100" : "grid-rows-[0fr] opacity-0",
      )}
    >
      <div className="min-h-0 overflow-hidden">{children}</div>
    </div>
  );
}

type PortalMenuTarget =
  | { kind: "bot"; soul: Soul }
  | { kind: "session"; soul: Soul; sessionPlace: string; sessionTitle: string };

type PortalMenuState = PortalMenuTarget & { x: number; y: number };

const MENU_W = 176;
const MENU_H = 140;

export function clampMenuCoords(rawX: number, rawY: number, menuW = MENU_W, menuH = MENU_H): { x: number; y: number } {
  const vw = typeof window !== "undefined" ? window.innerWidth : 1024;
  const vh = typeof window !== "undefined" ? window.innerHeight : 768;
  return {
    x: Math.max(8, Math.min(rawX, vw - menuW - 8)),
    y: Math.max(8, Math.min(rawY, vh - menuH - 8)),
  };
}

function useIsMobileViewport(): boolean {
  const [isMobile, setIsMobile] = useState(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return false;
    return window.matchMedia("(max-width: 639px)").matches;
  });
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const mq = window.matchMedia("(max-width: 639px)");
    setIsMobile(mq.matches);
    const onChange = (e: MediaQueryListEvent) => setIsMobile(e.matches);
    if (typeof mq.addEventListener === "function") {
      mq.addEventListener("change", onChange);
      return () => mq.removeEventListener("change", onChange);
    }
    mq.addListener?.(onChange);
    return () => mq.removeListener?.(onChange);
  }, []);
  return isMobile;
}

export function Sidebar({
  headerActionsSlot,
  footerSlot,
  canShare = false,
  brandVariant = "harness",
}: {
  headerActionsSlot?: React.ReactNode;
  footerSlot?: React.ReactNode;
  canShare?: boolean;
  brandVariant?: "harness" | "mono";
} = {}) {
  const t = useT();
  const isMobile = useIsMobileViewport();
  const collapsed = useStore((s) => s.sidebarCollapsed);
  const effectiveCollapsed = isMobile ? false : collapsed;
  const isManagedMode = useStore((s) => s.deploymentMode) === "managed";
  const mobileOpen = useStore((s) => s.mobileSidebarOpen);
  const setMobileOpen = useStore((s) => s.setMobileSidebarOpen);
  const toggleSidebar = useStore((s) => s.toggleSidebar);
  const sidebarWidth = useStore((s) => s.sidebarWidth);
  const setSidebarWidth = useStore((s) => s.setSidebarWidth);
  const [sidebarDragging, setSidebarDragging] = useState(false);
  const sidebarDragRef = useRef<{ startX: number; startW: number } | null>(null);
  function onSidebarDragStart(e: ReactPointerEvent) {
    sidebarDragRef.current = { startX: e.clientX, startW: sidebarWidth };
    e.currentTarget.setPointerCapture?.(e.pointerId);
    setSidebarDragging(true);
  }
  function onSidebarDragMove(e: ReactPointerEvent) {
    if (!sidebarDragRef.current) return;
    setSidebarWidth(sidebarDragRef.current.startW + (e.clientX - sidebarDragRef.current.startX));
  }
  function onSidebarDragEnd() {
    sidebarDragRef.current = null;
    setSidebarDragging(false);
  }
  const souls = useStore((s) => s.souls);
  const initialLoading = useStore((s) => s.initialLoading);
  const sessionsBySoul = useStore((s) => s.sessionsBySoul);
  const activeSoulId = useStore((s) => s.activeSoulId);
  const activePlace = useStore((s) => s.activePlace);
  const processingPlaces = useStore((s) => s.processingPlaces);
  const unreadPlaces = useStore((s) => s.unreadPlaces);
  const promiseAlertsByPlace = useStore((s) => s.promiseAlertsByPlace);
  const jobs = useStore((s) => s.jobs);
  const selectSession = useStore((s) => s.selectSession);
  const startDraftSession = useStore((s) => s.startDraftSession);
  const renameSession = useStore((s) => s.renameSession);
  const forkSession = useStore((s) => s.forkSession);
  const setShareTarget = useStore((s) => s.setShareTarget);
  const pinnedPlaces = useStore((s) => s.pinnedPlaces);
  const togglePinSession = useStore((s) => s.togglePinSession);
  const deleteSession = useStore((s) => s.deleteSession);
  const deleteSoul = useStore((s) => s.deleteSoul);
  const setNewBotOpen = useStore((s) => s.setNewBotOpen);
  const newBotOpen = useStore((s) => s.newBotOpen);
  const setSettings = useStore((s) => s.setSettings);
  const setPluginsDirectoryOpen = useStore((s) => s.setPluginsDirectoryOpen);
  const setDrawer = useStore((s) => s.setDrawer);
  const approvals = useStore((s) => s.approvals);
  const setQuickSearchOpen = useStore((s) => s.setQuickSearchOpen);
  const theme = useStore((s) => s.theme);
  const setTheme = useStore((s) => s.setTheme);
  const localeSetting = useStore((s) => s.localeSetting);
  const setLocale = useStore((s) => s.setLocale);
  const status = useStore((s) => s.status);
  const setArtifactOpen = useStore((s) => s.setArtifactOpen);
  const contributions = useStore((s) => s.contributions);
  const plugins = useStore((s) => s.plugins);
  const workspaceArtifactsEnabled = useStore((s) => s.workspaceArtifactsEnabled);
  // Artifacts are a workspace-plugin surface, not core chrome: the entry
  // point shows only when the workspace plugin provides it.
  const workspaceAvailable = workspaceSurfaceAvailable(plugins, contributions, workspaceArtifactsEnabled);
  const setActivePluginPanel = useStore((s) => s.setActivePluginPanel);
  const authUsername = useStore((s) => s.auth?.username);
  const logout = useStore((s) => s.logout);
  const setSetupWizardOpen = useStore((s) => s.setSetupWizardOpen);
  const [portalMenu, setPortalMenu] = useState<PortalMenuState | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const [ownerOpen, setOwnerOpen] = useState(false);

  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [editingSoul, setEditingSoul] = useState<Soul | null>(null);
  const [renamingKey, setRenamingKey] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const [deleteTarget, setDeleteTarget] = useState<{ place: string; soulId: string; title: string } | null>(null);
  const [confirmDeleteSoul, setConfirmDeleteSoul] = useState<string | null>(null);

  const menuKey = portalMenu
    ? (portalMenu.kind === "bot" ? `bot:${portalMenu.soul.id}` : `session:${portalMenu.sessionPlace}`)
    : null;

  function closePortalMenu() {
    setPortalMenu(null);
    setConfirmDeleteSoul(null);
  }

  function openButtonMenu(e: ReactMouseEvent<HTMLButtonElement>, target: PortalMenuTarget) {
    const nextKey = target.kind === "bot" ? `bot:${target.soul.id}` : `session:${target.sessionPlace}`;
    if (menuKey === nextKey) {
      closePortalMenu();
      return;
    }
    const rect = e.currentTarget.getBoundingClientRect();
    const vh = typeof window !== "undefined" ? window.innerHeight : 768;
    const rawX = rect.right >= MENU_W + 8 ? rect.right - MENU_W : rect.left;
    const rawY = rect.bottom + 4 + MENU_H > vh - 8 ? rect.top - MENU_H - 4 : rect.bottom + 4;
    const pos = clampMenuCoords(rawX, rawY);
    setConfirmDeleteSoul(null);
    setPortalMenu({ ...target, ...pos });
  }

  function openContextMenu(e: ReactMouseEvent, target: PortalMenuTarget) {
    e.preventDefault();
    e.stopPropagation();
    const pos = clampMenuCoords(e.clientX, e.clientY);
    setConfirmDeleteSoul(null);
    setPortalMenu({ ...target, ...pos });
  }

  useEffect(() => {
    if (!portalMenu) return;
    const onPointerDown = (e: MouseEvent) => {
      const node = e.target as Node | null;
      if (menuRef.current && node && menuRef.current.contains(node)) return;
      if (node instanceof Element && node.closest("[data-sidebar-menu-trigger]")) return;
      closePortalMenu();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") closePortalMenu();
    };
    const onResize = () => closePortalMenu();
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKey);
    window.addEventListener("resize", onResize);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("resize", onResize);
    };
  }, [portalMenu]);

  // Re-clamp with the measured menu size once rendered (confirm-delete grows
  // taller than the estimate); converges because an in-bounds rect is a no-op.
  useEffect(() => {
    if (!portalMenu || !menuRef.current) return;
    const rect = menuRef.current.getBoundingClientRect();
    const pos = clampMenuCoords(portalMenu.x, portalMenu.y, rect.width || 224, rect.height || 160);
    if (pos.x !== portalMenu.x || pos.y !== portalMenu.y) {
      setPortalMenu((prev) => (prev ? { ...prev, ...pos } : prev));
    }
  }, [portalMenu]);

  const orderedSouls = useMemo(
    () => [...souls].sort((a, b) => Number(b.is_default) - Number(a.is_default)),
    [souls],
  );
  const pendingApprovals = approvals.filter((a) => a.status === "pending").length || status?.pending_approvals || 0;

  function toggleExpanded(id: string) {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id); else next.add(id);
      return next;
    });
  }
  const isExpanded = (id: string) => expanded.has(id);

  // All souls start expanded (including newly created Concierge souls); toggling affects only the clicked soul.
  const seenSoulsRef = useRef<Set<string>>(new Set());
  useEffect(() => {
    const newlyAdded = souls.filter((s) => !seenSoulsRef.current.has(s.id));
    if (newlyAdded.length === 0) return;
    for (const s of newlyAdded) seenSoulsRef.current.add(s.id);
    setExpanded((prev) => {
      const next = new Set(prev);
      for (const s of newlyAdded) next.add(s.id);
      return next;
    });
  }, [souls]);


  return (
    <>
      {mobileOpen ? (
        <button type="button" aria-label={t.close} onClick={() => setMobileOpen(false)} className="fixed inset-0 z-30 bg-carbon/40 sm:hidden" />
      ) : null}
    <aside
      data-testid="sidebar"
      aria-hidden={isMobile && !mobileOpen ? true : undefined}
      style={{ width: isMobile ? "min(85vw, 300px)" : (effectiveCollapsed ? GOLDEN.sidebarCollapsedPx : sidebarWidth) }}
      className={cn(
        "fixed inset-y-0 left-0 z-40 flex h-full shrink-0 flex-col overflow-hidden border-r border-border bg-sidebar text-fg sm:relative sm:z-20 sm:translate-x-0",
        sidebarDragging ? "transition-none" : "transition-[width,transform] duration-300 ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none",
        !mobileOpen && "-translate-x-full pointer-events-none invisible sm:visible sm:pointer-events-auto sm:translate-x-0",
      )}
    >
      {!effectiveCollapsed ? (
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label={t.resizeSidebar}
          aria-valuemin={220}
          aria-valuemax={420}
          aria-valuenow={sidebarWidth}
          tabIndex={0}
          onPointerDown={onSidebarDragStart}
          onPointerMove={onSidebarDragMove}
          onPointerUp={onSidebarDragEnd}
          onPointerCancel={onSidebarDragEnd}
          onDoubleClick={() => setSidebarWidth(GOLDEN.sidebarWidthPx)}
          onKeyDown={(e) => {
            if (e.key === "ArrowLeft") setSidebarWidth(sidebarWidth - 16);
            else if (e.key === "ArrowRight") setSidebarWidth(sidebarWidth + 16);
          }}
          className={cn("absolute inset-y-0 right-0 z-10 hidden w-2 cursor-col-resize touch-none sm:block hover:bg-silver/40", focusRing)}
        />
      ) : null}
      <div className={cn("flex items-center gap-2 px-[13px] pt-[21px] pb-[13px]", effectiveCollapsed && "flex-col px-2")}>
        {effectiveCollapsed ? (
          <BrandSymbol size={28} />
        ) : (
          <BrandLockup variant={brandVariant} width={120} className="min-w-[96px]" />
        )}
        <div className={cn("ml-auto flex items-center gap-1", effectiveCollapsed && "ml-0 flex-col")}>
          <Button variant="ghost" size="icon-sm" className="hidden sm:inline-flex" onClick={toggleSidebar} aria-label={effectiveCollapsed ? t.expandSidebar : t.collapseSidebar} aria-expanded={!effectiveCollapsed}>
            {effectiveCollapsed ? <ChevronDoubleRight /> : <ChevronDoubleLeft />}
          </Button>
          <Button variant="ghost" size="icon-sm" className="sm:hidden" onClick={() => setMobileOpen(false)} aria-label={t.close}>
            <X className="size-4" />
          </Button>
          {!effectiveCollapsed ? headerActionsSlot : null}
        </div>
      </div>

      {!effectiveCollapsed ? (
        <nav className="thin-scroll min-h-0 flex-1 overflow-y-auto px-[13px] pb-[13px]" aria-label={t.searchHint}>
          <div className="space-y-0.5 pb-[13px]" aria-label={t.settings}>
            <FooterButton label={t.searchShort} hint={modHintCombo()} onClick={() => setQuickSearchOpen(true)}>
              <Search className="size-4" />
            </FooterButton>
            {workspaceAvailable ? (
              <FooterButton label={t.workspaceArtifacts} onClick={() => setArtifactOpen(true)}>
                <FolderOpen className="size-4" />
              </FooterButton>
            ) : null}
            <FooterButton label={isManagedMode ? t.connectors : t.plugins} onClick={() => setPluginsDirectoryOpen(true)}>
              <Puzzle className="size-4" />
            </FooterButton>
            {(contributions?.sidebar_views ?? []).map((c) => (
              <FooterButton key={c.id} label={c.title} onClick={() => setActivePluginPanel(c)}>
                <Puzzle className="size-4" />
              </FooterButton>
            ))}
            <FooterButton label={t.approvals} badge={pendingApprovals} onClick={() => setDrawer("approvals")}>
              <ShieldAlert className="size-4" />
            </FooterButton>
            <FooterButton label={t.delegations} onClick={() => setDrawer("delegations")}>
              <History className="size-4" />
            </FooterButton>
          </div>
          {initialLoading && orderedSouls.length === 0 ? (
            <div className="space-y-2 py-2" data-testid="sidebar-skeleton" aria-label={t.loadingChats}>
              {[0, 1, 2, 3, 4].map((idx) => (
                <div key={idx} className="mono-skeleton h-8 rounded-lg" />
              ))}
            </div>
          ) : null}
          {(() => {
            const renderSessionRow = (session: (typeof sessionsBySoul)[string][number], soul: Soul) => {
              const isActive = activePlace === session.place;
              const isProcessing = Boolean(processingPlaces[session.place]);
              const hasPromiseAlert = Boolean(promiseAlertsByPlace[session.place] || session.has_promise_alert);
              const activeScheduleCount =
                session.active_schedule_count ??
                jobs.filter((j) => j.place === session.place && j.status !== "completed" && j.status !== "cancelled").length;
              const unreadCount = unreadPlaces[session.place] ?? (session.unread_count ?? 0);
              const sessionTitle = displaySessionTitle(session, t.untitledChat);
              if (renamingKey === `${soul.id}:${session.place}`) {
                return (
                  <form
                    key={`${soul.id}:${session.place}`}
                    className="flex items-center gap-1"
                    onSubmit={(e) => { e.preventDefault(); if (renameDraft.trim()) void renameSession(session.place, renameDraft.trim(), soul.id); setRenamingKey(null); }}
                  >
                    <Input autoFocus value={renameDraft} onChange={(e) => setRenameDraft(e.target.value)} className="h-6 text-xs" aria-label={t.renameSession} />
                    <Button type="submit" size="icon-sm" variant="ghost" aria-label={t.save}><Check className="size-3.5" /></Button>
                    <Button type="button" size="icon-sm" variant="ghost" aria-label={t.cancel} onClick={() => setRenamingKey(null)}><X className="size-3.5" /></Button>
                  </form>
                );
              }
              return (
                <div
                  key={session.place}
                  data-testid={`session-row-${session.place}`}
                  onContextMenu={(e) => openContextMenu(e, { kind: "session", soul, sessionPlace: session.place, sessionTitle })}
                  className={cn("group/session flex items-center gap-0.5 rounded-md hover:bg-surface2", isActive && "bg-surface shadow-sm dark:bg-surface2")}
                >
                  <button
                    type="button"
                    onClick={() => { void selectSession(session.place, soul.id); setMobileOpen(false); }}
                    aria-current={isActive ? "true" : undefined}
                    className="flex min-w-0 flex-1 items-center gap-1.5 px-2 py-2.5 text-left text-sm text-fg2 hover:text-fg"
                  >
                    {isProcessing ? (
                      <Loader2 className="size-3.5 shrink-0 animate-spin text-mutedfg" aria-label={t.chatProcessing} />
                    ) : !hasPromiseAlert && unreadCount > 0 ? (
                      <span data-testid="session-unread-dot" className="size-2 shrink-0 rounded-full bg-terra ring-2 ring-surface" title={t.unreadReply} aria-label={t.unreadReply} />
                    ) : null}
                    <span className="min-w-0 flex-1 truncate">{sessionTitle}</span>
                  </button>
                  {(session.pinned || (pinnedPlaces[soul.id] ?? []).includes(session.place)) ? (
                    <Pin data-testid="session-pin-badge" className="size-3 shrink-0 text-mutedfg" aria-hidden="true" />
                  ) : null}
                  {hasPromiseAlert ? (
                    <SchedulesButton
                      place={session.place}
                      soulId={soul.id}
                      variant="bell-solid"
                      hasAlert
                      scheduleCount={activeScheduleCount}
                      align="left"
                    />
                  ) : activeScheduleCount > 0 ? (
                    <SchedulesButton
                      place={session.place}
                      soulId={soul.id}
                      variant="bell-outline"
                      scheduleCount={activeScheduleCount}
                      align="left"
                    />
                  ) : null}
                  <div className="relative shrink-0">
                    <Button
                      variant="ghost"
                      size="icon-sm"
                      data-sidebar-menu-trigger="true"
                      className="size-6 opacity-0 transition-opacity group-hover/session:opacity-100 group-focus-within/session:opacity-100"
                      aria-haspopup="menu"
                      aria-expanded={menuKey === `session:${session.place}`}
                      aria-label={`${t.moreActions}: ${sessionTitle}`}
                      onClick={(e) => openButtonMenu(e, { kind: "session", soul, sessionPlace: session.place, sessionTitle })}
                    >
                      <MoreHorizontal className="size-3.5" />
                    </Button>
                  </div>
                </div>
              );
            };

            return (
              <>
                {orderedSouls.map((soul) => {
                  const pinnedSet = new Set(pinnedPlaces[soul.id] ?? []);
                  const tierFor = (sess: (typeof sessionsBySoul)[string][number]): number => {
                    if (promiseAlertsByPlace[sess.place] || sess.has_promise_alert) return 0;
                    const schedCount =
                      sess.active_schedule_count ??
                      jobs.filter((j) => j.place === sess.place && j.status !== "completed" && j.status !== "cancelled").length;
                    if (schedCount > 0) return 1;
                    if (sess.pinned || pinnedSet.has(sess.place)) return 2;
                    return 3;
                  };
                  const recentSorted = sortSessionsRecentFirst(sessionsBySoul[soul.id] ?? []);
                  const sessions = [...recentSorted].sort((a, b) => tierFor(a) - tierFor(b));
                  const open = isExpanded(soul.id);
                  const active = activeSoulId === soul.id;
                  return (
                    <div key={soul.id} className="mb-[13px]">
                      <div
                        onContextMenu={(e) => openContextMenu(e, { kind: "bot", soul })}
                        className={cn(
                          "group/bot flex items-center gap-1 rounded-lg px-2 py-1.5 hover:bg-surface2",
                        )}
                      >
                        <button
                          type="button"
                          onClick={() => {
                            startDraftSession(soul.id);
                            setExpanded((prev) => (prev.has(soul.id) ? prev : new Set(prev).add(soul.id)));
                            setMobileOpen(false);
                          }}
                          className="flex min-w-0 flex-1 items-center gap-2.5 rounded-md text-left"
                        >
                          <BotAvatar soul={soul} size={32} />
                          <span className={cn("min-w-0 truncate text-sm", active ? "font-semibold text-fg" : "font-medium text-fg2")}>{soul.name}</span>
                          {soul.is_default ? (
                            <span className="shrink-0 rounded-full border border-border px-1.5 py-px text-[11px] text-fg2">{t.soulDefaultBadge}</span>
                          ) : null}
                        </button>
                        <Button variant="ghost" size="icon-sm" className="shrink-0" onClick={() => toggleExpanded(soul.id)} aria-expanded={open} aria-label={`${t.toggleSessions}: ${soul.name}`} title={t.toggleSessions}>
                          <ChevronDown className={cn("size-4 text-mutedfg transition-transform", !open && "-rotate-90")} />
                        </Button>
                        <div className="relative shrink-0">
                          <Button
                            variant="ghost"
                            size="icon-sm"
                            data-sidebar-menu-trigger="true"
                            className="transition-opacity sm:opacity-0 sm:group-hover/bot:opacity-100 sm:group-focus-within/bot:opacity-100"
                            aria-haspopup="menu"
                            aria-expanded={menuKey === `bot:${soul.id}`}
                            aria-label={`${t.moreActions}: ${soul.name}`}
                            title={t.moreActions}
                            onClick={(e) => openButtonMenu(e, { kind: "bot", soul })}
                          >
                            <MoreHorizontal className="size-4" />
                          </Button>
                        </div>
                      </div>

                      <SoulSessionList open={open}>
                            <div className="ml-[23px] border-l border-border pl-[26px] py-1 space-y-0.5">
                              {/* The single New chat action, above the list (U13). */}
                              <button
                                type="button"
                                onClick={() => { startDraftSession(soul.id); setMobileOpen(false); }}
                                aria-label={`${t.newChatForBot}: ${soul.name}`}
                                title={`${t.newChatForBot}: ${soul.name}`}
                                className="flex w-full items-center gap-1.5 rounded-md px-2 py-2 text-left text-[13px] font-medium text-fg2 hover:bg-surface2 hover:text-fg"
                              >
                                <Plus className="size-3.5" aria-hidden="true" /> {t.newChat}
                              </button>
                              {sessions.length === 0 ? (
                                <p className="px-2 py-1 text-xs text-fg2">{t.noSessions}</p>
                              ) : (
                                sessions.map((session) => renderSessionRow(session, soul))
                              )}
                            </div>
                      </SoulSessionList>
                    </div>
                  );
                })}
              </>
            );
          })()}

          <button
            type="button"
            onClick={() => { setEditingSoul(null); setNewBotOpen(true); }}
            className="mt-[13px] flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-[13px] text-fg2 transition-colors hover:bg-surface2 hover:text-fg"
          >
            <Plus className="size-3.5" aria-hidden="true" /> {t.newBot}
          </button>
        </nav>
      ) : (
        <div className="flex-1" />
      )}

      {!effectiveCollapsed ? (
        <div className="border-t border-border p-[13px]">
          {footerSlot}
          {(contributions?.status_bar ?? []).length > 0 ? (
            <div className="mb-2 flex flex-wrap gap-1">
              {(contributions?.status_bar ?? []).map((c) => (
                <button
                  key={c.id}
                  type="button"
                  onClick={() => setActivePluginPanel(c)}
                  className="rounded-full border border-border bg-surface2 px-2 py-0.5 text-[11px] text-fg2 hover:text-fg"
                  aria-label={c.title}
                >
                  {c.title}
                </button>
              ))}
            </div>
          ) : null}
          <div className="relative">
            <Popover
              open={ownerOpen}
              onOpenChange={setOwnerOpen}
              side="top"
              align="start"
              sideOffset={8}
              data-testid="owner-popover"
              className="mono-pop-in z-40 w-64 rounded-2xl border border-border bg-surface p-2 shadow-2xl"
              trigger={
            <button
              type="button"
              aria-haspopup="menu"
              title={t.profileMenu}
              className="btn-press flex w-full items-center gap-2.5 rounded-xl px-2 py-2 text-left transition-colors hover:bg-surface2"
            >
              <span className="flex size-8 shrink-0 items-center justify-center rounded-full bg-graphite text-[13px] font-semibold text-paper dark:bg-paper dark:text-carbon" aria-hidden="true">
                {(authUsername ?? t.owner).slice(0, 1).toUpperCase()}
              </span>
              <span className="min-w-0 flex-1 truncate text-sm font-medium text-fg">{authUsername ?? t.owner}</span>
              {/* Named by its visible text plus a hidden role hint (no aria-label, WCAG 2.5.3). */}
              <span className="sr-only">{t.profileMenu}</span>
              <ChevronDown className={cn("size-3.5 shrink-0 text-mutedfg transition-transform", ownerOpen && "rotate-180")} aria-hidden="true" />
            </button>
              }
            >
                <p className="px-2.5 pb-1.5 pt-1 text-sm font-semibold text-fg">{authUsername ?? t.owner}</p>
                <p className="-mt-1 px-2.5 pb-2 text-xs text-mutedfg">{t.profileMenu}</p>
                <button
                  type="button"
                  role="menuitem"
                  aria-label={t.settings}
                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-fg2 hover:bg-surface2 hover:text-fg"
                  onClick={() => { setOwnerOpen(false); setSettings(true, "global", "appearance"); }}
                >
                  <SettingsIcon className="size-4" aria-hidden="true" />
                  <span className="flex-1">{t.settings}</span>
                  <kbd aria-hidden="true" className="rounded border border-border bg-surface2 px-1 font-mono text-[10px] text-mutedfg">{modShiftHintCombo()}</kbd>
                </button>
                <div className="px-2.5 py-2">
                  <p className="mb-1.5 text-xs font-medium text-mutedfg">{t.language}</p>
                  <div className="flex gap-1.5" role="radiogroup" aria-label={t.language}>
                    {(["auto", "en", "id"] as const).map((v) => (
                      <button
                        key={v}
                        type="button"
                        role="radio"
                        aria-checked={localeSetting === v}
                        aria-label={v === "auto" ? t.auto : v.toUpperCase()}
                        onClick={() => setLocale(v)}
                        className={cn(
                          "rounded-full border px-2.5 py-1 text-[13px] font-medium",
                          localeSetting === v ? "border-accent bg-accent text-accentfg" : "border-border bg-surface2 text-fg2 hover:text-fg",
                        )}
                      >
                        {v === "auto" ? t.auto : v.toUpperCase()}
                      </button>
                    ))}
                  </div>
                </div>
                <div className="px-2.5 py-2">
                  <p className="mb-1.5 flex items-center gap-1.5 text-xs font-medium text-mutedfg">
                    {theme === "dark" ? <Moon className="size-3.5" aria-hidden="true" /> : <Sun className="size-3.5" aria-hidden="true" />} {t.theme}
                  </p>
                  <div className="flex gap-1.5" role="radiogroup" aria-label={t.theme}>
                    {(["light", "dark", "system"] as const).map((v) => (
                      <button
                        key={v}
                        type="button"
                        role="radio"
                        aria-checked={theme === v}
                        aria-label={v === "light" ? t.light : v === "dark" ? t.dark : t.system}
                        onClick={() => setTheme(v)}
                        className={cn(
                          "rounded-full border px-2.5 py-1 text-[13px] font-medium",
                          theme === v ? "border-accent bg-accent text-accentfg" : "border-border bg-surface2 text-fg2 hover:text-fg",
                        )}
                      >
                        {v === "light" ? t.light : v === "dark" ? t.dark : t.system}
                      </button>
                    ))}
                  </div>
                </div>
                <button
                  type="button"
                  role="menuitem"
                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-fg2 hover:bg-surface2 hover:text-fg"
                  onClick={() => { setOwnerOpen(false); setSetupWizardOpen(true); }}
                >
                  <Sparkles className="size-4" aria-hidden="true" /> {t.gettingStarted}
                </button>
                <div className="mx-2.5 my-1.5 border-t border-border" role="separator" />
                <button
                  type="button"
                  role="menuitem"
                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-err hover:bg-err/10"
                  onClick={() => { setOwnerOpen(false); void logout(); }}
                >
                  <LogOut className="size-4" aria-hidden="true" /> {t.logOut}
                </button>
            </Popover>
          </div>
          {status ? (
            <p className="flex items-center gap-1.5 px-2 pt-1.5 text-xs text-fg2">
              <span className={cn("size-1.5 rounded-full", status.gateway_online ? "bg-ok" : "bg-err")} />
              {status.gateway_online ? t.gatewayOnline : t.gatewayOffline} · v{status.version}
            </p>
          ) : null}
        </div>
      ) : null}

      <NewBotModal open={newBotOpen} editing={editingSoul} onClose={() => { setNewBotOpen(false); setEditingSoul(null); }} />
      <DeleteChatModal
        open={deleteTarget !== null}
        sessionTitle={deleteTarget?.title}
        onClose={() => setDeleteTarget(null)}
        onConfirm={async (deleteFiles) => {
          if (deleteTarget) await deleteSession(deleteTarget.place, deleteTarget.soulId, { deleteFiles });
        }}
      />
    </aside>
    {portalMenu && typeof document !== "undefined"
      ? createPortal(
          <div
            ref={menuRef}
            role="menu"
            data-testid="sidebar-context-menu"
            style={{ position: "fixed", left: portalMenu.x, top: portalMenu.y }}
            className="mono-pop-in z-50 w-44 rounded-lg border border-border bg-surface p-1 shadow-lg"
          >
            {portalMenu.kind === "bot" ? (
              <>
                <button
                  type="button"
                  role="menuitem"
                  className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[13px] text-fg2 transition-colors hover:bg-surface2 hover:text-fg"
                  aria-label={`${t.newChatForBot}: ${portalMenu.soul.name}`}
                  onClick={() => { const id = portalMenu.soul.id; closePortalMenu(); startDraftSession(id); setExpanded((prev) => (prev.has(id) ? prev : new Set(prev).add(id))); }}
                >
                  <Plus className="size-3.5 shrink-0" aria-hidden="true" />
                  <span className="truncate">{t.newChat}</span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[13px] text-fg2 transition-colors hover:bg-surface2 hover:text-fg"
                  aria-label={`${t.editBot}: ${portalMenu.soul.name}`}
                  onClick={() => { const s = portalMenu.soul; closePortalMenu(); setEditingSoul(s); setNewBotOpen(true); }}
                >
                  <Settings2 className="size-3.5 shrink-0" aria-hidden="true" />
                  <span className="truncate">{t.editBot}</span>
                </button>
                {!portalMenu.soul.is_default ? (
                  confirmDeleteSoul === portalMenu.soul.id ? (
                    <button
                      type="button"
                      role="menuitem"
                      className="flex w-full items-center gap-2 rounded-md bg-err/10 px-2.5 py-1.5 text-left text-[13px] font-medium text-err"
                      aria-label={`${t.deleteBot}: ${portalMenu.soul.name}`}
                      onClick={() => { const id = portalMenu.soul.id; closePortalMenu(); void deleteSoul(id); }}
                    >
                      <Check className="size-3.5 shrink-0" aria-hidden="true" />
                      <span className="whitespace-normal">{t.deleteConfirm}</span>
                    </button>
                  ) : (
                    <button
                      type="button"
                      role="menuitem"
                      className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[13px] text-err transition-colors hover:bg-err/10"
                      aria-label={`${t.deleteBot}: ${portalMenu.soul.name}`}
                      onClick={() => setConfirmDeleteSoul(portalMenu.soul.id)}
                    >
                      <Trash2 className="size-3.5 shrink-0" aria-hidden="true" />
                      <span className="truncate">{t.deleteBot}</span>
                    </button>
                  )
                ) : (
                  <p className="px-2.5 py-1.5 text-xs text-mutedfg">{t.undeletableHint}</p>
                )}
              </>
            ) : (
              <>
                {(() => {
                  const isPinned = (pinnedPlaces[portalMenu.soul.id] ?? []).includes(portalMenu.sessionPlace);
                  const pinLabel = isPinned ? t.unpinChat : t.pinChat;
                  return (
                    <button
                      type="button"
                      role="menuitem"
                      className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[13px] text-fg2 transition-colors hover:bg-surface2 hover:text-fg"
                      aria-label={`${pinLabel}: ${portalMenu.sessionTitle}`}
                      onClick={() => {
                        const { sessionPlace, soul } = portalMenu;
                        closePortalMenu();
                        togglePinSession(sessionPlace, soul.id);
                      }}
                    >
                      <Pin className="size-3.5 shrink-0" aria-hidden="true" />
                      <span className="truncate">{pinLabel}</span>
                    </button>
                  );
                })()}
                <button
                  type="button"
                  role="menuitem"
                  className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[13px] text-fg2 transition-colors hover:bg-surface2 hover:text-fg"
                  aria-label={`${t.forkChat}: ${portalMenu.sessionTitle}`}
                  onClick={() => {
                    const { sessionPlace, soul } = portalMenu;
                    closePortalMenu();
                    void forkSession(sessionPlace, { soul_id: soul.id });
                  }}
                >
                  <GitBranch className="size-3.5 shrink-0" aria-hidden="true" />
                  <span className="truncate">{t.forkChat}</span>
                </button>
                {canShare ? (
                  <button
                    type="button"
                    role="menuitem"
                    className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[13px] text-fg2 transition-colors hover:bg-surface2 hover:text-fg"
                    aria-label={`${t.shareChat}: ${portalMenu.sessionTitle}`}
                    onClick={() => {
                      const { sessionPlace } = portalMenu;
                      closePortalMenu();
                      setShareTarget({ place: sessionPlace });
                    }}
                  >
                    <Share2 className="size-3.5 shrink-0" aria-hidden="true" />
                    <span className="truncate">{t.shareChat}</span>
                  </button>
                ) : null}
                <button
                  type="button"
                  role="menuitem"
                  className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[13px] text-fg2 transition-colors hover:bg-surface2 hover:text-fg"
                  aria-label={`${t.renameSession}: ${portalMenu.sessionTitle}`}
                  onClick={() => {
                    const { sessionPlace, soul, sessionTitle } = portalMenu;
                    closePortalMenu();
                    setRenamingKey(`${soul.id}:${sessionPlace}`);
                    setRenameDraft(sessionTitle);
                  }}
                >
                  <Pencil className="size-3.5 shrink-0" aria-hidden="true" />
                  <span className="truncate">{t.renameSession}</span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[13px] text-err transition-colors hover:bg-err/10"
                  aria-label={`${t.deleteSession}: ${portalMenu.sessionTitle}`}
                  onClick={() => {
                    const { sessionPlace, soul, sessionTitle } = portalMenu;
                    closePortalMenu();
                    setDeleteTarget({ place: sessionPlace, soulId: soul.id, title: sessionTitle });
                  }}
                >
                  <Trash2 className="size-3.5 shrink-0" aria-hidden="true" />
                  <span className="truncate">{t.deleteSession}</span>
                </button>
              </>
            )}
          </div>,
          document.body,
        )
      : null}
    </>
  );
}

function FooterButton({
  collapsed, label, visibleLabel, badge, hint, onClick, children,
}: {
  collapsed?: boolean;
  label: string;
  visibleLabel?: string;
  badge?: number;
  hint?: string;
  onClick: () => void;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      // Expanded rows are named by their visible text (WCAG 2.5.3); the icon rail needs an explicit label.
      aria-label={collapsed ? label : undefined}
      title={label}
      className={cn(
        "relative flex items-center gap-2 rounded-lg px-2.5 py-2.5 text-sm text-fg2 transition-colors hover:bg-surface2 hover:text-fg",
        focusRing,
        collapsed ? "justify-center px-0" : "w-full text-left",
      )}
    >
      {children}
      {!collapsed ? <span className="min-w-0 flex-1 truncate">{visibleLabel ?? label}</span> : null}
      {!collapsed && hint ? (
        <kbd aria-hidden="true" className="rounded border border-border bg-surface px-1 font-mono text-[10px] text-mutedfg">{hint}</kbd>
      ) : null}
      {badge != null && badge > 0 ? (
        <span className="absolute right-1.5 top-1 flex min-w-5 items-center justify-center rounded-full bg-err px-1 text-[10px] font-semibold leading-4 text-white" aria-label={`${badge} pending`}>
          {badge}
        </span>
      ) : null}
    </button>
  );
}
function ChevronDoubleLeft() {
  return (
    <svg viewBox="0 0 24 24" className="size-4" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="m11 17-5-5 5-5" /><path d="m18 17-5-5 5-5" />
    </svg>
  );
}
function ChevronDoubleRight() {
  return (
    <svg viewBox="0 0 24 24" className="size-4" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="m13 17 5-5-5-5" /><path d="m6 17 5-5-5-5" />
    </svg>
  );
}
