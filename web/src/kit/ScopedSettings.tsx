import { AnimatePresence, motion } from "motion/react";
import { ArrowLeft, Check, CheckCircle2, ChevronDown, ChevronRight, Copy, Eye, EyeOff, Loader2, Lock, Plus, Settings as SettingsIcon, Trash2, X, XCircle } from "lucide-react";
import QRCode from "qrcode";
import { useEffect, useId, useMemo, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { DICTS } from "../i18n";
import { BOT_SETTINGS_TABS, CONTRIBUTION_SURFACES, GLOBAL_SETTINGS_TABS, useStore, type DeploymentMode, type SettingsTab } from "../store";
import { LightbulbGuide } from "./settings/Lightbulb";
import { SchemaForm, fuzzyScore } from "./settings/SchemaForm";
import { RbacMatrix } from "./settings/RbacMatrix";
import { RuntimeHub } from "./settings/RuntimeHub";
import { ResetModal } from "./settings/ResetModal";
import { PluginWebviewHost } from "./PluginWebviewHost";
import { PluginIcon, getPluginDisplayName } from "./PluginIcon";
import { ProviderLogo, formatModelName, formatProviderName } from "./ProviderBrand";
import { TimezonePicker } from "./TimezonePicker";
import type { LocaleSetting, MarketplaceEntry, PluginConfigField, PluginInfo, SettingDescriptor, ThemeSetting } from "../api/types";
import { contributionVisibilityKey } from "../api/types";
import { APPROVAL_PRESETS, detectPreset, valveValue, type ApprovalPreset } from "./approvalMode";
import { useConfig } from "./useConfig";
import { useMonoApi } from "./MonoClientProvider";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { Separator } from "./ui/separator";
import { Textarea } from "./ui/textarea";
import { cn, effortOptionsForModel } from "../lib/utils";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

const ALL_TABS: { id: SettingsTab; labelKey: "tabAppearance" | "tabSoul" | "tabModel" | "tabValve" | "tabRbac" | "tabProviders" | "tabPlugins" | "tabRuntime"; guideKey: "guideAppearance" | "guideSoul" | "guideModel" | "guideValve" | "guideRbac" | "guideProviders" | "guidePlugins" | "guideRuntime" }[] = [
  { id: "appearance", labelKey: "tabAppearance", guideKey: "guideAppearance" },
  { id: "soul", labelKey: "tabSoul", guideKey: "guideSoul" },
  { id: "model", labelKey: "tabModel", guideKey: "guideModel" },
  { id: "valve", labelKey: "tabValve", guideKey: "guideValve" },
  { id: "rbac", labelKey: "tabRbac", guideKey: "guideRbac" },
  { id: "providers", labelKey: "tabProviders", guideKey: "guideProviders" },
  { id: "plugins", labelKey: "tabPlugins", guideKey: "guidePlugins" },
  { id: "runtime", labelKey: "tabRuntime", guideKey: "guideRuntime" },
];

function Field({ label, hint, children }: { label: string; hint?: string; children: ReactNode }) {
  return (
    <label className="block space-y-1.5">
      <span className="text-sm font-medium text-fg">{label}</span>
      {children}
      {hint ? <span className="block text-xs text-mutedfg">{hint}</span> : null}
    </label>
  );
}

const selectCls =
  "h-8 w-full rounded-lg border border-border bg-surface px-2 text-sm text-fg outline-none focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring";

/**
 * Scoped settings (Global vs per-Soul) with animated tab indicator.
 * Composition: `visibleTabs` lets a consumer render a
 * sleeker subset; `headerSlot` injects consumer chrome.
 */
export function ScopedSettings({
  visibleTabs,
  headerSlot,
  deploymentMode,
}: {
  visibleTabs?: SettingsTab[];
  headerSlot?: ReactNode;
  deploymentMode?: DeploymentMode;
}) {
  const t = useT();
  const storeDeploymentMode = useStore((s) => s.deploymentMode);
  const isManagedMode = (deploymentMode ?? storeDeploymentMode) === "managed";
  const open = useStore((s) => s.settingsOpen);
  const setSettings = useStore((s) => s.setSettings);
  const scope = useStore((s) => s.settingsScope);
  const tab = useStore((s) => s.settingsTab);
  const souls = useStore((s) => s.souls);
  const toast = useStore((s) => s.toast);

  // Exact TUI scope tabs (crates/tui/src/settings.rs tabs_for_scope):
  // Global = Appearance/Model/Providers/Plugins/Runtime;
  // Per-Bot = Soul & Brain/Model/Valve/RBAC/Plugins.
  const scopeTabs = scope === "global" ? GLOBAL_SETTINGS_TABS : BOT_SETTINGS_TABS;
  const effectiveVisibleTabs = visibleTabs ?? (
    isManagedMode
      ? ALL_TABS.map((x) => x.id).filter((id) => id !== "providers" && id !== "runtime")
      : undefined
  );
  const tabs = useMemo(
    () => ALL_TABS.filter((x) => scopeTabs.includes(x.id) && (!effectiveVisibleTabs || effectiveVisibleTabs.includes(x.id))),
    [scopeTabs.join(","), effectiveVisibleTabs?.join(",")],
  );
  const activeTabDef = tabs.find((x) => x.id === tab) ?? tabs[0];
  const renderedTab = activeTabDef?.id ?? tab;
  const getTabLabel = (x: (typeof ALL_TABS)[number]) => (isManagedMode && x.id === "plugins" ? t.tabConnectors : t[x.labelKey]);
  const getTabGuide = (x: (typeof ALL_TABS)[number]) => (isManagedMode && x.id === "plugins" ? t.guideConnectors : t[x.guideKey]);
  const settingsQuery = useStore((s) => s.settingsQuery);
  const setSettingsQuery = useStore((s) => s.setSettingsQuery);
  const soulId = scope !== "global" ? scope : undefined;
  const scopedSoul = souls.find((s) => s.id === soulId);
  const close = () => setSettings(false);
  const titleId = useId();
  const api = useMonoApi();
  const [schemaRows, setSchemaRows] = useState<SettingDescriptor[]>([]);
  useEffect(() => {
    if (!open) return;
    let alive = true;
    void api.getConfigSchema().then((s) => { if (alive) setSchemaRows(s.settings); }).catch(() => undefined);
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") setSettings(false); };
    window.addEventListener("keydown", onKey);
    return () => { alive = false; window.removeEventListener("keydown", onKey); };
  }, [api, open, setSettings]);
  const sectionTabs: Record<string, SettingsTab> = { appearance: "appearance", soul: "soul", embeddings: "soul", model: "model", valve: "valve", rbac: "rbac", providers: "providers", plugins: "plugins", runtime: "runtime", identity: "runtime" };
  const searchMatches = useMemo(() => {
    const q = settingsQuery.trim();
    if (!q) return [];
    return schemaRows
      .filter((d) => { const tabId = sectionTabs[d.section]; return tabId ? tabs.some((x) => x.id === tabId) : false; })
      .map((d) => ({ d, tab: sectionTabs[d.section], score: fuzzyScore(q, `${d.label} ${d.key} ${d.description} ${d.subsection}`) }))
      .filter((x) => x.score != null)
      .sort((a, b) => (b.score ?? 0) - (a.score ?? 0))
      .slice(0, 8);
  }, [settingsQuery, schemaRows, tabs]);

  const tabGroups = useMemo(() => {
    const defs: Array<{ label: string; ids: SettingsTab[] }> = [
      { label: t.settingsGroupGeneral, ids: ["appearance", "soul"] },
      { label: t.settingsGroupAi, ids: ["model", "providers", "valve", "rbac"] },
      { label: t.settingsGroupPlugins, ids: ["plugins"] },
      { label: t.settingsGroupSystem, ids: ["runtime"] },
    ];
    return defs
      .map((g) => ({ label: g.label, items: tabs.filter((x) => g.ids.includes(x.id)) }))
      .filter((g) => g.items.length > 0);
  }, [tabs, t.settingsGroupGeneral, t.settingsGroupAi, t.settingsGroupPlugins, t.settingsGroupSystem]);

  if (!open || typeof document === "undefined") return null;

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby={titleId}
      data-testid="fullpage-settings"
      className="fixed inset-0 z-50 flex flex-col bg-canvas text-fg md:flex-row"
    >
      <aside className="flex w-full shrink-0 flex-col border-b border-border bg-surface/60 md:w-64 md:border-b-0 md:border-r">
        <div className="flex items-center justify-between gap-2 border-b border-border/60 px-4 py-3">
          <Button type="button" variant="ghost" size="sm" onClick={close} className="-ml-2">
            <ArrowLeft className="size-4" aria-hidden="true" />
            <span>{t.backToApp}</span>
          </Button>
          <h2 id={titleId} className="text-sm font-semibold text-fg">{t.settings}</h2>
        </div>

        <div className="space-y-3 px-4 py-3">
          <Input
            value={settingsQuery}
            onChange={(e) => setSettingsQuery(e.target.value)}
            placeholder={t.settingsSearch}
            aria-label={t.settingsSearch}
            data-testid="settings-search"
            className="h-8 text-xs"
          />
          <div>
            <p className="mb-1.5 text-[11px] font-semibold uppercase tracking-wide text-mutedfg">{t.scopeLabel}</p>
            <div className="flex flex-wrap gap-1 rounded-xl border border-border bg-surface2 p-1" role="tablist" aria-label={t.scopeLabel}>
              <ScopePill active={scope === "global"} label={t.scopeGlobal} onClick={() => setSettings(true, "global", "appearance")} />
              {souls.map((s) => (
                <ScopePill key={s.id} active={scope === s.id} label={s.name} onClick={() => setSettings(true, s.id, "soul")} />
              ))}
            </div>
          </div>
          {headerSlot}
        </div>

        <nav className="thin-scroll flex-1 overflow-x-auto md:overflow-y-auto px-3 pb-3">
          <div
            className="no-scrollbar flex flex-row gap-1 overflow-x-auto md:flex-col md:gap-4 md:overflow-visible"
            role="tablist"
            aria-label={t.settings}
          >
            {tabGroups.map((group) => (
              <div key={group.label} className="flex shrink-0 flex-row items-center gap-1 md:flex-col md:items-stretch md:gap-0.5">
                <p className="hidden px-2.5 pb-1 text-[11px] font-semibold uppercase tracking-wide text-mutedfg md:block">
                  {group.label}
                </p>
                {group.items.map((x) => {
                  const selected = renderedTab === x.id;
                  return (
                    <button
                      key={x.id}
                      type="button"
                      role="tab"
                      aria-selected={selected}
                      onClick={() => setSettings(true, scope, x.id)}
                      className={cn(
                        "shrink-0 rounded-lg px-2.5 py-2 text-left text-[13px] font-medium transition-colors whitespace-nowrap",
                        selected
                          ? "bg-surface2 text-fg shadow-2xs"
                          : "text-fg2 hover:bg-surface2/60 hover:text-fg",
                      )}
                    >
                      {getTabLabel(x)}
                    </button>
                  );
                })}
              </div>
            ))}
          </div>
        </nav>
      </aside>

      <div className="thin-scroll min-w-0 flex-1 overflow-y-auto px-4 py-6 sm:px-8 sm:py-8">
        <div className="mx-auto max-w-3xl">
          {settingsQuery.trim() ? (
            <div className="mb-6" data-testid="settings-search-results">
              {searchMatches.length === 0 ? (
                <p className="text-sm text-mutedfg">{t.noResults}</p>
              ) : (
                <div className="space-y-1">
                  {searchMatches.map(({ d, tab }) => (
                    <button
                      key={d.key}
                      type="button"
                      onClick={() => { setSettingsQuery(d.label); setSettings(true, scope, tab); }}
                      className="flex w-full items-center gap-2 rounded-lg border border-border bg-surface2/40 px-3 py-2 text-left hover:bg-surface2"
                    >
                      <span className="min-w-0 flex-1 truncate text-sm text-fg">{d.label}</span>
                      <span className="shrink-0 rounded-full border border-border bg-surface px-2 py-0.5 text-[11px] text-mutedfg">
                        {(() => {
                          const def = ALL_TABS.find((x) => x.id === tab) ?? ALL_TABS[0];
                          return getTabLabel(def);
                        })()}
                      </span>
                    </button>
                  ))}
                </div>
              )}
            </div>
          ) : null}

          <AnimatePresence mode="wait" initial={false}>
            <motion.div key={renderedTab} initial={{ opacity: 0, y: 6 }} animate={{ opacity: 1, y: 0 }} exit={{ opacity: 0, y: -4 }} transition={{ duration: 0.18 }}>
              {activeTabDef ? (
                <div className="mb-4">
                  <h3 className="mb-2 text-lg font-semibold text-fg">{getTabLabel(activeTabDef)}</h3>
                  <LightbulbGuide text={getTabGuide(activeTabDef)} />
                </div>
              ) : null}
              {renderedTab === "appearance" ? (
                <>
                  <AppearanceTab />
                  <GlobalSchemaExtra sections={["appearance"]} excludeKeys={["appearance.theme"]} />
                </>
              ) : null}
              {renderedTab === "soul" ? <SoulTab soulId={soulId} soulName={scopedSoul?.name} /> : null}
              {renderedTab === "model" ? (
                <>
                  <ModelTab soulId={soulId} />
                  <ModelSchemaExtra soulId={soulId} />
                </>
              ) : null}
              {renderedTab === "valve" ? (
                <>
                  <ValveTab soulId={soulId} isManagedMode={isManagedMode} />
                  <ValveSchemaExtra soulId={soulId} />
                </>
              ) : null}
              {renderedTab === "rbac" ? <RbacMatrix /> : null}
              {renderedTab === "providers" ? <ProvidersTab /> : null}
              {renderedTab === "plugins" ? (
                <PluginsTab
                  soulId={soulId}
                  isManagedMode={isManagedMode}
                  onSaved={() => toast("ok", t.saved)}
                  onError={(m) => toast("err", m)}
                />
              ) : null}
              {renderedTab === "runtime" ? (
                <>
                  <RuntimeHub />
                  <GlobalSchemaExtra sections={["runtime", "identity"]} />
                </>
              ) : null}
            </motion.div>
          </AnimatePresence>
        </div>
      </div>
    </div>,
    document.body,
  );
}

function ScopePill({ active, label, onClick }: { active: boolean; label: string; onClick: () => void }) {
  return (
    <button
      type="button"
      role="tab"
      aria-selected={active}
      onClick={onClick}
      className={cn(
        "relative rounded-full px-3 py-1 text-[13px] font-medium transition-colors",
        active ? "bg-accent text-accentfg shadow-2xs" : "text-fg2 hover:text-fg",
      )}
    >
      <span className="relative">{label}</span>
    </button>
  );
}

function GlobalSchemaExtra({ sections, excludeKeys }: { sections: string[]; excludeKeys?: string[] }) {
  const { config } = useConfig(undefined);
  return (
    <div className="mt-5">
      <SchemaForm sections={sections} config={config} excludeKeys={excludeKeys} />
    </div>
  );
}

function ModelSchemaExtra({ soulId }: { soulId?: string }) {
  const { config } = useConfig(soulId);
  return (
    <div className="mt-5">
      <SchemaForm
        sections={["model"]}
        soulId={soulId}
        config={config}
        excludeKeys={[
          "model.provider",
          "model.model",
          "model.reasoning_effort",
          "model.fallback_targets",
          "model.fallback.targets",
          "model.fallback.failure_threshold",
          "model.fallback.cooldown_secs",
        ]}
      />
    </div>
  );
}

function ValveSchemaExtra({ soulId }: { soulId?: string }) {
  const { config } = useConfig(soulId);
  return (
    <div className="mt-5">
      <SchemaForm sections={["valve"]} soulId={soulId} config={config} excludeKeys={["valve.mode", "valve.pending_approval", "valve.chain_brake", "valve.quiet_hours", "valve.quiet_hours_start", "valve.quiet_hours_end", "valve.max_chain_wakes"]} />
    </div>
  );
}

function AppearanceTab() {
  const t = useT();
  const toast = useStore((s) => s.toast);
  const theme = useStore((s) => s.theme);
  const setTheme = useStore((s) => s.setTheme);
  const localeSetting = useStore((s) => s.localeSetting);
  const setLocale = useStore((s) => s.setLocale);
  const notificationsEnabled = useStore((s) => s.notificationsEnabled);
  const setNotificationsEnabled = useStore((s) => s.setNotificationsEnabled);
  const [notifPerm, setNotifPerm] = useState<NotificationPermission | "unsupported">(() =>
    typeof Notification !== "undefined" ? Notification.permission : "unsupported",
  );
  const { config, save, loaded } = useConfig(undefined);
  const cfgSoul = config.soul && typeof config.soul === "object" ? (config.soul as Record<string, unknown>) : {};
  const savedTimezone =
    (typeof cfgSoul.timezone === "string" && cfgSoul.timezone) ||
    (typeof config.timezone === "string" && config.timezone) ||
    "";
  const [timezone, setTimezone] = useState("");

  useEffect(() => {
    if (loaded && savedTimezone) setTimezone(savedTimezone);
  }, [loaded, savedTimezone]);

  async function handleTimezoneChange(nextTz: string) {
    setTimezone(nextTz);
    try {
      await save({ soul: { timezone: nextTz } });
      if (savedTimezone && savedTimezone !== "UTC") {
        toast("ok", t.saved);
      }
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    }
  }

  const pillCls = (active: boolean) => cn(
    "rounded-full px-3 py-1 text-[13px] font-medium transition-colors",
    active ? "bg-accent text-accentfg shadow-2xs" : "text-fg2 hover:text-fg",
  );
  return (
    <div className="divide-y divide-border/60">
      <fieldset className="flex flex-col gap-3 py-4 sm:flex-row sm:items-center sm:justify-between">
        <legend className="text-sm font-medium text-fg">{t.theme}</legend>
        <div className="inline-flex flex-wrap gap-1 rounded-full border border-border bg-surface2 p-1" role="radiogroup" aria-label={t.theme}>
          {(["light", "dark", "system"] as ThemeSetting[]).map((v) => (
            <button key={v} type="button" role="radio" aria-checked={theme === v} className={pillCls(theme === v)} onClick={() => setTheme(v)}>
              {v === "light" ? t.light : v === "dark" ? t.dark : t.system}
            </button>
          ))}
        </div>
      </fieldset>
      <fieldset className="flex flex-col gap-3 py-4 sm:flex-row sm:items-center sm:justify-between">
        <legend className="text-sm font-medium text-fg">{t.language}</legend>
        <div className="inline-flex flex-wrap gap-1 rounded-full border border-border bg-surface2 p-1" role="radiogroup" aria-label={t.language}>
          {(["auto", "en", "id"] as LocaleSetting[]).map((v) => (
            <button key={v} type="button" role="radio" aria-checked={localeSetting === v} className={pillCls(localeSetting === v)} onClick={() => setLocale(v)}>
              {v === "auto" ? `${t.auto}` : v.toUpperCase()}
            </button>
          ))}
        </div>
      </fieldset>
      <div className="flex flex-col gap-2 py-4 sm:flex-row sm:items-center sm:justify-between">
        <span className="block text-sm font-medium text-fg">{t.timezone}</span>
        <div className="w-full sm:w-72">
          <TimezonePicker
            value={timezone || savedTimezone}
            onChange={(tz) => void handleTimezoneChange(tz)}
            ariaLabel={t.timezone}
            autoDetect={loaded}
          />
        </div>
      </div>
      <div className="flex flex-col gap-3 py-4 sm:flex-row sm:items-center sm:justify-between">
        <div className="min-w-0">
          <p className="text-sm font-medium text-fg">{t.notificationsLabel}</p>
          <p className="text-xs text-mutedfg">
            {notifPerm === "denied" ? t.notificationsDeniedHint : t.notificationsHint}
          </p>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          {notifPerm === "default" ? (
            <Button
              type="button"
              size="xs"
              variant="outline"
              onClick={() => {
                void Notification.requestPermission().then((res) => setNotifPerm(res)).catch(() => undefined);
              }}
            >
              {t.enableDesktopNotifications}
            </Button>
          ) : null}
          <button
            type="button"
            role="switch"
            aria-checked={notificationsEnabled}
            aria-label={t.notificationsLabel}
            data-testid="settings-notifications-toggle"
            onClick={() => setNotificationsEnabled(!notificationsEnabled)}
            className={cn(
              "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors",
              notificationsEnabled ? "border-fg bg-fg" : "border-borderstrong bg-surface2",
            )}
          >
            <span
              className={cn(
                "block size-3.5 rounded-full shadow-xs transition-transform",
                notificationsEnabled ? "translate-x-[18px] bg-canvas" : "translate-x-[2px] bg-fg/70",
              )}
            />
          </button>
        </div>
      </div>
    </div>
  );
}

function SoulTab({ soulId, soulName }: { soulId?: string; soulName?: string }) {
  const t = useT();
  const toast = useStore((s) => s.toast);
  const updateSoul = useStore((s) => s.updateSoul);
  const souls = useStore((s) => s.souls);
  const soul = souls.find((s) => s.id === soulId);
  const { config, save } = useConfig(soulId);
  const [name, setName] = useState("");
  const [instructions, setInstructions] = useState("");
  const [timezone, setTimezone] = useState("");
  const [confirmReset, setConfirmReset] = useState(false);

  useEffect(() => {
    setName(soul?.name ?? "");
    setInstructions(soul?.instructions ?? "");
    setTimezone(soul?.timezone ?? (typeof config.timezone === "string" ? config.timezone : ""));
  }, [soulId, soul?.id]);

  async function onSave() {
    if (soul) await updateSoul(soul.id, { name, instructions, timezone });
    await save({ soul: { timezone } });
    toast("ok", t.saved);
  }

  const eventsCount = soul?.memory_events ?? Number(config.memory_events ?? 0);
  const factsCount = soul?.memory_facts ?? Number(config.memory_facts ?? 0);
  const embeddingsCount = soul?.memory_embeddings ?? Number(config.memory_embeddings ?? 0);

  return (
    <div className="space-y-4">
      {!soul ? (
        <p className="rounded-xl border border-border bg-surface2/60 px-3 py-2.5 text-sm text-fg2">{t.globalScopeHint}</p>
      ) : null}
      <Field label={t.displayName}>
        <Input value={name} onChange={(e) => setName(e.target.value)} disabled={!soul} />
      </Field>
      <Field label={t.instructions}>
        <Textarea value={instructions} onChange={(e) => setInstructions(e.target.value)} rows={5} disabled={!soul} />
      </Field>
      <div className="space-y-1.5">
        <span className="block text-sm font-medium text-fg">{t.timezone}</span>
        <TimezonePicker value={timezone} onChange={setTimezone} ariaLabel={t.timezone} />
      </div>
      <div className="rounded-xl border border-border bg-surface2/60 p-3 text-sm text-fg2" data-testid="soul-memory-stats">
        <span className="font-medium text-fg">{t.memoryStats}</span>
        {": "}
        {eventsCount.toLocaleString()} {t.memoryEvents} · {factsCount.toLocaleString()} {t.memoryFacts} · {embeddingsCount.toLocaleString()} {t.memoryEmbeddings}
        {soulName ? <> · {soulName}</> : null}
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" onClick={() => void onSave()}>{t.save}</Button>
        <Separator orientation="vertical" className="h-6" />
        <Button size="sm" variant="destructive" onClick={() => setConfirmReset(true)}>{t.resetSoulButton}</Button>
      </div>
      <ResetModal
        open={confirmReset}
        onClose={() => setConfirmReset(false)}
        soulId={soul?.id}
        soulName={soulName}
        onDone={() => { setConfirmReset(false); }}
      />
      <SoulSchemaExtra soulId={soulId} config={config} />
    </div>
  );
}

function SoulSchemaExtra({ soulId, config }: { soulId?: string; config: Record<string, unknown> }) {
  return (
    <div className="mt-2">
      <SchemaForm sections={["soul", "embeddings"]} soulId={soulId} config={config} excludeKeys={["soul.name", "soul.timezone"]} />
    </div>
  );
}

function ModelTab({ soulId }: { soulId?: string }) {
  const t = useT();
  const api = useMonoApi();
  const toast = useStore((s) => s.toast);
  const providers = useStore((s) => s.providers);
  const modelPreferences = useStore((s) => s.modelPreferences);
  const loadProviders = useStore((s) => s.loadProviders);
  const loadModelPreferences = useStore((s) => s.loadModelPreferences);
  const updateModelPreference = useStore((s) => s.updateModelPreference);
  const setProviderModels = useStore((s) => s.setProviderModels);
  const { config, save, loaded } = useConfig(soulId);
  const [routing, setRouting] = useState<Record<string, string>>({});
  const [fallbacks, setFallbacks] = useState("");
  const [breaker, setBreaker] = useState("5");
  const [cooldown, setCooldown] = useState("60");
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [openFolders, setOpenFolders] = useState<Record<string, boolean>>({});
  const [loadingFolderId, setLoadingFolderId] = useState<string | null>(null);
  const hydratedFor = useRef<string | null>(null);
  const autoFetchedModelFolders = useRef<Set<string>>(new Set());
  const [reasoningEffort, setReasoningEffort] = useState("");
  const currentModelId = (() => {
    const cfgModel = config.model && typeof config.model === "object" ? (config.model as Record<string, unknown>) : {};
    return typeof cfgModel.model === "string" ? cfgModel.model : "";
  })();
  const currentModelMeta = providers.flatMap((p) => p.models ?? []).find((m) => m.id === currentModelId);
  const availableEffortOptions = useMemo(
    () => effortOptionsForModel(currentModelMeta, reasoningEffort),
    [currentModelMeta, reasoningEffort],
  );

  useEffect(() => {
    void loadProviders();
    void loadModelPreferences();
  }, [loadProviders, loadModelPreferences]);

  useEffect(() => {
    let alive = true;
    for (const p of providers) {
      if (p.enabled === false) continue;
      if (!p.managed && !p.current) continue;
      if ((p.models?.length ?? 0) > 0) continue;
      if (autoFetchedModelFolders.current.has(p.id)) continue;
      autoFetchedModelFolders.current.add(p.id);
      void api
        .listProviderModels(p.id)
        .then((ms) => {
          if (alive && ms.length) setProviderModels(p.id, ms);
        })
        .catch(() => {
          autoFetchedModelFolders.current.delete(p.id);
        });
    }
    return () => {
      alive = false;
    };
  }, [providers, api, setProviderModels]);
  useEffect(() => {
    const hydrateKey = soulId ?? "global";
    if (!loaded || hydratedFor.current === hydrateKey) return;
    const cfgModel = config.model && typeof config.model === "object" ? (config.model as Record<string, unknown>) : {};
    const cfgFallback = cfgModel.fallback && typeof cfgModel.fallback === "object" ? (cfgModel.fallback as Record<string, unknown>) : {};
    const cfgEff = typeof cfgModel.reasoning_effort === "string"
      ? cfgModel.reasoning_effort.trim()
      : typeof config.reasoning_effort === "string"
        ? config.reasoning_effort.trim()
        : "";
    setReasoningEffort(cfgEff);
    setRouting((() => {
      const rawPurposes = cfgModel.purposes && typeof cfgModel.purposes === "object"
        ? (cfgModel.purposes as Record<string, unknown>)
        : config.purpose_routing && typeof config.purpose_routing === "object"
          ? (config.purpose_routing as Record<string, unknown>)
          : null;
      if (!rawPurposes) return {};
      const mapped: Record<string, string> = {};
      for (const [purpose, entry] of Object.entries(rawPurposes)) {
        if (typeof entry === "string" && entry.trim()) mapped[purpose] = entry;
        else if (entry && typeof entry === "object") {
          const obj = entry as Record<string, unknown>;
          const m = typeof obj.model === "string" ? obj.model.trim() : "";
          const p = typeof obj.provider === "string" ? obj.provider.trim() : "";
          if (m) mapped[purpose] = p ? `${p}/${m}` : m;
        }
      }
      return mapped;
    })());
    const rawTargets = Array.isArray(cfgFallback.targets)
      ? (cfgFallback.targets as unknown[])
      : Array.isArray(config.fallback_targets)
        ? (config.fallback_targets as unknown[])
        : [];
    setFallbacks(rawTargets.map((x) => String(x)).join("\n"));
    setBreaker(String(cfgFallback.failure_threshold ?? config.circuit_breaker_threshold ?? "5"));
    setCooldown(String(cfgFallback.cooldown_secs ?? config.circuit_breaker_cooldown_s ?? "60"));
    hydratedFor.current = hydrateKey;
  }, [config, loaded, soulId]);

  async function onEffortChange(nextEffort: string) {
    setReasoningEffort(nextEffort);
    try {
      await save({ model: { reasoning_effort: nextEffort || "auto" } });
      if (nextEffort && nextEffort !== "auto") {
        useStore.getState().setComposerEffort(nextEffort);
      }
      toast("ok", t.saved);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    }
  }

  async function onSave() {
    const purposesPayload: Record<string, { provider?: string; model: string }> = {};
    for (const [k, rawVal] of Object.entries(routing)) {
      const trimmed = rawVal.trim();
      if (!trimmed) continue;
      const slashIdx = trimmed.indexOf("/");
      if (slashIdx > 0 && !trimmed.includes(":")) {
        purposesPayload[k] = { provider: trimmed.slice(0, slashIdx), model: trimmed.slice(slashIdx + 1) };
      } else {
        purposesPayload[k] = { model: trimmed };
      }
    }
    try {
      await save({
        model: {
          purposes: purposesPayload,
          fallback: {
            targets: fallbacks.split("\n").map((x) => x.trim()).filter(Boolean),
            failure_threshold: Number(breaker) || 5,
            cooldown_secs: Number(cooldown) || 60,
          },
        },
      });
      toast("ok", t.saved);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    }
  }

  const effortLabels: Record<string, string> = {
    off: t.effortOff,
    minimal: t.effortMinimal,
    low: t.effortLow,
    medium: t.effortMedium,
    high: t.effortHigh,
    xhigh: t.effortXHigh,
    max: t.effortMax,
  };

  return (
    <div className="space-y-4">
      {availableEffortOptions.length > 0 ? (
        <div className="flex flex-col gap-2 rounded-xl border border-border bg-surface p-3 sm:flex-row sm:items-center sm:justify-between">
          <div>
            <p className="text-sm font-medium text-fg">{t.effort}</p>
            <p className="text-xs text-mutedfg">{t.effortHighDesc}</p>
          </div>
          <select
            aria-label={t.effort}
            data-testid="settings-reasoning-effort"
            value={reasoningEffort}
            onChange={(e) => void onEffortChange(e.target.value)}
            className="h-8 rounded-lg border border-border bg-surface px-2.5 text-sm text-fg outline-none focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring"
          >
            <option value="">{t.auto}</option>
            {availableEffortOptions.map((opt) => (
              <option key={opt} value={opt}>{effortLabels[opt] ?? opt}</option>
            ))}
          </select>
        </div>
      ) : null}
      <div className="space-y-2.5">
        <p className="text-sm font-semibold text-fg">{t.modelCatalogTitle}</p>
        {providers
          .filter((p) => p.enabled !== false && (p.current || p.configured || p.managed || (p.models?.length ?? 0) > 0))
          .map((p) => {
            const pLabel = p.display_name || formatProviderName(p.id, p.name);
            const isOpen = openFolders[p.id] ?? Boolean(p.current || p.managed);
            const folderModels = p.models ?? [];
            const count = folderModels.length || p.model_count || 0;
            return (
              <div
                key={p.id}
                className="rounded-xl border border-border bg-surface"
                data-testid={`model-provider-folder-${p.id}`}
              >
                <button
                  type="button"
                  aria-expanded={isOpen}
                  onClick={async () => {
                    const nextOpen = !isOpen;
                    setOpenFolders((prev) => ({ ...prev, [p.id]: nextOpen }));
                    if (nextOpen && folderModels.length === 0) {
                      setLoadingFolderId(p.id);
                      try {
                        const ms = await api.listProviderModels(p.id);
                        if (ms.length) setProviderModels(p.id, ms);
                      } catch { /* noop */ }
                      finally { setLoadingFolderId(null); }
                    }
                  }}
                  className="flex w-full items-center gap-2 px-3 py-2.5 text-left transition-colors hover:bg-surface2/60"
                >
                  {isOpen ? <ChevronDown className="size-4 text-mutedfg" aria-hidden="true" /> : <ChevronRight className="size-4 text-mutedfg" aria-hidden="true" />}
                  <ProviderLogo id={p.id} name={pLabel} size={16} />
                  <span className="min-w-0 flex-1 truncate text-sm font-semibold text-fg">{pLabel}</span>
                  <span className="shrink-0 rounded-full border border-border bg-surface2 px-2 py-0.5 text-[11px] text-mutedfg">
                    {`${count} ${count === 1 ? t.modelSingular : t.models}`}
                  </span>
                </button>
                {isOpen ? (
                  <div className="space-y-2 border-t border-border p-3">
                    {loadingFolderId === p.id ? (
                      <div className="flex items-center gap-2 text-xs text-mutedfg">
                        <Loader2 className="size-3.5 animate-spin" aria-hidden="true" />
                        {t.loading}
                      </div>
                    ) : folderModels.length === 0 ? (
                      <p className="text-xs text-mutedfg">{t.noModelsInFolder}</p>
                    ) : (
                      folderModels.map((m) => {
                        const prefKey = `${p.id}/${m.id}`;
                        const pref = modelPreferences[prefKey];
                        const inSelector = pref?.enabled_in_selector ?? m.enabled_in_selector ?? true;
                        const defaultEff = pref?.default_effort ?? m.default_effort ?? "";
                        const modelDisplay = formatModelName(m.id, m.name);
                        const logoId = m.id.includes("/") ? m.id : p.id;
                        return (
                          <div
                            key={m.id}
                            data-testid={`model-pref-card-${p.id}-${m.id}`}
                            className="flex flex-wrap items-center gap-3 rounded-lg border border-border/80 bg-surface2/40 px-3 py-2"
                          >
                            <div className="min-w-36 flex-1">
                              <p className="truncate text-xs font-semibold text-fg">{modelDisplay}</p>
                              <p className="truncate font-mono text-[10px] text-mutedfg">{m.id}</p>
                            </div>
                            <label className="flex items-center gap-1.5 text-[11px] text-fg2">
                              <span>{t.showInChatSelector}</span>
                              <button
                                type="button"
                                role="switch"
                                aria-checked={inSelector}
                                aria-label={`${t.showInChatSelector}: ${modelDisplay}`}
                                onClick={() => void updateModelPreference(p.id, m.id, { enabled_in_selector: !inSelector })}
                                className={cn(
                                  "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors duration-200",
                                  inSelector ? "border-fg bg-fg" : "border-borderstrong bg-surface2",
                                )}
                              >
                                <span
                                  className={cn(
                                    "block size-3.5 rounded-full shadow-xs transition-transform duration-200 ease-out",
                                    inSelector ? "translate-x-[18px] bg-canvas" : "translate-x-[2px] bg-fg/70",
                                  )}
                                />
                              </button>
                            </label>
                            <label className="flex items-center gap-1.5 text-[11px] text-fg2">
                              <span className="hidden sm:inline">{t.defaultThinkingEffort}</span>
                              <select
                                aria-label={`${t.defaultThinkingEffort}: ${modelDisplay}`}
                                value={defaultEff}
                                onChange={(e) => void updateModelPreference(p.id, m.id, { default_effort: e.target.value })}
                                className="h-7 rounded-md border border-border bg-surface px-1.5 text-xs text-fg outline-none focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring"
                              >
                                <option value="">{t.auto}</option>
                                {effortOptionsForModel(m, defaultEff).map((opt) => (
                                  <option key={opt} value={opt}>{effortLabels[opt] ?? opt}</option>
                                ))}
                              </select>
                            </label>
                            <ProviderLogo id={logoId} name={pLabel} size={18} className="shrink-0" />
                          </div>
                        );
                      })
                    )}
                  </div>
                ) : null}
              </div>
            );
          })}
      </div>

      <Separator />

      <label className="inline-flex cursor-pointer items-center gap-2 text-[13px] font-medium text-fg2 hover:text-fg">
        <input
          type="checkbox"
          checked={showAdvanced}
          onChange={(e) => setShowAdvanced(e.target.checked)}
          className="size-4 accent-carbon"
          aria-label={t.showAdvanced}
        />
        {t.showAdvanced}
      </label>
      {showAdvanced ? (
        <div className="space-y-4">
          <div className="grid gap-3 sm:grid-cols-2">
            <Field label={t.circuitBreaker}>
              <Input type="number" min={1} value={breaker} onChange={(e) => setBreaker(e.target.value)} />
            </Field>
            <Field label={t.circuitBreakerCooldown}>
              <Input type="number" min={0} value={cooldown} onChange={(e) => setCooldown(e.target.value)} />
            </Field>
          </div>
          <Field label={t.purposeRouting} hint="model or provider/model">
            <div className="space-y-2">
              {["reason", "classify", "consolidate"].map((purpose) => (
                <div key={purpose} className="flex items-center gap-2">
                  <span className="w-24 shrink-0 font-mono text-xs text-fg2">{purpose}</span>
                  <Input
                    value={routing[purpose] ?? ""}
                    onChange={(e) => setRouting((prev) => ({ ...prev, [purpose]: e.target.value }))}
                    placeholder="provider/model"
                    className="font-mono text-xs"
                    aria-label={`${t.purposeRouting}: ${purpose}`}
                  />
                </div>
              ))}
            </div>
          </Field>
          <Field label={t.fallbackTargets}>
            <Textarea value={fallbacks} onChange={(e) => setFallbacks(e.target.value)} rows={3} className="font-mono text-xs" placeholder={"provider/model\nprovider/model"} />
          </Field>
          <div className="flex gap-2">
            <Button size="sm" onClick={() => void onSave()}>{t.save}</Button>
          </div>
        </div>
      ) : null}
    </div>
  );
}

function ValveTab({ soulId, isManagedMode }: { soulId?: string; isManagedMode: boolean }) {
  const t = useT();
  const toast = useStore((s) => s.toast);
  const { config, save, setConfig } = useConfig(soulId);
  const [quietOn, setQuietOn] = useState(false);
  const [qStart, setQStart] = useState("22:00");
  const [qEnd, setQEnd] = useState("07:00");
  const [chain, setChain] = useState("8");

  useEffect(() => {
    setQuietOn(valveValue(config, "quiet_hours") === true);
    const start = valveValue(config, "quiet_hours_start");
    const end = valveValue(config, "quiet_hours_end");
    if (typeof start === "string" && start) setQStart(start);
    if (typeof end === "string" && end) setQEnd(end);
    const mcw = valveValue(config, "max_chain_wakes");
    if (typeof mcw === "number") setChain(String(mcw));
  }, [config]);

  const activePreset = detectPreset(config);

  async function selectPreset(preset: ApprovalPreset) {
    const next = APPROVAL_PRESETS[preset];
    // Reflect instantly; the server projection on next load confirms it.
    setConfig((c) => ({ ...c, valve: { ...(typeof c.valve === "object" && c.valve ? (c.valve as Record<string, unknown>) : {}), ...next } }));
    try {
      await save({ valve: { ...next } });
      toast("ok", t.saved);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    }
  }

  async function onSave() {
    try {
      await save({
        valve: {
          quiet_hours: quietOn,
          quiet_hours_start: qStart,
          quiet_hours_end: qEnd,
          max_chain_wakes: Math.min(1000, Math.max(1, Number(chain) || 8)),
        },
      });
      toast("ok", t.saved);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    }
  }

  const presetCards: {
    id: ApprovalPreset;
    label: string;
    desc: string;
    badge?: string;
    caution?: string;
  }[] = [
    { id: "yolo", label: t.approvalYoloLabel, desc: t.approvalYoloDesc, caution: t.approvalYoloCaution },
    { id: "auto", label: t.approvalAutoLabel, desc: t.approvalAutoDesc, badge: t.approvalRecommended },
    { id: "request", label: t.approvalRequestLabel, desc: t.approvalRequestDesc },
    { id: "strict", label: t.approvalStrictLabel, desc: t.approvalStrictDesc },
  ];

  return (
    <div className="space-y-4">
      {!isManagedMode ? (
        <div className="space-y-2">
          <div>
            <h3 className="text-sm font-medium text-fg">{t.approvalModeTitle}</h3>
            <p className="text-xs text-mutedfg">{t.approvalModeHint}</p>
          </div>
          <div className="grid gap-2 sm:grid-cols-2" role="radiogroup" aria-label={t.approvalModeTitle}>
            {presetCards.map((p) => {
              const selected = activePreset === p.id;
              return (
                <button
                  key={p.id}
                  type="button"
                  role="radio"
                  aria-checked={selected}
                  data-testid={`approval-mode-${p.id}`}
                  onClick={() => void selectPreset(p.id)}
                  className={cn(
                    "btn-press flex flex-col items-start gap-1 rounded-xl border p-3 text-left transition-colors",
                    selected
                      ? "border-accent bg-accent/10 ring-2 ring-accent"
                      : "border-border bg-surface hover:border-borderstrong hover:bg-surface2/60",
                  )}
                >
                  <div className="flex w-full items-center justify-between gap-2">
                    <span className="text-sm font-semibold text-fg">{p.label}</span>
                    {selected ? <Check className="size-4 text-accent" aria-hidden="true" /> : null}
                    {p.badge ? (
                      <span className="rounded-full border border-border bg-surface2 px-2 py-0.5 text-[10px] font-medium text-fg2">
                        {p.badge}
                      </span>
                    ) : null}
                  </div>
                  <p className="text-xs leading-relaxed text-fg2">{p.desc}</p>
                  {p.caution ? (
                    <p className="text-[11px] leading-snug text-[#9A5B00] dark:text-warn">{p.caution}</p>
                  ) : null}
                </button>
              );
            })}
          </div>
        </div>
      ) : null}

      <Field label={t.quietHours} hint={t.quietHoursHint}>
        <div className="flex flex-wrap items-center gap-3">
          <button
            type="button"
            role="switch"
            aria-checked={quietOn}
            aria-label={t.quietHours}
            onClick={() => setQuietOn((prev) => !prev)}
            className={cn(
              "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors duration-200",
              quietOn ? "border-fg bg-fg" : "border-borderstrong bg-surface2",
            )}
          >
            <span
              className={cn(
                "block size-3.5 rounded-full shadow-xs transition-transform duration-200 ease-out",
                quietOn ? "translate-x-[18px] bg-canvas" : "translate-x-[2px] bg-fg/70",
              )}
            />
          </button>
          <span className="text-xs font-medium text-fg2">{quietOn ? t.on : t.off}</span>
          <label className="flex items-center gap-1.5 text-xs text-mutedfg">
            {t.fromTime}
            <Input type="time" value={qStart} disabled={!quietOn} aria-label={t.fromTime} onChange={(e) => setQStart(e.target.value)} className="w-32 font-mono text-xs" />
          </label>
          <label className="flex items-center gap-1.5 text-xs text-mutedfg">
            {t.toTime}
            <Input type="time" value={qEnd} disabled={!quietOn} aria-label={t.toTime} onChange={(e) => setQEnd(e.target.value)} className="w-32 font-mono text-xs" />
          </label>
        </div>
      </Field>
      <Field label={t.chainBrakes}>
        <Input type="number" min={1} max={1000} value={chain} onChange={(e) => setChain(e.target.value)} />
      </Field>
      <Button size="sm" onClick={() => void onSave()}>{t.save}</Button>
    </div>
  );
}

function ProvidersTab() {
  const t = useT();
  const api = useMonoApi();
  const toast = useStore((s) => s.toast);
  const providers = useStore((s) => s.providers);
  const loadProviders = useStore((s) => s.loadProviders);
  const [keys, setKeys] = useState<Record<string, string>>({});
  const [results, setResults] = useState<Record<string, "ok" | "fail" | "testing">>({});
  const [fetchedModels, setFetchedModels] = useState<Record<string, string[]>>({});
  const [modelCounts, setModelCounts] = useState<Record<string, number>>({});
  const [showCustom, setShowCustom] = useState(false);
  const setComposerModel = useStore((s) => s.setComposerModel);
  const setProviderModels = useStore((s) => s.setProviderModels);
  const autoFetchedProviders = useRef<Set<string>>(new Set());

  useEffect(() => { void loadProviders(); }, [loadProviders]);

  useEffect(() => {
    let alive = true;
    for (const p of providers) {
      if (!p.managed && !p.current) continue;
      if ((p.models?.length ?? 0) > 0) continue;
      if (autoFetchedProviders.current.has(p.id)) continue;
      autoFetchedProviders.current.add(p.id);
      void api
        .listProviderModels(p.id)
        .then((models) => {
          if (!alive || models.length === 0) return;
          setFetchedModels((prev) => ({ ...prev, [p.id]: models.map((m) => m.id) }));
          setModelCounts((prev) => ({ ...prev, [p.id]: models.length }));
          setProviderModels(p.id, models);
        })
        .catch(() => {
          autoFetchedProviders.current.delete(p.id);
        });
    }
    return () => {
      alive = false;
    };
  }, [providers, api, setProviderModels]);

  async function refreshModels(id: string) {
    try {
      const models = await api.listProviderModels(id, true);
      setFetchedModels((prev) => ({ ...prev, [id]: models.map((m) => m.id) }));
      setModelCounts((prev) => ({ ...prev, [id]: models.length }));
      setProviderModels(id, models);
    } catch (e) { toast("err", e instanceof Error ? e.message : t.errorGeneric); }
  }

  async function test(id: string) {
    setResults((r) => ({ ...r, [id]: "testing" }));
    try {
      const key = keys[id]?.trim();
      if (key) await api.setProviderSecret(id, key);
      const res = await api.testProvider(id);
      setResults((r) => ({ ...r, [id]: res.ok ? "ok" : "fail" }));
      const count = res.model_count;
      if (count != null) setModelCounts((prev) => ({ ...prev, [id]: count }));
      if (res.ok) { toast("ok", t.setupTestOk); await loadProviders(); }
    } catch {
      setResults((r) => ({ ...r, [id]: "fail" }));
    }
  }

  const [customName, setCustomName] = useState("");
  const [customId, setCustomId] = useState("");
  const [customUrl, setCustomUrl] = useState("");
  const [customKey, setCustomKey] = useState("");

  async function addCustom() {
    if (!customName.trim()) return;
    try {
      await api.createCustomProvider({
        id: customId.trim() || undefined,
        name: customName.trim(),
        base_url: customUrl.trim() || undefined,
        api_key: customKey.trim() || undefined,
      });
      setCustomName(""); setCustomId(""); setCustomUrl(""); setCustomKey("");
      toast("ok", t.saved);
      await loadProviders();
    } catch (e) { toast("err", e instanceof Error ? e.message : t.errorGeneric); }
  }


  const sortedProviders = [...providers].sort((a, b) => {
    const score = (p: (typeof providers)[number]) =>
      p.managed ? -1 : p.current ? 0 : p.enabled !== false && p.configured ? 1 : p.configured ? 2 : p.keyless ? 3 : 4;
    return score(a) - score(b) || a.name.localeCompare(b.name);
  });

  async function toggleProviderEnabled(id: string, nextEnabled: boolean) {
    try {
      await api.toggleProvider(id, nextEnabled);
      await loadProviders();
      toast("ok", t.saved);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    }
  }

  return (
    <div className="space-y-3">
      <button
        type="button"
        aria-expanded={showCustom}
        onClick={() => setShowCustom((v) => !v)}
        className="inline-flex items-center gap-1.5 rounded-lg border border-border bg-surface px-2.5 py-1.5 text-[13px] font-medium text-fg transition-colors hover:bg-surface2"
      >
        <Plus className="size-3.5" aria-hidden="true" /> {t.addCustomProvider}
      </button>
      {showCustom ? (
      <div className="rounded-xl border border-dashed border-borderstrong p-3" data-testid="custom-provider-form">
        <p className="mb-2 text-sm font-semibold text-fg">{t.addCustomProvider}</p>
        <div className="grid gap-2 sm:grid-cols-2">
          <label className="block space-y-1">
            <span className="text-xs font-medium text-fg2">{t.providerName}</span>
            <Input value={customName} onChange={(e) => setCustomName(e.target.value)} placeholder="My provider" aria-label={t.providerName} />
          </label>
          <label className="block space-y-1">
            <span className="text-xs font-medium text-fg2">ID</span>
            <Input value={customId} onChange={(e) => setCustomId(e.target.value)} placeholder="my-provider" className="font-mono text-xs" aria-label="ID" />
          </label>
          <label className="block space-y-1">
            <span className="text-xs font-medium text-fg2">{t.baseUrl}</span>
            <Input value={customUrl} onChange={(e) => setCustomUrl(e.target.value)} placeholder="https://api.example.com/v1" className="font-mono text-xs" aria-label={t.baseUrl} />
          </label>
          <label className="block space-y-1">
            <span className="text-xs font-medium text-fg2">{t.enterApiKey}</span>
            <Input type="password" autoComplete="off" value={customKey} onChange={(e) => setCustomKey(e.target.value)} aria-label={t.enterApiKey} />
          </label>
        </div>
        <Button size="sm" className="mt-2" disabled={!customName.trim()} onClick={() => void addCustom()}>{t.addCustomProvider}</Button>
      </div>
      ) : null}
      {sortedProviders.map((p) => {
        const displayName = p.managed
          ? (p.display_name && !/monosaas|\(custom\)/i.test(p.display_name) ? p.display_name : "Mono")
          : formatProviderName(p.id, p.display_name ?? p.name);
        const count = fetchedModels[p.id]?.length ?? modelCounts[p.id] ?? p.model_count ?? p.models?.length ?? 0;

        if (p.managed) {
          return (
            <div
              key={p.id}
              data-testid={`managed-provider-card-${p.id}`}
              className="rounded-xl border border-accent/40 bg-accent/5 p-3 shadow-2xs"
            >
              <div className="flex flex-wrap items-center gap-2">
                <ProviderLogo id={p.id} name={displayName} size={18} />
                <span className="text-sm font-semibold text-fg">{displayName}</span>
                <span className="inline-flex items-center gap-1 rounded-full border border-accent/40 bg-accent/10 px-2 py-0.5 text-[11px] font-medium text-accent">
                  <Lock className="size-2.5" aria-hidden="true" />
                  {t.managedProviderBadge}
                </span>
                {p.current ? (
                  <span className="rounded-full border border-accent/40 bg-accent/10 px-2 py-0.5 text-[11px] font-medium text-accent">{t.currentBadge}</span>
                ) : null}
                <span className="text-xs text-mutedfg">{`${count} ${count === 1 ? t.modelSingular : t.models}`}</span>
                <Button size="xs" variant="outline" className="ml-auto" onClick={() => void refreshModels(p.id)}>
                  {t.refreshModels}
                </Button>
              </div>
              <p className="mt-1 text-xs text-mutedfg">{t.managedProviderReady}</p>
              {(fetchedModels[p.id] ?? p.models?.map((m) => m.id) ?? []).length > 0 ? (
                <div className="mt-2 flex flex-wrap items-center gap-1.5">
                  {(fetchedModels[p.id] ?? p.models?.map((m) => m.id) ?? []).map((mid) => (
                    <span key={mid} className="inline-flex items-center gap-1 rounded-full border border-border bg-surface px-2 py-0.5 font-mono text-[11px] text-fg2">
                      {mid}
                      <button type="button" className="font-sans font-medium text-fg hover:underline" onClick={() => { setComposerModel(mid); toast("ok", `${t.useModel}: ${mid}`); }}>{t.useModel}</button>
                    </span>
                  ))}
                </div>
              ) : null}
            </div>
          );
        }

        const isEnabled = p.enabled ?? p.configured;
        const keylessLocal = p.keyless || ["ollama", "vllm", "lm-studio", "lmstudio", "llamacpp", "llama.cpp"].includes(p.id.toLowerCase());
        const canTest = Boolean(p.configured || keys[p.id]?.trim() || keylessLocal);
        return (
        <div key={p.id} className={cn("rounded-xl border border-border p-3", !isEnabled && "opacity-75")} data-testid={`provider-card-${p.id}`}>
          <div className="mb-2 flex flex-wrap items-center gap-2">
            <ProviderLogo id={p.id} name={displayName} size={18} />
            <span className="text-sm font-semibold text-fg">{displayName}</span>
            <span className={cn("rounded-full border px-2 py-0.5 text-[11px]", p.configured ? "border-ok/40 bg-ok/10 text-ok" : "border-border bg-surface2 text-mutedfg")}>
              {p.configured ? t.configured : t.notConfigured}
            </span>
            {p.current ? (
              <span className="rounded-full border border-accent/40 bg-accent/10 px-2 py-0.5 text-[11px] font-medium text-accent">{t.currentBadge}</span>
            ) : null}
            <span className="text-xs text-mutedfg">{count} {t.models}</span>
            {results[p.id] === "ok" ? <CheckCircle2 className="size-4 text-ok" aria-label={t.setupTestOk} /> : null}
            {results[p.id] === "fail" ? <XCircle className="size-4 text-err" aria-label={t.setupTestFail} /> : null}
            <div className="ml-auto flex items-center gap-2">
              <span className="text-[11px] text-mutedfg">{isEnabled ? t.providerEnabled : t.providerDisabled}</span>
              <button
                type="button"
                role="switch"
                aria-checked={isEnabled}
                aria-label={`${isEnabled ? t.disableProvider : t.enableProvider}: ${displayName}`}
                onClick={() => void toggleProviderEnabled(p.id, !isEnabled)}
                className={cn(
                  "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors duration-200",
                  isEnabled ? "border-fg bg-fg" : "border-borderstrong bg-surface2",
                )}
              >
                <span
                  className={cn(
                    "block size-3.5 rounded-full shadow-xs transition-transform duration-200 ease-out",
                    isEnabled ? "translate-x-[18px] bg-canvas" : "translate-x-[2px] bg-fg/70",
                  )}
                />
              </button>
              {p.custom ? (
                <Button
                  type="button"
                  size="icon-sm"
                  variant="ghost"
                  aria-label={`${t.deleteProvider}: ${displayName}`}
                  title={t.deleteProvider}
                  onClick={async () => {
                    try {
                      await api.deleteProvider(p.id);
                      await loadProviders();
                      toast("ok", t.deleted);
                    } catch (e) {
                      toast("err", e instanceof Error ? e.message : t.errorGeneric);
                    }
                  }}
                >
                  <Trash2 className="size-3.5 text-mutedfg hover:text-err" />
                </Button>
              ) : null}
            </div>
          </div>
          <div className="flex gap-2">
            <Input
              type="password"
              autoComplete="off"
              value={keys[p.id] ?? ""}
              onChange={(e) => setKeys((prev) => ({ ...prev, [p.id]: e.target.value }))}
              placeholder={p.configured ? t.updateKey : t.enterApiKey}
              aria-label={`${t.enterApiKey} — ${displayName}`}
              className="flex-1"
            />
            <Button
              size="sm"
              variant="outline"
              disabled={!keys[p.id]?.trim()}
              onClick={async () => {
                await api.setProviderSecret(p.id, (keys[p.id] ?? "").trim());
                setKeys((prev) => ({ ...prev, [p.id]: "" }));
                toast("ok", t.saved);
                await loadProviders();
              }}
            >
              {t.updateKey}
            </Button>
            <Button size="sm" variant={canTest ? "default" : "secondary"} disabled={!canTest || results[p.id] === "testing"} onClick={() => void test(p.id)}>
              {results[p.id] === "testing" ? t.setupTesting : t.testConnection}
            </Button>
          </div>
          <div className="mt-2 flex flex-wrap items-center gap-1.5">
            <Button size="xs" variant="outline" onClick={() => void refreshModels(p.id)}>{t.refreshModels}</Button>
            {(fetchedModels[p.id] ?? p.models?.map((m) => m.id) ?? []).map((mid) => (
              <span key={mid} className="inline-flex items-center gap-1 rounded-full border border-border bg-surface2 px-2 py-0.5 font-mono text-[11px] text-fg2">
                {mid}
                <button type="button" className="font-sans font-medium text-fg hover:underline" onClick={() => { setComposerModel(mid); toast("ok", `${t.useModel}: ${mid}`); }}>{t.useModel}</button>
              </span>
            ))}
          </div>
        </div>
        );
      })}
    </div>
  );
}

type TomlEntryType = "boolean" | "number" | "string";
interface TomlEntry {
  key: string;
  type: TomlEntryType;
  value: string;
}

function stripTomlTrailingComment(value: string): string {
  const chars = value.split("");
  for (let i = 1; i !== chars.length; i += 1) {
    if (chars[i] === "#" && chars[i - 1].trim() === "") return value.slice(0, i);
  }
  return value;
}

function parseSimpleToml(raw: string): TomlEntry[] {
  const out: TomlEntry[] = [];
  let section = "";
  for (const line of raw.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;
    const sec = trimmed.match(/^\[([A-Za-z0-9_.-]+)\]$/);
    if (sec) { section = sec[1]; continue; }
    const eqIdx = trimmed.indexOf("=");
    if (eqIdx === -1) continue;
    const tomlKey = trimmed.slice(0, eqIdx).trimEnd();
    const rawValue = trimmed.slice(eqIdx + 1).trimStart();
    if (!tomlKey || !rawValue || ![...tomlKey].every((ch) => "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_.-".includes(ch))) continue;
    const key = section ? `${section}.${tomlKey}` : tomlKey;
    const valRaw = stripTomlTrailingComment(rawValue).trim();
    if (valRaw === "true" || valRaw === "false") {
      out.push({ key, type: "boolean", value: valRaw });
    } else if (/^-?\d+(\.\d+)?$/.test(valRaw)) {
      out.push({ key, type: "number", value: valRaw });
    } else {
      out.push({ key, type: "string", value: valRaw.replace(/^["']|["']$/g, "") });
    }
  }
  return out;
}

function serializeSimpleToml(entries: TomlEntry[]): string {
  return entries
    .filter((e) => e.key.trim().length > 0)
    .map((e) => {
      const k = e.key.trim();
      if (e.type === "boolean") return `${k} = ${e.value === "true" ? "true" : "false"}`;
      if (e.type === "number") return `${k} = ${Number.isFinite(Number(e.value)) ? Number(e.value) : 0}`;
      return `${k} = ${JSON.stringify(e.value)}`;
    })
    .join("\n");
}

function QrSvg({ value }: { value: string }) {
  const qr = useMemo(() => {
    try {
      return QRCode.create(value, { errorCorrectionLevel: "M" });
    } catch {
      return null;
    }
  }, [value]);
  if (!qr) return null;
  const size = qr.modules.size;
  const paths: string[] = [];
  for (let r = 0; r < size; r++) {
    for (let c = 0; c < size; c++) {
      if (qr.modules.get(r, c)) paths.push(`M${c},${r}h1v1h-1z`);
    }
  }
  return (
    <div className="inline-block rounded-xl border border-borderstrong bg-paper p-3 shadow-xs">
      <svg
        viewBox={`-1 -1 ${size + 2} ${size + 2}`}
        width={168}
        height={168}
        className="block"
        role="img"
        aria-label="Pairing QR Code"
        data-testid="pairing-qr-svg"
      >
        <path d={paths.join("")} fill="#111111" />
      </svg>
    </div>
  );
}

/** Per-plugin menu hide/show toggler: one switch per declared contribution
 * across all five surfaces. Hide ≠ disable — tools keep running, menus
 * disappear (persisted via the visibility endpoint, filtered server-side). */
function PluginMenusSection({ pluginId }: { pluginId: string }) {
  const t = useT();
  const allContributions = useStore((s) => s.allContributions);
  const hiddenPluginUi = useStore((s) => s.hiddenPluginUi);
  const togglePluginUiVisibility = useStore((s) => s.togglePluginUiVisibility);
  const surfaceLabels: Record<string, string> = {
    sidebar_views: t.surfaceSidebarViews,
    right_panels: t.surfaceRightPanels,
    status_bar: t.surfaceStatusBar,
    settings_sections: t.surfaceSettingsSections,
    commands: t.surfaceCommands,
  };
  const declared = CONTRIBUTION_SURFACES.flatMap((surface) =>
    (allContributions?.[surface] ?? [])
      .filter((c) => c.plugin_id === pluginId)
      .map((c) => ({ surface, contribution: c })),
  );
  if (declared.length === 0) return null;
  return (
    <div className="mt-2.5 rounded-lg border border-border bg-surface2/40 p-3">
      <p className="mb-1.5 text-xs font-semibold text-fg2">{t.pluginMenus}</p>
      <div className="space-y-1.5">
        {declared.map(({ surface, contribution: c }) => {
          const key = contributionVisibilityKey(c.plugin_id, surface, c.id);
          const visible = !hiddenPluginUi.includes(key);
          return (
            <div key={key} className="flex items-center gap-2">
              <button
                type="button"
                role="switch"
                aria-checked={visible}
                aria-label={`${surfaceLabels[surface]}: ${c.title}`}
                data-testid={`menu-toggle-${key}`}
                onClick={() => void togglePluginUiVisibility(key)}
                className={cn(
                  "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors duration-200",
                  visible ? "border-fg bg-fg" : "border-borderstrong bg-surface2",
                )}
              >
                <span
                  className={cn(
                    "block size-3.5 rounded-full shadow-xs transition-transform duration-200 ease-out",
                    visible ? "translate-x-[18px] bg-canvas" : "translate-x-[2px] bg-fg/70",
                  )}
                />
              </button>
              <span className="min-w-0 flex-1 truncate text-xs text-fg">{c.title}</span>
              <span className="shrink-0 text-[10px] text-mutedfg">{surfaceLabels[surface]}</span>
              <span className="shrink-0 text-[10px] text-mutedfg">{visible ? t.menuShown : t.menuHidden}</span>
            </div>
          );
        })}
      </div>
    </div>
  );
}

interface PairingUiState {
  status: "idle" | "stopped" | "waiting" | "qr" | "code" | "paired" | "error";
  qr?: string;
  code?: string;
  message?: string;
}

function resolveLocalizedFieldText(
  raw: Record<string, string> | string | undefined,
  locale: string,
): string {
  if (!raw) return "";
  if (typeof raw === "string") return raw;
  return raw[locale] ?? raw.en ?? Object.values(raw)[0] ?? "";
}

function normalizeStringListValue(v: unknown): string[] {
  if (Array.isArray(v)) return v.map((x) => String(x)).filter(Boolean);
  if (typeof v === "string") {
    return v
      .split(/[\n,]/)
      .map((s) => s.trim())
      .filter(Boolean);
  }
  return [];
}

function PluginSchemaFieldInput({
  field,
  value,
  locale,
  t,
  revealed,
  onToggleReveal,
  onChange,
}: {
  field: PluginConfigField;
  value: unknown;
  locale: string;
  t: ReturnType<typeof useT>;
  revealed: boolean;
  onToggleReveal: () => void;
  onChange: (next: unknown) => void;
}) {
  const [listDraft, setListDraft] = useState("");
  const label = resolveLocalizedFieldText(field.label, locale) || field.key;
  const description = resolveLocalizedFieldText(field.description, locale);
  const effectiveVal = value !== undefined ? value : field.default;
  const isSecret = field.secret || field.type === "secret";

  if (field.type === "boolean") {
    const checked = Boolean(effectiveVal);
    return (
      <div className="flex items-start justify-between gap-3 rounded-lg border border-border/70 bg-surface px-3 py-2">
        <div className="min-w-0">
          <p className="text-xs font-medium text-fg">
            {label}
            {field.required ? <span className="ml-1 text-err">*</span> : null}
          </p>
          {description ? <p className="mt-0.5 text-[11px] text-mutedfg">{description}</p> : null}
        </div>
        <button
          type="button"
          role="switch"
          aria-checked={checked}
          aria-label={label}
          onClick={() => onChange(!checked)}
          className={cn(
            "relative mt-0.5 inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors duration-200",
            checked ? "border-fg bg-fg" : "border-borderstrong bg-surface2",
          )}
        >
          <span
            className={cn(
              "block size-3.5 rounded-full shadow-xs transition-transform duration-200 ease-out",
              checked ? "translate-x-[18px] bg-canvas" : "translate-x-[2px] bg-fg/70",
            )}
          />
        </button>
      </div>
    );
  }

  if (field.type === "select" && field.options?.length) {
    const strVal = effectiveVal == null ? "" : String(effectiveVal);
    return (
      <label className="block space-y-1">
        <span className="block text-xs font-medium text-fg">
          {label}
          {field.required ? <span className="ml-1 text-err">*</span> : null}
        </span>
        <select
          aria-label={label}
          value={strVal}
          onChange={(e) => onChange(e.target.value)}
          className={selectCls}
        >
          {!field.required ? <option value="">—</option> : null}
          {field.options.map((opt) => (
            <option key={opt} value={opt}>{opt}</option>
          ))}
        </select>
        {description ? <span className="block text-[11px] text-mutedfg">{description}</span> : null}
      </label>
    );
  }

  if (field.type === "string_list") {
    const items = normalizeStringListValue(effectiveVal);
    const addItem = () => {
      const next = listDraft.trim();
      if (!next) return;
      onChange([...items, next]);
      setListDraft("");
    };
    return (
      <div className="space-y-1.5">
        <span className="block text-xs font-medium text-fg">
          {label}
          {field.required ? <span className="ml-1 text-err">*</span> : null}
        </span>
        {items.length > 0 ? (
          <div className="flex flex-wrap gap-1.5">
            {items.map((item, i) => (
              <span
                key={`${item}-${i}`}
                className="inline-flex items-center gap-1 rounded-full border border-border bg-surface px-2 py-0.5 font-mono text-[11px] text-fg"
              >
                {item}
                <button
                  type="button"
                  aria-label={`${t.delete}: ${item}`}
                  onClick={() => onChange(items.filter((_, idx) => idx !== i))}
                  className="text-mutedfg hover:text-err"
                >
                  <X className="size-3" />
                </button>
              </span>
            ))}
          </div>
        ) : null}
        <div className="flex gap-1.5">
          <Input
            value={listDraft}
            onChange={(e) => setListDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                addItem();
              }
            }}
            placeholder={t.addListItemPlaceholder}
            aria-label={label}
            className="h-7 flex-1 font-mono text-xs"
          />
          <Button type="button" size="xs" variant="outline" disabled={!listDraft.trim()} onClick={addItem}>
            {t.addListItem}
          </Button>
        </div>
        {description ? <span className="block text-[11px] text-mutedfg">{description}</span> : null}
      </div>
    );
  }

  if (isSecret) {
    const rawStr = effectiveVal == null ? "" : String(effectiveVal);
    const isRedacted = rawStr === "[REDACTED]";
    return (
      <label className="block space-y-1">
        <span className="block text-xs font-medium text-fg">
          {label}
          {field.required ? <span className="ml-1 text-err">*</span> : null}
        </span>
        <div className="flex gap-1.5">
          <Input
            type={revealed ? "text" : "password"}
            autoComplete="off"
            aria-label={label}
            value={isRedacted ? "" : rawStr}
            placeholder={isRedacted ? t.secretSavedPlaceholder : ""}
            onChange={(e) => onChange(e.target.value)}
            className="h-8 flex-1 font-mono text-xs"
          />
          <Button
            type="button"
            size="icon-sm"
            variant="outline"
            aria-label={revealed ? t.hideSecret : t.showSecret}
            onClick={onToggleReveal}
          >
            {revealed ? <EyeOff className="size-3.5" /> : <Eye className="size-3.5" />}
          </Button>
        </div>
        {description ? <span className="block text-[11px] text-mutedfg">{description}</span> : null}
      </label>
    );
  }

  if (field.type === "number") {
    return (
      <label className="block space-y-1">
        <span className="block text-xs font-medium text-fg">
          {label}
          {field.required ? <span className="ml-1 text-err">*</span> : null}
        </span>
        <Input
          type="number"
          aria-label={label}
          value={effectiveVal == null ? "" : String(effectiveVal)}
          onChange={(e) => onChange(e.target.value === "" ? "" : Number(e.target.value))}
          className="h-8 font-mono text-xs"
        />
        {description ? <span className="block text-[11px] text-mutedfg">{description}</span> : null}
      </label>
    );
  }

  return (
    <label className="block space-y-1">
      <span className="block text-xs font-medium text-fg">
        {label}
        {field.required ? <span className="ml-1 text-err">*</span> : null}
      </span>
      <Input
        type="text"
        aria-label={label}
        value={effectiveVal == null ? "" : String(effectiveVal)}
        onChange={(e) => onChange(e.target.value)}
        className="h-8 text-xs"
      />
      {description ? <span className="block text-[11px] text-mutedfg">{description}</span> : null}
    </label>
  );
}

function PluginsTab({
  soulId,
  isManagedMode = false,
  onSaved,
  onError,
}: {
  soulId?: string;
  isManagedMode?: boolean;
  onSaved: () => void;
  onError: (m: string) => void;
}) {
  const t = useT();
  const locale = useStore((s) => s.resolvedLocale);
  const api = useMonoApi();
  const toast = useStore((s) => s.toast);
  const plugins = useStore((s) => s.plugins);
  const contributions = useStore((s) => s.contributions);
  const loadAllContributions = useStore((s) => s.loadAllContributions);
  const marketplace = useStore((s) => s.marketplace);
  const loadPlugins = useStore((s) => s.loadPlugins);
  const { save } = useConfig(soulId);
  const [repo, setRepo] = useState("");
  const [tomls, setTomls] = useState<Record<string, string>>({});
  const [entriesByPlugin, setEntriesByPlugin] = useState<Record<string, TomlEntry[]>>({});
  const [schemaValuesByPlugin, setSchemaValuesByPlugin] = useState<Record<string, Record<string, unknown>>>({});
  const [schemaByPlugin, setSchemaByPlugin] = useState<Record<string, PluginConfigField[]>>({});
  const [secretRevealed, setSecretRevealed] = useState<Record<string, boolean>>({});
  const [configOpen, setConfigOpen] = useState<Record<string, boolean>>({});
  const [configDirty, setConfigDirty] = useState<Record<string, boolean>>({});
  const [configLoading, setConfigLoading] = useState<Record<string, boolean>>({});
  const [rawTomlMode, setRawTomlMode] = useState<Record<string, boolean>>({});
  const [newKey, setNewKey] = useState<Record<string, string>>({});
  const [newType, setNewType] = useState<Record<string, TomlEntryType>>({});
  const [newVal, setNewVal] = useState<Record<string, string>>({});
  const [pairFor, setPairFor] = useState<string | null>(null);
  const [pairState, setPairState] = useState<PairingUiState>({ status: "idle" });
  const [pairing, setPairing] = useState(false);
  const [copiedCode, setCopiedCode] = useState(false);

  const scopeKey = soulId ?? "global";

  useEffect(() => {
    void loadPlugins(soulId);
    void loadAllContributions();
    setConfigOpen({});
    setSchemaValuesByPlugin({});
    setConfigDirty({});
  }, [loadPlugins, loadAllContributions, soulId]);

  async function openPluginConfig(p: PluginInfo) {
    const nextOpen = !configOpen[p.id];
    setConfigOpen((prev) => ({ ...prev, [p.id]: nextOpen }));
    if (!nextOpen) return;
    setConfigLoading((prev) => ({ ...prev, [p.id]: true }));
    try {
      const res = await api.getPluginConfig(p.id, soulId);
      if (res.config_schema?.length) {
        setSchemaByPlugin((prev) => ({ ...prev, [p.id]: res.config_schema! }));
      }
      setSchemaValuesByPlugin((prev) => ({ ...prev, [p.id]: res.config ?? {} }));
      if (res.config_toml !== undefined) {
        setTomls((prev) => ({ ...prev, [p.id]: res.config_toml! }));
        setEntriesByPlugin((prev) => ({ ...prev, [p.id]: parseSimpleToml(res.config_toml!) }));
      }
    } catch {
      /* fallback to existing plugin metadata */
    } finally {
      setConfigLoading((prev) => ({ ...prev, [p.id]: false }));
    }
  }

  async function act(id: string, action: "start" | "stop" | "restart" | "enable" | "disable") {
    try { await api.pluginAction(id, action, soulId); await loadPlugins(soulId); }
    catch (e) { onError(e instanceof Error ? e.message : t.errorGeneric); }
  }

  async function install(body: { id?: string; repo?: string; from_source?: boolean }) {
    try { await api.installPlugin(body); await loadPlugins(soulId); onSaved(); }
    catch (e) { onError(e instanceof Error ? e.message : t.errorGeneric); }
  }

  async function runPairStream(id: string) {
    setPairState({ status: "waiting" });
    setPairing(true);
    try {
      for await (const ev of api.streamPairing(id)) {
        const stateStr = typeof ev.state === "string" ? ev.state.toLowerCase() : "";
        if (ev.type === "paired" || stateStr === "paired") {
          setPairState({ status: "paired" });
          break;
        } else if (typeof ev.qr === "string" && ev.qr.trim()) {
          setPairState({ status: "qr", qr: ev.qr.trim(), message: typeof ev.message === "string" ? ev.message : undefined });
        } else if (typeof ev.code === "string" || typeof ev.pairing_code === "string") {
          setPairState({ status: "code", code: String(ev.code ?? ev.pairing_code), message: typeof ev.message === "string" ? ev.message : undefined });
        } else if (stateStr === "stopped") {
          setPairState({ status: "stopped" });
          break;
        } else if (typeof ev.error === "string" && ev.error.trim()) {
          setPairState({ status: "error", message: ev.error === "pairing_timed_out" ? t.errorGeneric : ev.error });
          break;
        } else if (typeof ev.message === "string" && ev.message.trim()) {
          setPairState({ status: "waiting", message: ev.message });
        }
      }
    } catch (e) {
      setPairState({ status: "error", message: e instanceof Error ? e.message : t.errorGeneric });
    } finally {
      setPairing(false);
    }
  }

  async function pair(id: string) {
    setPairFor(id);
    const current = plugins.find((x) => x.id === id);
    if (current && current.status !== "running") {
      setPairState({ status: "stopped" });
      return;
    }
    await runPairStream(id);
  }

  async function startAndPair(id: string) {
    setPairing(true);
    setPairState({ status: "waiting" });
    try {
      await api.pluginAction(id, isManagedMode ? "enable" : "start", soulId);
      await loadPlugins(soulId);
      await runPairStream(id);
    } catch (e) {
      setPairState({ status: "error", message: e instanceof Error ? e.message : t.errorGeneric });
      setPairing(false);
    }
  }

  function isInstalledCatalog(m: MarketplaceEntry) {
    if (m.installed) return true;
    const norm = (id: string) => id.toLowerCase().replace(/^(plugin|mono)-/, "");
    return plugins.some((p) => norm(p.id) === norm(m.id));
  }

  function getPluginEntries(id: string, rawToml?: string): TomlEntry[] {
    if (id in entriesByPlugin) return entriesByPlugin[id];
    return parseSimpleToml(id in tomls ? tomls[id] : (rawToml ?? ""));
  }

  function updateEntries(id: string, next: TomlEntry[]) {
    setEntriesByPlugin((prev) => ({ ...prev, [id]: next }));
    setTomls((prev) => ({ ...prev, [id]: serializeSimpleToml(next) }));
    setConfigDirty((prev) => ({ ...prev, [id]: true }));
  }

  async function savePluginSettings(p: PluginInfo) {
    const schema = schemaByPlugin[p.id] ?? p.config_schema ?? [];
    const isRaw = !!rawTomlMode[p.id];
    try {
      if (!isRaw && schema.length > 0) {
        const rawVals = schemaValuesByPlugin[p.id] ?? {};
        const patch: Record<string, unknown> = {};
        for (const field of schema) {
          const v = rawVals[field.key];
          if (v === undefined) continue;
          if ((field.secret || field.type === "secret") && v === "[REDACTED]") continue;
          if (field.type === "number" && v !== "") {
            const num = Number(v);
            if (Number.isFinite(num)) patch[field.key] = num;
          } else if (field.type === "boolean") {
            patch[field.key] = Boolean(v);
          } else if (field.type === "string_list") {
            patch[field.key] = normalizeStringListValue(v);
          } else {
            patch[field.key] = v;
          }
        }
        await api.savePluginConfig(p.id, patch, soulId);
      } else if (!isRaw) {
        const entries = getPluginEntries(p.id, p.config_toml);
        const patch: Record<string, unknown> = {};
        for (const e of entries) {
          if (!e.key.trim()) continue;
          patch[e.key.trim()] =
            e.type === "boolean" ? e.value === "true" : e.type === "number" ? Number(e.value) || 0 : e.value;
        }
        await api.savePluginConfig(p.id, patch, soulId);
      } else if (!soulId && p.id in tomls) {
        await save({ [`plugin_config_${p.id}`]: tomls[p.id] });
      } else {
        const entries = parseSimpleToml(tomls[p.id] ?? p.config_toml ?? "");
        const patch: Record<string, unknown> = {};
        for (const e of entries) {
          patch[e.key] = e.type === "boolean" ? e.value === "true" : e.type === "number" ? Number(e.value) || 0 : e.value;
        }
        await api.savePluginConfig(p.id, patch, soulId);
      }
      setConfigDirty((prev) => ({ ...prev, [p.id]: false }));
      onSaved();
      await loadPlugins(soulId);
    } catch (e) {
      onError(e instanceof Error ? e.message : t.errorGeneric);
    }
  }

  return (
    <div className="space-y-5" data-scope={scopeKey}>
      <section>
        <div className="mb-2 flex items-center justify-between gap-2">
          <h3 className="text-sm font-semibold text-fg">{isManagedMode ? t.connectors : t.installedPlugins}</h3>
          <Button
            type="button"
            size="xs"
            variant="outline"
            onClick={() => useStore.getState().setPluginsDirectoryOpen(true)}
          >
            {t.openFullDirectory}
          </Button>
        </div>
        <div className="space-y-2">
          {plugins.map((p) => {
            const displayName = getPluginDisplayName(p);
            const normalizedId = p.id.toLowerCase().replace(/^plugin-/, "");
            const showIdSub = normalizedId !== displayName.toLowerCase().replace(/\s+/g, "-") && normalizedId !== displayName.toLowerCase();
            const entries = getPluginEntries(p.id, p.config_toml);
            const schema = schemaByPlugin[p.id] ?? p.config_schema ?? [];
            const isRaw = !isManagedMode && Boolean(rawTomlMode[p.id]);
            const isManaged = Boolean(p.managed);
            const isRuntimeManaged = Boolean(p.runtime_managed_lifecycle);
            const isPerAssistantInGlobal = !soulId && p.assistant_scope === "per_assistant";
            const schemaVals = schemaValuesByPlugin[p.id] ?? {};

            return (
              <div key={p.id} className="rounded-xl border border-border p-3" data-testid={`plugin-card-${p.id}`}>
                <div className="flex flex-wrap items-center gap-2">
                  <PluginIcon id={p.id} name={p.name} displayName={p.display_name} iconUrl={p.icon_url} iconSvg={p.icon_svg} size={20} />
                  <span className={cn("size-2 rounded-full", p.status === "running" ? "bg-ok" : p.status === "error" ? "bg-err" : "bg-silver")} aria-hidden="true" />
                  <span className="text-sm font-semibold text-fg">{displayName}</span>
                  {!isManagedMode && (showIdSub || p.version) ? (
                    <span className="font-mono text-[11px] text-mutedfg">
                      {showIdSub ? p.id : ""}
                      {showIdSub && p.version ? " · " : ""}
                      {p.version ? `v${p.version}` : ""}
                    </span>
                  ) : null}
                  <span className="text-xs text-mutedfg">
                    {p.status === "running"
                      ? (isManagedMode ? t.activeStatus : t.running)
                      : (isManagedMode ? t.inactiveStatus : t.stopped)}
                  </span>
                  {isManaged ? (
                    <span className="inline-flex items-center gap-1 rounded-full border border-border bg-surface2 px-2 py-0.5 text-[10px] font-medium text-fg2">
                      <Lock className="size-2.5" aria-hidden="true" />
                      {t.managedPluginBadge}
                    </span>
                  ) : null}
                  {isPerAssistantInGlobal ? (
                    <span className="rounded-full border border-warn/40 bg-warn/10 px-2 py-0.5 text-[10px] font-medium text-warn">
                      {t.configurePerAssistant}
                    </span>
                  ) : null}

                  <span className="ml-auto flex flex-wrap gap-1">
                    {isManaged ? (
                      <Button
                        size="xs"
                        variant="outline"
                        aria-expanded={!!configOpen[p.id]}
                        onClick={() => void openPluginConfig(p)}
                      >
                        <SettingsIcon className="size-3" aria-hidden="true" />
                        {t.pluginSettingsBtn}
                      </Button>
                    ) : (
                      <>
                        {!isManagedMode && !isRuntimeManaged ? (
                          <>
                            {p.status === "running" ? (
                              <Button size="xs" variant="outline" onClick={() => void act(p.id, "stop")}>{t.stopPlugin}</Button>
                            ) : (
                              <Button size="xs" variant="outline" onClick={() => void act(p.id, "start")}>{t.start}</Button>
                            )}
                            <Button size="xs" variant="outline" disabled={p.status === "stopped"} onClick={() => void act(p.id, "restart")}>{t.restart}</Button>
                          </>
                        ) : null}
                        <Button
                          size="xs"
                          variant="outline"
                          disabled={isPerAssistantInGlobal}
                          title={isPerAssistantInGlobal ? t.configurePerAssistantHint : undefined}
                          onClick={() => void act(p.id, p.enabled ? "disable" : "enable")}
                        >
                          {p.enabled ? t.disable : t.enable}
                        </Button>
                        <Button
                          size="xs"
                          variant="outline"
                          aria-expanded={!!configOpen[p.id]}
                          onClick={() => void openPluginConfig(p)}
                        >
                          <SettingsIcon className="size-3" aria-hidden="true" />
                          {t.pluginSettingsBtn}
                        </Button>
                        {!isManagedMode ? (
                          <Button
                            size="xs"
                            variant="destructive"
                            onClick={async () => {
                              try { await api.removePlugin(p.id); await loadPlugins(soulId); onSaved(); }
                              catch (e) { onError(e instanceof Error ? e.message : t.errorGeneric); }
                            }}
                          >
                            {t.removePlugin}
                          </Button>
                        ) : null}
                        {p.needs_pairing || p.needs?.includes("pairing") ? (
                          <Button size="xs" disabled={isPerAssistantInGlobal} onClick={() => void pair(p.id)}>{t.pairPlugin}</Button>
                        ) : null}
                      </>
                    )}
                  </span>
                </div>

                {isPerAssistantInGlobal ? (
                  <p className="mt-1.5 text-[11px] text-mutedfg">{t.configurePerAssistantHint}</p>
                ) : null}

                <div className="mt-2.5 space-y-2">
                  <button
                    type="button"
                    aria-expanded={!!configOpen[p.id]}
                    onClick={() => void openPluginConfig(p)}
                    className="text-xs font-medium text-fg2 hover:text-fg"
                  >
                    <span className="inline-flex items-center gap-1">{t.visualSettings} {configOpen[p.id] ? <ChevronDown className="size-3.5" aria-hidden="true" /> : <ChevronRight className="size-3.5" aria-hidden="true" />}</span>
                  </button>
                  {configOpen[p.id] ? (
                    <div className="space-y-2.5 rounded-lg border border-border bg-surface2/40 p-3">
                      {configLoading[p.id] ? (
                        <div className="flex items-center gap-2 text-xs text-mutedfg">
                          <Loader2 className="size-3.5 animate-spin" aria-hidden="true" />
                          {t.loading}
                        </div>
                      ) : !isRaw && schema.length > 0 ? (
                        <div className="space-y-2.5" data-testid={`plugin-schema-form-${p.id}`}>
                          {schema.map((field) => (
                            <PluginSchemaFieldInput
                              key={field.key}
                              field={field}
                              value={schemaVals[field.key]}
                              locale={locale}
                              t={t}
                              revealed={Boolean(secretRevealed[`${p.id}:${field.key}`])}
                              onToggleReveal={() =>
                                setSecretRevealed((prev) => ({
                                  ...prev,
                                  [`${p.id}:${field.key}`]: !prev[`${p.id}:${field.key}`],
                                }))
                              }
                              onChange={(nextVal) => {
                                setSchemaValuesByPlugin((prev) => ({
                                  ...prev,
                                  [p.id]: { ...(prev[p.id] ?? {}), [field.key]: nextVal },
                                }));
                                setConfigDirty((prev) => ({ ...prev, [p.id]: true }));
                              }}
                            />
                          ))}
                        </div>
                      ) : !isRaw ? (
                        <div className="space-y-2">
                          {entries.map((entry, idx) => (
                            <div key={`${entry.key}-${idx}`} className="flex flex-wrap items-center gap-2">
                              <span className="min-w-28 flex-1 truncate font-mono text-xs text-fg">{entry.key}</span>
                              {entry.type === "boolean" ? (
                                <button
                                  type="button"
                                  role="switch"
                                  aria-checked={entry.value === "true"}
                                  aria-label={entry.key}
                                  onClick={() => {
                                    const next = entries.map((item, i) => (i === idx ? { ...item, value: item.value === "true" ? "false" : "true" } : item));
                                    updateEntries(p.id, next);
                                  }}
                                  className={cn(
                                    "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors duration-200",
                                    entry.value === "true" ? "border-fg bg-fg" : "border-borderstrong bg-surface2",
                                  )}
                                >
                                  <span
                                    className={cn(
                                      "block size-3.5 rounded-full shadow-xs transition-transform duration-200 ease-out",
                                      entry.value === "true" ? "translate-x-[18px] bg-canvas" : "translate-x-[2px] bg-fg/70",
                                    )}
                                  />
                                </button>
                              ) : (
                                <Input
                                  type={entry.type === "number" ? "number" : "text"}
                                  value={entry.value}
                                  aria-label={entry.key}
                                  onChange={(e) => {
                                    const next = entries.map((item, i) => (i === idx ? { ...item, value: e.target.value } : item));
                                    updateEntries(p.id, next);
                                  }}
                                  className="h-7 w-40 text-xs"
                                />
                              )}
                              <Button
                                type="button"
                                size="icon-sm"
                                variant="ghost"
                                aria-label={`${t.delete}: ${entry.key}`}
                                onClick={() => updateEntries(p.id, entries.filter((_, i) => i !== idx))}
                              >
                                <Trash2 className="size-3.5 text-mutedfg" />
                              </Button>
                            </div>
                          ))}
                          <div className="flex flex-wrap items-center gap-1.5 border-t border-border pt-2">
                            <Input
                              value={newKey[p.id] ?? ""}
                              onChange={(e) => setNewKey((prev) => ({ ...prev, [p.id]: e.target.value }))}
                              placeholder={t.settingKeyPlaceholder}
                              aria-label={t.addSetting}
                              className="h-7 min-w-28 flex-1 font-mono text-xs"
                            />
                            <select
                              value={newType[p.id] ?? "string"}
                              onChange={(e) => setNewType((prev) => ({ ...prev, [p.id]: e.target.value as TomlEntryType }))}
                              aria-label={t.settingTypeText}
                              className="h-7 rounded-md border border-border bg-surface px-1.5 text-xs text-fg"
                            >
                              <option value="string">{t.settingTypeText}</option>
                              <option value="boolean">{t.settingTypeBoolean}</option>
                              <option value="number">{t.settingTypeNumber}</option>
                            </select>
                            <Input
                              value={newVal[p.id] ?? ""}
                              onChange={(e) => setNewVal((prev) => ({ ...prev, [p.id]: e.target.value }))}
                              placeholder={(newType[p.id] ?? "string") === "boolean" ? "true" : t.settingValuePlaceholder}
                              className="h-7 w-24 text-xs"
                            />
                            <Button
                              type="button"
                              size="xs"
                              variant="outline"
                              disabled={!(newKey[p.id] ?? "").trim()}
                              onClick={() => {
                                const k = (newKey[p.id] ?? "").trim();
                                if (!k) return;
                                const typ = newType[p.id] ?? "string";
                                const val = typ === "boolean" ? ((newVal[p.id] ?? "true").toLowerCase() === "false" ? "false" : "true") : (newVal[p.id] ?? "");
                                updateEntries(p.id, [...entries, { key: k, type: typ, value: val }]);
                                setNewKey((prev) => ({ ...prev, [p.id]: "" }));
                                setNewVal((prev) => ({ ...prev, [p.id]: "" }));
                              }}
                            >
                              <Plus className="size-3" aria-hidden="true" /> {t.addSetting}
                            </Button>
                          </div>
                        </div>
                      ) : (
                        <Textarea
                          id={`toml-${p.id}`}
                          rows={4}
                          className="font-mono text-xs"
                          value={idOrTomlValue(p.id, tomls, p.config_toml)}
                          onChange={(e) => {
                            const val = e.target.value;
                            setTomls((prev) => ({ ...prev, [p.id]: val }));
                            setEntriesByPlugin((prev) => ({ ...prev, [p.id]: parseSimpleToml(val) }));
                            setConfigDirty((prev) => ({ ...prev, [p.id]: true }));
                          }}
                        />
                      )}
                      <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
                        <Button
                          size="xs"
                          variant="outline"
                          disabled={!configDirty[p.id] && !(p.id in tomls)}
                          onClick={() => void savePluginSettings(p)}
                        >
                          {t.save}
                        </Button>
                        {!isManagedMode ? (
                          <button
                            type="button"
                            onClick={() => setRawTomlMode((prev) => ({ ...prev, [p.id]: !prev[p.id] }))}
                            className="text-[11px] text-mutedfg underline-offset-2 hover:text-fg hover:underline"
                          >
                            {isRaw ? t.visualSettings : t.advancedRawConfig}
                          </button>
                        ) : null}
                      </div>
                    </div>
                  ) : null}
                </div>

                <PluginMenusSection pluginId={p.id} />

                {(contributions?.settings_sections ?? []).filter((c) => c.plugin_id === p.id).map((c) => (
                  <div key={c.id} className="mt-2.5">
                    <p className="mb-1.5 text-xs font-semibold text-fg2">{c.title}</p>
                    <PluginWebviewHost contribution={c} embedded />
                  </div>
                ))}

                {pairFor === p.id ? (
                  <div className="mt-3 rounded-xl border border-border bg-surface2/60 p-4" role="dialog" aria-label={t.pairPlugin}>
                    <p className="mb-2 text-sm font-semibold text-fg">{t.pairPlugin}</p>
                    {pairState.status === "paired" ? (
                      <p className="flex items-center gap-1.5 text-sm text-ok"><CheckCircle2 className="size-4" /> {t.paired}</p>
                    ) : pairState.status === "stopped" ? (
                      <p className="text-sm text-fg2">{isManagedMode ? t.pairingConnectorInactive : t.pairingPluginStopped}</p>
                    ) : pairState.status === "qr" && pairState.qr ? (
                      <div className="space-y-2">
                        <QrSvg value={pairState.qr} />
                        <p className="text-xs text-mutedfg">{pairState.message ?? t.scanQr}</p>
                      </div>
                    ) : pairState.status === "code" && pairState.code ? (
                      <div className="space-y-2">
                        <p className="text-xs text-mutedfg">{t.pairingCode}</p>
                        <div className="flex items-center gap-2">
                          <code className="rounded-lg border border-border bg-surface px-3 py-1.5 font-mono text-base font-semibold tracking-widest text-fg">
                            {pairState.code}
                          </code>
                          <Button
                            size="xs"
                            variant="outline"
                            onClick={() => {
                              void navigator.clipboard?.writeText(pairState.code ?? "");
                              setCopiedCode(true);
                              setTimeout(() => setCopiedCode(false), 1500);
                            }}
                          >
                            {copiedCode ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
                            {copiedCode ? t.copied : t.copy}
                          </Button>
                        </div>
                      </div>
                    ) : pairState.status === "error" ? (
                      <p className="text-sm text-err">{pairState.message ?? t.errorGeneric}</p>
                    ) : (
                      <div className="flex items-center gap-2 text-sm text-fg2">
                        <Loader2 className={cn("size-4 text-mutedfg", pairing && "animate-spin")} aria-hidden="true" />
                        <span>{pairState.message ?? t.pairingWaiting}</span>
                      </div>
                    )}
                    <div className="mt-3 flex flex-wrap gap-2">
                      {pairState.status === "stopped" ? (
                        <Button size="xs" onClick={() => void startAndPair(p.id)}>{isManagedMode ? t.enableAndPair : t.startAndPair}</Button>
                      ) : null}
                      <Button size="xs" variant="outline" onClick={() => setPairFor(null)}>{t.close}</Button>
                    </div>
                  </div>
                ) : null}
              </div>
            );
          })}
          {plugins.length === 0 ? <p className="text-sm text-mutedfg">{t.noResults}</p> : null}
        </div>

      </section>

      <Separator />

      <section>
        <h3 className="mb-2 text-sm font-semibold text-fg">{t.officialCatalog}</h3>
        <div className="space-y-2">
          {marketplace.map((m) => {
            const displayName = getPluginDisplayName(m);
            return (
              <div key={m.id} className="flex items-center gap-2.5 rounded-xl border border-border p-3">
                <PluginIcon id={m.id} name={m.name} displayName={m.display_name} iconUrl={m.icon_url} iconSvg={m.icon_svg} size={24} />
                <div className="min-w-0 flex-1">
                  <p className="text-sm font-medium text-fg">{displayName}</p>
                  {m.description ? <p className="truncate text-xs text-mutedfg">{m.description}</p> : null}
                  {!isManagedMode && m.repo ? <p className="font-mono text-[11px] text-mutedfg">{m.repo}</p> : null}
                </div>
                {isInstalledCatalog(m) ? (
                  <span className="shrink-0 rounded-full border border-ok/40 bg-ok/10 px-2 py-0.5 text-[11px] font-medium text-ok">{t.installed}</span>
                ) : (
                  <Button
                    size="xs"
                    onClick={() => void install({ id: m.id, repo: m.repo, ...(m.from_source ? { from_source: true } : {}) })}
                  >
                    {t.install}
                  </Button>
                )}
              </div>
            );
          })}
        </div>
        {!isManagedMode ? (
          <>
            <div className="mt-3 flex gap-2">
              <Input value={repo} onChange={(e) => setRepo(e.target.value)} placeholder={t.repoPlaceholder} aria-label={t.customRepo} className="flex-1 font-mono text-xs" />
              <Button size="sm" disabled={!repo.trim()} onClick={() => { void install({ repo: repo.trim() }); setRepo(""); }}>{t.install}</Button>
            </div>
            <p className="mt-1 text-xs text-mutedfg">{t.customRepo}</p>
            <Button size="sm" variant="outline" className="mt-3" onClick={() => { void loadPlugins(soulId).then(() => toast("ok", t.updatesOk)); }}>{t.checkUpdates}</Button>
          </>
        ) : null}
      </section>
    </div>
  );
}

function idOrTomlValue(id: string, tomls: Record<string, string>, fallback?: string): string {
  return id in tomls ? tomls[id] : (fallback ?? "");
}
