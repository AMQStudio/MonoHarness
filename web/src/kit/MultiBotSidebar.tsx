import { motion } from "motion/react";
import {
  Camera, Check, ChevronDown, FolderOpen, History, LogOut, Moon, MoreHorizontal,
  Plus, Puzzle, Search, Settings as SettingsIcon, ShieldAlert, Sparkles, Sun, X,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import type { Soul } from "../api/types";
import { cn, displaySessionTitle } from "@/lib/utils";
import { BrandLockup, BrandSymbol } from "./Brand";
import { BotAvatar, resizeAvatar } from "./BotAvatar";
import { useMonoApi } from "./MonoClientProvider";
import { GOLDEN } from "./tokens";
import { Modal } from "./Modal";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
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

  const modelOptions = useMemo(() => {
    const seen = new Set<string>();
    const out: string[] = [];
    for (const p of providers) for (const m of p.models ?? []) {
      if (!seen.has(m.id)) { seen.add(m.id); out.push(m.id); }
    }
    return out;
  }, [providers]);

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
            <p className="text-sm font-medium text-fg">{t.profilePhoto}</p>
            <div className="flex gap-2">
              <Button type="button" size="sm" variant="outline" onClick={() => fileRef.current?.click()}>
                <Camera className="size-3.5" aria-hidden="true" /> {avatarUrl ? t.changePhoto : t.profilePhoto}
              </Button>
              {avatarUrl ? (
                <Button type="button" size="sm" variant="ghost" onClick={() => setAvatarUrl(undefined)}>{t.removePhoto}</Button>
              ) : null}
            </div>
            <p className="text-xs text-mutedfg">{t.dropPhoto}</p>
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
        <div
          className="rounded-xl border border-dashed border-borderstrong px-3 py-2.5 text-center text-[13px] text-mutedfg"
          onDragOver={(e) => e.preventDefault()}
          onDrop={(e) => { e.preventDefault(); void onPhoto(e.dataTransfer.files?.[0]); }}
        >
          {t.dropPhoto}
        </div>
        <label className="block space-y-1.5">
          <span className="text-sm font-medium">{t.botName}</span>
          <Input value={name} onChange={(e) => setName(e.target.value)} required autoFocus placeholder="Sushi" data-testid="bot-name" />
        </label>
        <label className="block space-y-1.5">
          <span className="text-sm font-medium">{t.bio}</span>
          <Input value={bio} onChange={(e) => setBio(e.target.value)} placeholder={t.bioHint} data-testid="bot-bio" />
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
              className="h-8 w-full rounded-lg border border-border bg-surface px-2 text-sm outline-none focus-visible:border-ring"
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
            <select value={effort} onChange={(e) => setEffort(e.target.value)} className="h-8 w-full rounded-lg border border-border bg-surface px-2 text-sm outline-none focus-visible:border-ring">
              <option value="">{t.auto}</option>
              <option value="low">{t.effortLow}</option>
              <option value="medium">{t.effortMedium}</option>
              <option value="high">{t.effortHigh}</option>
            </select>
          </label>
        </div>
        <label className="block space-y-1.5">
          <span className="text-sm font-medium">{t.timezone}</span>
          <Input value={timezone} onChange={(e) => setTimezone(e.target.value)} placeholder="Asia/Jakarta" className="font-mono text-xs" />
        </label>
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
    const t = setTimeout(() => setMounted(false), 320);
    return () => clearTimeout(t);
  }, [open]);
  if (!mounted) return null;
  return (
    <div
      aria-hidden={!open}
      className={cn(
        "grid transition-[grid-template-rows,opacity] duration-300 ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none",
        shown && open ? "grid-rows-[1fr] opacity-100" : "grid-rows-[0fr] opacity-0",
      )}
    >
      <div className="min-h-0 overflow-hidden">{children}</div>
    </div>
  );
}

export function Sidebar({
  headerActionsSlot,
  footerSlot,
}: {
  headerActionsSlot?: React.ReactNode;
  footerSlot?: React.ReactNode;
} = {}) {
  const t = useT();
  const collapsed = useStore((s) => s.sidebarCollapsed);
  const mobileOpen = useStore((s) => s.mobileSidebarOpen);
  const setMobileOpen = useStore((s) => s.setMobileSidebarOpen);
  const toggleSidebar = useStore((s) => s.toggleSidebar);
  const souls = useStore((s) => s.souls);
  const sessionsBySoul = useStore((s) => s.sessionsBySoul);
  const activeSoulId = useStore((s) => s.activeSoulId);
  const activePlace = useStore((s) => s.activePlace);
  const selectSoul = useStore((s) => s.selectSoul);
  const selectSession = useStore((s) => s.selectSession);
  const createSession = useStore((s) => s.createSession);
  const renameSession = useStore((s) => s.renameSession);
  const deleteSession = useStore((s) => s.deleteSession);
  const deleteSoul = useStore((s) => s.deleteSoul);
  const setNewBotOpen = useStore((s) => s.setNewBotOpen);
  const newBotOpen = useStore((s) => s.newBotOpen);
  const setSettings = useStore((s) => s.setSettings);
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
  const setActivePluginPanel = useStore((s) => s.setActivePluginPanel);
  const authUsername = useStore((s) => s.auth?.username);
  const logout = useStore((s) => s.logout);
  const setSetupWizardOpen = useStore((s) => s.setSetupWizardOpen);
  const [openMenu, setOpenMenu] = useState<string | null>(null);
  const [ownerOpen, setOwnerOpen] = useState(false);

  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [editingSoul, setEditingSoul] = useState<Soul | null>(null);
  const [renamingPlace, setRenamingPlace] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const [confirmDeletePlace, setConfirmDeletePlace] = useState<string | null>(null);
  const [confirmDeleteSoul, setConfirmDeleteSoul] = useState<string | null>(null);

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

  // All souls start expanded; toggling affects only the clicked soul.
  const expandedInitRef = useRef(false);
  useEffect(() => {
    if (!expandedInitRef.current && souls.length > 0) {
      expandedInitRef.current = true;
      setExpanded(new Set(souls.map((s) => s.id)));
    }
  }, [souls]);


  return (
    <>
      {mobileOpen ? (
        <button type="button" aria-label={t.close} onClick={() => setMobileOpen(false)} className="fixed inset-0 z-30 bg-carbon/40 sm:hidden" />
      ) : null}
    <motion.aside
      data-testid="sidebar"
      animate={{ width: collapsed ? 64 : GOLDEN.sidebarWidthPx }}
      transition={{ type: "spring", stiffness: 320, damping: 34 }}
      className={cn("fixed inset-y-0 left-0 z-40 flex h-full shrink-0 flex-col overflow-hidden border-r border-border bg-sidebar text-fg transition-transform duration-300 sm:relative sm:z-20 sm:translate-x-0", !mobileOpen && "-translate-x-full sm:translate-x-0")}
    >
      <div className={cn("flex items-center gap-2 px-[13px] pt-[21px] pb-[13px]", collapsed && "flex-col px-2")}>
        {collapsed ? (
          <BrandSymbol size={28} />
        ) : (
          <BrandLockup width={120} className="min-w-[96px]" />
        )}
        <div className={cn("ml-auto flex items-center gap-1", collapsed && "ml-0 flex-col")}>
          <Button variant="ghost" size="icon-sm" onClick={toggleSidebar} aria-label={collapsed ? t.expandSidebar : t.collapseSidebar} aria-expanded={!collapsed}>
            {collapsed ? <ChevronDoubleRight /> : <ChevronDoubleLeft />}
          </Button>
          {headerActionsSlot}
        </div>
      </div>

      {!collapsed ? (
        <nav className="thin-scroll min-h-0 flex-1 overflow-y-auto px-[13px] pb-[13px]" aria-label={t.searchHint}>
          <div className="space-y-0.5 pb-[13px]" aria-label={t.settings}>
            <FooterButton label={t.newChat} onClick={() => void createSession(activeSoulId ?? undefined)}>
              <Plus className="size-4" />
            </FooterButton>
            <FooterButton label={t.searchShort} hint="Ctrl+K" onClick={() => setQuickSearchOpen(true)}>
              <Search className="size-4" />
            </FooterButton>
            <FooterButton label={t.artifacts} onClick={() => setArtifactOpen(true)}>
              <FolderOpen className="size-4" />
            </FooterButton>
            <FooterButton label={t.plugins} onClick={() => setSettings(true, "global", "plugins")}>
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
          {orderedSouls.map((soul, soulIndex) => {
            const sessions = sessionsBySoul[soul.id] ?? [];
            const open = isExpanded(soul.id);
            const active = activeSoulId === soul.id;
            return (
              <motion.div key={soul.id} className="mb-[13px]" initial={{ opacity: 0, y: 6 }} animate={{ opacity: 1, y: 0 }} transition={{ delay: soulIndex * 0.06, duration: 0.25 }}>
                <div
                  className={cn(
                    "group/bot flex items-center gap-1 rounded-lg px-2 py-1.5 hover:bg-surface2",
                  )}
                >
                  <button
                    type="button"
                    onClick={() => { void selectSoul(soul.id); setExpanded((prev) => (prev.has(soul.id) ? prev : new Set(prev).add(soul.id))); setMobileOpen(false); }}
                    className="flex min-w-0 items-center gap-2.5 rounded-md text-left"
                  >
                    <BotAvatar soul={soul} size={32} />
                    <span className={cn("min-w-0 max-w-36 truncate text-sm", active ? "font-semibold text-fg" : "font-medium text-fg2")}>{soul.name}</span>
                    {soul.is_default ? (
                      <span className="shrink-0 rounded-full border border-border px-1.5 py-px text-[10px] text-mutedfg">{t.soulDefaultBadge}</span>
                    ) : null}
                  </button>
                  <Button variant="ghost" size="icon-sm" className="ml-auto shrink-0" onClick={() => toggleExpanded(soul.id)} aria-expanded={open} aria-label={`${t.toggleSessions}: ${soul.name}`} title={t.toggleSessions}>
                    <ChevronDown className={cn("size-4 text-mutedfg transition-transform", !open && "-rotate-90")} />
                  </Button>
                  <div className="relative ml-auto shrink-0">
                    <Button
                      variant="ghost"
                      size="icon-sm"
                      className="transition-opacity sm:opacity-0 sm:group-hover/bot:opacity-100 sm:group-focus-within/bot:opacity-100"
                      aria-haspopup="menu"
                      aria-expanded={openMenu === `bot:${soul.id}`}
                      aria-label={`${t.moreActions}: ${soul.name}`}
                      title={t.moreActions}
                      onClick={() => setOpenMenu((m) => (m === `bot:${soul.id}` ? null : `bot:${soul.id}`))}
                    >
                      <MoreHorizontal className="size-4" />
                    </Button>
                    {openMenu === `bot:${soul.id}` ? (
                      <div role="menu" className="absolute right-0 top-full z-30 mt-1 w-48 rounded-xl border border-border bg-surface p-1 shadow-xl">
                        <button type="button" role="menuitem" className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-fg2 hover:bg-surface2 hover:text-fg" aria-label={`${t.newChatForBot}: ${soul.name}`} onClick={() => { setOpenMenu(null); void createSession(soul.id); }}>
                          <Plus className="size-3.5" aria-hidden="true" /> {t.newChat}
                        </button>
                        <button type="button" role="menuitem" className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-fg2 hover:bg-surface2 hover:text-fg" aria-label={`${t.editBot}: ${soul.name}`} onClick={() => { setOpenMenu(null); setEditingSoul(soul); setNewBotOpen(true); }}>
                          <SettingsIcon className="size-3.5" aria-hidden="true" /> {t.editBot}
                        </button>
                        {!soul.is_default ? (
                          confirmDeleteSoul === soul.id ? (
                            <button type="button" role="menuitem" className="flex w-full items-center gap-2 rounded-lg bg-err/10 px-2.5 py-2 text-left text-sm font-medium text-err" aria-label={`${t.deleteBot}: ${soul.name}`} onClick={() => { setOpenMenu(null); void deleteSoul(soul.id); setConfirmDeleteSoul(null); }}>
                              <Check className="size-3.5" aria-hidden="true" /> {t.deleteConfirm}
                            </button>
                          ) : (
                            <button type="button" role="menuitem" className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-err hover:bg-err/10" aria-label={`${t.deleteBot}: ${soul.name}`} onClick={() => setConfirmDeleteSoul(soul.id)}>
                              {t.deleteBot}
                            </button>
                          )
                        ) : (
                          <p className="px-2.5 py-2 text-xs text-mutedfg">{t.undeletableHint}</p>
                        )}
                      </div>
                    ) : null}
                  </div>
                </div>

                <SoulSessionList open={open}>
                      <div className="ml-[23px] border-l border-border pl-[26px] py-1 space-y-0.5">
                        {sessions.length === 0 ? (
                          <p className="px-2 py-1 text-xs text-mutedfg">{t.noSessions}</p>
                        ) : (
                          sessions.map((session) => {
                            const isActive = activePlace === session.place;
                            const sessionTitle = displaySessionTitle(session, t.newChat);
                            if (renamingPlace === session.place) {
                              return (
                                <form
                                  key={session.place}
                                  className="flex items-center gap-1"
                                  onSubmit={(e) => { e.preventDefault(); if (renameDraft.trim()) void renameSession(session.place, renameDraft.trim()); setRenamingPlace(null); }}
                                >
                                  <Input autoFocus value={renameDraft} onChange={(e) => setRenameDraft(e.target.value)} className="h-6 text-xs" aria-label={t.renameSession} />
                                  <Button type="submit" size="icon-sm" variant="ghost" aria-label={t.save}><Check className="size-3.5" /></Button>
                                  <Button type="button" size="icon-sm" variant="ghost" aria-label={t.cancel} onClick={() => setRenamingPlace(null)}><X className="size-3.5" /></Button>
                                </form>
                              );
                            }
                            return (
                              <motion.div key={session.place} initial={{ opacity: 0 }} animate={{ opacity: 1 }} transition={{ duration: 0.2 }} className={cn("group/session flex items-center gap-0.5 rounded-md hover:bg-surface2", isActive && "bg-surface shadow-sm dark:bg-surface2")}>
                                <button
                                  type="button"
                                  onClick={() => { void selectSession(session.place, soul.id); setMobileOpen(false); }}
                                  aria-current={isActive ? "true" : undefined}
                                  className="min-w-0 flex-1 truncate px-2 py-2.5 text-left text-sm text-fg2 hover:text-fg"
                                >
                                  {sessionTitle}
                                </button>
                                <div className="relative shrink-0">
                                  <Button
                                    variant="ghost"
                                    size="icon-sm"
                                    className="size-6 opacity-0 transition-opacity group-hover/session:opacity-100 group-focus-within/session:opacity-100"
                                    aria-haspopup="menu"
                                    aria-expanded={openMenu === `session:${session.place}`}
                                    aria-label={`${t.moreActions}: ${sessionTitle}`}
                                    onClick={() => setOpenMenu((m) => (m === `session:${session.place}` ? null : `session:${session.place}`))}
                                  >
                                    <MoreHorizontal className="size-3.5" />
                                  </Button>
                                  {openMenu === `session:${session.place}` ? (
                                    <div role="menu" className="absolute right-0 top-full z-30 mt-1 w-44 rounded-xl border border-border bg-surface p-1 shadow-xl">
                                      <button type="button" role="menuitem" className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-fg2 hover:bg-surface2 hover:text-fg" aria-label={`${t.renameSession}: ${sessionTitle}`} onClick={() => { setOpenMenu(null); setRenamingPlace(session.place); setRenameDraft(sessionTitle); }}>
                                        {t.renameSession}
                                      </button>
                                      {confirmDeletePlace === session.place ? (
                                        <button type="button" role="menuitem" className="flex w-full items-center gap-2 rounded-lg bg-err/10 px-2.5 py-2 text-left text-sm font-medium text-err" aria-label={`${t.deleteSession}: ${sessionTitle}`} onClick={() => { setOpenMenu(null); void deleteSession(session.place, soul.id); setConfirmDeletePlace(null); }}>
                                          <Check className="size-3.5" aria-hidden="true" /> {t.deleteConfirm}
                                        </button>
                                      ) : (
                                        <button type="button" role="menuitem" className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm text-err hover:bg-err/10" aria-label={`${t.deleteSession}: ${sessionTitle}`} onClick={() => setConfirmDeletePlace(session.place)}>
                                          {t.deleteSession}
                                        </button>
                                      )}
                                    </div>
                                  ) : null}
                                </div>
                              </motion.div>
                            );
                          })
                        )}
                        <button type="button" onClick={() => void createSession(soul.id)} className="flex items-center gap-1.5 rounded-md px-2 py-2.5 text-[13px] text-mutedfg hover:bg-surface2 hover:text-fg w-full text-left">
                          <Plus className="size-3.5" /> {t.newChat}
                        </button>
                      </div>
                </SoulSessionList>
              </motion.div>
            );
          })}

          <button
            type="button"
            onClick={() => { setEditingSoul(null); setNewBotOpen(true); }}
            className="mt-[21px] flex w-full items-center gap-2 rounded-lg border border-dashed border-borderstrong px-3 py-3 text-sm text-fg2 transition-colors hover:bg-surface2 hover:text-fg"
          >
            <Plus className="size-4" /> {t.newBot}
          </button>
        </nav>
      ) : (
        <div className="flex flex-col items-center gap-1 px-2 py-2">
          {orderedSouls.map((soul) => (
            <Button key={soul.id} variant="ghost" size="icon" aria-label={soul.name} title={soul.name} onClick={() => void selectSoul(soul.id)} className={cn(activeSoulId === soul.id && "bg-surface2")}>
              <BotAvatar soul={soul} size={28} />
            </Button>
          ))}
          <Button variant="ghost" size="icon" aria-label={t.newBot} title={t.newBot} onClick={() => { setEditingSoul(null); setNewBotOpen(true); }}>
            <Plus className="size-4" />
          </Button>
        </div>
      )}

      <div className={cn("border-t border-border p-[13px]", collapsed && "flex flex-col items-center")}>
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
          <button
            type="button"
            aria-haspopup="menu"
            aria-expanded={ownerOpen}
            aria-label={t.profileMenu}
            title={t.profileMenu}
            onClick={() => setOwnerOpen((v) => !v)}
            className={cn(
              "btn-press flex items-center gap-2.5 rounded-xl px-2 py-2 text-left transition-colors hover:bg-surface2",
              collapsed ? "justify-center px-1" : "w-full",
            )}
          >
            <span className="flex size-8 shrink-0 items-center justify-center rounded-full bg-graphite text-[13px] font-semibold text-paper dark:bg-paper dark:text-carbon" aria-hidden="true">
              {(authUsername ?? t.owner).slice(0, 1).toUpperCase()}
            </span>
            {!collapsed ? (
              <>
                <span className="min-w-0 flex-1 truncate text-sm font-medium text-fg">{authUsername ?? t.owner}</span>
                <ChevronDown className={cn("size-3.5 shrink-0 text-mutedfg transition-transform", ownerOpen && "rotate-180")} aria-hidden="true" />
              </>
            ) : null}
          </button>
          {ownerOpen ? (
            <div role="menu" data-testid="owner-popover" className="absolute bottom-full left-0 z-40 mb-2 w-64 rounded-2xl border border-border bg-surface p-2 shadow-2xl" style={collapsed ? { left: 44 } : undefined}>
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
                <kbd aria-hidden="true" className="rounded border border-border bg-surface2 px-1 font-mono text-[10px] text-mutedfg">Ctrl+Shift+,</kbd>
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
            </div>
          ) : null}
        </div>
        {!collapsed && status ? (
          <p className="flex items-center gap-1.5 px-2 pt-1.5 text-[11px] text-mutedfg">
            <span className={cn("size-1.5 rounded-full", status.gateway_online ? "bg-ok" : "bg-err")} />
            {status.gateway_online ? t.gatewayOnline : t.gatewayOffline} · v{status.version}
          </p>
        ) : null}
      </div>

      <NewBotModal open={newBotOpen} editing={editingSoul} onClose={() => { setNewBotOpen(false); setEditingSoul(null); }} />
    </motion.aside>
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
      aria-label={label}
      title={label}
      className={cn(
        "relative flex items-center gap-2 rounded-lg px-2.5 py-2.5 text-sm text-fg2 transition-colors hover:bg-surface2 hover:text-fg",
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
