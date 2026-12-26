import { useEffect, useRef, useState } from "react";
import type { ContributionSurface, PluginConfigField, PluginInfo } from "../../api/types";
import { contributionVisibilityKey } from "../../api/types";
import type { Dictionary } from "../../i18n";
import { useStore } from "../../store";
import { useMonoApi } from "../MonoClientProvider";
import { PluginIcon, getPluginDisplayName } from "../PluginIcon";
import { PluginWebviewHost } from "../PluginWebviewHost";
import { BotAvatar } from "../BotAvatar";
import { Button } from "../ui/button";
import { Textarea } from "../ui/field";
import { Dialog } from "../ui/dialog";
import { useT } from "../useT";
import { Pairing } from "./Pairing";
import { PluginSkills } from "./Skills";
import { PluginField, fieldText, fieldValue } from "./PluginFields";
import { Empty, Page, Section, SettingRow, SwitchRow, useChange, useManaged } from "./parts";

const MENU_SURFACES = ["sidebar_views", "chat_panels", "composer_actions", "status_bar"] as const satisfies readonly ContributionSurface[];

/** Declared fields a plugin still needs, by the names of its missing secrets. */
export function missingFields(plugin: PluginInfo, schema: PluginConfigField[]): PluginConfigField[] {
  const names = (plugin.needs ?? []).filter((n) => n.startsWith("secret:")).map((n) => n.slice("secret:".length));
  return names.map((key) => schema.find((f) => f.key === key) ?? { key, type: "secret" });
}

/** Switches a plugin. One that is not set up yet is refused; its row then says what is missing. */
export async function switchPlugin(api: ReturnType<typeof useMonoApi>, id: string, on: boolean, reload: () => Promise<void>, soulId?: string): Promise<void> {
  try {
    await api.pluginAction(id, on ? "enable" : "disable", soulId);
  } catch (e) {
    const now = await api.listPlugins(soulId);
    if (!now.find((p) => p.id === id)?.needs?.length) throw e;
  }
  await reload();
}

export function pluginState(plugin: PluginInfo, locale: string, t: Dictionary): { text: string; problem: boolean } {
  const missing = missingFields(plugin, plugin.config_schema ?? []);
  if (missing.length > 0) return { text: t.setNeeds.replace("{what}", missing.map((f) => fieldText(f.label, locale) || f.key).join(", ")), problem: true };
  if (plugin.needs?.includes("pairing")) return { text: t.setNeedsPairing, problem: true };
  if (!plugin.enabled) return { text: t.off, problem: false };
  if (plugin.status === "running") return { text: t.setWorking, problem: false };
  return ["error", "failed", "crashed"].includes(plugin.status) ? { text: t.setPluginFailed, problem: true } : { text: t.setNotRunning, problem: false };
}

function ConfigForm({ plugin, soulId, onSaved }: { plugin: PluginInfo; soulId?: string; onSaved: () => Promise<void> }) {
  const t = useT();
  const api = useMonoApi();
  const locale = useStore((s) => s.resolvedLocale);
  const [saved, setSaved] = useState<Record<string, unknown> | null>(null);
  const [schema, setSchema] = useState(plugin.config_schema ?? []);
  const [draft, setDraft] = useState<Record<string, unknown>>({});
  const managed = useManaged();
  // Fields where this assistant follows the common value; unknown for the common values themselves.
  const [inherited, setInherited] = useState<string[] | null>(null);
  const [asText, setAsText] = useState<string | null>(null);
  const { error, busy, run } = useChange<true>();
  const load = async () => {
    const res = await api.getPluginConfig(plugin.id, soulId);
    setSaved(res.config);
    setInherited(soulId ? res.inherited ?? null : null);
    setSchema(res.config_schema ?? plugin.config_schema ?? []);
  };
  useEffect(() => { void load().catch(() => setSaved({})); }, [api, plugin.id, soulId]);
  if (saved === null) return <Section title={t.settings}><Empty>{t.loading}</Empty></Section>;
  if (schema.length === 0 && !asText) return null;
  const patch = Object.fromEntries(schema.filter((f) => f.key in draft).map((f) => [f.key, fieldValue(f, draft[f.key])]).filter(([, v]) => v !== undefined));
  const write = async (values: Record<string, unknown>) => {
    await api.savePluginConfig(plugin.id, values, soulId);
    // A running plugin reads its settings when it starts.
    if (plugin.status === "running") await api.pluginAction(plugin.id, "restart", soulId);
    setDraft({});
    await Promise.all([load(), onSaved()]);
  };
  const saveText = async () => {
    let next: unknown;
    try { next = JSON.parse(asText ?? ""); } catch { throw new Error(t.setNotJson); }
    if (!next || typeof next !== "object" || Array.isArray(next)) throw new Error(t.setNotJson);
    await api.savePluginConfig(plugin.id, next as Record<string, unknown>, soulId);
    if (plugin.status === "running") await api.pluginAction(plugin.id, "restart", soulId);
    setAsText(null);
    await Promise.all([load(), onSaved()]);
  };
  const toggle = managed ? null : <Button size="sm" variant="ghost" aria-pressed={asText !== null} onClick={() => setAsText(asText === null ? JSON.stringify(saved, null, 2) : null)}>{asText === null ? t.setAsText : t.setAsForm}</Button>;
  if (asText !== null) {
    return (
      <Section title={t.settings} testId="plugin-config" action={toggle}>
        <form className="space-y-3 py-3" onSubmit={(e) => { e.preventDefault(); void run(true, saveText); }}>
          <Textarea aria-label={t.setAsText} className="min-h-40 font-mono" spellCheck={false} value={asText} onChange={(e) => setAsText(e.target.value)} />
          {error ? <p role="alert" className="text-xs text-err">{error}</p> : null}
          <Button type="submit" disabled={busy}>{t.save}</Button>
        </form>
      </Section>
    );
  }
  return (
    <Section title={t.settings} testId="plugin-config" action={toggle}>
      <form className="space-y-4 py-3" onSubmit={(e) => { e.preventDefault(); void run(true, () => write(patch)); }}>
        {schema.map((f) => (
          <div key={f.key}>
            <PluginField field={f} locale={locale} value={f.key in draft ? draft[f.key] : saved[f.key]} onChange={(v) => setDraft((d) => ({ ...d, [f.key]: v }))} />
            {inherited && !(f.key in draft) ? (
              <p className="flex min-h-7 items-center gap-1 text-xs text-mutedfg">
                {inherited.includes(f.key) ? t.setCommonValue : <>{t.setOwnValue}<Button size="xs" variant="ghost" disabled={busy} onClick={() => void run(true, () => write({ [f.key]: null }))}>{t.setUseCommon}</Button></>}
              </p>
            ) : null}
          </div>
        ))}
        {error ? <p role="alert" className="text-xs text-err">{error}</p> : null}
        <Button type="submit" disabled={busy || Object.keys(patch).length === 0}>{t.save}</Button>
      </form>
    </Section>
  );
}

function Menus({ plugin }: { plugin: PluginInfo }) {
  const t = useT();
  const all = useStore((s) => s.allContributions);
  const hidden = useStore((s) => s.hiddenPluginUi);
  const toggle = useStore((s) => s.togglePluginUiVisibility);
  const places: Record<(typeof MENU_SURFACES)[number], string> = { sidebar_views: t.setInSidebar, chat_panels: t.setInPanel, composer_actions: t.setInComposer, status_bar: t.setInStatus };
  const rows = MENU_SURFACES.flatMap((surface) => (all?.[surface] ?? []).filter((c) => c.plugin_id === plugin.id).map((c) => ({ surface, c, key: contributionVisibilityKey(c.plugin_id, surface, c.id) })));
  if (rows.length === 0) return null;
  return (
    <Section title={t.setShows}>
      {rows.map(({ surface, c, key }) => <SwitchRow key={key} label={c.title} hint={places[surface]} checked={!hidden.includes(key)} onSave={() => toggle(key)} testId={`menu-${key}`} />)}
    </Section>
  );
}

function Remove({ plugin, name, onRemoved }: { plugin: PluginInfo; name: string; onRemoved: () => Promise<void> }) {
  const t = useT();
  const api = useMonoApi();
  const [asking, setAsking] = useState(false);
  const { error, busy, run } = useChange<true>();
  return (
    <Section title={t.setRemoveTitle}>
      <SettingRow label={t.setRemoveLabel.replace("{name}", name)} hint={t.setRemoveHint}>
        <Button size="sm" variant="outline" onClick={() => setAsking(true)}>{t.removePlugin}</Button>
      </SettingRow>
      <Dialog open={asking} onClose={() => setAsking(false)} title={t.setRemoveLabel.replace("{name}", name)}>
        <div className="space-y-4 px-5 pt-1 pb-5">
          <p className="text-fg2">{t.setRemoveHint}</p>
          {error ? <p role="alert" className="text-xs text-err">{error}</p> : null}
          <div className="flex justify-end gap-2">
            <Button variant="outline" onClick={() => setAsking(false)}>{t.cancel}</Button>
            <Button variant="destructive" disabled={busy} data-testid="confirm-remove" onClick={() => void run(true, async () => { await api.removePlugin(plugin.id); await onRemoved(); })}>{t.removePlugin}</Button>
          </div>
        </div>
      </Dialog>
    </Section>
  );
}

/** One plugin, for all assistants or, with `soulId`, as that assistant's own connection. */
export function PluginPage({ plugin, soulId, onChanged }: { plugin: PluginInfo; soulId?: string; onChanged: () => Promise<void> }) {
  const t = useT();
  const api = useMonoApi();
  const managed = useManaged();
  const locale = useStore((s) => s.resolvedLocale);
  const souls = useStore((s) => s.souls);
  const setSettings = useStore((s) => s.setSettings);
  const contributions = useStore((s) => s.contributions);
  const process = useChange<string>();
  const name = getPluginDisplayName(plugin);
  const soul = souls.find((s) => s.id === soulId);
  const perAssistant = plugin.assistant_scope === "per_assistant";
  const listed = perAssistant && !soul;
  const state = pluginState(plugin, locale, t);
  const missing = missingFields(plugin, plugin.config_schema ?? []);
  const locked = plugin.managed ? t.setManagedPlugin : undefined;
  const act = (action: "start" | "stop" | "restart") => void process.run(action, async () => { await api.pluginAction(plugin.id, action, soulId); await onChanged(); });
  const turn = (next: boolean) => switchPlugin(api, plugin.id, next, onChanged, soulId);
  const checks = useRef(0);
  const [paired, setPaired] = useState(false);
  const [ownStates, setOwnStates] = useState<Record<string, PluginInfo>>({});
  useEffect(() => {
    if (!listed || souls.length === 0) return;
    let alive = true;
    void Promise.all(
      souls.map((s) =>
        api.listPlugins(s.id)
          .then((list) => [s.id, list.find((p) => p.id === plugin.id)] as const)
          .catch(() => [s.id, undefined] as const),
      ),
    ).then((entries) => {
      if (!alive) return;
      const next: Record<string, PluginInfo> = {};
      for (const [id, info] of entries) if (info) next[id] = info;
      setOwnStates(next);
    });
    return () => { alive = false; };
  }, [api, listed, plugin.id, plugin.assistants, souls]);
  const assistantHint = (id: string) => {
    const info = ownStates[id];
    if (info) return pluginState(info, locale, t).text;
    return plugin.assistants?.includes(id) ? t.on : plugin.needs_pairing ? t.setNeedsPairing : t.off;
  };
  // The plugin says for a moment after its start that it is not paired.
  const settling = paired && !!plugin.needs?.includes("pairing");
  const starting = settling || (plugin.enabled && plugin.status === "stopped" && !state.problem);
  useEffect(() => {
    if (!starting || checks.current >= 10) return;
    const timer = setTimeout(() => { checks.current += 1; void onChanged(); }, 1000);
    return () => clearTimeout(timer);
  }, [starting, plugin, onChanged]);
  const openField = () => {
    const field = document.getElementById(`field-${missing[0].key}`);
    field?.scrollIntoView({ block: "center" });
    field?.focus();
  };

  return (
    <Page
      title={soul ? `${name} · ${soul.name}` : name}
      lead={fieldText(plugin.summary, locale) || plugin.description}
      icon={<PluginIcon id={plugin.id} name={plugin.name} displayName={plugin.display_name} iconUrl={plugin.icon_url} iconSvg={plugin.icon_svg} size={28} />}
      back={soul ? { label: soul.name, onClick: () => setSettings(true, "assistants", soul.id) } : { label: t.plugins, onClick: () => setSettings(true, "plugins") }}
    >
      {listed ? (
        <Section title={t.setWhoUses} hint={t.setPerAssistantHint} testId="plugin-assistants">
          {souls.map((s) => (
            <SettingRow key={s.id} label={s.name} hint={assistantHint(s.id)}>
              <Button size="sm" variant="ghost" aria-label={`${t.setSetUp} ${name}: ${s.name}`} onClick={() => setSettings(true, "plugins", `${plugin.id}@${s.id}`)}>{t.setSetUp}</Button>
            </SettingRow>
          ))}
        </Section>
      ) : (
        <Section title={perAssistant ? t.setConnection : t.setState} testId="plugin-connection">
          <SwitchRow
            label={soul ? t.setOnForOne.replace("{name}", soul.name) : t.setOnForAll}
            hint={settling ? t.setNotRunning : state.problem ? <span className="text-err">{state.text}</span> : state.text}
            blocked={locked}
            checked={plugin.enabled}
            testId="plugin-enabled"
            onSave={turn}
            extra={missing.length > 0 ? <Button size="sm" variant="outline" onClick={openField}>{t.setEnterNow}</Button> : null}
          />
          {plugin.needs_pairing || plugin.needs?.includes("pairing") ? (
            <Pairing key={`${plugin.id}@${soulId}`} pluginId={plugin.id} soulId={soulId} onPaired={() => { setPaired(true); return turn(true); }} />
          ) : null}
        </Section>
      )}
      {perAssistant || soul || !plugin.enabled || souls.length < 2 ? null : (
        <Section title={t.setWhoUses} hint={t.setWhoUsesHint} testId="plugin-users">
          {souls.map((s) => (
            <SwitchRow
              key={s.id} icon={<BotAvatar soul={s} size={28} />} label={s.name} checked={plugin.assistants?.includes(s.id) ?? true} disabled={plugin.managed} testId={`plugin-user-${s.id}`}
              onSave={(next) => switchPlugin(api, plugin.id, next, onChanged, s.id)}
              extra={plugin.config_schema?.length ? <Button size="sm" variant="ghost" aria-label={`${t.setOwnSettings}: ${s.name}`} onClick={() => setSettings(true, "plugins", `${plugin.id}@${s.id}`)}>{t.setOwnSettings}</Button> : null}
            />
          ))}
        </Section>
      )}
      {listed ? null : <ConfigForm key={`${plugin.id}@${soulId}`} plugin={plugin} soulId={soulId} onSaved={onChanged} />}
      {(contributions?.settings_sections ?? []).filter((c) => c.plugin_id === plugin.id && !listed).map((c) => (
        <Section key={c.id} title={c.title}><PluginWebviewHost contribution={c} soulId={soulId ?? null} embedded /></Section>
      ))}
      {soul ? null : <PluginSkills pluginId={plugin.id} />}
      {soul ? null : <Menus plugin={plugin} />}
      {managed || listed || locked ? null : (
        <Section title={t.setProcess}>
          <SettingRow label={plugin.status === "running" ? t.setRunning : t.setNotRunning} error={process.error} hint={plugin.version ? t.setVersion.replace("{version}", plugin.version) : undefined}>
            {plugin.status === "running" ? (
              <>
                <Button size="sm" variant="outline" disabled={process.busy} onClick={() => act("restart")}>{t.restart}</Button>
                <Button size="sm" variant="outline" disabled={process.busy} onClick={() => act("stop")}>{t.stop}</Button>
              </>
            ) : <Button size="sm" variant="outline" disabled={process.busy} onClick={() => act("start")}>{t.start}</Button>}
          </SettingRow>
        </Section>
      )}
      {managed || soul || locked ? null : <Remove plugin={plugin} name={name} onRemoved={async () => { setSettings(true, "plugins"); await onChanged(); }} />}
    </Page>
  );
}

