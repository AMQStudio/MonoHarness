import { Check, User } from "lucide-react";
import { useEffect, useState } from "react";
import type { PersonAbilities } from "../../api/types";
import { cn } from "../../lib/utils";
import { useStore } from "../../store";
import { APPROVAL_PRESETS, detectPreset, presetText, valveValue, type ApprovalPreset } from "../approvalMode";
import { useMonoApi } from "../MonoClientProvider";
import { useConfig } from "../useConfig";
import { Button } from "../ui/button";
import { Input } from "../ui/field";
import { moveFocus } from "../ui/keys";
import { useT } from "../useT";
import { Empty, Page, Section, SettingRow, SwitchRow, useChange, useManaged } from "./parts";

const PRESETS: ApprovalPreset[] = ["request", "auto", "strict", "never_ask"];

function Mode({ config, save }: Pick<ReturnType<typeof useConfig>, "config" | "save">) {
  const t = useT();
  const words = presetText(t);
  const { wanted, error, busy, run } = useChange<ApprovalPreset>();
  const current = wanted?.value ?? detectPreset(config);
  return (
    <Section title={t.permissionTitle}>
      <div role="radiogroup" aria-label={t.permissionTitle} className="divide-y divide-border" onKeyDown={(e) => moveFocus(e, "button")?.click()}>
        {PRESETS.map((id) => (
          <button
            key={id}
            type="button"
            role="radio"
            aria-checked={current === id}
            tabIndex={current === id || (current === null && id === PRESETS[0]) ? 0 : -1}
            disabled={busy}
            data-testid={`approval-mode-${id}`}
            onClick={() => { if (current !== id) void run(id, () => save({ valve: { ...APPROVAL_PRESETS[id] } })); }}
            className="flex min-h-16 w-full items-center gap-4 rounded-md py-3 text-left hover:bg-hover"
          >
            <span className="min-w-0 flex-1">
              <span className={cn("block", current === id && "font-medium")}>{words[id].label}</span>
              <span className="block text-xs leading-[18px] text-mutedfg">{words[id].hint}</span>
            </span>
            <Check aria-hidden="true" className={cn("size-4 shrink-0", current !== id && "invisible")} />
          </button>
        ))}
      </div>
      {error ? <p role="alert" className="pt-2 text-xs text-err">{error}</p> : null}
    </Section>
  );
}

function QuietHours({ config, save }: Pick<ReturnType<typeof useConfig>, "config" | "save">) {
  const t = useT();
  const on = valveValue(config, "quiet_hours") === true;
  const start = useChange<string>();
  const end = useChange<string>();
  const time = (key: string, usual: string) => { const v = valveValue(config, key); return typeof v === "string" && v ? v : usual; };
  const field = (label: string, key: string, usual: string, change: typeof start) => (
    <SettingRow label={label} error={change.error}>
      <Input type="time" aria-label={label} className="w-32" defaultValue={time(key, usual)} key={time(key, usual)}
        onBlur={(e) => { const next = e.target.value; if (next && next !== time(key, usual)) void change.run(next, () => save({ valve: { [key]: next } })); }} />
    </SettingRow>
  );
  return (
    <Section title={t.quietHours}>
      <SwitchRow label={t.setQuietLabel} hint={t.setQuietHint} checked={on} testId="quiet-hours"
        onSave={(next) => save({ valve: { quiet_hours: next, quiet_hours_start: time("quiet_hours_start", "22:00"), quiet_hours_end: time("quiet_hours_end", "07:00") } })} />
      {on ? field(t.fromTime, "quiet_hours_start", "22:00", start) : null}
      {on ? field(t.toTime, "quiet_hours_end", "07:00", end) : null}
    </Section>
  );
}

interface Person { id: string; name: string; places: number }

function PersonPage({ person }: { person: Person }) {
  const t = useT();
  const api = useMonoApi();
  const setSettings = useStore((s) => s.setSettings);
  const [data, setData] = useState<PersonAbilities | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let current = true;
    api.getPersonAbilities(person.id).then((d) => { if (current) setData(d); }).catch(() => { if (current) setFailed(true); });
    return () => { current = false; };
  }, [api, person.id]);
  return (
    <Page title={person.name} lead={data?.owner ? t.setOwnerMayAll : t.setPersonLead.replaceAll("{name}", person.name)} back={{ label: t.setPermissions, onClick: () => setSettings(true, "permissions") }}>
      {failed ? <Empty>{t.errorGeneric}</Empty> : !data ? <Empty>{t.loading}</Empty> : data.owner ? null : data.groups.map((g) => (
        <Section key={g.id} title={g.id === "core" ? "Mono" : g.label} testId={`abilities-${g.id}`}>
          {g.abilities.map((a) => (
            <SwitchRow key={a.id} label={a.label} checked={a.allowed} blocked={a.fixed ? t.setFixedByRule : undefined}
              onSave={async (next) => setData(await api.setPersonAbility(person.id, a.id, next))} />
          ))}
        </Section>
      ))}
    </Page>
  );
}

export function Permissions() {
  const t = useT();
  const api = useMonoApi();
  const managed = useManaged();
  const item = useStore((s) => s.settingsItem);
  const setSettings = useStore((s) => s.setSettings);
  const { config, save } = useConfig();
  const [people, setPeople] = useState<Person[] | null>(null);
  useEffect(() => {
    let current = true;
    api.getPeople().then((rows) => {
      if (!current) return;
      setPeople(rows.map((r) => ({ id: String(r.id ?? ""), name: String(r.name || r.id || ""), places: Array.isArray(r.places) ? r.places.length : 0 })));
    }).catch(() => { if (current) setPeople([]); });
    return () => { current = false; };
  }, [api]);

  const open = people?.find((p) => p.id === item);
  if (open) return <PersonPage key={open.id} person={open} />;
  return (
    <Page title={t.setPermissions}>
      {managed ? null : <Mode config={config} save={save} />}
      <QuietHours config={config} save={save} />
      <Section title={t.setPeople} hint={t.setPeopleHint} testId="people">
        {people === null ? <Empty>{t.loading}</Empty> : people.length === 0 ? <Empty>{t.noPeopleYet}</Empty> : people.map((p) => (
          <SettingRow key={p.id} icon={<User className="size-5 text-mutedfg" aria-hidden="true" />} label={p.name} hint={p.places > 0 ? t.setPersonPlaces.replace("{n}", String(p.places)) : undefined}>
            <Button size="sm" variant="ghost" aria-label={`${t.setManage} ${p.name}`} onClick={() => setSettings(true, "permissions", p.id)}>{t.setManage}</Button>
          </SettingRow>
        ))}
      </Section>
    </Page>
  );
}
