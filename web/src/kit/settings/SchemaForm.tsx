import { AnimatePresence, motion } from "motion/react";
import { useEffect, useMemo, useState } from "react";
import { DICTS } from "../../i18n";
import { useStore } from "../../store";
import type { SettingDescriptor } from "../../api/types";
import { useMonoApi } from "../MonoClientProvider";
import { Button } from "../ui/button";
import { Input } from "../ui/input";
import { Textarea } from "../ui/textarea";
import { cn } from "../../lib/utils";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

const selectCls =
  "h-8 w-full rounded-lg border border-border bg-surface px-2 text-sm text-fg outline-none focus-visible:border-ring";

function kindType(kind: SettingDescriptor["kind"]): string {
  return typeof kind === "string" ? kind : kind.type;
}

/** Subsequence fuzzy score (mirrors crates/tui/src/palette.rs). */
export function fuzzyScore(query: string, text: string): number | null {
  const q = query.toLowerCase().replace(/\s+/g, "");
  if (!q) return 0;
  const hay = text.toLowerCase();
  let score = 0;
  let ti = 0;
  let prev: number | null = null;
  for (const qc of q) {
    const pos = hay.indexOf(qc, ti);
    if (pos < 0) return null;
    score += 10;
    if (prev === pos - 1) score += 15;
    if (pos === 0 || !/[a-z0-9]/.test(hay[pos - 1])) score += 12;
    score -= Math.min(8, pos - ti);
    prev = pos;
    ti = pos + 1;
  }
  if (hay.startsWith(q)) score += 30;
  return score;
}

function valueAt(config: Record<string, unknown>, key: string): unknown {
  let cur: unknown = config;
  for (const seg of key.split(".")) {
    if (cur && typeof cur === "object" && seg in (cur as Record<string, unknown>)) {
      cur = (cur as Record<string, unknown>)[seg];
    } else return undefined;
  }
  return cur;
}

function toDraft(v: unknown): string {
  if (v == null) return "";
  if (Array.isArray(v)) return v.join("\n");
  if (typeof v === "object") return JSON.stringify(v);
  return String(v);
}

function fromDraft(d: SettingDescriptor, raw: string): unknown {
  const type = kindType(d.kind);
  if (type === "bool") return raw === "true";
  if (type === "number") { const n = Number(raw); return Number.isFinite(n) ? n : undefined; }
  if (type === "list") return raw.split("\n").map((x) => x.trim()).filter(Boolean);
  if (type === "map") { try { return JSON.parse(raw || "{}"); } catch { return raw; } }
  return raw;
}

/**
 * Renders every descriptor from GET /api/config/schema for the given
 * sections — booleans, numbers, enums, strings, lists, maps, paths,
 * secrets — with descriptions, tier/apply/default/inherited badges, and
 * a dirty-state Save/Discard bar. `excludeKeys` hides rows a bespoke tab
 * control already owns (no duplicated fields).
 */
export function SchemaForm({
  sections,
  soulId,
  config,
  onSaved,
  excludeKeys,
}: {
  sections: string[];
  soulId?: string;
  config: Record<string, unknown>;
  onSaved?: () => void;
  excludeKeys?: string[];
}) {
  const t = useT();
  const api = useMonoApi();
  const toast = useStore((s) => s.toast);
  const query = useStore((s) => s.settingsQuery);
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [schema, setSchema] = useState<SettingDescriptor[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let alive = true;
    void api.getConfigSchema()
      .then((s) => { if (alive) setSchema(s.settings); })
      .catch(() => undefined)
      .finally(() => { if (alive) setLoaded(true); });
    return () => { alive = false; };
  }, [api]);

  useEffect(() => {
    // (Re)seed drafts when the underlying config changes and nothing is dirty.
    setDrafts((prev) => {
      if (Object.keys(prev).length > 0) return prev;
      return {};
    });
  }, [config]);

  const excluded = useMemo(() => new Set(excludeKeys ?? []), [excludeKeys]);
  const searching = query.trim().length > 0;
  const revealed = showAdvanced || searching;
  const rows = useMemo(() => {
    if (!revealed) return [];
    const scored = schema
      .filter((d) => sections.includes(d.section) && !excluded.has(d.key))
      .map((d) => ({ d, score: fuzzyScore(query, `${d.label} ${d.key} ${d.description} ${d.subsection}`) }))
      .filter((x) => x.score != null)
      .sort((a, b) => (b.score ?? 0) - (a.score ?? 0));
    return scored.map((x) => x.d);
  }, [schema, sections, excluded, revealed, query]);

  const totalRows = useMemo(
    () => schema.filter((d) => sections.includes(d.section) && !excluded.has(d.key)).length,
    [schema, sections, excluded],
  );

  const dirtyKeys = Object.keys(drafts).filter((k) => {
    const d = schema.find((x) => x.key === k);
    return d ? toDraft(valueAt(config, k)) !== drafts[k] : true;
  });

  async function save() {
    setBusy(true);
    try {
      const patch: Record<string, unknown> = {};
      for (const k of dirtyKeys) {
        const d = schema.find((x) => x.key === k);
        if (!d) continue;
        const v = fromDraft(d, drafts[k] ?? "");
        if (v !== undefined) patch[k] = v;
      }
      await api.patchConfig(patch, soulId);
      setDrafts({});
      toast("ok", t.saved);
      onSaved?.();
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setBusy(false);
    }
  }

  if (loaded && totalRows === 0 && !searching) return null;

  return (
    <div className="space-y-3 border-t border-border pt-4" data-testid="schema-form">
      <div className="flex items-center justify-between gap-2">
        <label className="inline-flex cursor-pointer items-center gap-2 text-[13px] font-medium text-fg2 hover:text-fg">
          <input
            type="checkbox"
            checked={showAdvanced}
            onChange={(e) => setShowAdvanced(e.target.checked)}
            className="size-4 accent-carbon"
            aria-label={t.showAdvanced}
          />
          {t.showAdvanced}
        </label>
        {revealed && rows.length > 0 ? (
          <span className="text-xs text-mutedfg">{rows.length}</span>
        ) : null}
      </div>
      <AnimatePresence initial={false}>
        {revealed ? (
          <motion.div
            key="schema-rows"
            initial={{ opacity: 0, y: 4 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: -4 }}
            transition={{ duration: 0.16 }}
            className="space-y-3"
          >
            {rows.length === 0 && schema.length > 0 ? (
              <p className="rounded-xl border border-border bg-surface2/60 px-3 py-2.5 text-sm text-mutedfg">{t.noResults}</p>
            ) : (
              rows.map((d) => {
        const type = kindType(d.kind);
        const current = valueAt(config, d.key);
        const draft = drafts[d.key] ?? toDraft(current ?? d.default_value);
        const isDefault = d.default_value !== undefined && toDraft(current) === toDraft(d.default_value);
        const inherited = current === undefined && d.default_value !== undefined;
        const setDraft = (v: string) => setDrafts((prev) => ({ ...prev, [d.key]: v }));
        return (
          <div key={d.key} className="rounded-xl border border-border px-3 py-2.5">
            <div className="flex flex-wrap items-center gap-1.5">
              <label htmlFor={`schema-${d.key}`} className="text-sm font-medium text-fg">{d.label}</label>
              <span className="font-mono text-[10px] text-mutedfg">{d.key}</span>
              {d.apply_mode === "restart_required" ? (
                <span className="rounded-full border border-warn/40 bg-warn/10 px-1.5 py-px text-[10px] font-medium text-warn">{t.restartBadge}</span>
              ) : (
                <span className="rounded-full border border-border bg-surface2 px-1.5 py-px text-[10px] text-mutedfg">{t.liveBadge}</span>
              )}
              {isDefault ? (
                <span className="rounded-full border border-border bg-surface2 px-1.5 py-px text-[10px] text-mutedfg">{t.defaultBadge}</span>
              ) : null}
              {inherited ? (
                <span className="rounded-full border border-border bg-surface2 px-1.5 py-px text-[10px] text-mutedfg">{t.inherited}</span>
              ) : null}
            </div>
            {d.description ? <p className="mt-0.5 text-xs leading-relaxed text-mutedfg">{d.description}</p> : null}
            <div className="mt-1.5">
              {type === "bool" ? (
                <button
                  type="button"
                  role="switch"
                  id={`schema-${d.key}`}
                  aria-checked={draft === "true"}
                  aria-label={d.label}
                  onClick={() => setDraft(draft === "true" ? "false" : "true")}
                  className={cn(
                    "relative inline-flex h-6 w-11 shrink-0 items-center rounded-full border transition-colors duration-200",
                    draft === "true" ? "border-fg bg-fg" : "border-borderstrong bg-surface2",
                  )}
                >
                  <span
                    className={cn(
                      "block size-[18px] rounded-full shadow-xs transition-transform duration-200 ease-out",
                      draft === "true" ? "translate-x-[22px] bg-canvas" : "translate-x-[2px] bg-fg/70",
                    )}
                  />
                </button>
              ) : type === "enum" && typeof d.kind === "object" && "options" in d.kind ? (
                <select id={`schema-${d.key}`} value={draft} onChange={(e) => setDraft(e.target.value)} className={selectCls} aria-label={d.label}>
                  {d.kind.options.map((o: { value: string; label: string }) => <option key={o.value} value={o.value}>{o.label}</option>)}
                </select>
              ) : type === "number" ? (
                <Input
                  id={`schema-${d.key}`}
                  type="number"
                  value={draft}
                  min={typeof d.kind === "object" && "min" in d.kind ? d.kind.min : undefined}
                  max={typeof d.kind === "object" && "max" in d.kind ? d.kind.max : undefined}
                  step={typeof d.kind === "object" && "is_float" in d.kind && d.kind.is_float ? "any" : "1"}
                  onChange={(e) => setDraft(e.target.value)}
                  className="font-mono text-xs"
                  aria-label={d.label}
                />
              ) : type === "list" || type === "map" ? (
                <Textarea id={`schema-${d.key}`} value={draft} rows={3} onChange={(e) => setDraft(e.target.value)} className="font-mono text-xs" aria-label={d.label} />
              ) : type === "secret" ? (
                <Input id={`schema-${d.key}`} type="password" autoComplete="off" value={draft} onChange={(e) => setDraft(e.target.value)} placeholder={t.enterApiKey} aria-label={d.label} />
              ) : (
                <Input id={`schema-${d.key}`} value={draft} onChange={(e) => setDraft(e.target.value)} className="font-mono text-xs" aria-label={d.label} />
              )}
            </div>
          </div>
        );
      })
            )}
          </motion.div>
        ) : null}
      </AnimatePresence>
      {dirtyKeys.length > 0 ? (
        <div className="sticky bottom-0 flex flex-wrap items-center gap-2 rounded-xl border border-border bg-surface px-3 py-2.5 shadow-lg" role="region" aria-label={t.unsavedChanges}>
          <span className="text-[13px] font-medium text-fg">{t.unsavedChanges} ({dirtyKeys.length})</span>
          <span className="ml-auto flex gap-2">
            <Button size="sm" variant="outline" disabled={busy} onClick={() => setDrafts({})}>{t.discard}</Button>
            <Button size="sm" disabled={busy} onClick={() => void save()}>{t.saveChanges}</Button>
          </span>
        </div>
      ) : null}
    </div>
  );
}
