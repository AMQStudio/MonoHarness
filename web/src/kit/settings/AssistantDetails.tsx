import { Brain, CalendarClock, Cpu, Gauge, MessagesSquare, Pencil, Plus, ShieldCheck, Sparkles } from "lucide-react";
import { useEffect, useState } from "react";
import type { PluginInfo, Soul } from "../../api/types";
import { effortLabel, effortOf, modelInUse } from "../../lib/models";
import { tint } from "../../lib/look";
import { limitChoices, shareOfAll, spent, money, usedShare } from "../../lib/money";
import { plural } from "../../lib/steps";
import { cn } from "../../lib/utils";
import { useStore } from "../../store";
import { APPROVAL_PRESETS, OFFERED_PRESETS, detectPreset, presetText } from "../approvalMode";
import { useMonoApi } from "../MonoClientProvider";
import { PluginIcon, getPluginDisplayName } from "../PluginIcon";
import { ProviderLogo, formatModelName, formatProviderName } from "../ProviderBrand";
import { Button } from "../ui/button";
import { Cell, Choice, List } from "../ui/list";
import { Switch } from "../ui/switch";
import { useConfig } from "../useConfig";
import { useT } from "../useT";
import { Empty, Section, SwitchRow, byKind } from "./parts";

/** Everything about one assistant that can be changed: the same beside its chat and in the settings. */
export function AssistantDetails({ soul }: { soul: Soul }) {
  const t = useT();
  const edit = useStore((s) => s.setAssistantForm);
  const openScheduled = useStore((s) => s.openScheduled);
  const setSettings = useStore((s) => s.setSettings);
  const schedules = useStore((s) => s.schedules.filter((x) => x.soul_id === soul.id && x.status !== "completed").length);
  return (
    <div style={tint(soul)}>
      <List title={t.character}>
        <Cell title={<span className="line-clamp-3">{soul.instructions || t.setNoInstructions}</span>} onClick={() => edit(soul.id)} label={t.editBot}><Pencil className="size-4 shrink-0 text-mutedfg" aria-hidden="true" /></Cell>
      </List>
      <Work soul={soul} />
      <Usage soul={soul} />
      <AssistantPlugins soul={soul} />
      <List title={t.memoryStats}>
        <Cell icon={<Sparkles />} title={plural(t.setRemembers, soul.memory_facts ?? 0)} onClick={() => setSettings(true, "assistants")} />
        <Cell icon={<CalendarClock />} title={t.scheduled} value={String(schedules)} onClick={() => { setSettings(false); openScheduled({ place: `web:${soul.id}` }); }} />
      </List>
    </div>
  );
}

/** The choice that leads to the models an account has, where more can be switched on. */
const MORE_MODELS = "+";

/** How it works: its model, how long it thinks, and when it asks. */
function Work({ soul }: { soul: Soul }) {
  const t = useT();
  const models = useStore((s) => s.models);
  const providers = useStore((s) => s.providers);
  const updateSoul = useStore((s) => s.updateSoul);
  const toast = useStore((s) => s.toast);
  const alias = useStore((s) => modelInUse({ ...s, activeSoulId: soul.id }).alias);
  const managed = useStore((s) => s.deploymentMode) === "managed";
  const setSettings = useStore((s) => s.setSettings);
  const { config, save, setConfig } = useConfig(soul.id);
  const model = models.find((m) => m.alias === alias);
  const levels = model?.efforts ?? [];
  const effort = effortOf(model, soul.effort ?? (config.model as { reasoning_effort?: string } | undefined)?.reasoning_effort);
  const text = presetText(t);
  const approve = (id: (typeof OFFERED_PRESETS)[number]) => {
    const before = config;
    const valve = APPROVAL_PRESETS[id];
    setConfig((c) => ({ ...c, valve: { ...(c.valve as object | undefined), ...valve } }));
    void save({ valve }).catch((e: unknown) => { setConfig(() => before); toast("err", e instanceof Error ? e.message : t.errorGeneric); });
  };
  return (
    <List title={t.howItWorks}>
      <Choice
        testId="profile-model" icon={<Cpu />} title={t.model} value={alias}
        options={models.filter((m) => !m.retired || m.alias === alias).map((m) => ({ id: m.alias, label: m.display_name || formatModelName(m.alias), hint: m.provider ? formatProviderName(m.provider, providers.find((p) => p.id === m.provider)?.name) : undefined, icon: <ProviderLogo id={m.alias} size={16} /> }))
          .concat(managed ? [] : [{ id: MORE_MODELS, label: t.moreModels, hint: t.moreModelsHint, icon: <Plus /> }])}
        onPick={(model) => (model === MORE_MODELS ? setSettings(true, "models", models.find((m) => m.alias === alias)?.provider ?? undefined) : void updateSoul(soul.id, { model }))}
      />
      {levels.length > 0 ? <Choice testId="profile-effort" icon={<Brain />} title={t.thinking} value={effort ?? t.auto} options={levels.map((id) => ({ id, label: effortLabel(id, t) }))} onPick={(next) => void updateSoul(soul.id, { effort: next })} /> : null}
      <Choice testId="profile-approval" icon={<ShieldCheck />} title={t.approvals} value={OFFERED_PRESETS.find((id) => id === detectPreset(config)) ?? "request"} options={OFFERED_PRESETS.map((id) => ({ id, label: text[id].label, hint: text[id].hint }))} onPick={approve} />
      <Cell icon={<MessagesSquare />} title={t.peers} hint={t.peersHint}><Switch checked={soul.peers !== false} label={t.peers} onChange={() => void updateSoul(soul.id, { peers: soul.peers === false })} /></Cell>
    </List>
  );
}

/** What it costs: today against its limit, or without one its part of what all of them cost. An assistant that is alone and has no limit has nothing to compare with. */
function Usage({ soul }: { soul: Soul }) {
  const t = useT();
  const locale = useStore((s) => s.resolvedLocale);
  const souls = useStore((s) => s.souls);
  const updateSoul = useStore((s) => s.updateSoul);
  const { usage } = soul;
  if (!usage) return null;
  const share = usedShare(usage) ?? shareOfAll(usage, souls.map((x) => x.usage));
  const compared = Boolean(usage.limit) || souls.length > 1;
  const limits = [...new Set([...limitChoices(locale), ...(usage.limit ? [usage.limit] : [])])].sort((a, b) => a - b);
  return (
    <List title={t.usageTitle} testId="profile-usage">
      <div className="px-4 pt-3 pb-2 text-sm">
        <p className="flex items-baseline justify-between gap-2"><span>{t.today}</span><span className="tabular-nums">{compared ? <b className="font-semibold">{share}% </b> : null}<span className={cn(compared && "text-mutedfg")}>{spent(usage.today, usage.tokens_today, usage, locale)}</span></span></p>
        {compared ? <div role="meter" aria-label={usage.limit ? t.ofLimit : t.ofAll} aria-valuemin={0} aria-valuemax={100} aria-valuenow={share} className="mt-2 h-1.5 overflow-clip rounded-full bg-fg/10">
          <div className={cn("h-full origin-left rounded-full transition-transform duration-500", usage.limit && share >= 80 ? "bg-warn" : "bg-who")} style={{ transform: `scaleX(${share / 100})` }} />
        </div> : null}
        <p className="pt-1.5 text-xs text-mutedfg">{compared ? `${usage.limit ? t.ofLimit : t.ofAll} · ` : null}{t.thisMonth} {spent(usage.month, usage.tokens_month, usage, locale)}</p>
        {usage.unpriced ? <p className="pt-1 text-xs text-mutedfg">{t.noPrice}</p> : null}
      </div>
      <Choice icon={<Gauge />} title={t.dailyLimit} value={usage.limit === null ? "none" : String(usage.limit)} onPick={(id) => void updateSoul(soul.id, { daily_limit: id === "none" ? null : Number(id) })} options={[{ id: "none", label: t.noLimit }, ...limits.map((x) => ({ id: String(x), label: money(x, locale) }))]} />
    </List>
  );
}

function AssistantPlugins({ soul }: { soul: Soul }) {
  const t = useT();
  const api = useMonoApi();
  const setSettings = useStore((s) => s.setSettings);
  const loadPlugins = useStore((s) => s.loadPlugins);
  const loadContributions = useStore((s) => s.loadContributions);
  const [general, setGeneral] = useState<PluginInfo[]>([]);
  const [rows, setRows] = useState<PluginInfo[] | null>(null);
  const load = async () => {
    const [all, own] = await Promise.all([api.listPlugins(), api.listPlugins(soul.id)]);
    setGeneral(all);
    setRows(own);
  };
  useEffect(() => { void load().catch(() => setRows([])); }, [api, soul.id]);
  // What is off for everyone is switched on under Plugins; one's own choice can only narrow it.
  const shown = (rows ?? []).filter((p) => p.assistant_scope === "per_assistant" || general.some((g) => g.id === p.id && g.enabled));
  if (rows === null || shown.length === 0) return <Section title={t.plugins} testId="assistant-plugins"><Empty>{rows === null ? t.loading : t.setNoPlugins}</Empty></Section>;
  return byKind(shown, t).map(({ title, plugins }) => (
    <Section key={title} title={title} testId="assistant-plugins">
      {plugins.map((p) => {
        const name = getPluginDisplayName(p);
        const own = p.assistant_scope === "per_assistant";
        return (
          <SwitchRow
            key={p.id}
            icon={<PluginIcon id={p.id} name={p.name} displayName={p.display_name} iconUrl={p.icon_url} iconSvg={p.icon_svg} size={22} />}
            label={name}
            checked={p.enabled}
            disabled={p.managed}
            onSave={async (next) => { await api.pluginAction(p.id, next ? "enable" : "disable", soul.id); await Promise.all([load(), loadPlugins(), loadContributions()]); }}
            testId={`assistant-plugin-${p.id}`}
            extra={own ? <Button size="sm" variant="ghost" aria-label={`${t.setManage} ${name}`} onClick={() => setSettings(true, "plugins", `${p.id}@${soul.id}`)}>{t.setManage}</Button> : null}
          />
        );
      })}
    </Section>
  ));
}
