import { Search } from "lucide-react";
import { useEffect, useState, type ReactNode } from "react";
import type { RoleRule } from "../../api/types";
import { useStore } from "../../store";
import { useMonoApi } from "../MonoClientProvider";
import { Button } from "../ui/button";
import { Input } from "../ui/field";
import { Tabs } from "../ui/tabs";
import { useT } from "../useT";
import { SchemaForm } from "./SchemaForm";
import { Empty, Page, Section, SettingRow, errorText, useChange } from "./parts";

type Tab = "keys" | "usage" | "health" | "activity" | "rules";
type Data = Record<string, unknown>;
const TABS: Tab[] = ["keys", "usage", "health", "activity", "rules"];
const text = (v: unknown) => (typeof v === "string" ? v : v == null ? "" : typeof v === "object" ? JSON.stringify(v) : String(v));
const num = (v: unknown) => (typeof v === "number" && Number.isFinite(v) ? v : 0);
const list = (v: unknown) => (Array.isArray(v) ? (v as Data[]) : []);

/** Loads once, and says so when it cannot. */
function Loaded<T>({ load, children }: { load: () => Promise<T>; children: (data: T) => ReactNode }) {
  const t = useT();
  const [state, setState] = useState<{ data: T } | { error: string } | null>(null);
  useEffect(() => {
    let current = true;
    load().then((data) => { if (current) setState({ data }); }).catch((e: unknown) => { if (current) setState({ error: errorText(e, t.errorGeneric) }); });
    return () => { current = false; };
  }, []);
  if (!state) return <Empty>{t.loading}</Empty>;
  return "error" in state ? <p role="alert" className="text-err">{state.error}</p> : children(state.data);
}

function Usage() {
  const t = useT();
  const api = useMonoApi();
  const locale = useStore((s) => s.resolvedLocale);
  const money = new Intl.NumberFormat(locale, { style: "currency", currency: "USD", maximumFractionDigits: 4 });
  const tokensOf = (r: Data) => num(r.tokens) || num(r.input_tokens) + num(r.output_tokens);
  return (
    <Loaded load={() => api.getUsage()}>
      {(usage) => {
        const purposes = list(usage.purposes);
        const rows = list(usage.by_model).length > 0 ? list(usage.by_model) : purposes;
        const total = num(usage.total_tokens) || rows.reduce((n, r) => n + tokensOf(r), 0);
        const cost = usage.total_cost_usd ?? usage.cost_usd;
        const purposeLabel = (p: string) =>
          p === "reason" ? t.usagePurposeReason
            : p === "classify" ? t.usagePurposeClassify
              : p === "consolidate" ? t.usagePurposeConsolidate
                : p;
        return (
          <Section title={t.usage} testId="usage">
            <SettingRow label={t.totalTokens}><span className="tabular-nums">{total.toLocaleString(locale)}</span></SettingRow>
            <SettingRow label={t.estimatedCost}><span className="tabular-nums">{typeof cost === "number" ? money.format(cost) : t.setUnknown}</span></SettingRow>
            {rows.map((r, i) => {
              const purpose = text(r.purpose);
              const provider = text(r.provider);
              const hint = [purpose ? purposeLabel(purpose) : "", provider].filter(Boolean).join(" · ");
              return <SettingRow key={i} label={text(r.model ?? r.purpose)} hint={hint}><span className="tabular-nums text-fg2">{tokensOf(r).toLocaleString(locale)}</span></SettingRow>;
            })}
          </Section>
        );
      }}
    </Loaded>
  );
}

function Health() {
  const t = useT();
  const api = useMonoApi();
  const words: Record<string, string> = { pass: t.statusHealthy, warn: t.statusWarning, fail: t.statusActionNeeded };
  return (
    <Loaded load={() => Promise.all([api.getDoctor(), api.checkUpdates().catch(() => ({}))])}>
      {([doctor, version]: [Data, Data]) => (
        <Section title={t.doctor} testId="health">
          {list(doctor.checks).map((c, i) => (
            <SettingRow key={i} label={text(c.name)} hint={[text(c.detail), text(c.hint)].filter(Boolean).join(". ")}>
              <span className={text(c.status) === "pass" ? "text-mutedfg" : "text-err"}>{words[text(c.status)] ?? text(c.status)}</span>
            </SettingRow>
          ))}
          {version.current_version ? (
            <SettingRow label={t.setVersion.replace("{version}", text(version.current_version))}>
              {typeof version.releases_url === "string" && version.releases_url.startsWith("https://") ? <a className="underline underline-offset-2" href={version.releases_url} target="_blank" rel="noreferrer">{t.setReleases}</a> : null}
            </SettingRow>
          ) : null}
        </Section>
      )}
    </Loaded>
  );
}

/** What was changed, by whom and when. */
function Changes() {
  const t = useT();
  const api = useMonoApi();
  const locale = useStore((s) => s.resolvedLocale);
  return (
    <Loaded load={() => api.getChanges()}>
      {(all) => (
        <Section title={t.changesTitle} hint={t.changesHint} testId="changes">
          {all.length === 0 ? <Empty>{t.changesNone}</Empty> : all.map((c, i) => (
            <SettingRow
              key={`${c.at_ms}-${i}`}
              label={[c.by ?? t.changesYou, t[`changeDid_${c.did}`], t[`changeThing_${c.thing}`], c.name].filter(Boolean).join(" ")}
              hint={[c.about, new Date(c.at_ms).toLocaleString(locale)].filter(Boolean).join(" · ")}
            />
          ))}
        </Section>
      )}
    </Loaded>
  );
}

function Activity() {
  const t = useT();
  const api = useMonoApi();
  const locale = useStore((s) => s.resolvedLocale);
  const [open, setOpen] = useState<{ id: string; detail: string } | null>(null);
  const when = (v: unknown) => { const d = new Date(typeof v === "number" ? v : text(v)); return Number.isNaN(d.getTime()) || v == null ? "" : d.toLocaleString(locale); };
  const explain = async (id: string) => {
    try { setOpen({ id, detail: JSON.stringify(await api.explainEvent(id), null, 2) }); } catch (e) { setOpen({ id, detail: errorText(e, t.errorGeneric) }); }
  };
  return (
    <Loaded load={() => api.getActivity()}>
      {(rows) => (
        <Section title={t.activityTrace} testId="activity">
          {rows.length === 0 ? <Empty>{t.noActivityYet}</Empty> : rows.map((r, i) => {
            const id = text(r.id);
            return (
              <div key={id || i}>
                <SettingRow label={text(r.summary) || text(r.type ?? r.kind)} hint={[text(r.type ?? r.kind), when(r.created_at ?? r.timestamp)].filter(Boolean).join(" · ")}>
                  {id ? <Button size="sm" variant="ghost" aria-expanded={open?.id === id} onClick={() => { if (open?.id === id) setOpen(null); else void explain(id); }}>{t.inspectTrace}</Button> : null}
                </SettingRow>
                {open?.id === id && id ? <pre className="thin-scroll mb-3 max-h-80 overflow-auto rounded-lg bg-surface2 p-3 font-mono text-xs">{open.detail}</pre> : null}
              </div>
            );
          })}
        </Section>
      )}
    </Loaded>
  );
}

function Rules() {
  const t = useT();
  const api = useMonoApi();
  return (
    <>
    <Loaded load={() => api.getRoles()}>
      {(roles) => <>{Object.entries(roles).map(([id, rule]) => <Role key={id} id={id} rule={rule} />)}</>}
    </Loaded>
    <Loaded load={() => api.getPolicy()}>
      {(policy) => (
        <Section title={t.setRules} hint={t.setRulesHint} testId="rules">
          <pre className="thin-scroll max-h-[60vh] overflow-auto rounded-lg bg-surface2 p-3 font-mono text-xs" tabIndex={0} aria-label={t.setRules}>{JSON.stringify(policy, null, 2)}</pre>
        </Section>
      )}
    </Loaded>
    </>
  );
}

/** What everybody with this role may do; each person can still differ under Permissions. */
function Role({ id, rule }: { id: string; rule: RoleRule }) {
  const t = useT();
  const api = useMonoApi();
  const [now, setNow] = useState(rule);
  const list = (key: "allow" | "deny", label: string) => <Patterns key={key} label={label} value={now[key]} onSave={async (value) => { const next = { ...now, [key]: value }; await api.saveRole(id, next); setNow(next); }} />;
  return (
    <Section title={t.setRole.replace("{name}", rule.label || id)} hint={t.setRoleHint} testId={`role-${id}`}>
      {list("allow", t.setRoleAllow)}
      {list("deny", t.setRoleDeny)}
    </Section>
  );
}

function Patterns({ label, value, onSave }: { label: string; value: string[]; onSave: (value: string[]) => Promise<void> }) {
  const { error, busy, run } = useChange<string>();
  const shown = value.join(", ");
  const save = (text: string) => {
    const next = text.split(/[\s,]+/).filter(Boolean);
    if (next.join(", ") !== shown) void run(text, () => onSave(next));
  };
  return (
    <SettingRow label={label} error={error} stack>
      <Input key={shown} aria-label={label} className="font-mono md:w-80" defaultValue={shown} disabled={busy} placeholder="files.*, memory.write" spellCheck={false} onBlur={(e) => save(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") e.currentTarget.blur(); }} />
    </SettingRow>
  );
}

/** Exact keys, numbers and rules, for people who run the server. */
export function Advanced() {
  const t = useT();
  const item = useStore((s) => s.settingsItem);
  const setSettings = useStore((s) => s.setSettings);
  // The item is a tab, or a key to look for.
  const tab = TABS.find((id) => id === item) ?? "keys";
  const wanted = item && !TABS.includes(item as Tab) ? item : "";
  const [query, setQuery] = useState(wanted);
  useEffect(() => { if (wanted) setQuery(wanted); }, [wanted]);
  const labels: Record<Tab, string> = { keys: t.setAllKeys, usage: t.usage, health: t.doctor, activity: t.activityTrace, rules: t.setRules };
  return (
    <Page title={t.setAdvanced} lead={t.setAdvancedLead}>
      <Tabs label={t.setAdvanced} value={tab} onChange={(id) => setSettings(true, "advanced", id)} items={TABS.map((id) => ({ id, label: labels[id] }))} />
      {tab === "keys" ? (
        <div className="space-y-4">
          <label className="relative block">
            <Search className="absolute top-1/2 left-3 size-4 -translate-y-1/2 text-mutedfg" aria-hidden="true" />
            <Input type="search" className="pl-9!" aria-label={t.setSearchKeys} placeholder={t.setSearchKeys} value={query} onChange={(e) => setQuery(e.target.value)} />
          </label>
          <SchemaForm query={query.trim()} />
        </div>
      ) : tab === "usage" ? <Usage /> : tab === "health" ? <Health /> : tab === "activity" ? <><Changes /><Activity /></> : <Rules />}
    </Page>
  );
}
