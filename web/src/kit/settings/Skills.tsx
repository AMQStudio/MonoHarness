import { Plus, Upload } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { CustomSkill, SkillsState } from "../../api/types";
import { useStore } from "../../store";
import { useMonoApi } from "../MonoClientProvider";
import { Button } from "../ui/button";
import { Dialog } from "../ui/dialog";
import { Stay } from "../ui/stay";
import { Field, Input, Textarea } from "../ui/field";
import { useT } from "../useT";
import { Empty, Section, SettingRow, SwitchRow, errorText, useChange } from "./parts";

interface Draft { slug?: string; name: string; description: string; tags: string; content: string }

const draftOf = (s: CustomSkill): Draft => ({ slug: s.slug, name: s.name, description: s.description ?? "", tags: (s.tags ?? []).join(", "), content: s.content });

function SkillForm({ start, onClose, onSaved }: { start: Draft; onClose: () => void; onSaved: () => Promise<void> }) {
  const t = useT();
  const api = useMonoApi();
  const soulId = useStore((s) => s.activeSoulId) ?? undefined;
  const [draft, setDraft] = useState(start);
  const { error, busy, run } = useChange<true>();
  const set = (patch: Partial<Draft>) => setDraft((d) => ({ ...d, ...patch }));
  const finish = async (change: Promise<unknown>) => { await change; await onSaved(); onClose(); };
  const save = () => {
    const body = { name: draft.name.trim(), description: draft.description.trim() || undefined, tags: draft.tags.split(",").map((x) => x.trim()).filter(Boolean), content: draft.content.trim() };
    return finish(draft.slug ? api.updateSkill(draft.slug, body) : api.createSkill({ ...body, scope: soulId ? "soul" : "global", soul_id: soulId, enabled: true }));
  };
  return (
    <Dialog open onClose={onClose} title={draft.slug ? t.editSkill : t.newSkill}>
      <form className="space-y-4 px-5 pt-1 pb-5" onSubmit={(e) => { e.preventDefault(); void run(true, save); }}>
        <Field label={t.skillName}><Input id="skill-name" value={draft.name} onChange={(e) => set({ name: e.target.value })} /></Field>
        <Field label={t.skillDescription}><Input id="skill-description" value={draft.description} onChange={(e) => set({ description: e.target.value })} /></Field>
        <Field label={t.skillTags}><Input id="skill-tags" value={draft.tags} onChange={(e) => set({ tags: e.target.value })} /></Field>
        <Field label={t.setSkillText} hint={t.setSkillTextHint}><Textarea id="skill-content" rows={9} value={draft.content} onChange={(e) => set({ content: e.target.value })} /></Field>
        {error ? <p role="alert" className="text-xs text-err">{error}</p> : null}
        <div className="flex gap-2">
          {draft.slug ? <Button variant="ghost" className="text-err" disabled={busy} onClick={() => void run(true, () => finish(api.deleteSkill(draft.slug ?? "")))}>{t.delete}</Button> : null}
          <span className="flex-1" />
          <Button variant="outline" onClick={onClose}>{t.cancel}</Button>
          <Button type="submit" disabled={busy || !draft.name.trim() || !draft.content.trim()}>{t.save}</Button>
        </div>
      </form>
    </Dialog>
  );
}

function Learned({ skills, onChanged }: { skills: SkillsState["learned_skills"]; onChanged: () => Promise<void> }) {
  const t = useT();
  const api = useMonoApi();
  const { error, busy, run } = useChange<string>();
  if (skills.length === 0) return null;
  return (
    <Section title={t.setLearned} hint={t.setLearnedHint}>
      {error ? <p role="alert" className="py-2 text-xs text-err">{error}</p> : null}
      {skills.map((s) => (
        <SettingRow key={s.id} label={s.title} hint={s.summary}>
          {s.promoted_slug ? <span className="text-xs text-mutedfg">{t.setKept}</span>
            : <Button size="sm" variant="outline" disabled={busy} aria-label={`${t.setKeep} ${s.title}`} onClick={() => void run(s.id, async () => { await api.promoteLearnedSkill(s.id); await onChanged(); })}>{t.setKeep}</Button>}
        </SettingRow>
      ))}
    </Section>
  );
}

/** Written instructions an assistant can follow, and what it learned itself. */
export function Skills({ query }: { query: string }) {
  const t = useT();
  const api = useMonoApi();
  const soulId = useStore((s) => s.activeSoulId) ?? undefined;
  const [state, setState] = useState<SkillsState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  const file = useRef<HTMLInputElement>(null);
  const load = useCallback(async () => {
    try { setState(await api.listSkills(soulId)); } catch (e) { setError(errorText(e, t.errorGeneric)); }
  }, [api, soulId, t]);
  useEffect(() => { void load(); }, [load]);

  const importFile = async (f: File | undefined) => {
    const content = await f?.text().catch(() => "");
    if (f && content?.trim()) setDraft({ name: f.name.replace(/\.(md|markdown|txt)$/i, ""), description: "", tags: "", content });
  };
  if (error) return <p role="alert" className="text-err">{error}</p>;
  if (!state) return <Empty>{t.loading}</Empty>;
  const match = (s: { name?: string; title?: string; description?: string }) => `${s.name ?? s.title} ${s.description ?? ""}`.toLowerCase().includes(query);
  const row = (s: CustomSkill, action: string, start: Draft) => (
    <SwitchRow key={s.slug} label={s.name} hint={s.description} checked={s.enabled} testId={`skill-${s.slug}`}
      onSave={async (enabled) => { await api.updateSkill(s.slug, { enabled }); await load(); }}
      extra={<Button size="sm" variant="ghost" aria-label={`${action} ${s.name}`} onClick={() => setDraft(start)}>{action}</Button>} />
  );
  // One list: where a skill came from makes no difference to what it does. One that a plugin brought is changed as a copy.
  const own = state.custom_skills.filter(match);
  const included = (state.plugin_skills ?? []).filter(match);
  return (
    <>
      <Section title={t.setSkillsTitle} hint={t.setSkillsHint} testId="skills" action={(
        <span className="flex shrink-0 gap-2">
          <input ref={file} type="file" accept=".md,.markdown,.txt" className="hidden" aria-label={t.importMarkdown} onChange={(e) => { void importFile(e.target.files?.[0]); e.target.value = ""; }} />
          <Button size="sm" variant="ghost" onClick={() => file.current?.click()}><Upload aria-hidden="true" />{t.setImport}</Button>
          <Button size="sm" variant="outline" data-testid="new-skill" onClick={() => setDraft({ name: "", description: "", tags: "", content: "" })}><Plus aria-hidden="true" />{t.newSkill}</Button>
        </span>
      )}>
        {own.length + included.length === 0 ? <Empty>{query ? t.noResults : t.noSkillsYet}</Empty> : null}
        {own.map((s) => row(s, t.edit, draftOf(s)))}
        {included.map((s) => row(s, t.setCustomize, { ...draftOf(s), slug: undefined }))}
      </Section>
      <Learned skills={state.learned_skills.filter(match)} onChanged={load} />
      <Stay>{draft ? <SkillForm start={draft} onClose={() => setDraft(null)} onSaved={load} /> : null}</Stay>
    </>
  );
}
