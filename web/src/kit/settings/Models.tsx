import { Plus } from "lucide-react";
import { useEffect, useState } from "react";
import type { AliasModel, ProviderInfo, ProviderModelInfo } from "../../api/types";
import type { Dictionary } from "../../i18n";
import { nearestSupportedEffort } from "../../lib/utils";
import { useStore } from "../../store";
import { connectFailureText } from "../ConnectModel";
import { ModelFileProblem } from "../ModelFileProblem";
import { effortLabel } from "../../lib/models";
import { useMonoApi } from "../MonoClientProvider";
import { ProviderLogo, formatModelName, formatProviderName } from "../ProviderBrand";
import { useConfig } from "../useConfig";
import { Button } from "../ui/button";
import { Select } from "../ui/field";
import { Segmented } from "../ui/tabs";
import { useT } from "../useT";
import { Empty, Page, Section, SettingRow, SwitchRow, useChange, useManaged } from "./parts";

/** Choices of a model list, by account when there is more than one. */
export function ModelOptions({ models, providers }: { models: AliasModel[]; providers: ProviderInfo[] }) {
  const groups = [...Map.groupBy(models, (m) => m.provider ?? "")];
  const options = (list: AliasModel[]) => list.map((m) => <option key={m.alias} value={m.alias} disabled={m.retired}>{m.display_name || formatModelName(m.alias)}</option>);
  if (groups.length < 2) return options(models);
  return groups.map(([id, list]) => <optgroup key={id} label={formatProviderName(id, providers.find((p) => p.id === id)?.name)}>{options(list)}</optgroup>);
}

function isLocal(address: string | undefined): boolean {
  try {
    return ["localhost", "127.0.0.1", "[::1]"].includes(new URL(address ?? "").hostname);
  } catch {
    return false;
  }
}

/** Last real call first; without one, only what is known: a key is missing or not. */
function accountState(p: ProviderInfo, t: Dictionary): { text: string; problem?: "key" | "other" } {
  const name = formatProviderName(p.id, p.name);
  if (!p.keyless && !p.configured) return { text: t.setKeyMissing, problem: "key" };
  if (p.last_call && !p.last_call.ok) {
    const reason = p.last_call.reason ?? "";
    if (reason === "key_rejected" || reason === "key_missing") return { text: t.setKeyRejected, problem: "key" };
    return { text: connectFailureText(reason, name, t), problem: "other" };
  }
  if (p.last_call?.ok) return { text: t.setWorking };
  return { text: isLocal(p.address) ? t.setOnThisComputer : t.setNotUsedYet };
}

function AccountRow({ provider: p }: { provider: ProviderInfo }) {
  const t = useT();
  const api = useMonoApi();
  const loadProviders = useStore((s) => s.loadProviders);
  const loadModels = useStore((s) => s.loadModels);
  const toast = useStore((s) => s.toast);
  const connect = useStore((s) => s.setConnectModelOpen);
  const setSettings = useStore((s) => s.setSettings);
  const [models, setModels] = useState<ProviderModelInfo[] | null>(null);
  const on = p.enabled !== false;
  const state = accountState(p, t);
  const name = formatProviderName(p.id, p.name);
  useEffect(() => {
    if (!on) return;
    let current = true;
    void api.listProviderModels(p.id).then((list) => { if (current) setModels(list); }).catch(() => undefined);
    return () => { current = false; };
  }, [api, p.id, on]);

  const count = models ? t.setModelsShown.replace("{n}", String(models.filter((m) => m.enabled).length)).replace("{all}", String(models.length)) : "";
  const save = async (next: boolean) => {
    if (await api.setProviderEnabled(p.id, next)) toast("info", t.currentModelUnroutable);
    await Promise.all([loadProviders(), loadModels()]);
  };
  return (
    <SwitchRow
      icon={<ProviderLogo id={p.id} name={name} size={22} />}
      label={name}
      name={name}
      checked={on}
      onSave={save}
      testId={`account-${p.id}`}
      hint={on && state.problem ? <span className="text-err">{state.text}</span> : [on ? state.text : t.off, on ? count : ""].filter(Boolean).join(" · ")}
      extra={on && state.problem === "key"
        ? <Button size="sm" variant="outline" onClick={() => connect(p.id)}>{t.updateKey}</Button>
        : <Button size="sm" variant="ghost" aria-label={`${t.setManage} ${name}`} onClick={() => setSettings(true, "models", p.id)}>{t.setManage}</Button>}
    />
  );
}

function Account({ provider: p }: { provider: ProviderInfo }) {
  const t = useT();
  const api = useMonoApi();
  const loadModels = useStore((s) => s.loadModels);
  const connect = useStore((s) => s.setConnectModelOpen);
  const setSettings = useStore((s) => s.setSettings);
  const [models, setModels] = useState<ProviderModelInfo[] | null>(null);
  const [failed, setFailed] = useState(false);
  const name = formatProviderName(p.id, p.name);
  const state = accountState(p, t);
  useEffect(() => {
    let current = true;
    api.listProviderModels(p.id).then((list) => { if (current) setModels(list); }).catch(() => { if (current) setFailed(true); });
    return () => { current = false; };
  }, [api, p.id]);
  const change = async (model: ProviderModelInfo, enabled: boolean) => {
    await api.setProviderModelEnabled(p.id, model.id, enabled);
    setModels(await api.listProviderModels(p.id));
    await loadModels();
  };
  return (
    <Page title={name} icon={<ProviderLogo id={p.id} name={name} size={26} />} back={{ label: t.setProviders, onClick: () => setSettings(true, "models") }}>
      <Section title={t.setConnection}>
        <SettingRow label={state.problem ? <span className="text-err">{state.text}</span> : state.text} hint={p.key_source === "env" ? t.setKeyFromComputer : p.address}>
          {p.keyless ? null : <Button size="sm" variant="outline" onClick={() => connect(p.id)}>{t.updateKey}</Button>}
        </SettingRow>
      </Section>
      <Section title={t.setModels} hint={t.setModelsHint}>
        {failed ? <Empty>{t.connectUnreachable.replaceAll("{name}", name)}</Empty>
          : models === null ? <Empty>{t.loading}</Empty>
            : models.length === 0 ? <Empty>{t.providerModelsEmpty}</Empty>
              : models.map((m) => <SwitchRow key={m.id} label={m.display_name} checked={m.enabled} onSave={(next) => change(m, next)} testId={`model-${m.id}`} />)}
      </Section>
    </Page>
  );
}

function Defaults() {
  const t = useT();
  const models = useStore((s) => s.models);
  const providers = useStore((s) => s.providers);
  const loadModels = useStore((s) => s.loadModels);
  const loadAssistants = useStore((s) => s.loadAssistants);
  const { config, save: saveConfig } = useConfig();
  // The main assistant has these too.
  const save = async (change: Parameters<typeof saveConfig>[0]) => { await saveConfig(change); await loadAssistants(); };
  const model = useChange<string>();
  const effort = useChange<string>();
  const alias = model.wanted?.value ?? models.find((m) => m.current)?.alias ?? "";
  const levels = models.find((m) => m.alias === alias)?.efforts ?? [];
  const saved = (config.model as { reasoning_effort?: string } | undefined)?.reasoning_effort ?? "medium";
  const wanted = effort.wanted?.value ?? saved;
  const level = levels.includes(wanted) ? wanted : nearestSupportedEffort(wanted, levels);
  return (
    <Section title={t.setDefaults} hint={t.setDefaultsHint}>
      <SettingRow label={t.model} error={model.error}>
        <Select aria-label={t.model} value={alias} disabled={model.busy || models.length === 0} className="w-auto max-w-56" data-testid="default-model"
          onChange={(e) => { const next = e.target.value; void model.run(next, async () => { await save({ model: { alias: next } }); await loadModels(); }); }}>
          {alias ? null : <option value="">{t.chooseModel}</option>}
          <ModelOptions models={models.filter((m) => !m.retired || m.alias === alias)} providers={providers} />
        </Select>
      </SettingRow>
      {levels.length > 0 ? (
        <SettingRow label={t.setThinking} hint={t.setThinkingHint} error={effort.error} stack>
          <Segmented label={t.setThinking} value={level} className="max-md:w-full" onChange={(next) => void effort.run(next, () => save({ model: { reasoning_effort: next } }))}
            items={levels.map((id) => ({ id, label: effortLabel(id, t) }))} />
        </SettingRow>
      ) : null}
    </Section>
  );
}

/** Who finds out whom a message in a channel is for, unless the channel has its own choice. */
function Director() {
  const t = useT();
  const models = useStore((s) => s.models);
  const providers = useStore((s) => s.providers);
  const { config, save } = useConfig();
  const change = useChange<string>();
  const value = change.wanted?.value ?? (config.channels as { director?: string } | undefined)?.director ?? "auto";
  return (
    <Section title={t.channels}>
      <SettingRow stack label={t.director} hint={value === "off" ? t.directorOffHint : t.directorHint} error={change.error}>
        <Select aria-label={t.director} value={value} disabled={change.busy} className="w-auto max-w-full" data-testid="default-director"
          onChange={(e) => { const next = e.target.value; void change.run(next, () => save({ channels: { director: next } })); }}>
          <option value="auto">{t.directorAuto}</option>
          <option value="off">{t.directorOff}</option>
          <ModelOptions models={models.filter((m) => !m.retired || m.alias === value)} providers={providers} />
        </Select>
      </SettingRow>
    </Section>
  );
}

export function Models() {
  const t = useT();
  const managed = useManaged();
  const item = useStore((s) => s.settingsItem);
  const providers = useStore((s) => s.providers);
  const loadProviders = useStore((s) => s.loadProviders);
  const loadModels = useStore((s) => s.loadModels);
  const connect = useStore((s) => s.setConnectModelOpen);
  const connecting = useStore((s) => s.connectModelOpen);
  // A connection made in the dialog changes what is listed here.
  useEffect(() => {
    if (connecting) return;
    void loadModels();
    if (!managed) void loadProviders();
  }, [connecting, managed, loadModels, loadProviders]);

  const open = managed ? undefined : providers.find((p) => p.id === item);
  if (open) return <Account key={open.id} provider={open} />;
  return (
    <Page title={managed ? t.setModels : t.setProviders}>
      {managed ? null : (
        <Section title={t.setAccounts} testId="accounts" action={<Button size="sm" variant="outline" onClick={() => connect(true)}><Plus aria-hidden="true" />{t.setConnectAccount}</Button>}>
          <ModelFileProblem />
          {providers.length === 0 ? <Empty>{t.setNoAccounts}</Empty> : providers.map((p) => <AccountRow key={p.id} provider={p} />)}
        </Section>
      )}
      <Defaults />
      <Director />
    </Page>
  );
}
