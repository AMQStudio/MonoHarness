import { ArrowLeft, ArrowUpRight, Check, ChevronDown, Copy, Eye, MoreHorizontal, Pencil, Plus, Search, Settings as SettingsIcon, Sparkles, Trash2, Upload } from "lucide-react";
import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { DICTS } from "../i18n";
import type { CustomSkill, LearnedSkill, MarketplaceEntry, McpServerInfo, PluginInfo } from "../api/types";
import { useStore, type DeploymentMode } from "../store";
import { cn } from "../lib/utils";
import { Modal } from "./Modal";
import { useMonoApi } from "./MonoClientProvider";
import { PluginIcon, getPluginDisplayName } from "./PluginIcon";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { Textarea } from "./ui/textarea";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

function normPluginId(id: string): string {
  return id.toLowerCase().replace(/^(plugin|mono)-/, "");
}

interface DirectoryItem {
  key: string;
  id: string;
  displayName: string;
  description?: string;
  iconUrl?: string;
  iconSvg?: string;
  installed?: PluginInfo;
  catalog?: MarketplaceEntry;
}

/**
 * Full-page Plugins | Skills directory (ALL-IS-PLUGIN: zero hardcoded plugin specialization).
 */
export function PluginsDirectoryPage({
  open: openProp,
  onClose: onCloseProp,
  deploymentMode,
}: {
  open?: boolean;
  onClose?: () => void;
  deploymentMode?: DeploymentMode;
} = {}) {
  const t = useT();
  const api = useMonoApi();
  const storeOpen = useStore((s) => s.pluginsDirectoryOpen);
  const setPluginsDirectoryOpen = useStore((s) => s.setPluginsDirectoryOpen);
  const setSettings = useStore((s) => s.setSettings);
  const storeDeploymentMode = useStore((s) => s.deploymentMode);
  const plugins = useStore((s) => s.plugins);
  const marketplace = useStore((s) => s.marketplace);
  const loadPlugins = useStore((s) => s.loadPlugins);
  const activeSoulId = useStore((s) => s.activeSoulId);
  const souls = useStore((s) => s.souls);
  const toast = useStore((s) => s.toast);

  const open = openProp ?? storeOpen;
  const onClose = onCloseProp ?? (() => setPluginsDirectoryOpen(false));
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const isManagedMode = (deploymentMode ?? storeDeploymentMode) === "managed";
  const titleId = useId();

  const [activeTab, setActiveTab] = useState<"plugins" | "mcp" | "skills">("plugins");
  const [mcpServers, setMcpServers] = useState<McpServerInfo[]>([]);
  const [query, setQuery] = useState("");
  const [addMenuOpen, setAddMenuOpen] = useState(false);
  const [customRepo, setCustomRepo] = useState("");
  const [fromSource, setFromSource] = useState(false);
  const [openMenuId, setOpenMenuId] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [customSkills, setCustomSkills] = useState<CustomSkill[]>([]);
  const [pluginSkills, setPluginSkills] = useState<CustomSkill[]>([]);
  const [learnedSkills, setLearnedSkills] = useState<LearnedSkill[]>([]);
  const [viewingSkill, setViewingSkill] = useState<CustomSkill | null>(null);
  const [skillModalOpen, setSkillModalOpen] = useState(false);
  const [editingSkill, setEditingSkill] = useState<CustomSkill | null>(null);
  const [skillNameDraft, setSkillNameDraft] = useState("");
  const [skillDescDraft, setSkillDescDraft] = useState("");
  const [skillTagsDraft, setSkillTagsDraft] = useState("");
  const [skillContentDraft, setSkillContentDraft] = useState("");
  const mdInputRef = useRef<HTMLInputElement | null>(null);

  const loadSkillsState = useCallback(async () => {
    if (typeof api.listSkills !== "function") return;
    try {
      const res = await api.listSkills(activeSoulId ?? undefined);
      setPluginSkills(res.plugin_skills ?? res.custom_skills.filter((s) => s.source === "plugin"));
      setCustomSkills(res.custom_skills.filter((s) => s.source !== "plugin"));
      setLearnedSkills(res.learned_skills);
    } catch { /* ignore */ }
  }, [api, activeSoulId]);

  const loadMcpServers = useCallback(async () => {
    if (typeof api.listMcpServers !== "function") return;
    try {
      setMcpServers(await api.listMcpServers());
    } catch { /* ignore */ }
  }, [api]);

  useEffect(() => {
    if (!open) return;
    void loadPlugins(activeSoulId ?? undefined);
    void loadSkillsState();
    void loadMcpServers();
  }, [open, activeSoulId, loadPlugins, loadSkillsState, loadMcpServers]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onCloseRef.current();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open]);

  const items = useMemo<DirectoryItem[]>(() => {
    const byNorm = new Map<string, DirectoryItem>();
    for (const p of plugins) {
      const k = normPluginId(p.id);
      byNorm.set(k, {
        key: p.id,
        id: p.id,
        displayName: getPluginDisplayName(p),
        description: p.capabilities?.join(" · ") || (p.status === "running" ? (isManagedMode ? t.activeStatus : t.running) : (isManagedMode ? t.inactiveStatus : t.stopped)),
        iconUrl: p.icon_url,
        iconSvg: p.icon_svg,
        installed: p,
      });
    }
    for (const m of marketplace) {
      const k = normPluginId(m.id);
      const existing = byNorm.get(k);
      if (existing) {
        existing.catalog = m;
        if (m.description) existing.description = m.description;
      } else {
        byNorm.set(k, {
          key: m.id,
          id: m.id,
          displayName: getPluginDisplayName(m),
          description: m.description ?? m.repo,
          iconUrl: m.icon_url,
          iconSvg: m.icon_svg,
          catalog: m,
        });
      }
    }
    const q = query.trim().toLowerCase();
    const list = Array.from(byNorm.values());
    if (!q) return list;
    return list.filter((it) => `${it.displayName} ${it.id} ${it.description ?? ""}`.toLowerCase().includes(q));
  }, [plugins, marketplace, query, isManagedMode, t.activeStatus, t.inactiveStatus, t.running, t.stopped]);

  const availableToInstall = useMemo(
    () => items.filter((it) => !it.installed && it.catalog),
    [items],
  );

  const skillEntries = useMemo(() => {
    const activeSoul = souls.find((s) => s.id === activeSoulId);
    const entries: Array<{ id: string; title: string; source: string; enabled: boolean }> = [];
    for (const p of plugins) {
      for (const cap of p.capabilities ?? []) {
        entries.push({
          id: `${p.id}:${cap}`,
          title: cap.replace(/[_.-]+/g, " "),
          source: getPluginDisplayName(p),
          enabled: p.enabled,
        });
      }
    }
    if (activeSoul?.bio) {
      entries.unshift({
        id: `soul:${activeSoul.id}`,
        title: activeSoul.name,
        source: activeSoul.bio,
        enabled: true,
      });
    }
    const q = query.trim().toLowerCase();
    return q
      ? entries.filter((e) => `${e.title} ${e.source}`.toLowerCase().includes(q))
      : entries;
  }, [plugins, souls, activeSoulId, query]);

  function openCreateSkill() {
    setEditingSkill(null);
    setSkillNameDraft("");
    setSkillDescDraft("");
    setSkillTagsDraft("");
    setSkillContentDraft("");
    setSkillModalOpen(true);
  }

  function openEditSkill(sk: CustomSkill) {
    setEditingSkill(sk);
    setSkillNameDraft(sk.name);
    setSkillDescDraft(sk.description ?? "");
    setSkillTagsDraft((sk.tags ?? []).join(", "));
    setSkillContentDraft(sk.content);
    setSkillModalOpen(true);
  }

  function openCustomizePluginSkill(sk: CustomSkill) {
    setViewingSkill(null);
    setEditingSkill(null);
    setSkillNameDraft(`${sk.name} (Custom)`);
    setSkillDescDraft(sk.description ?? "");
    setSkillTagsDraft((sk.tags ?? []).join(", "));
    setSkillContentDraft(sk.content);
    setSkillModalOpen(true);
  }

  async function saveSkillModal() {
    const name = skillNameDraft.trim();
    const content = skillContentDraft.trim();
    if (!name || !content) return;
    const tags = skillTagsDraft.split(",").map((x) => x.trim()).filter(Boolean);
    setBusyId(editingSkill ? editingSkill.slug : "new-skill");
    try {
      if (editingSkill) {
        const updated = await api.updateSkill(editingSkill.slug, {
          name,
          description: skillDescDraft.trim() || undefined,
          tags,
          content,
        });
        setSkillModalOpen(false);
        await loadSkillsState();
        if (updated?.slug) {
          setCustomSkills((prev) => prev.map((x) => (x.slug === updated.slug ? { ...x, ...updated } : x)));
        }
      } else {
        const created = await api.createSkill({
          name,
          description: skillDescDraft.trim() || undefined,
          tags,
          content,
          scope: activeSoulId ? "soul" : "global",
          soul_id: activeSoulId ?? undefined,
          enabled: true,
        });
        setSkillModalOpen(false);
        await loadSkillsState();
        if (created?.slug) {
          setCustomSkills((prev) => (prev.some((x) => x.slug === created.slug) ? prev : [...prev, { ...created, source: "custom" }]));
        }
      }
      toast("ok", t.saved);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setBusyId(null);
    }
  }

  async function toggleCustomSkill(sk: CustomSkill) {
    setBusyId(sk.slug);
    try {
      const updated = await api.updateSkill(sk.slug, { enabled: !sk.enabled });
      await loadSkillsState();
      const apply = (prev: CustomSkill[]) => prev.map((x) => (x.slug === sk.slug ? { ...x, ...updated, enabled: !sk.enabled } : x));
      if (sk.source === "plugin") setPluginSkills(apply);
      else setCustomSkills(apply);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setBusyId(null);
    }
  }

  async function handleDeleteSkill(slug: string) {
    setBusyId(slug);
    try {
      await api.deleteSkill(slug);
      await loadSkillsState();
      setCustomSkills((prev) => prev.filter((x) => x.slug !== slug));
      toast("ok", t.saved);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setBusyId(null);
    }
  }

  async function handlePromoteLearned(id: string) {
    setBusyId(id);
    try {
      const promoted = await api.promoteLearnedSkill(id);
      await loadSkillsState();
      if (promoted?.slug) {
        setCustomSkills((prev) => (prev.some((x) => x.slug === promoted.slug) ? prev : [...prev, { ...promoted, source: "custom" }]));
        setLearnedSkills((prev) => prev.map((x) => (x.id === id ? { ...x, promoted_slug: promoted.slug } : x)));
      }
      toast("ok", t.saved);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setBusyId(null);
    }
  }

  async function handleImportMarkdown(file: File | undefined) {
    if (!file) return;
    const text = await file.text().catch(() => "");
    if (!text.trim()) return;
    const base = file.name.replace(/\.(md|markdown|txt)$/i, "") || "Imported Skill";
    setEditingSkill(null);
    setSkillNameDraft(base);
    setSkillDescDraft("");
    setSkillTagsDraft("");
    setSkillContentDraft(text);
    setSkillModalOpen(true);
  }

  async function handleInstall(body: { id?: string; repo?: string; from_source?: boolean }) {
    setBusyId(body.id ?? body.repo ?? "custom");
    try {
      await api.installPlugin(body);
      await loadPlugins(activeSoulId ?? undefined);
      toast("ok", t.saved);
      setAddMenuOpen(false);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setBusyId(null);
    }
  }

  async function handleToggle(p: PluginInfo) {
    setBusyId(p.id);
    setOpenMenuId(null);
    try {
      await api.pluginAction(p.id, p.enabled ? "disable" : "enable", activeSoulId ?? undefined);
      await loadPlugins(activeSoulId ?? undefined);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setBusyId(null);
    }
  }

  async function handleRemove(p: PluginInfo) {
    setBusyId(p.id);
    setOpenMenuId(null);
    try {
      await api.removePlugin(p.id);
      await loadPlugins(activeSoulId ?? undefined);
      toast("ok", t.saved);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setBusyId(null);
    }
  }

  if (!open || typeof document === "undefined") return null;

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby={titleId}
      data-testid="plugins-directory-page"
      className="fixed inset-0 z-50 flex flex-col bg-canvas text-fg"
    >
      <header className="flex flex-wrap items-center gap-3 border-b border-border bg-surface/60 px-4 py-3 sm:px-6">
        <Button type="button" variant="ghost" size="sm" onClick={onClose}>
          <ArrowLeft className="size-4" aria-hidden="true" />
          {t.backToApp}
        </Button>
        <h1 id={titleId} className="text-base font-semibold text-fg">
          {isManagedMode ? t.connectors : t.plugins}
        </h1>
        <div
          role="tablist"
          aria-label={t.settingsGroupPlugins}
          className="flex rounded-full border border-border bg-surface2 p-0.5"
        >
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === "plugins"}
            onClick={() => setActiveTab("plugins")}
            className={cn(
              "rounded-full px-3 py-1 text-xs font-medium transition-colors",
              activeTab === "plugins" ? "bg-surface text-fg shadow-xs" : "text-mutedfg hover:text-fg",
            )}
          >
            {isManagedMode ? t.connectors : t.plugins}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === "mcp"}
            onClick={() => setActiveTab("mcp")}
            className={cn(
              "rounded-full px-3 py-1 text-xs font-medium transition-colors",
              activeTab === "mcp" ? "bg-surface text-fg shadow-xs" : "text-mutedfg hover:text-fg",
            )}
          >
            MCP Servers
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === "skills"}
            onClick={() => setActiveTab("skills")}
            className={cn(
              "rounded-full px-3 py-1 text-xs font-medium transition-colors",
              activeTab === "skills" ? "bg-surface text-fg shadow-xs" : "text-mutedfg hover:text-fg",
            )}
          >
            {t.skillsTab}
          </button>
        </div>

        <div className="ml-auto flex flex-wrap items-center gap-2">
          <div className="relative w-48 sm:w-64">
            <Search className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-mutedfg" aria-hidden="true" />
            <Input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t.searchHint}
              aria-label={t.searchHint}
              className="h-8 pl-8 text-xs"
            />
          </div>
          {activeTab === "plugins" && (!isManagedMode || availableToInstall.length > 0) ? (
            <div className="relative">
              <Button
                type="button"
                size="sm"
                variant="outline"
                data-testid="plugins-add-menu-btn"
                aria-haspopup="menu"
                aria-expanded={addMenuOpen}
                onClick={() => setAddMenuOpen((v) => !v)}
              >
                <Plus className="size-3.5" aria-hidden="true" />
                {t.addPluginMenu}
                <ChevronDown className="size-3.5" aria-hidden="true" />
              </Button>
              {addMenuOpen ? (
                <div
                  role="menu"
                  data-testid="plugins-add-menu"
                  className="absolute right-0 top-full z-30 mt-1.5 w-72 rounded-xl border border-border bg-surface p-2 shadow-xl"
                >
                  {availableToInstall.length > 0 ? (
                    <div className="mb-2 space-y-1">
                      <p className="px-2 py-1 text-[11px] font-semibold uppercase tracking-wide text-mutedfg">
                        {t.officialCatalog}
                      </p>
                      {availableToInstall.map((m) => (
                        <button
                          key={m.id}
                          type="button"
                          role="menuitem"
                          onClick={() => void handleInstall({
                            id: m.id,
                            repo: m.catalog?.repo,
                            ...(m.catalog?.from_source ? { from_source: true } : {}),
                          })}
                          className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-xs text-fg2 hover:bg-surface2 hover:text-fg"
                        >
                          <PluginIcon id={m.id} name={m.displayName} iconUrl={m.iconUrl} iconSvg={m.iconSvg} size={16} />
                          <span className="min-w-0 flex-1 truncate">{m.displayName}</span>
                          <Plus className="size-3.5 shrink-0 text-mutedfg" aria-hidden="true" />
                        </button>
                      ))}
                    </div>
                  ) : null}
                  {!isManagedMode ? (
                    <form
                      className="space-y-2 border-t border-border pt-2"
                      onSubmit={(e) => {
                        e.preventDefault();
                        if (!customRepo.trim()) return;
                        void handleInstall({ repo: customRepo.trim(), ...(fromSource ? { from_source: true } : {}) });
                        setCustomRepo("");
                      }}
                    >
                      <Input
                        value={customRepo}
                        onChange={(e) => setCustomRepo(e.target.value)}
                        placeholder={t.repoPlaceholder}
                        aria-label={t.customRepo}
                        className="h-8 font-mono text-xs"
                      />
                      <label className="flex items-center gap-2 px-0.5 text-xs text-fg2">
                        <input type="checkbox" checked={fromSource} onChange={(e) => setFromSource(e.target.checked)} />
                        <span>from_source</span>
                      </label>
                      <Button type="submit" size="xs" disabled={!customRepo.trim()} className="w-full">
                        {t.install}
                      </Button>
                    </form>
                  ) : null}
                </div>
              ) : null}
            </div>
          ) : null}
        </div>
      </header>

      <div className="thin-scroll flex-1 overflow-y-auto px-4 py-6 sm:px-6">
        <div className="mx-auto max-w-4xl">
          {activeTab === "mcp" ? (
            <div data-testid="mcp-servers-tab" className="space-y-3">
              {mcpServers.filter((srv) => {
                const q = query.trim().toLowerCase();
                return !q || srv.id.toLowerCase().includes(q) || (srv.command ?? "").toLowerCase().includes(q) || (srv.url ?? "").toLowerCase().includes(q);
              }).length === 0 ? (
                <p className="py-12 text-center text-sm text-mutedfg">
                  No MCP servers configured. Add <code className="font-mono text-xs">[mcp_servers.&lt;id&gt;]</code> entries in <code className="font-mono text-xs">monoharness.toml</code>.
                </p>
              ) : (
                <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                  {mcpServers
                    .filter((srv) => {
                      const q = query.trim().toLowerCase();
                      return !q || srv.id.toLowerCase().includes(q) || (srv.command ?? "").toLowerCase().includes(q) || (srv.url ?? "").toLowerCase().includes(q);
                    })
                    .map((srv) => (
                      <div
                        key={srv.id}
                        data-testid={`mcp-server-card-${srv.id}`}
                        className="flex flex-col gap-1.5 rounded-xl border border-border bg-surface p-3.5"
                      >
                        <div className="flex items-center gap-2">
                          <span className={cn("size-2 shrink-0 rounded-full", srv.enabled ? "bg-ok" : "bg-silver")} />
                          <span className="truncate text-sm font-semibold text-fg">{srv.id}</span>
                          <span className="ml-auto rounded-full border border-border bg-surface2 px-2 py-0.5 font-mono text-[10px] text-fg2">
                            {srv.transport}
                          </span>
                        </div>
                        <p className="truncate font-mono text-xs text-mutedfg">
                          {srv.transport === "streamable_http" ? srv.url : [srv.command, ...srv.args].filter(Boolean).join(" ")}
                        </p>
                        {srv.assistant_scope ? (
                          <span className="w-fit rounded-full border border-border bg-surface2 px-2 py-0.5 text-[10px] text-fg2">
                            scope: {srv.assistant_scope}
                          </span>
                        ) : null}
                      </div>
                    ))}
                </div>
              )}
            </div>
          ) : activeTab === "plugins" ? (
            items.length === 0 ? (
              <p className="py-12 text-center text-sm text-mutedfg">{t.noResults}</p>
            ) : (
              <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                {items.map((item) => {
                  const installed = item.installed;
                  const menuOpen = openMenuId === item.key;
                  const isBusy = busyId === item.id;
                  return (
                    <div
                      key={item.key}
                      data-testid={`directory-card-${item.id}`}
                      className="relative flex items-center gap-3 rounded-xl border border-border bg-surface p-3.5 transition-colors hover:border-borderstrong"
                    >
                      <PluginIcon
                        id={item.id}
                        name={item.displayName}
                        iconUrl={item.iconUrl}
                        iconSvg={item.iconSvg}
                        size={28}
                      />
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-2">
                          <span className="truncate text-sm font-semibold text-fg">{item.displayName}</span>
                          {installed ? (
                            <span
                              className={cn(
                                "size-2 shrink-0 rounded-full",
                                installed.status === "running" ? "bg-ok" : installed.status === "error" ? "bg-err" : "bg-silver",
                              )}
                              aria-hidden="true"
                            />
                          ) : null}
                        </div>
                        {item.description ? (
                          <p className="truncate text-xs text-mutedfg">{item.description}</p>
                        ) : null}
                      </div>

                      {!installed && item.catalog ? (
                        <Button
                          type="button"
                          size="icon-sm"
                          variant="outline"
                          disabled={isBusy}
                          aria-label={`${t.install} ${item.displayName}`}
                          title={t.install}
                          onClick={() => void handleInstall({
                            id: item.catalog!.id,
                            repo: item.catalog!.repo,
                            ...(item.catalog!.from_source ? { from_source: true } : {}),
                          })}
                        >
                          <Plus className="size-4" />
                        </Button>
                      ) : installed ? (
                        <div className="relative shrink-0">
                          <Button
                            type="button"
                            size="icon-sm"
                            variant="ghost"
                            disabled={isBusy}
                            aria-haspopup="menu"
                            aria-expanded={menuOpen}
                            aria-label={`${t.moreActions}: ${item.displayName}`}
                            title={t.moreActions}
                            onClick={() => setOpenMenuId(menuOpen ? null : item.key)}
                          >
                            <MoreHorizontal className="size-4" />
                          </Button>
                          {menuOpen ? (
                            <div
                              role="menu"
                              className="absolute right-0 top-full z-30 mt-1 w-44 rounded-xl border border-border bg-surface p-1 shadow-xl"
                            >
                              {!installed.managed ? (
                                <button
                                  type="button"
                                  role="menuitem"
                                  onClick={() => void handleToggle(installed)}
                                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs text-fg2 hover:bg-surface2 hover:text-fg"
                                >
                                  <Check className="size-3.5" aria-hidden="true" />
                                  {installed.enabled ? t.disable : t.enable}
                                </button>
                              ) : null}
                              <button
                                type="button"
                                role="menuitem"
                                onClick={() => {
                                  setOpenMenuId(null);
                                  onClose();
                                  setSettings(true, activeSoulId ?? "global", "plugins");
                                }}
                                className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs text-fg2 hover:bg-surface2 hover:text-fg"
                              >
                                <SettingsIcon className="size-3.5" aria-hidden="true" />
                                {t.pluginSettingsBtn}
                              </button>
                              {!isManagedMode && !installed.managed ? (
                                <button
                                  type="button"
                                  role="menuitem"
                                  onClick={() => void handleRemove(installed)}
                                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs text-err hover:bg-err/10"
                                >
                                  {t.removePlugin}
                                </button>
                              ) : null}
                            </div>
                          ) : null}
                        </div>
                      ) : null}
                    </div>
                  );
                })}
              </div>
            )
          ) : (
            <div className="space-y-6">
              <section data-testid="custom-skills-section" className="space-y-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <h2 className="text-sm font-semibold text-fg">{t.customSkillsTitle}</h2>
                  <div className="flex items-center gap-2">
                    <input
                      ref={mdInputRef}
                      type="file"
                      accept=".md,.markdown,.txt"
                      className="hidden"
                      aria-label={t.importMarkdown}
                      onChange={(e) => {
                        void handleImportMarkdown(e.target.files?.[0]);
                        e.target.value = "";
                      }}
                    />
                    <Button type="button" size="xs" variant="outline" onClick={() => mdInputRef.current?.click()}>
                      <Upload className="size-3.5" aria-hidden="true" />
                      {t.importMarkdown}
                    </Button>
                    <Button type="button" size="xs" data-testid="new-skill-btn" onClick={openCreateSkill}>
                      <Plus className="size-3.5" aria-hidden="true" />
                      {t.newSkill}
                    </Button>
                  </div>
                </div>
                {customSkills.length === 0 ? (
                  <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-border bg-surface2/30 px-6 py-8 text-center">
                    <Sparkles className="size-5 text-mutedfg" aria-hidden="true" />
                    <p className="mt-2 text-sm text-mutedfg">{t.noSkillsYet}</p>
                  </div>
                ) : (
                  <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                    {customSkills
                      .filter((sk) => !query.trim() || `${sk.name} ${sk.description ?? ""} ${(sk.tags ?? []).join(" ")}`.toLowerCase().includes(query.trim().toLowerCase()))
                      .map((sk) => (
                        <div
                          key={sk.slug}
                          data-testid={`custom-skill-${sk.slug}`}
                          className="flex items-start gap-3 rounded-xl border border-border bg-surface p-3.5"
                        >
                          <div className="min-w-0 flex-1 space-y-1">
                            <div className="flex items-center gap-2">
                              <span className="truncate text-sm font-semibold text-fg">{sk.name}</span>
                              <span className="font-mono text-[10px] text-mutedfg">{sk.slug}</span>
                            </div>
                            {sk.description ? <p className="line-clamp-2 text-xs text-mutedfg">{sk.description}</p> : null}
                            {sk.tags?.length ? (
                              <div className="flex flex-wrap gap-1 pt-0.5">
                                {sk.tags.map((tag) => (
                                  <span key={tag} className="rounded-full border border-border bg-surface2 px-2 py-px text-[10px] text-fg2">{tag}</span>
                                ))}
                              </div>
                            ) : null}
                          </div>
                          <div className="flex shrink-0 items-center gap-1">
                            <button
                              type="button"
                              role="switch"
                              aria-checked={sk.enabled}
                              aria-label={sk.name}
                              disabled={busyId === sk.slug}
                              onClick={() => void toggleCustomSkill(sk)}
                              className={cn(
                                "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors",
                                sk.enabled ? "border-fg bg-fg" : "border-borderstrong bg-surface2",
                              )}
                            >
                              <span
                                className={cn(
                                  "block size-3.5 rounded-full shadow-xs transition-transform",
                                  sk.enabled ? "translate-x-[18px] bg-canvas" : "translate-x-[2px] bg-fg/70",
                                )}
                              />
                            </button>
                            <Button
                              type="button"
                              size="icon-sm"
                              variant="ghost"
                              aria-label={`${t.editSkill}: ${sk.name}`}
                              onClick={() => openEditSkill(sk)}
                            >
                              <Pencil className="size-3.5 text-mutedfg" />
                            </Button>
                            <Button
                              type="button"
                              size="icon-sm"
                              variant="ghost"
                              aria-label={`${t.removePlugin}: ${sk.name}`}
                              onClick={() => void handleDeleteSkill(sk.slug)}
                            >
                              <Trash2 className="size-3.5 text-mutedfg hover:text-err" />
                            </Button>
                          </div>
                        </div>
                      ))}
                  </div>
                )}
              </section>

              <section data-testid="plugin-skills-section" className="space-y-3">
                <h2 className="text-sm font-semibold text-fg">{t.pluginSkillsTitle}</h2>
                {pluginSkills.length === 0 ? (
                  <p className="text-xs text-mutedfg">{t.noResults}</p>
                ) : (
                  <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                    {pluginSkills
                      .filter((sk) => !query.trim() || `${sk.name} ${sk.plugin_id ?? ""} ${sk.description ?? ""} ${(sk.tags ?? []).join(" ")}`.toLowerCase().includes(query.trim().toLowerCase()))
                      .map((sk) => (
                        <div
                          key={sk.slug}
                          data-testid={`plugin-skill-${sk.slug}`}
                          className="flex items-start gap-3 rounded-xl border border-border bg-surface p-3.5"
                        >
                          <div className="min-w-0 flex-1 space-y-1">
                            <div className="flex flex-wrap items-center gap-2">
                              <span className="truncate text-sm font-semibold text-fg">{sk.name}</span>
                              {sk.plugin_id ? (
                                <span
                                  data-testid="plugin-skill-badge"
                                  className="rounded-full border border-border bg-surface2 px-2 py-px font-mono text-[10px] text-fg2"
                                >
                                  {sk.plugin_id}
                                </span>
                              ) : null}
                            </div>
                            {sk.description ? <p className="line-clamp-2 text-xs text-mutedfg">{sk.description}</p> : null}
                          </div>
                          <div className="flex shrink-0 items-center gap-1">
                            <button
                              type="button"
                              role="switch"
                              aria-checked={sk.enabled}
                              aria-label={sk.name}
                              disabled={busyId === sk.slug}
                              onClick={() => void toggleCustomSkill({ ...sk, source: "plugin" })}
                              className={cn(
                                "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors",
                                sk.enabled ? "border-fg bg-fg" : "border-borderstrong bg-surface2",
                              )}
                            >
                              <span
                                className={cn(
                                  "block size-3.5 rounded-full shadow-xs transition-transform",
                                  sk.enabled ? "translate-x-[18px] bg-canvas" : "translate-x-[2px] bg-fg/70",
                                )}
                              />
                            </button>
                            <Button
                              type="button"
                              size="icon-sm"
                              variant="ghost"
                              aria-label={`${t.viewSkill}: ${sk.name}`}
                              title={t.viewSkill}
                              onClick={() => setViewingSkill(sk)}
                            >
                              <Eye className="size-3.5 text-mutedfg" />
                            </Button>
                            <Button
                              type="button"
                              size="icon-sm"
                              variant="ghost"
                              aria-label={`${t.customizeSkill}: ${sk.name}`}
                              title={t.customizeSkill}
                              onClick={() => openCustomizePluginSkill(sk)}
                            >
                              <Copy className="size-3.5 text-mutedfg" />
                            </Button>
                          </div>
                        </div>
                      ))}
                  </div>
                )}
              </section>

              <section data-testid="learned-skills-section" className="space-y-3">
                <h2 className="text-sm font-semibold text-fg">{t.learnedSkillsTitle}</h2>
                {learnedSkills.length === 0 ? (
                  <p className="text-xs text-mutedfg">{t.noResults}</p>
                ) : (
                  <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                    {learnedSkills
                      .filter((sk) => !query.trim() || `${sk.title} ${sk.summary ?? ""}`.toLowerCase().includes(query.trim().toLowerCase()))
                      .map((sk) => (
                        <div
                          key={sk.id}
                          data-testid={`learned-skill-${sk.id}`}
                          className="flex flex-col justify-between gap-2.5 rounded-xl border border-border bg-surface p-3.5"
                        >
                          <div className="space-y-1">
                            <div className="flex items-center justify-between gap-2">
                              <span className="truncate text-sm font-semibold text-fg">{sk.title}</span>
                              <span className="shrink-0 rounded-full border border-border bg-surface2 px-2 py-px text-[10px] font-medium text-fg2">
                                {sk.lifecycle}
                              </span>
                            </div>
                            {sk.summary ? <p className="text-xs text-mutedfg">{sk.summary}</p> : null}
                            {sk.success_count !== undefined || sk.success_rate !== undefined ? (
                              <p className="font-mono text-[11px] text-fg2">
                                {sk.success_rate !== undefined ? `${Math.round(sk.success_rate * 100)}%` : ""}
                                {sk.success_count !== undefined ? ` (${sk.success_count} ok${sk.failure_count ? ` / ${sk.failure_count} fail` : ""})` : ""}
                              </p>
                            ) : null}
                          </div>
                          <div className="flex justify-end">
                            {sk.promoted_slug ? (
                              <span className="rounded-full border border-ok/40 bg-ok/10 px-2.5 py-0.5 text-[11px] font-medium text-ok">
                                {t.promotedBadge}
                              </span>
                            ) : (
                              <Button
                                type="button"
                                size="xs"
                                variant="outline"
                                disabled={busyId === sk.id}
                                onClick={() => void handlePromoteLearned(sk.id)}
                              >
                                <ArrowUpRight className="size-3.5" aria-hidden="true" />
                                {t.promoteSkill}
                              </Button>
                            )}
                          </div>
                        </div>
                      ))}
                  </div>
                )}
              </section>

              {skillEntries.length > 0 ? (
                <section className="space-y-3">
                  <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                    {skillEntries.map((sk) => (
                      <div
                        key={sk.id}
                        data-testid={`skill-card-${sk.id}`}
                        className="flex items-center gap-3 rounded-xl border border-border bg-surface p-3.5"
                      >
                        <Sparkles className="size-4 shrink-0 text-fg2" aria-hidden="true" />
                        <div className="min-w-0 flex-1">
                          <p className="truncate text-sm font-medium capitalize text-fg">{sk.title}</p>
                          <p className="truncate text-xs text-mutedfg">{sk.source}</p>
                        </div>
                        <span className="shrink-0 rounded-full border border-border bg-surface2 px-2 py-0.5 text-[11px] text-fg2">
                          {sk.enabled ? t.activeStatus : t.inactiveStatus}
                        </span>
                      </div>
                    ))}
                  </div>
                </section>
              ) : null}
            </div>
          )}
        </div>
      </div>

      <Modal
        open={Boolean(viewingSkill)}
        onClose={() => setViewingSkill(null)}
        title={viewingSkill ? `${viewingSkill.name} — SKILL.md` : t.viewSkill}
        wide
      >
        {viewingSkill ? (
          <div data-testid="skill-view-modal" className="space-y-3 px-5 py-4">
            <div className="flex flex-wrap items-center gap-2 text-xs text-mutedfg">
              <span className="font-mono">{viewingSkill.slug}</span>
              {viewingSkill.plugin_id ? (
                <span className="rounded-full border border-border bg-surface2 px-2 py-px font-mono text-[10px] text-fg2">
                  {viewingSkill.plugin_id}
                </span>
              ) : null}
            </div>
            {viewingSkill.description ? <p className="text-xs text-fg2">{viewingSkill.description}</p> : null}
            <pre className="thin-scroll max-h-80 overflow-auto whitespace-pre-wrap rounded-xl border border-border bg-surface2/50 p-3 font-mono text-xs text-fg">
              {viewingSkill.content}
            </pre>
            <div className="flex justify-end gap-2 pt-1">
              <Button type="button" size="sm" variant="outline" onClick={() => setViewingSkill(null)}>{t.close}</Button>
              <Button type="button" size="sm" onClick={() => openCustomizePluginSkill(viewingSkill)}>
                <Copy className="size-3.5" aria-hidden="true" />
                {t.customizeSkill}
              </Button>
            </div>
          </div>
        ) : null}
      </Modal>
      <Modal
        open={skillModalOpen}
        onClose={() => setSkillModalOpen(false)}
        title={editingSkill ? t.editSkill : t.newSkill}
        wide
      >
        <form
          data-testid="skill-editor-modal"
          className="space-y-3 px-5 py-4"
          onSubmit={(e) => {
            e.preventDefault();
            void saveSkillModal();
          }}
        >
          <label className="block space-y-1">
            <span className="text-xs font-medium text-fg">{t.skillName}</span>
            <Input value={skillNameDraft} onChange={(e) => setSkillNameDraft(e.target.value)} required />
          </label>
          <label className="block space-y-1">
            <span className="text-xs font-medium text-fg">{t.skillDescription}</span>
            <Input value={skillDescDraft} onChange={(e) => setSkillDescDraft(e.target.value)} />
          </label>
          <label className="block space-y-1">
            <span className="text-xs font-medium text-fg">{t.skillTags}</span>
            <Input value={skillTagsDraft} onChange={(e) => setSkillTagsDraft(e.target.value)} placeholder="ops, deploy" />
          </label>
          <label className="block space-y-1">
            <span className="text-xs font-medium text-fg">{t.skillContent}</span>
            <Textarea
              value={skillContentDraft}
              onChange={(e) => setSkillContentDraft(e.target.value)}
              rows={8}
              className="font-mono text-xs"
              required
            />
          </label>
          <div className="flex justify-end gap-2 pt-2">
            <Button type="button" size="sm" variant="outline" onClick={() => setSkillModalOpen(false)}>{t.cancel}</Button>
            <Button type="submit" size="sm" disabled={!skillNameDraft.trim() || !skillContentDraft.trim()}>{t.save}</Button>
          </div>
        </form>
      </Modal>
    </div>,
    document.body,
  );
}
