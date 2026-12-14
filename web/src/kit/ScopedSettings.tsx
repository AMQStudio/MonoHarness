import { AnimatePresence, motion } from "motion/react";
import { CheckCircle2, XCircle } from "lucide-react";
import { useEffect, useMemo, useState, type ReactNode } from "react";
import { DICTS } from "../i18n";
import { BOT_SETTINGS_TABS, GLOBAL_SETTINGS_TABS, useStore, type SettingsTab } from "../store";
import { LightbulbGuide } from "./settings/Lightbulb";
import { SchemaForm } from "./settings/SchemaForm";
import { RbacMatrix } from "./settings/RbacMatrix";
import { RuntimeHub } from "./settings/RuntimeHub";
import { ResetModal } from "./settings/ResetModal";
import { PluginWebviewHost } from "./PluginWebviewHost";
import type { LocaleSetting, ThemeSetting } from "../api/types";
import { Modal } from "./Modal";
import { useMonoApi } from "./MonoClientProvider";
import { springSnappy } from "./motion";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { Separator } from "./ui/separator";
import { Textarea } from "./ui/textarea";
import { cn } from "@/lib/utils";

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
  "h-8 w-full rounded-lg border border-border bg-surface px-2 text-sm text-fg outline-none focus-visible:border-ring";

/**
 * Scoped settings (Global vs per-Soul) with animated tab indicator.
 * Composition: `visibleTabs` lets a consumer (e.g. MonoSaaS) render a
 * sleeker subset; `headerSlot` injects consumer chrome.
 */
export function ScopedSettings({
  visibleTabs,
  headerSlot,
}: {
  visibleTabs?: SettingsTab[];
  headerSlot?: ReactNode;
}) {
  const t = useT();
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
  const tabs = useMemo(
    () => ALL_TABS.filter((x) => scopeTabs.includes(x.id) && (!visibleTabs || visibleTabs.includes(x.id))),
    [scopeTabs.join(","), visibleTabs],
  );
  const activeTabDef = tabs.find((x) => x.id === tab) ?? tabs[0];
  const settingsQuery = useStore((s) => s.settingsQuery);
  const setSettingsQuery = useStore((s) => s.setSettingsQuery);
  const soulId = scope !== "global" ? scope : undefined;
  const scopedSoul = souls.find((s) => s.id === soulId);
  const close = () => setSettings(false);

  return (
    <Modal open={open} onClose={close} title={t.settings} wide>
      <div className="px-[21px] pt-[13px]">
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-sm font-medium text-fg2">{t.scopeLabel}</span>
          <div className="flex flex-wrap gap-1 rounded-full border border-border bg-surface2 p-1" role="tablist" aria-label={t.scopeLabel}>
            <ScopePill active={scope === "global"} label={t.scopeGlobal} onClick={() => setSettings(true, "global", "appearance")} />
            {souls.map((s) => (
              <ScopePill key={s.id} active={scope === s.id} label={s.name} onClick={() => setSettings(true, s.id, "soul")} />
            ))}
          </div>
          {headerSlot}
        </div>
        <div className="mt-3">
          <Input
            value={settingsQuery}
            onChange={(e) => setSettingsQuery(e.target.value)}
            placeholder={t.settingsSearch}
            aria-label={t.settingsSearch}
            data-testid="settings-search"
          />
        </div>

        <div className="thin-scroll mt-4 flex gap-1 overflow-x-auto border-b border-border" role="tablist" aria-label={t.settings}>
          {tabs.map((x) => (
            <button
              key={x.id}
              type="button"
              role="tab"
              aria-selected={tab === x.id}
              onClick={() => setSettings(true, scope, x.id)}
              className={cn("relative shrink-0 px-2.5 py-2 text-[13px] font-medium", tab === x.id ? "text-fg" : "text-mutedfg hover:text-fg")}
            >
              {tab === x.id ? (
                <motion.span layoutId="settings-tab-indicator" className="absolute inset-x-2 -bottom-px h-0.5 rounded-full bg-accent" transition={springSnappy} />
              ) : null}
              {t[x.labelKey]}
            </button>
          ))}
        </div>
      </div>

      <div className="px-[21px] py-[21px]">
        <AnimatePresence mode="wait" initial={false}>
          <motion.div key={tab} initial={{ opacity: 0, y: 6 }} animate={{ opacity: 1, y: 0 }} exit={{ opacity: 0, y: -4 }} transition={{ duration: 0.18 }}>
        {activeTabDef ? <LightbulbGuide text={t[activeTabDef.guideKey]} /> : null}
        {tab === "appearance" ? (
          <>
            <AppearanceTab />
            <div className="mt-5"><SchemaForm sections={["appearance"]} config={{}} excludeKeys={["appearance.theme"]} /></div>
          </>
        ) : null}
        {tab === "soul" ? <SoulTab soulId={soulId} soulName={scopedSoul?.name} /> : null}
        {tab === "model" ? (
          <>
            <ModelTab soulId={soulId} />
            <ModelSchemaExtra soulId={soulId} />
          </>
        ) : null}
        {tab === "valve" ? (
          <>
            <ValveTab soulId={soulId} />
            <ValveSchemaExtra soulId={soulId} />
          </>
        ) : null}
        {tab === "rbac" ? <RbacMatrix /> : null}
        {tab === "providers" ? <ProvidersTab /> : null}
        {tab === "plugins" ? (
          <PluginsTab
            onSaved={() => toast("ok", t.saved)}
            onError={(m) => toast("err", m)}
          />
        ) : null}
        {tab === "runtime" ? (
          <>
            <RuntimeHub />
            <div className="mt-5"><SchemaForm sections={["runtime", "identity"]} config={{}} /></div>
          </>
        ) : null}
          </motion.div>
        </AnimatePresence>
      </div>
    </Modal>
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
        "relative rounded-full px-3 py-1 text-[13px] font-medium",
        active ? "text-accentfg" : "text-fg2 hover:text-fg",
      )}
    >
      {active ? <motion.span layoutId="settings-scope-pill" className="absolute inset-0 rounded-full bg-accent" transition={springSnappy} /> : null}
      <span className="relative">{label}</span>
    </button>
  );
}

function useConfig(soulId?: string) {
  const api = useMonoApi();
  const [config, setConfig] = useState<Record<string, unknown>>({});
  const [loaded, setLoaded] = useState(false);
  useEffect(() => {
    let alive = true;
    setLoaded(false);
    void api.getConfig(soulId).then((c) => { if (alive) { setConfig(c); setLoaded(true); } }).catch(() => { if (alive) setLoaded(true); });
    return () => { alive = false; };
  }, [api, soulId]);
  async function save(patch: Record<string, unknown>) {
    const next = await api.patchConfig(patch, soulId);
    setConfig((c) => ({ ...c, ...next }));
    return next;
  }
  return { config, setConfig, loaded, save };
}

function ModelSchemaExtra({ soulId }: { soulId?: string }) {
  const { config } = useConfig(soulId);
  return (
    <div className="mt-5">
      <SchemaForm sections={["model"]} soulId={soulId} config={config} excludeKeys={["model.provider", "model.reasoning_effort", "model.fallback_targets"]} />
    </div>
  );
}

function ValveSchemaExtra({ soulId }: { soulId?: string }) {
  const { config } = useConfig(soulId);
  return (
    <div className="mt-5">
      <SchemaForm sections={["valve"]} soulId={soulId} config={config} excludeKeys={["valve.quiet_hours", "valve.chain_brake_max_depth"]} />
    </div>
  );
}

function AppearanceTab() {
  const t = useT();
  const theme = useStore((s) => s.theme);
  const setTheme = useStore((s) => s.setTheme);
  const localeSetting = useStore((s) => s.localeSetting);
  const setLocale = useStore((s) => s.setLocale);
  return (
    <div className="space-y-5">
      <fieldset>
        <legend className="mb-2 text-sm font-medium text-fg">{t.theme}</legend>
        <div className="flex flex-wrap gap-2">
          {(["light", "dark", "system"] as ThemeSetting[]).map((v) => (
            <Button key={v} variant={theme === v ? "default" : "outline"} size="sm" aria-pressed={theme === v} onClick={() => setTheme(v)}>
              {v === "light" ? t.light : v === "dark" ? t.dark : t.system}
            </Button>
          ))}
        </div>
      </fieldset>
      <fieldset>
        <legend className="mb-2 text-sm font-medium text-fg">{t.language}</legend>
        <div className="flex flex-wrap gap-2">
          {(["auto", "en", "id"] as LocaleSetting[]).map((v) => (
            <Button key={v} variant={localeSetting === v ? "default" : "outline"} size="sm" aria-pressed={localeSetting === v} onClick={() => setLocale(v)}>
              {v === "auto" ? `${t.auto}` : v.toUpperCase()}
            </Button>
          ))}
        </div>
      </fieldset>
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
    await save({ timezone });
    toast("ok", t.saved);
  }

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
      <Field label={t.timezone}>
        <Input value={timezone} onChange={(e) => setTimezone(e.target.value)} placeholder="Asia/Jakarta" className="font-mono text-xs" />
      </Field>
      <div className="rounded-xl border border-border bg-surface2/60 p-3 text-sm text-fg2">
        <span className="font-medium text-fg">{t.memoryStats}</span>
        {": "}
        {Number(config.memory_events ?? 0)} {t.memoryEvents} · {Number(config.memory_facts ?? 0)} {t.memoryFacts}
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
  const loadProviders = useStore((s) => s.loadProviders);
  const { config, save } = useConfig(soulId);
  const [providerId, setProviderId] = useState("");
  const [model, setModel] = useState("");
  const [effort, setEffort] = useState("medium");
  const [routing, setRouting] = useState<Record<string, string>>({});
  const [fallbacks, setFallbacks] = useState("");
  const [breaker, setBreaker] = useState("5");
  const [cooldown, setCooldown] = useState("60");

  useEffect(() => { void loadProviders(); }, [loadProviders]);
  useEffect(() => {
    const prov = typeof config.provider === "string" ? config.provider : "";
    setProviderId(prov || providers[0]?.id || "");
    setModel(typeof config.model === "string" ? config.model : "");
    setEffort(typeof config.effort === "string" ? config.effort : "medium");
    setRouting((() => { const r = config.purpose_routing; if (r && typeof r === "object") return r as Record<string, string>; if (typeof r === "string" && r) return { chat: r }; return {}; })());
    setFallbacks(Array.isArray(config.fallback_targets) ? (config.fallback_targets as unknown[]).join("\n") : "");
    setBreaker(String(config.circuit_breaker_threshold ?? "5"));
    setCooldown(String(config.circuit_breaker_cooldown_s ?? "60"));
  }, [providers.length]);

  const provider = providers.find((p) => p.id === providerId);
  const models = provider?.models ?? [];

  async function onSave() {
    await save({
      provider: providerId,
      model,
      effort,
      purpose_routing: Object.fromEntries(Object.entries(routing).map(([k, v]) => [k, v.trim()]).filter(([, v]) => v)),
      fallback_targets: fallbacks.split("\n").map((x) => x.trim()).filter(Boolean),
      circuit_breaker_threshold: Number(breaker) || 5,
      circuit_breaker_cooldown_s: Number(cooldown) || 60,
    });
    toast("ok", t.saved);
  }

  return (
    <div className="space-y-4">
      <div className="grid gap-3 sm:grid-cols-2">
        <Field label={t.provider}>
          <select value={providerId} onChange={(e) => setProviderId(e.target.value)} className={selectCls} aria-label={t.provider}>
            {providers.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
          </select>
        </Field>
        <Field label={t.model}>
          <select value={model} onChange={(e) => setModel(e.target.value)} className={selectCls} aria-label={t.model}>
            <option value="">{t.model}</option>
            {models.map((m) => <option key={m.id} value={m.id}>{m.name ?? m.id}</option>)}
            {model && !models.some((m) => m.id === model) ? <option value={model}>{model}</option> : null}
          </select>
        </Field>
        <Field label={t.effort}>
          <select value={effort} onChange={(e) => setEffort(e.target.value)} className={selectCls} aria-label={t.effort}>
            <option value="low">{t.effortLow}</option>
            <option value="medium">{t.effortMedium}</option>
            <option value="high">{t.effortHigh}</option>
          </select>
        </Field>
        <Field label={t.circuitBreaker}>
          <Input type="number" min={1} value={breaker} onChange={(e) => setBreaker(e.target.value)} />
        </Field>
        <Field label={t.circuitBreakerCooldown}>
          <Input type="number" min={0} value={cooldown} onChange={(e) => setCooldown(e.target.value)} />
        </Field>
      </div>
      <Field label={t.purposeRouting} hint="provider/model">
        <div className="space-y-2">
          {["chat", "reasoning", "vision", "embedding"].map((purpose) => (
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
        <Button size="sm" variant="outline" onClick={() => void api.getConfigSchema().then(() => toast("ok", t.saved)).catch(() => undefined)}>{t.models}</Button>
      </div>
    </div>
  );
}

type ApprovalPreset = "yolo" | "auto" | "request" | "strict";
type TierMap = { R0: string; R1: string; R2: string; R3: string };

const APPROVAL_PRESETS: Record<ApprovalPreset, TierMap> = {
  yolo: { R0: "allow", R1: "allow", R2: "allow", R3: "allow" },
  auto: { R0: "allow", R1: "allow", R2: "ask", R3: "ask" },
  request: { R0: "allow", R1: "ask", R2: "ask", R3: "ask" },
  strict: { R0: "ask", R1: "ask", R2: "ask", R3: "ask" },
};

function detectPreset(tiers: TierMap): ApprovalPreset | null {
  for (const id of ["yolo", "auto", "request", "strict"] as const) {
    const p = APPROVAL_PRESETS[id];
    if (tiers.R0 === p.R0 && tiers.R1 === p.R1 && tiers.R2 === p.R2 && tiers.R3 === p.R3) return id;
  }
  return null;
}

function ValveTab({ soulId }: { soulId?: string }) {
  const t = useT();
  const toast = useStore((s) => s.toast);
  const { config, save } = useConfig(soulId);
  const [tiers, setTiers] = useState<TierMap>(APPROVAL_PRESETS.auto);
  const [quiet, setQuiet] = useState("");
  const [qStart, setQStart] = useState("22:00");
  const [qEnd, setQEnd] = useState("07:00");
  const [chain, setChain] = useState("3");

  useEffect(() => {
    const presetMode = typeof config.approval_mode === "string" && config.approval_mode in APPROVAL_PRESETS
      ? APPROVAL_PRESETS[config.approval_mode as ApprovalPreset]
      : APPROVAL_PRESETS.auto;
    setTiers({
      R0: String(config.hitl_r0 ?? presetMode.R0),
      R1: String(config.hitl_r1 ?? presetMode.R1),
      R2: String(config.hitl_r2 ?? presetMode.R2),
      R3: String(config.hitl_r3 ?? presetMode.R3),
    });
    setQuiet(typeof config.quiet_hours === "string" ? config.quiet_hours : "");
    const qm = typeof config.quiet_hours === "string" ? config.quiet_hours.match(/^(\d{2}:\d{2})-(\d{2}:\d{2})$/) : null;
    if (qm) { setQStart(qm[1]); setQEnd(qm[2]); }
    setChain(String(config.chain_brake_max_depth ?? "3"));
  }, [config]);

  const activePreset = detectPreset(tiers);

  async function selectPreset(preset: ApprovalPreset) {
    const next = APPROVAL_PRESETS[preset];
    setTiers(next);
    await save({
      approval_mode: preset,
      hitl_r0: next.R0,
      hitl_r1: next.R1,
      hitl_r2: next.R2,
      hitl_r3: next.R3,
    });
    toast("ok", t.saved);
  }

  async function onSave() {
    await save({
      approval_mode: activePreset ?? "custom",
      hitl_r0: tiers.R0, hitl_r1: tiers.R1, hitl_r2: tiers.R2, hitl_r3: tiers.R3,
      quiet_hours: quiet, chain_brake_max_depth: Number(chain) || 3,
    });
    toast("ok", t.saved);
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
                    ? "border-accent bg-sidebar/80 ring-1 ring-accent"
                    : "border-border bg-surface hover:border-borderstrong hover:bg-surface2/60",
                )}
              >
                <div className="flex w-full items-center justify-between gap-2">
                  <span className="text-sm font-semibold text-fg">{p.label}</span>
                  {p.badge ? (
                    <span className="rounded-full border border-border bg-surface2 px-2 py-0.5 text-[10px] font-medium text-fg2">
                      {p.badge}
                    </span>
                  ) : null}
                </div>
                <p className="text-xs leading-relaxed text-fg2">{p.desc}</p>
                {p.caution ? (
                  <p className="text-[11px] leading-snug text-warn">{p.caution}</p>
                ) : null}
              </button>
            );
          })}
        </div>
      </div>

      {(["R0", "R1", "R2", "R3"] as const).map((tier) => (
        <div key={tier} className="flex items-center gap-3">
          <span className="w-28 text-sm font-medium text-fg">{t.riskTier} {tier}</span>
          <div className="flex gap-1.5" role="radiogroup" aria-label={`${t.riskTier} ${tier}`}>
            {(["allow", "ask", "deny"] as const).map((v) => (
              <Button
                key={v}
                size="xs"
                variant={tiers[tier] === v ? "default" : "outline"}
                aria-pressed={tiers[tier] === v}
                onClick={() => setTiers((prev) => ({ ...prev, [tier]: v }))}
              >
                {v === "allow" ? t.allow : v === "ask" ? t.ask : t.deny}
              </Button>
            ))}
          </div>
        </div>
      ))}
      <Field label={t.quietHours} hint={t.quietHoursHint}>
        <div className="flex flex-wrap items-center gap-3">
          <label className="flex items-center gap-1.5 text-xs text-mutedfg">
            {t.fromTime}
            <Input type="time" value={qStart} aria-label={t.fromTime} onChange={(e) => { setQStart(e.target.value); setQuiet(e.target.value ? `${e.target.value}-${qEnd}` : ""); }} className="w-32 font-mono text-xs" />
          </label>
          <label className="flex items-center gap-1.5 text-xs text-mutedfg">
            {t.toTime}
            <Input type="time" value={qEnd} aria-label={t.toTime} onChange={(e) => { setQEnd(e.target.value); setQuiet(e.target.value ? `${qStart}-${e.target.value}` : ""); }} className="w-32 font-mono text-xs" />
          </label>
        </div>
      </Field>
      <Field label={t.chainBrakes}>
        <Input type="number" min={0} max={10} value={chain} onChange={(e) => setChain(e.target.value)} />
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
  const setComposerModel = useStore((s) => s.setComposerModel);

  useEffect(() => { void loadProviders(); }, [loadProviders]);

  async function loadModels(id: string) {
    try {
      const models = await api.listProviderModels(id);
      setFetchedModels((prev) => ({ ...prev, [id]: models.map((m) => m.id) }));
    } catch (e) { toast("err", e instanceof Error ? e.message : t.errorGeneric); }
  }

  async function test(id: string) {
    setResults((r) => ({ ...r, [id]: "testing" }));
    try {
      const key = keys[id]?.trim();
      if (key) await api.setProviderSecret(id, key);
      const res = await api.testProvider(id);
      setResults((r) => ({ ...r, [id]: res.ok ? "ok" : "fail" }));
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

  async function discover(id: string) {
    try {
      const models = await api.discoverProviderModels(id);
      setFetchedModels((prev) => ({ ...prev, [id]: models.map((m) => m.id) }));
    } catch (e) { toast("err", e instanceof Error ? e.message : t.errorGeneric); }
  }

  return (
    <div className="space-y-3">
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
      {providers.map((p) => (
        <div key={p.id} className="rounded-xl border border-border p-3">
          <div className="mb-2 flex flex-wrap items-center gap-2">
            <span className="text-sm font-semibold text-fg">{p.name}</span>
            <span className={cn("rounded-full border px-2 py-0.5 text-[11px]", p.configured ? "border-ok/40 bg-ok/10 text-ok" : "border-border bg-surface2 text-mutedfg")}>
              {p.configured ? t.configured : t.notConfigured}
            </span>
            <span className="text-xs text-mutedfg">{p.models?.length ?? 0} {t.models}</span>
            {results[p.id] === "ok" ? <CheckCircle2 className="size-4 text-ok" aria-label={t.setupTestOk} /> : null}
            {results[p.id] === "fail" ? <XCircle className="size-4 text-err" aria-label={t.setupTestFail} /> : null}
          </div>
          <div className="flex gap-2">
            <Input
              type="password"
              autoComplete="off"
              value={keys[p.id] ?? ""}
              onChange={(e) => setKeys((prev) => ({ ...prev, [p.id]: e.target.value }))}
              placeholder={p.configured ? t.updateKey : t.enterApiKey}
              aria-label={`${t.enterApiKey} — ${p.name}`}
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
            <Button size="sm" disabled={results[p.id] === "testing"} onClick={() => void test(p.id)}>
              {results[p.id] === "testing" ? t.setupTesting : t.testConnection}
            </Button>
          </div>
          <div className="mt-2 flex flex-wrap items-center gap-1.5">
            <Button size="xs" variant="outline" onClick={() => void loadModels(p.id)}>{t.loadModels}</Button>
            <Button size="xs" variant="outline" onClick={() => void discover(p.id)}>{t.discoverModels}</Button>
            {(fetchedModels[p.id] ?? p.models?.map((m) => m.id) ?? []).map((mid) => (
              <span key={mid} className="inline-flex items-center gap-1 rounded-full border border-border bg-surface2 px-2 py-0.5 font-mono text-[11px] text-fg2">
                {mid}
                <button type="button" className="font-sans font-medium text-fg hover:underline" onClick={() => { setComposerModel(mid); toast("ok", `${t.useModel}: ${mid}`); }}>{t.useModel}</button>
              </span>
            ))}
          </div>
        </div>
      ))}
    </div>
  );
}

function PluginsTab({ onSaved, onError }: { onSaved: () => void; onError: (m: string) => void }) {
  const t = useT();
  const api = useMonoApi();
  const toast = useStore((s) => s.toast);
  const plugins = useStore((s) => s.plugins);
  const contributions = useStore((s) => s.contributions);
  const marketplace = useStore((s) => s.marketplace);
  const loadPlugins = useStore((s) => s.loadPlugins);
  const { save } = useConfig(undefined);
  const [repo, setRepo] = useState("");
  const [tomls, setTomls] = useState<Record<string, string>>({});
  const [tomlOpen, setTomlOpen] = useState<Record<string, boolean>>({});
  const [pairFor, setPairFor] = useState<string | null>(null);
  const [pairText, setPairText] = useState("");
  const [paired, setPaired] = useState(false);
  const [pairing, setPairing] = useState(false);

  useEffect(() => { void loadPlugins(); }, [loadPlugins]);

  async function act(id: string, action: "start" | "stop" | "restart" | "enable" | "disable") {
    try { await api.pluginAction(id, action); await loadPlugins(); }
    catch (e) { onError(e instanceof Error ? e.message : t.errorGeneric); }
  }

  async function install(body: { id?: string; repo?: string }) {
    try { await api.installPlugin(body); await loadPlugins(); onSaved(); }
    catch (e) { onError(e instanceof Error ? e.message : t.errorGeneric); }
  }

  async function pair(id: string) {
    setPairFor(id); setPairText(""); setPaired(false); setPairing(true);
    try {
      for await (const ev of api.streamPairing(id)) {
        if (ev.type === "paired") setPaired(true);
        else if (typeof ev.message === "string") setPairText(ev.message);
        else if (typeof ev.qr === "string") setPairText(String(ev.qr));
        else setPairText(JSON.stringify(ev));
      }
    } catch (e) {
      setPairText(e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setPairing(false);
    }
  }

  return (
    <div className="space-y-5">
      <section>
        <h3 className="mb-2 text-sm font-semibold text-fg">{t.installedPlugins}</h3>
        <div className="space-y-2">
          {plugins.map((p) => (
            <div key={p.id} className="rounded-xl border border-border p-3">
              <div className="flex flex-wrap items-center gap-2">
                <span className={cn("size-2 rounded-full", p.status === "running" ? "bg-ok" : p.status === "error" ? "bg-err" : "bg-silver")} aria-hidden="true" />
                <span className="text-sm font-semibold text-fg">{p.name}</span>
                <span className="font-mono text-[11px] text-mutedfg">{p.id}{p.version ? ` · v${p.version}` : ""}</span>
                <span className="text-xs text-mutedfg">{p.status === "running" ? t.running : t.stopped}</span>
                <span className="ml-auto flex flex-wrap gap-1">
                  {p.status === "running" ? (
                    <Button size="xs" variant="outline" onClick={() => void act(p.id, "stop")}>{t.stopPlugin}</Button>
                  ) : (
                    <Button size="xs" variant="outline" onClick={() => void act(p.id, "start")}>{t.start}</Button>
                  )}
                  <Button size="xs" variant="outline" onClick={() => void act(p.id, "restart")}>{t.restart}</Button>
                  <Button size="xs" variant="outline" onClick={() => void act(p.id, p.enabled ? "disable" : "enable")}>
                    {p.enabled ? t.disable : t.enable}
                  </Button>
                  <Button
                    size="xs"
                    variant="destructive"
                    onClick={async () => {
                      try { await api.removePlugin(p.id); await loadPlugins(); onSaved(); }
                      catch (e) { onError(e instanceof Error ? e.message : t.errorGeneric); }
                    }}
                  >
                    {t.removePlugin}
                  </Button>
                  {p.id.includes("whatsapp") ? (
                    <Button size="xs" onClick={() => void pair(p.id)}>{t.pairWhatsApp}</Button>
                  ) : null}
                </span>
              </div>
              <div className="mt-2.5 space-y-1.5">
                <button type="button" aria-expanded={!!tomlOpen[p.id]} onClick={() => setTomlOpen((prev) => ({ ...prev, [p.id]: !prev[p.id] }))} className="text-xs font-medium text-fg2 hover:text-fg">{t.configToml} {tomlOpen[p.id] ? "▾" : "▸"}</button>
                {tomlOpen[p.id] ? (<>
                <Textarea
                  id={`toml-${p.id}`}
                  rows={3}
                  className="font-mono text-xs"
                  defaultValue={p.config_toml ?? ""}
                  onChange={(e) => setTomls((prev) => ({ ...prev, [p.id]: e.target.value }))}
                />
                <Button
                  size="xs"
                  variant="outline"
                  disabled={!(p.id in tomls)}
                  onClick={async () => { await save({ [`plugin_config_${p.id}`]: tomls[p.id] }); onSaved(); }}
                >
                  {t.save}
                </Button>
                </>) : null}
              </div>
              {(contributions?.settings_sections ?? []).filter((c) => c.plugin_id === p.id).map((c) => (
                <div key={c.id} className="mt-2.5">
                  <p className="mb-1.5 text-xs font-semibold text-fg2">{c.title}</p>
                  <PluginWebviewHost contribution={c} embedded />
                </div>
              ))}
            </div>
          ))}
          {plugins.length === 0 ? <p className="text-sm text-mutedfg">{t.noResults}</p> : null}
        </div>
        {pairFor ? (
          <div className="mt-3 rounded-xl border border-border bg-surface2/60 p-4" role="dialog" aria-label={t.pairWhatsApp}>
            <p className="mb-2 text-sm font-semibold text-fg">{t.pairWhatsApp}</p>
            {paired ? (
              <p className="flex items-center gap-1.5 text-sm text-ok"><CheckCircle2 className="size-4" /> {t.paired}</p>
            ) : (
              <>
                <p className="mb-2 text-sm text-fg2">{pairText || t.pairingWaiting}</p>
                <div className="grid w-40 grid-cols-5 gap-1 rounded-lg border border-border bg-surface p-3" aria-hidden="true">
                  {Array.from({ length: 25 }).map((_, i) => (
                    <span key={i} className={cn("aspect-square rounded-[2px]", (i * 7 + pairText.length) % 3 === 0 ? "bg-carbon" : "bg-ivory")} />
                  ))}
                </div>
                <p className="mt-2 text-xs text-mutedfg">{pairing ? t.pairingWaiting : t.scanQr}</p>
              </>
            )}
            <Button size="xs" variant="outline" className="mt-3" onClick={() => setPairFor(null)}>{t.close}</Button>
          </div>
        ) : null}
      </section>

      <Separator />

      <section>
        <h3 className="mb-2 text-sm font-semibold text-fg">{t.officialCatalog}</h3>
        <div className="space-y-2">
          {marketplace.map((m) => (
            <div key={m.id} className="flex items-center gap-2 rounded-xl border border-border p-3">
              <div className="min-w-0 flex-1">
                <p className="text-sm font-medium text-fg">{m.name}</p>
                {m.description ? <p className="truncate text-xs text-mutedfg">{m.description}</p> : null}
                {m.repo ? <p className="font-mono text-[11px] text-mutedfg">{m.repo}</p> : null}
              </div>
              <Button size="xs" disabled={m.installed} onClick={() => void install({ id: m.id, repo: m.repo })}>
                {m.installed ? t.running : t.install}
              </Button>
            </div>
          ))}
        </div>
        <div className="mt-3 flex gap-2">
          <Input value={repo} onChange={(e) => setRepo(e.target.value)} placeholder={t.repoPlaceholder} aria-label={t.customRepo} className="flex-1 font-mono text-xs" />
          <Button size="sm" disabled={!repo.trim()} onClick={() => { void install({ repo: repo.trim() }); setRepo(""); }}>{t.install}</Button>
        </div>
        <p className="mt-1 text-xs text-mutedfg">{t.customRepo}</p>
        <Button size="sm" variant="outline" className="mt-3" onClick={() => { void loadPlugins().then(() => toast("ok", t.updatesOk)); }}>{t.checkUpdates}</Button>
      </section>
    </div>
  );
}
