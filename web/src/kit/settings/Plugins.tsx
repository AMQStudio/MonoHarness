import { Search, Server } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { MarketplaceEntry, McpServerInfo, PluginInfo } from "../../api/types";
import { cn, focusRing } from "../../lib/utils";
import { useStore } from "../../store";
import { useMonoApi } from "../MonoClientProvider";
import { PluginIcon, getPluginDisplayName } from "../PluginIcon";
import { Button } from "../ui/button";
import { Field, Input } from "../ui/field";
import { Tabs } from "../ui/tabs";
import { useT } from "../useT";
import { fieldText } from "./PluginFields";
import { PluginPage, pluginState, switchPlugin } from "./PluginPage";
import { Skills } from "./Skills";
import { Empty, Page, Section, SettingRow, SwitchRow, byKind, errorText, useChange, useManaged } from "./parts";

type Tab = "plugins" | "servers" | "skills";

function useWho() {
  const t = useT();
  const souls = useStore((s) => s.souls);
  return (p: PluginInfo) => {
    const on = souls.filter((s) => p.assistants?.includes(s.id));
    if (on.length === 0) return p.assistant_scope === "per_assistant" ? t.setForNone : "";
    return on.length === souls.length ? t.setForAll : t.setForSome.replace("{names}", on.map((s) => s.name).join(", "));
  };
}

/** Newer than what is installed, comparing the numbers of the two versions. */
export function isNewer(offered: string | undefined, installed: string | undefined): boolean {
  return Boolean(offered && installed) && new Intl.Collator("en", { numeric: true }).compare(offered ?? "", installed ?? "") > 0;
}

function UpdateButton({ name, version, onUpdate }: { name: string; version: string; onUpdate: () => Promise<void> }) {
  const t = useT();
  const { error, busy, run } = useChange<true>();
  return <>{error ? <span role="alert" className="text-xs text-err">{error}</span> : null}<Button size="sm" variant="outline" disabled={busy} title={t.setVersion.replace("{version}", version)} aria-label={`${t.setUpdate} ${name}`} onClick={() => void run(true, onUpdate)}>{busy ? t.setInstalling : t.setUpdate}</Button></>;
}

function Installed({ plugins, catalog, reload, query, onUpdate }: { plugins: PluginInfo[]; catalog: MarketplaceEntry[]; reload: () => Promise<void>; query: string; onUpdate: (id: string) => Promise<void> }) {
  const t = useT();
  const api = useMonoApi();
  const who = useWho();
  const locale = useStore((s) => s.resolvedLocale);
  const setSettings = useStore((s) => s.setSettings);
  const rows = plugins.filter((p) => `${getPluginDisplayName(p)} ${p.description ?? ""}`.toLowerCase().includes(query));
  if (rows.length === 0) return <Section title={t.installed} testId="installed-plugins"><Empty>{query ? t.noResults : t.setNoPlugins}</Empty></Section>;
  return byKind(rows, t).map(({ title, hint: about, plugins: group }) => (
    <Section key={title} title={title} hint={about} testId="installed-plugins">
      {group.map((p) => {
        const name = getPluginDisplayName(p);
        const state = pluginState(p, locale, t);
        const summary = fieldText(p.summary, locale);
        const icon = <PluginIcon id={p.id} name={p.name} displayName={p.display_name} iconUrl={p.icon_url} iconSvg={p.icon_svg} size={24} />;
        const offered = catalog.find((m) => m.id === p.id)?.version;
        const open = <>{!p.managed && offered && isNewer(offered, p.version) ? <UpdateButton name={name} version={offered} onUpdate={() => onUpdate(p.id)} /> : null}<Button size="sm" variant={state.problem ? "outline" : "ghost"} aria-label={`${state.problem ? t.setSetUp : t.setManage} ${name}`} onClick={() => setSettings(true, "plugins", p.id)}>{state.problem ? t.setSetUp : t.setManage}</Button></>;
        const hint = state.problem ? <span className="text-err">{state.text}</span> : <>{summary ? <span className="block">{summary}</span> : null}{[state.text, p.enabled ? who(p) : ""].filter(Boolean).join(" · ")}</>;
        if (p.assistant_scope === "per_assistant") return <SettingRow key={p.id} icon={icon} label={name} hint={<>{summary ? <span className="block">{summary}</span> : null}{who(p)}</>} testId={`plugin-${p.id}-row`}>{open}</SettingRow>;
        return (
          <SwitchRow key={p.id} icon={icon} label={name} name={`${name}: ${t.setOnForAll}`} hint={hint} checked={p.enabled} disabled={p.managed} extra={open} testId={`plugin-${p.id}`}
            onSave={(next) => switchPlugin(api, p.id, next, reload)} />
        );
      })}
    </Section>
  ));
}

function AvailableRow({ entry, onInstall }: { entry: MarketplaceEntry; onInstall: () => Promise<void> }) {
  const t = useT();
  const { error, busy, run } = useChange<true>();
  const name = getPluginDisplayName(entry);
  return (
    <SettingRow icon={<PluginIcon id={entry.id} name={entry.name} displayName={entry.display_name} iconUrl={entry.icon_url} iconSvg={entry.icon_svg} size={24} />} label={name} hint={entry.description} error={error} testId={`available-${entry.id}`}>
      <Button size="sm" variant="outline" disabled={busy} aria-label={`${t.install} ${name}`} onClick={() => void run(true, onInstall)}>{busy ? t.setInstalling : t.install}</Button>
    </SettingRow>
  );
}

function FromRepository({ onInstall }: { onInstall: (repo: string) => Promise<void> }) {
  const t = useT();
  const [repo, setRepo] = useState("");
  const { error, busy, run } = useChange<true>();
  return (
    <form className="pt-2" onSubmit={(e) => { e.preventDefault(); void run(true, () => onInstall(repo.trim())).then((ok) => { if (ok) setRepo(""); }); }}>
      <Field label={t.setFromRepo} hint={t.setFromRepoHint} error={error}>
        <span className="flex gap-2">
          <Input id="plugin-repo" value={repo} onChange={(e) => setRepo(e.target.value)} placeholder={t.repoPlaceholder} autoComplete="off" spellCheck={false} />
          <Button type="submit" variant="outline" disabled={busy || !repo.trim()}>{busy ? t.setInstalling : t.install}</Button>
        </span>
      </Field>
      <a href={t.pluginDocsUrl} target="_blank" rel="noreferrer" className={cn(focusRing, "mt-3 inline-flex items-center gap-1 rounded-sm text-sm text-fg underline underline-offset-4")}>{t.setFindPlugins}</a>
    </form>
  );
}

function Servers({ query }: { query: string }) {
  const t = useT();
  const api = useMonoApi();
  const [servers, setServers] = useState<McpServerInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    api.listMcpServers().then((list) => { if (current) setServers(list); }).catch((e: unknown) => { if (current) setError(errorText(e, t.errorGeneric)); });
    return () => { current = false; };
  }, [api, t]);
  const rows = (servers ?? []).filter((s) => s.id.toLowerCase().includes(query));
  return (
    <Section title={t.setServers} hint={t.setServersHint} testId="tool-servers">
      {error ? <Empty>{error}</Empty> : servers === null ? <Empty>{t.loading}</Empty> : rows.length === 0 ? <Empty>{query ? t.noResults : t.setNoServers}</Empty> : rows.map((s) => (
        <SettingRow
          key={s.id}
          icon={<Server className="size-5 text-mutedfg" aria-hidden="true" />}
          label={s.id}
          error={s.enabled ? s.error : undefined}
          hint={!s.enabled ? t.off : s.connected ? t.setServerTools.replace("{n}", String(s.tools?.length ?? 0)) : s.error ? undefined : t.setNotRunning}
        />
      ))}
    </Section>
  );
}

export function Plugins() {
  const t = useT();
  const api = useMonoApi();
  const managed = useManaged();
  const locale = useStore((s) => s.resolvedLocale);
  const item = useStore((s) => s.settingsItem);
  const souls = useStore((s) => s.souls);
  const loadContributions = useStore((s) => s.loadContributions);
  const loadPlugins = useStore((s) => s.loadPlugins);
  const [tab, setTab] = useState<Tab>("plugins");
  const [query, setQuery] = useState("");
  const [known, setKnown] = useState<{ soulId?: string; list: PluginInfo[] } | null>(null);
  const [catalog, setCatalog] = useState<MarketplaceEntry[]>([]);
  const [error, setError] = useState<string | null>(null);

  const at = item?.lastIndexOf("@") ?? -1;
  const soulId = item && at > 0 && souls.some((s) => s.id === item.slice(at + 1)) ? item.slice(at + 1) : undefined;
  const pluginId = soulId ? item?.slice(0, at) : item;

  // What is on for one assistant is not what is on for another.
  const plugins = known && known.soulId === soulId ? known.list : null;
  const asked = useRef(0);
  const load = useCallback(async () => {
    const mine = ++asked.current;
    setError(null);
    try {
      const [list, catalog] = await Promise.all([api.listPlugins(soulId), api.listMarketplace().catch(() => [])]);
      if (mine !== asked.current) return;
      setKnown({ soulId, list });
      setCatalog(catalog);
    } catch (e) {
      if (mine === asked.current) setError(errorText(e, t.errorGeneric));
    }
  }, [api, soulId, t]);
  useEffect(() => { void load(); }, [load]);
  const reload = async () => { await Promise.all([load(), loadContributions(), loadPlugins()]); };

  const open = plugins?.find((p) => p.id === pluginId);
  if (open) return <PluginPage key={item} plugin={open} soulId={soulId} onChanged={reload} />;

  if (pluginId && !plugins && !error) return <Empty>{t.loading}</Empty>;

  const install = async (body: { id?: string; repo?: string }) => { await api.installPlugin(body); await reload(); };
  const needle = query.trim().toLowerCase();
  const offered = catalog.filter((m) => !m.installed && !plugins?.some((p) => p.id === m.id)).map((m) => ({ ...m, description: fieldText(m.summary, locale) || m.description })).filter((m) => `${getPluginDisplayName(m)} ${m.description ?? ""}`.toLowerCase().includes(needle));
  return (
    <Page title={t.plugins} lead={t.setPluginsLead}>
      <div className="space-y-4">
        <Tabs label={t.plugins} value={tab} onChange={setTab} items={[{ id: "plugins", label: t.plugins }, { id: "servers", label: t.setServers }, { id: "skills", label: t.skillsTab }]} />
        <label className="relative block">
          <Search className="absolute top-1/2 left-3 size-4 -translate-y-1/2 text-mutedfg" aria-hidden="true" />
          <Input type="search" className="pl-9!" aria-label={t.setSearchHere} placeholder={t.setSearchHere} value={query} onChange={(e) => setQuery(e.target.value)} />
        </label>
      </div>
      {tab === "servers" ? <Servers query={needle} /> : tab === "skills" ? <Skills query={needle} /> : error ? <p role="alert" className="text-err">{error}</p> : plugins === null ? <Empty>{t.loading}</Empty> : (
        <>
          <Installed plugins={plugins} catalog={catalog} reload={reload} query={needle} onUpdate={(id) => install({ id })} />
          {offered.length > 0 ? (
            <Section title={t.setAvailable} testId="available-plugins">
              {offered.map((m) => <AvailableRow key={m.id} entry={m} onInstall={() => install({ id: m.id })} />)}
            </Section>
          ) : null}
          {managed ? null : <FromRepository onInstall={(repo) => install({ repo })} />}
        </>
      )}
    </Page>
  );
}
