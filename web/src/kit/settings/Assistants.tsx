import { Plus } from "lucide-react";
import { useEffect, useState } from "react";
import type { PluginInfo, ResetMode, Soul } from "../../api/types";
import { useStore } from "../../store";
import { BotAvatar } from "../BotAvatar";
import { useMonoApi } from "../MonoClientProvider";
import { PluginIcon, getPluginDisplayName } from "../PluginIcon";
import { Button } from "../ui/button";
import { Dialog } from "../ui/dialog";
import { Stay } from "../ui/stay";
import { useT } from "../useT";
import { Empty, Page, Section, SettingRow, SwitchRow, byKind, errorText } from "./parts";

/** Clearing reaches the memory of every assistant, so it is offered for all of them together. */
function ClearMemory({ onClose }: { onClose: () => void }) {
  const t = useT();
  const api = useMonoApi();
  const toast = useStore((s) => s.toast);
  const reload = useStore((s) => s.loadAssistants);
  const soul = useStore((s) => s.souls.find((x) => x.is_default) ?? s.souls[0]);
  const [mode, setMode] = useState<ResetMode>("soft");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const clear = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.resetSoul(soul.id, mode);
      toast("ok", t.setMemoryCleared);
      onClose();
      void reload();
    } catch (e) {
      setError(errorText(e, t.errorGeneric));
    } finally {
      setBusy(false);
    }
  };
  const choices: { id: ResetMode; label: string; hint: string }[] = [
    { id: "soft", label: t.setClearMine, hint: t.setClearMineHint },
    { id: "hard", label: t.setClearAll, hint: t.setClearAllHint },
  ];
  return (
    <Dialog open onClose={onClose} title={t.setClearTitle}>
      <div className="space-y-4 px-5 pt-1 pb-5">
        <fieldset className="space-y-2">
          <legend className="pb-2 text-fg2">{t.setClearLead}</legend>
          {choices.map((c) => (
            <label key={c.id} className="flex cursor-pointer gap-3 rounded-lg border border-border px-3.5 py-3 hover:bg-hover has-checked:border-fg">
              <input type="radio" name="clear-memory" className="mt-1 accent-accent" checked={mode === c.id} onChange={() => setMode(c.id)} />
              <span><span className="block font-medium">{c.label}</span><span className="block text-xs leading-[18px] text-mutedfg">{c.hint}</span></span>
            </label>
          ))}
        </fieldset>
        {error ? <p role="alert" className="text-xs text-err">{error}</p> : null}
        <div className="flex justify-end gap-2">
          <Button variant="outline" onClick={onClose}>{t.cancel}</Button>
          <Button variant="destructive" disabled={busy || !soul} onClick={() => void clear()}>{t.setClearNow}</Button>
        </div>
      </div>
    </Dialog>
  );
}

export function AssistantPlugins({ soul }: { soul: Soul }) {
  const t = useT();
  const api = useMonoApi();
  const setSettings = useStore((s) => s.setSettings);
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
            onSave={async (next) => { await api.pluginAction(p.id, next ? "enable" : "disable", soul.id); await load(); }}
            testId={`assistant-plugin-${p.id}`}
            extra={own ? <Button size="sm" variant="ghost" aria-label={`${t.setManage} ${name}`} onClick={() => setSettings(true, "plugins", `${p.id}@${soul.id}`)}>{t.setManage}</Button> : null}
          />
        );
      })}
    </Section>
  ));
}

function Assistant({ soul }: { soul: Soul }) {
  const t = useT();
  const setSettings = useStore((s) => s.setSettings);
  const edit = useStore((s) => s.setAssistantForm);
  return (
    <Page title={soul.name} lead={soul.bio} icon={<BotAvatar soul={soul} size={32} />} back={{ label: t.setAssistants, onClick: () => setSettings(true, "assistants") }}>
      <Section title={t.setAbout} action={<Button size="sm" variant="outline" onClick={() => edit(soul.id)}>{t.edit}</Button>}>
        <SettingRow label={t.instructions} hint={<span className="line-clamp-4 whitespace-pre-wrap">{soul.instructions || t.setNoInstructions}</span>} />
        <SettingRow label={t.memoryStats} hint={t.setRemembers.replace("{n}", (soul.memory_facts ?? 0).toLocaleString())} />
      </Section>
      <AssistantPlugins soul={soul} />
    </Page>
  );
}

export function Assistants() {
  const t = useT();
  const item = useStore((s) => s.settingsItem);
  const souls = useStore((s) => s.souls);
  const setSettings = useStore((s) => s.setSettings);
  const edit = useStore((s) => s.setAssistantForm);
  const [clearing, setClearing] = useState(false);
  const open = souls.find((s) => s.id === item);
  if (open) return <Assistant key={open.id} soul={open} />;
  return (
    <Page title={t.setAssistants} lead={t.setAssistantsLead}>
      <Section title={t.setYourAssistants} action={<Button size="sm" variant="outline" onClick={() => edit("new")}><Plus aria-hidden="true" />{t.setNewAssistant}</Button>}>
        {souls.map((s) => (
          <SettingRow key={s.id} icon={<BotAvatar soul={s} size={28} />} label={s.name} hint={s.bio || t.setRemembers.replace("{n}", (s.memory_facts ?? 0).toLocaleString())}>
            <Button size="sm" variant="ghost" aria-label={`${t.setManage} ${s.name}`} onClick={() => setSettings(true, "assistants", s.id)}>{t.setManage}</Button>
          </SettingRow>
        ))}
      </Section>
      <Section title={t.memoryStats}>
        <SettingRow label={t.setClearTitle} hint={t.setClearRowHint}>
          <Button size="sm" variant="outline" onClick={() => setClearing(true)}>{t.setClearOpen}</Button>
        </SettingRow>
      </Section>
      <Stay>{clearing ? <ClearMemory onClose={() => setClearing(false)} /> : null}</Stay>
    </Page>
  );
}
