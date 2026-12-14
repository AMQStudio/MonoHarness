import { AnimatePresence, motion } from "motion/react";
import {
  Check, ChevronDown, Globe, History, MessageSquarePlus, Moon, Pencil, Plus,
  Search, Settings as SettingsIcon, ShieldAlert, Sun, Trash2, X,
} from "lucide-react";
import { useMemo, useState, type FormEvent } from "react";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import type { Soul } from "../api/types";
import { cn } from "@/lib/utils";
import { BrandLockup, BrandSymbol } from "./Brand";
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
  const createSoul = useStore((s) => s.createSoul);
  const updateSoul = useStore((s) => s.updateSoul);
  const toast = useStore((s) => s.toast);
  const [name, setName] = useState("");
  const [instructions, setInstructions] = useState("");
  const [model, setModel] = useState("");
  const [effort, setEffort] = useState("");
  const [busy, setBusy] = useState(false);

  // Seed form when opened for editing (keyed by open+editing id via effect-free render sync).
  const seedKey = `${open ? "1" : "0"}:${editing?.id ?? "new"}`;
  const [lastSeed, setLastSeed] = useState(seedKey);
  if (seedKey !== lastSeed) {
    setLastSeed(seedKey);
    setName(editing?.name ?? "");
    setInstructions(editing?.instructions ?? "");
    setModel(editing?.model ?? "");
    setEffort(editing?.effort ?? "");
  }

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!name.trim() || busy) return;
    setBusy(true);
    try {
      if (editing) {
        await updateSoul(editing.id, { name: name.trim(), instructions, model: model || undefined, effort: effort || undefined });
        toast("ok", t.saved);
      } else {
        const soul = await createSoul({ name: name.trim(), instructions, model: model || undefined, effort: effort || undefined });
        if (soul) toast("ok", t.created);
      }
      onClose();
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal open={open} onClose={onClose} title={editing ? t.editBotTitle : t.createBotTitle}>
      <form onSubmit={(e) => void submit(e)} className="space-y-4 px-5 py-4">
        <label className="block space-y-1.5">
          <span className="text-sm font-medium">{t.botName}</span>
          <Input value={name} onChange={(e) => setName(e.target.value)} required autoFocus placeholder="Sushi" data-testid="bot-name" />
        </label>
        <label className="block space-y-1.5">
          <span className="text-sm font-medium">{t.botInstructions}</span>
          <Textarea value={instructions} onChange={(e) => setInstructions(e.target.value)} rows={4} placeholder={t.botInstructionsHint} />
        </label>
        <div className="grid gap-3 sm:grid-cols-2">
          <label className="block space-y-1.5">
            <span className="text-sm font-medium">{t.modelOverride}</span>
            <Input value={model} onChange={(e) => setModel(e.target.value)} placeholder="meta/muse-ember-1.1:free" className="font-mono text-xs" />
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
        <div className="flex justify-end gap-2 pt-1">
          <Button type="button" variant="outline" onClick={onClose}>{t.cancel}</Button>
          <Button type="submit" disabled={busy || !name.trim()}>{editing ? t.save : t.create}</Button>
        </div>
      </form>
    </Modal>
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
  const resolvedLocale = useStore((s) => s.resolvedLocale);
  const setLocale = useStore((s) => s.setLocale);
  const status = useStore((s) => s.status);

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
  const isExpanded = (id: string) => expanded.has(id) || expanded.size === 0;

  function cycleTheme() {
    setTheme(theme === "light" ? "dark" : theme === "dark" ? "system" : "light");
  }

  return (
    <>
      {mobileOpen ? (
        <button type="button" aria-label={t.close} onClick={() => setMobileOpen(false)} className="fixed inset-0 z-30 bg-carbon/40 sm:hidden" />
      ) : null}
    <motion.aside
      data-testid="sidebar"
      animate={{ width: collapsed ? 64 : 280 }}
      transition={{ type: "spring", stiffness: 320, damping: 34 }}
      className={cn("fixed inset-y-0 left-0 z-40 flex h-full shrink-0 flex-col overflow-hidden border-r border-border bg-sidebar text-fg transition-transform duration-300 sm:relative sm:z-20 sm:translate-x-0", !mobileOpen && "-translate-x-full sm:translate-x-0")}
    >
      <div className={cn("flex items-center gap-2 px-3 pt-4 pb-2", collapsed && "flex-col px-2")}>
        {collapsed ? (
          <BrandSymbol size={28} />
        ) : (
          <BrandLockup width={120} className="min-w-[96px]" />
        )}
        <div className={cn("ml-auto flex items-center gap-1", collapsed && "ml-0 flex-col")}>
          <Button variant="ghost" size="icon-sm" onClick={() => setQuickSearchOpen(true)} aria-label={t.quickSearch} title={`${t.quickSearch} (Ctrl+K)`}>
            <Search className="size-4" />
          </Button>
          <Button variant="ghost" size="icon-sm" onClick={toggleSidebar} aria-label={collapsed ? t.expandSidebar : t.collapseSidebar} aria-expanded={!collapsed}>
            {collapsed ? <ChevronDoubleRight /> : <ChevronDoubleLeft />}
          </Button>
          {headerActionsSlot}
        </div>
      </div>

      {!collapsed ? (
        <nav className="thin-scroll min-h-0 flex-1 overflow-y-auto px-2 pb-2" aria-label={t.searchHint}>
          {orderedSouls.map((soul) => {
            const sessions = sessionsBySoul[soul.id] ?? [];
            const open = isExpanded(soul.id);
            const active = activeSoulId === soul.id;
            return (
              <div key={soul.id} className="mb-1">
                <div
                  className={cn(
                    "group/bot flex items-center gap-1 rounded-lg px-1.5 py-2 hover:bg-surface2",
                    active && "bg-surface2",
                  )}
                >
                  <button
                    type="button"
                    onClick={() => { void selectSoul(soul.id); toggleExpanded(soul.id); setMobileOpen(false); }}
                    aria-expanded={open}
                    className="flex min-w-0 flex-1 items-center gap-2 rounded-md text-left"
                  >
                    <span className="flex size-8 shrink-0 items-center justify-center rounded-full bg-ivory text-[13px] font-semibold text-carbon dark:bg-graphite dark:text-paper" aria-hidden="true">
                      {soul.name.slice(0, 1).toUpperCase()}
                    </span>
                    <span className="min-w-0 flex-1 truncate text-sm font-medium">{soul.name}</span>
                    {soul.is_default ? (
                      <span className="shrink-0 rounded-full border border-border px-1.5 py-px text-[10px] text-mutedfg">{t.soulDefaultBadge}</span>
                    ) : null}
                    <ChevronDown className={cn("size-3.5 shrink-0 text-mutedfg transition-transform", !open && "-rotate-90")} />
                  </button>
                  <span className="flex shrink-0 items-center gap-0.5 transition-opacity sm:opacity-0 sm:group-hover/bot:opacity-100 sm:group-focus-within/bot:opacity-100">
                    <Button variant="ghost" size="icon" aria-label={`${t.newChatForBot}: ${soul.name}`} title={t.newChat} onClick={() => void createSession(soul.id)}>
                      <MessageSquarePlus className="size-4" />
                    </Button>
                    <Button variant="ghost" size="icon" aria-label={`${t.editBot}: ${soul.name}`} title={t.editBot} onClick={() => { setEditingSoul(soul); setNewBotOpen(true); }}>
                      <Pencil className="size-3.5" />
                    </Button>
                    {!soul.is_default ? (
                      confirmDeleteSoul === soul.id ? (
                        <Button variant="destructive" size="icon" aria-label={`${t.deleteBot}: ${soul.name}`} title={t.deleteConfirm} onClick={() => { void deleteSoul(soul.id); setConfirmDeleteSoul(null); }}>
                          <Check className="size-3.5" />
                        </Button>
                      ) : (
                        <Button variant="ghost" size="icon" aria-label={`${t.deleteBot}: ${soul.name}`} title={t.deleteBot} onClick={() => setConfirmDeleteSoul(soul.id)}>
                          <Trash2 className="size-3.5" />
                        </Button>
                      )
                    ) : null}
                  </span>
                </div>

                <AnimatePresence initial={false}>
                  {open ? (
                    <motion.div
                      key="sessions"
                      initial={{ height: 0, opacity: 0 }}
                      animate={{ height: "auto", opacity: 1 }}
                      exit={{ height: 0, opacity: 0 }}
                      transition={{ type: "spring", stiffness: 340, damping: 34 }}
                      className="overflow-hidden"
                    >
                      <div className="ml-4 border-l border-border pl-2.5 py-1 space-y-0.5">
                        {sessions.length === 0 ? (
                          <p className="px-2 py-1 text-xs text-mutedfg">{t.noSessions}</p>
                        ) : (
                          sessions.map((session) => {
                            const isActive = activePlace === session.place;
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
                              <div key={session.place} className={cn("group/session flex items-center gap-0.5 rounded-md hover:bg-surface2", isActive && "bg-surface2")}>
                                <button
                                  type="button"
                                  onClick={() => { void selectSession(session.place, soul.id); setMobileOpen(false); }}
                                  aria-current={isActive ? "true" : undefined}
                                  className="min-w-0 flex-1 truncate px-2 py-2 text-left text-sm text-fg2 hover:text-fg"
                                >
                                  {session.title}
                                </button>
                                <span className="hidden shrink-0 items-center group-hover/session:flex">
                                  <Button variant="ghost" size="icon-sm" className="size-6" aria-label={`${t.renameSession}: ${session.title}`} onClick={() => { setRenamingPlace(session.place); setRenameDraft(session.title); }}>
                                    <Pencil className="size-3" />
                                  </Button>
                                  {confirmDeletePlace === session.place ? (
                                    <Button variant="destructive" size="icon-sm" className="size-6" aria-label={`${t.deleteSession}: ${session.title}`} onClick={() => { void deleteSession(session.place, soul.id); setConfirmDeletePlace(null); }}>
                                      <Check className="size-3" />
                                    </Button>
                                  ) : (
                                    <Button variant="ghost" size="icon-sm" className="size-6" aria-label={`${t.deleteSession}: ${session.title}`} onClick={() => setConfirmDeletePlace(session.place)}>
                                      <Trash2 className="size-3" />
                                    </Button>
                                  )}
                                </span>
                              </div>
                            );
                          })
                        )}
                        <button type="button" onClick={() => void createSession(soul.id)} className="flex items-center gap-1.5 rounded-md px-2 py-1.5 text-[13px] text-mutedfg hover:bg-surface2 hover:text-fg w-full text-left">
                          <Plus className="size-3.5" /> {t.newChat}
                        </button>
                      </div>
                    </motion.div>
                  ) : null}
                </AnimatePresence>
              </div>
            );
          })}

          <button
            type="button"
            onClick={() => { setEditingSoul(null); setNewBotOpen(true); }}
            className="mt-2 flex w-full items-center gap-2 rounded-lg border border-dashed border-borderstrong px-3 py-2 text-sm text-fg2 transition-colors hover:bg-surface2 hover:text-fg"
          >
            <Plus className="size-4" /> {t.newBot}
          </button>
        </nav>
      ) : (
        <div className="flex flex-col items-center gap-1 px-2 py-2">
          {orderedSouls.map((soul) => (
            <Button key={soul.id} variant="ghost" size="icon" aria-label={soul.name} title={soul.name} onClick={() => void selectSoul(soul.id)} className={cn(activeSoulId === soul.id && "bg-surface2")}>
              <span className="text-[13px] font-semibold">{soul.name.slice(0, 1).toUpperCase()}</span>
            </Button>
          ))}
          <Button variant="ghost" size="icon" aria-label={t.newBot} title={t.newBot} onClick={() => { setEditingSoul(null); setNewBotOpen(true); }}>
            <Plus className="size-4" />
          </Button>
        </div>
      )}

      <div className={cn("border-t border-border p-2 space-y-1", collapsed && "flex flex-col items-center")}>
        {footerSlot}
        <FooterButton collapsed={collapsed} label={t.approvals} badge={pendingApprovals} onClick={() => setDrawer("approvals")}>
          <ShieldAlert className="size-4" />
        </FooterButton>
        <FooterButton collapsed={collapsed} label={t.delegations} onClick={() => setDrawer("delegations")}>
          <History className="size-4" />
        </FooterButton>
        <FooterButton collapsed={collapsed} label={t.settings} onClick={() => setSettings(true, activeSoulId ?? "global")}>
          <SettingsIcon className="size-4" />
        </FooterButton>
        <FooterButton collapsed={collapsed} label={`${t.theme}: ${theme === "light" ? t.light : theme === "dark" ? t.dark : t.system}`} visibleLabel={theme === "light" ? t.light : theme === "dark" ? t.dark : t.system} onClick={cycleTheme}>
          {theme === "dark" ? <Moon className="size-4" /> : <Sun className="size-4" />}
        </FooterButton>
        <FooterButton collapsed={collapsed} label={`${t.language}: ${resolvedLocale.toUpperCase()}`} visibleLabel={resolvedLocale.toUpperCase()} onClick={() => setLocale(resolvedLocale === "en" ? "id" : "en")}>
          <Globe className="size-4" />
        </FooterButton>
        {!collapsed && status ? (
          <p className="flex items-center gap-1.5 px-2 pt-1 text-[11px] text-mutedfg">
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
  collapsed, label, visibleLabel, badge, onClick, children,
}: {
  collapsed?: boolean;
  label: string;
  visibleLabel?: string;
  badge?: number;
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
        "relative flex items-center gap-2 rounded-lg px-2.5 py-2 text-sm text-fg2 transition-colors hover:bg-surface2 hover:text-fg",
        collapsed ? "justify-center px-0" : "w-full text-left",
      )}
    >
      {children}
      {!collapsed ? <span className="min-w-0 flex-1 truncate">{visibleLabel ?? label}</span> : null}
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
