import { useState } from "react";
import { useStore, type NotificationKind } from "../../store";
import { TimezonePicker } from "../TimezonePicker";
import { useConfig } from "../useConfig";
import { Button } from "../ui/button";
import { Select } from "../ui/field";
import { Segmented } from "../ui/tabs";
import { useT } from "../useT";
import { Page, Section, SettingRow, SwitchRow, useChange } from "./parts";

const KINDS: NotificationKind[] = ["answer", "done", "scheduled"];

function browserPermission(): NotificationPermission | "unsupported" {
  return typeof Notification === "undefined" ? "unsupported" : Notification.permission;
}

export function General() {
  const t = useT();
  const theme = useStore((s) => s.theme);
  const setTheme = useStore((s) => s.setTheme);
  const locale = useStore((s) => s.localeSetting);
  const name = useStore((s) => s.auth?.username) ?? t.owner;
  const logout = useStore((s) => s.logout);
  const setLocale = useStore((s) => s.setLocale);
  const notifications = useStore((s) => s.notifications);
  const setNotification = useStore((s) => s.setNotification);
  const loadAssistants = useStore((s) => s.loadAssistants);
  const { config, save, loaded } = useConfig();
  const zone = useChange<string>();
  const [permission, setPermission] = useState(browserPermission);
  const soul = config.soul as { timezone?: string } | undefined;
  const timezone = zone.wanted?.value ?? soul?.timezone ?? "";

  const blocked = permission === "denied" ? t.setNotifyDenied : permission === "unsupported" ? t.setNotifyUnsupported : undefined;
  const changeNotification = async (kind: NotificationKind, next: boolean) => {
    if (next && Notification.permission === "default") {
      const answer = await Notification.requestPermission();
      setPermission(answer);
      if (answer !== "granted") return;
    }
    setNotification(kind, next);
  };

  const labels: Record<NotificationKind, string> = { answer: t.setNotifyAnswer, done: t.setNotifyDone, scheduled: t.setNotifyScheduled };

  return (
    <Page title={t.setGeneral}>
      <Section title={t.setLook}>
        <SettingRow label={t.theme} stack>
          <Segmented label={t.theme} value={theme} onChange={setTheme} className="max-md:w-full" items={[{ id: "light", label: t.light }, { id: "dark", label: t.dark }, { id: "system", label: t.setSameAsDevice }]} />
        </SettingRow>
        <SettingRow label={t.language}>
          <Select aria-label={t.language} value={locale} onChange={(e) => setLocale(e.target.value as typeof locale)} className="w-auto">
            <option value="auto">{t.setSameAsDevice}</option>
            <option value="en">English</option>
            <option value="id">Bahasa Indonesia</option>
          </Select>
        </SettingRow>
        <SettingRow label={t.timezone} hint={t.setTimezoneHint} error={zone.error} stack>
          <TimezonePicker value={timezone} ariaLabel={t.timezone} autoDetect={loaded} className="w-full md:w-80" onChange={(next) => void zone.run(next, async () => { await save({ soul: { timezone: next } }); await loadAssistants(); })} />
        </SettingRow>
      </Section>
      <Section title={t.setNotifications} hint={blocked ?? (permission === "default" ? t.setNotifyAsk : undefined)}
        action={permission === "denied" ? <Button size="sm" variant="outline" onClick={() => setPermission(browserPermission())}>{t.setCheckAgain}</Button> : null}>
        {KINDS.map((kind) => (
          <SwitchRow key={kind} label={labels[kind]} disabled={blocked !== undefined} checked={notifications[kind] && permission === "granted"} onSave={(next) => changeNotification(kind, next)} testId={`notify-${kind}`} />
        ))}
      </Section>
      <Section title={t.accountMenu}>
        <SettingRow label={name}><Button size="sm" variant="outline" onClick={() => void logout()}>{t.logOut}</Button></SettingRow>
      </Section>
    </Page>
  );
}
