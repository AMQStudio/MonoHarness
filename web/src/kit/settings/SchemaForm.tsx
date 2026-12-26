import { DICTS } from "../../i18n";
import { SETTING_GROUPS, SETTING_LABELS } from "../../i18n/id";
import { useEffect, useMemo, useState } from "react";
import type { SettingDescriptor } from "../../api/types";
import { useStore, type SettingsSection } from "../../store";
import { useMonoApi } from "../MonoClientProvider";
import { useConfig } from "../useConfig";
import { Button } from "../ui/button";
import { Input, Select, Textarea } from "../ui/field";
import { Switch } from "../ui/switch";
import { useT } from "../useT";
import { Empty, useChange } from "./parts";

/** How well `text` fits a search: every word must be in it, best at its start or at the start of a word. */
export function matchScore(query: string, text: string): number | null {
  const hay = text.toLowerCase();
  let score = 0;
  for (const word of query.toLowerCase().split(/\s+/).filter(Boolean)) {
    const pos = hay.indexOf(word);
    if (pos < 0) return null;
    const atWord = pos === 0 || !/[\p{L}\p{N}]/u.test(hay[pos - 1]);
    score += pos === 0 ? 3 : atWord ? 2 : 1;
  }
  return score;
}

type Tree = Record<string, unknown>;
const tree = (v: unknown): Tree => (v && typeof v === "object" && !Array.isArray(v) ? (v as Tree) : {});
const at = (config: Tree, path: string[]) => path.reduce<unknown>((node, key) => tree(node)[key], config);
const typeOf = (d: SettingDescriptor) => (typeof d.kind === "string" ? d.kind : d.kind.type);
const isPlaceholder = (key: string) => key.startsWith("<");

export interface SchemaRow { d: SettingDescriptor; path: string[]; /** False for a key of entries that do not exist yet. */ editable: boolean }

/** One row per key, and for a key like `places.<place>.allow` one per existing entry. */
export function schemaRows(settings: SettingDescriptor[], config: Tree): SchemaRow[] {
  const expand = (d: SettingDescriptor, done: string[], rest: string[]): SchemaRow[] => {
    if (rest.length === 0) return [{ d, path: done, editable: typeOf(d) !== "secret" }];
    const [key, ...next] = rest;
    if (!isPlaceholder(key)) return expand(d, [...done, key], next);
    const node = tree(at(config, done));
    const entries = Object.keys(node).filter((k) => next.length === 0 || typeof node[k] === "object");
    return entries.length > 0 ? entries.flatMap((k) => expand(d, [...done, k], next)) : [{ d, path: [...done, ...rest], editable: false }];
  };
  return settings.flatMap((d) => expand(d, [], d.key.split(".")));
}

function toText(v: unknown): string {
  if (v == null) return "";
  if (Array.isArray(v) && v.every((x) => typeof x !== "object")) return v.join("\n");
  return typeof v === "object" ? JSON.stringify(v) : String(v);
}

/** Throws when the text cannot be a value of this setting. */
function fromText(d: SettingDescriptor, text: string): unknown {
  const type = typeOf(d);
  if (type === "bool") return text === "true";
  if (type === "number") {
    if (text.trim() === "") return null;
    if (!Number.isFinite(Number(text))) throw new Error(`${d.label}: ${text}`);
    return Number(text);
  }
  if (type === "list") return text.split("\n").map((x) => x.trim()).filter(Boolean);
  if (type === "map") return JSON.parse(text || "{}");
  return text === "" && d.optional ? null : text;
}

function nested(entries: [string[], unknown][]): Tree {
  const out: Tree = {};
  for (const [path, value] of entries) {
    let node = out;
    for (const key of path.slice(0, -1)) node = (node[key] ??= {}) as Tree;
    node[path[path.length - 1]] = value;
  }
  return out;
}

/** Each assistant has its own of these; they are set on its page. */
const OF_ONE_ASSISTANT = new Set(["soul.name", "soul.timezone", "soul.instructions", "model.alias"]);

/** Whether a setting is one field here. People are a list, which is changed under Permissions. */
export const isOneField = (d: SettingDescriptor) => !OF_ONE_ASSISTANT.has(d.key) && !d.key.startsWith("person.");

const OWNER: Partial<Record<string, SettingsSection>> = { providers: "models", env: "plugins" };

function Control({ row, value, onChange }: { row: SchemaRow; value: string; onChange: (value: string) => void }) {
  const { d, path } = row;
  const name = path.join(".");
  const id = `schema-${name}`;
  const type = typeOf(d);
  if (type === "bool") return <Switch id={id} checked={value === "true"} label={name} onChange={() => onChange(value === "true" ? "false" : "true")} />;
  if (typeof d.kind === "object" && d.kind.type === "enum") {
    return (
      <Select id={id} aria-label={name} value={value} onChange={(e) => onChange(e.target.value)}>
        {d.kind.options.some((o) => o.value === value) ? null : <option value={value}>{value}</option>}
        {d.kind.options.map((o) => <option key={o.value} value={o.value}>{o.label}</option>)}
      </Select>
    );
  }
  if (typeof d.kind === "object" && d.kind.type === "number") {
    return <Input id={id} aria-label={name} type="number" min={d.kind.min} max={d.kind.max} step={d.kind.is_float ? "any" : 1} value={value} onChange={(e) => onChange(e.target.value)} />;
  }
  if (type === "list" || type === "map") return <Textarea id={id} aria-label={name} rows={3} className="font-mono text-xs" value={value} onChange={(e) => onChange(e.target.value)} />;
  return <Input id={id} aria-label={name} autoComplete="off" spellCheck={false} value={value} onChange={(e) => onChange(e.target.value)} />;
}

/** Every key of the configuration, as the server describes it. */
export function SchemaForm({ query }: { query: string }) {
  const t = useT();
  const api = useMonoApi();
  const setSettings = useStore((s) => s.setSettings);
  const { config, loaded, save } = useConfig();
  const [settings, setSettingsList] = useState<SettingDescriptor[] | null>(null);
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const { error, busy, run } = useChange<true>();
  useEffect(() => {
    let current = true;
    api.getConfigSchema().then((s) => { if (current) setSettingsList(s.settings); }).catch(() => { if (current) setSettingsList([]); });
    return () => { current = false; };
  }, [api]);

  const rows = useMemo(() => schemaRows((settings ?? []).filter(isOneField), config), [settings, config]);
  const shown = useMemo(() => {
    const scored = rows.map((row) => ({ row, score: matchScore(query, `${row.path.join(".")} ${row.d.label} ${row.d.subsection}`) })).filter((x) => x.score !== null);
    return (query ? scored.sort((a, b) => (b.score ?? 0) - (a.score ?? 0)) : scored).map((x) => x.row);
  }, [rows, query]);
  if (settings === null || !loaded) return <Empty>{t.loading}</Empty>;

  const keyOf = (row: SchemaRow) => JSON.stringify(row.path);
  const saved = (row: SchemaRow) => toText(at(config, row.path) ?? row.d.default_value);
  const changed = rows.filter((row) => keyOf(row) in drafts && drafts[keyOf(row)] !== saved(row));
  const submit = () => run(true, async () => {
    await save(nested(changed.map((row) => [row.path, fromText(row.d, drafts[keyOf(row)])])));
    setDrafts({});
  });

  const item = (row: SchemaRow) => {
    const owner = typeOf(row.d) === "secret" ? OWNER[row.path[0]] : undefined;
    return (
      <div key={keyOf(row)} data-testid="schema-row" className="space-y-1.5 py-3">
        <label htmlFor={row.editable ? `schema-${row.path.join(".")}` : undefined} className="block font-mono text-xs break-all text-fg">{row.path.join(".")}</label>
        <p className="text-xs leading-[18px] text-mutedfg">
          {t === DICTS.id ? SETTING_LABELS[row.d.label] ?? row.d.label : row.d.label}{row.d.description ? `. ${row.d.description}` : ""}{row.d.apply_mode === "restart_required" ? ` ${t.setNeedsRestart}` : ""}
        </p>
        {row.editable ? <Control row={row} value={drafts[keyOf(row)] ?? saved(row)} onChange={(v) => setDrafts((prev) => ({ ...prev, [keyOf(row)]: v }))} />
          : owner ? <Button size="sm" variant="outline" onClick={() => setSettings(true, owner)}>{t.setSecretElsewhere}</Button>
            : <p className="text-xs text-mutedfg">{typeOf(row.d) === "secret" ? t.setSecretFile : t.setNoEntry}</p>}
      </div>
    );
  };
  const groups = [...Map.groupBy(shown, (row) => row.d.subsection || row.d.section)];
  return (
    <div data-testid="schema-form">
      <div className="flex flex-wrap items-center gap-2 pb-3 text-sm text-fg2">
        <p className="min-w-0 flex-1">{t.setPerAssistant}</p>
        <Button size="sm" variant="outline" onClick={() => setSettings(true, "assistants")}>{t.assistants}</Button>
      </div>
      {shown.length === 0 ? <Empty>{t.noResults}</Empty> : query ? <div className="divide-y divide-border">{shown.map(item)}</div> : groups.map(([name, list]) => (
        <details key={name} className="border-b border-border">
          <summary className="flex min-h-11 cursor-pointer items-center justify-between gap-3 rounded-md hover:bg-hover">
            <span>{t === DICTS.id ? SETTING_GROUPS[name] ?? name : name}</span><span className="text-xs text-mutedfg">{list.length}</span>
          </summary>
          <div className="divide-y divide-border pl-3">{list.map(item)}</div>
        </details>
      ))}
      {changed.length > 0 ? (
        <div role="region" aria-label={t.unsavedChanges} className="sticky bottom-4 mt-4 flex flex-wrap items-center gap-2 rounded-lg border border-border bg-popover px-3.5 py-2.5 shadow-overlay">
          <span className="min-w-0 flex-1 text-sm">{error ? <span role="alert" className="text-err">{error}</span> : `${t.unsavedChanges} (${changed.length})`}</span>
          <Button size="sm" variant="ghost" disabled={busy} onClick={() => setDrafts({})}>{t.discard}</Button>
          <Button size="sm" disabled={busy} onClick={() => void submit()}>{t.saveChanges}</Button>
        </div>
      ) : null}
    </div>
  );
}
