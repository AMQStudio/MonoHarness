import { Eye, EyeOff, X } from "lucide-react";
import { useState } from "react";
import type { PluginConfigField } from "../../api/types";
import { Button, IconButton } from "../ui/button";
import { Field, Input, Select } from "../ui/field";
import { useT } from "../useT";
import { SettingRow } from "./parts";
import { Switch } from "../ui/switch";

export const SAVED_SECRET = "[REDACTED]";

export function fieldText(text: PluginConfigField["label"], locale: string): string {
  if (!text || typeof text === "string") return text ?? "";
  return text[locale] ?? text.en ?? Object.values(text)[0] ?? "";
}

export function isSecret(field: PluginConfigField): boolean {
  return Boolean(field.secret) || field.type === "secret";
}

function listOf(value: unknown): string[] {
  if (Array.isArray(value)) return value.map(String).filter(Boolean);
  return typeof value === "string" ? value.split(",").map((x) => x.trim()).filter(Boolean) : [];
}

/** The value as the plugin's config takes it, or undefined when there is nothing to save. */
export function fieldValue(field: PluginConfigField, value: unknown): unknown {
  if (value === undefined || (isSecret(field) && value === SAVED_SECRET)) return undefined;
  if (field.type === "number" && value === "") return field.required ? undefined : null;
  if (field.type === "number") return Number.isFinite(Number(value)) ? Number(value) : undefined;
  if (field.type === "boolean") return Boolean(value);
  if (field.type === "string_list") return listOf(value);
  return value;
}

/** One declared field of a plugin, with the plugin's own words. */
export function PluginField({ field, value, locale, onChange }: {
  field: PluginConfigField;
  value: unknown;
  locale: string;
  onChange: (value: unknown) => void;
}) {
  const t = useT();
  const [shown, setShown] = useState(false);
  const [draft, setDraft] = useState("");
  const label = fieldText(field.label, locale) || field.key;
  const hint = fieldText(field.description, locale) || undefined;
  const current = value ?? field.default;
  const text = current == null ? "" : String(current);

  if (field.type === "boolean") {
    return <SettingRow label={label} hint={hint}><Switch checked={Boolean(current)} label={label} onChange={() => onChange(!current)} /></SettingRow>;
  }
  if (field.type === "select" && field.options?.length) {
    return (
      <Field label={label} hint={hint}>
        <Select id={`field-${field.key}`} value={text} onChange={(e) => onChange(e.target.value)}>
          {field.required && text ? null : <option value="">{t.setNotChosen}</option>}
          {field.options.map((o) => <option key={o} value={o}>{o}</option>)}
        </Select>
      </Field>
    );
  }
  if (field.type === "string_list") {
    const items = listOf(current);
    const add = () => { if (draft.trim()) onChange([...items, draft.trim()]); setDraft(""); };
    return (
      <div role="group" aria-label={label} className="space-y-1.5">
        <Field label={label} hint={hint}>
          <span className="flex gap-2">
            <Input id={`field-${field.key}`} value={draft} onChange={(e) => setDraft(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") { e.preventDefault(); add(); } }} />
            <Button variant="outline" disabled={!draft.trim()} onClick={add}>{t.addListItem}</Button>
          </span>
        </Field>
        <ul className="flex flex-wrap gap-1.5">
          {items.map((x, i) => (
            <li key={x} className="flex items-center gap-1 rounded-md border border-border py-0.5 pr-0.5 pl-2 text-sm">
              <span className="break-all">{x}</span>
              <IconButton size="icon-sm" label={`${t.delete} ${x}`} onClick={() => onChange(items.filter((_, n) => n !== i))}><X /></IconButton>
            </li>
          ))}
        </ul>
      </div>
    );
  }
  const secret = isSecret(field);
  const saved = secret && text === SAVED_SECRET;
  return (
    <Field label={label} hint={hint}>
      <span className="flex gap-2">
        <Input
          id={`field-${field.key}`}
          type={secret && !shown ? "password" : field.type === "number" ? "number" : "text"}
          autoComplete="off"
          spellCheck={false}
          required={field.required}
          value={saved ? "" : text}
          placeholder={saved ? t.secretSavedPlaceholder : undefined}
          onChange={(e) => onChange(e.target.value)}
        />
        {secret && !saved ? <IconButton label={shown ? t.hideSecret : t.showSecret} onClick={() => setShown(!shown)}>{shown ? <EyeOff /> : <Eye />}</IconButton> : null}
      </span>
    </Field>
  );
}
