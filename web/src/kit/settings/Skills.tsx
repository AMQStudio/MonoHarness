import { Plus, Upload } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { CustomSkill, SkillsState } from "../../api/types";
import { useStore } from "../../store";
import { useMonoApi } from "../MonoClientProvider";
import { Button } from "../ui/button";
import { Dialog } from "../ui/dialog";
import { Stay } from "../ui/stay";
import { Field, Input, Select, Textarea } from "../ui/field";
import { getPluginDisplayName } from "../PluginIcon";
import { useT } from "../useT";
import { Empty, Section, SettingRow, SwitchRow, errorText, useChange } from "./parts";

/** `scope` is `global` or, for one assistant, `soul:<id>`. */
interface Draft { slug?: string; scope: string; name: string; description: string; tags: string; content: string }

const draftOf = (s: CustomSkill): Draft => ({ slug: s.slug, scope: s.scope ?? "global", name: s.name, description: s.description ?? "", tags: (s.tags ?? []).join(", "), content: s.content });

function SkillForm({ start, onClose, onSaved }: { start: Draft; onClose: () => void; onSaved: () => Promise<void> }) {
  const t = useT();
  const api = useMonoApi();
  const souls = useStore((s) => s.souls);
  const [draft, setDraft] = useState(start);
  const { error, busy, run } = useChange<true>();
  const set = (patch: Partial<Draft>) => setDraft((d) => ({ ...d, ...patch }));
  const finish = async (change: Promise<unknown>) => { await change; await onSaved(); onClose(); };
  const save = () => {
    const body = { name: draft.name.trim(), description: draft.description.trim() || undefined, tags: draft.tags.split(",").map((x) => x.trim()).filter(Boolean), content: draft.content.trim() };
    return finish(draft.slug ? api.updateSkill(draft.slug, { ...body, scope: draft.scope }) : api.createSkill({ ...body, scope: draft.scope, enabled: true }));
  };
  return (
    <Dialog open onClose={onClose} title={draft.slug ? t.editSkill : t.newSkill}>
      <form className="space-y-4 px-5 pt-1 pb-5" onSubmit={(e) => { e.preventDefault(); void run(true, save); }}>
        <Field label={t.skillName}><Input id="skill-name" value={draft.name} onChange={(e) => set({ name: e.target.value })} /></Field>
        <Field label={t.skillDescription}><Input id="skill-description" value={draft.description} onChange={(e) => set({ description: e.target.value })} /></Field>
        <Field label={t.skillTags}><Input id="skill-tags" value={draft.tags} onChange={(e) => set({ tags: e.target.value })} /></Field>
        <Field label={t.setSkillText} hint={t.setSkillTextHint}><Textarea id="skill-content" rows={9} value={draft.content} onChange={(e) => set({ content: e.target.value })} /></Field>
        {draft.slug || souls.length < 2 ? null : (
          <Field label={t.setSkillFor}>
            <Select id="skill-for" value={draft.scope} onChange={(e) => set({ scope: e.target.value })}>
              <option value="global">{t.setForAll}</option>
              {souls.map((s) => <option key={s.id} value={`soul:${s.id}`}>{t.setForSome.replace("{names}", s.name)}</option>)}
            </Select>
          </Field>
        )}
        {error ? <p role="alert" className="text-xs text-err">{error}</p> : null}
        <div className="flex gap-2">
          {draft.slug ? <Button variant="ghost" className="text-err" disabled={busy} onClick={() => void run(true, () => finish(api.deleteSkill(draft.slug ?? "", draft.scope)))}>{t.delete}</Button> : null}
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
  const souls = useStore((s) => s.souls);
  const { error, busy, run } = useChange<string>();
  if (skills.length === 0) return null;
  const learnedBy = (id?: string) => (souls.length > 1 ? souls.find((x) => x.id === id)?.name : undefined);
  return (
    <Section title={t.setLearned} hint={t.setLearnedHint}>
      {error ? <p role="alert" className="py-2 text-xs text-err">{error}</p> : null}
      {skills.map((s) => (
        <SettingRow key={`${s.soul_id} ${s.id}`} label={s.title} hint={[s.summary, learnedBy(s.soul_id)].filter(Boolean).join(" · ")}>
          {s.promoted_slug ? <span className="text-xs text-mutedfg">{t.setKept}</span>
            : <Button size="sm" variant="outline" disabled={busy} aria-label={`${t.setKeep} ${s.title}`} onClick={() => void run(s.id, async () => { await api.promoteLearnedSkill(s.id, s.soul_id); await onChanged(); })}>{t.setKeep}</Button>}
        </SettingRow>
      ))}
    </Section>
  );
}

/** The skills of all assistants, each once. */
function useSkills() {
  const t = useT();
  const api = useMonoApi();
  const ids = useStore((s) => s.souls.map((x) => x.id).join(" "));
  const [state, setState] = useState<SkillsState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const asked = useRef(0);
  const load = useCallback(async () => {
    const mine = ++asked.current;
    try {
      const each = await Promise.all(ids.split(" ").map(async (id) => {
        const of = await api.listSkills(id || undefined);
        return { ...of, learned_skills: of.learned_skills.map((s) => ({ ...s, soul_id: s.soul_id ?? (id || undefined) })) };
      }));
      if (mine !== asked.current) return;
      setError(null);
      const once = new Map(each.flatMap((x) => x.custom_skills).map((s) => [`${s.scope} ${s.slug}`, s]));
      setState({ custom_skills: [...once.values()], plugin_skills: each[0].plugin_skills, learned_skills: each.flatMap((x) => x.learned_skills) });
    } catch (e) {
      if (mine === asked.current) setError(errorText(e, t.errorGeneric));
    }
  }, [api, ids, t]);
  useEffect(() => { void load(); }, [load]);
  return { state, error, load };
}

function SkillRow({ skill, action, onOpen, onChanged }: { skill: CustomSkill; action: string; onOpen: () => void; onChanged: () => Promise<void> }) {
  const t = useT();
  const api = useMonoApi();
  const only = useStore((s) => s.souls.length > 1 ? s.souls.find((x) => skill.scope === `soul:${x.id}`)?.name : undefined);
  const place = skill.source === "plugin" ? { source: skill.source, plugin_id: skill.plugin_id } : { scope: skill.scope };
  return (
    <SwitchRow label={skill.name} hint={[skill.description, only && t.setForSome.replace("{names}", only)].filter(Boolean).join(" · ") || undefined} checked={skill.enabled} testId={`skill-${skill.slug}`}
      onSave={async (enabled) => { await api.updateSkill(skill.slug, { ...place, enabled }); await onChanged(); }}
      extra={<Button size="sm" variant="ghost" aria-label={`${action} ${skill.name}`} onClick={onOpen}>{action}</Button>} />
  );
}

/** The skills a plugin brings, on its own page. Changing one makes a copy that belongs to the person. */
export function PluginSkills({ pluginId }: { pluginId: string }) {
  const t = useT();
  const { state, load } = useSkills();
  const [draft, setDraft] = useState<Draft | null>(null);
  const skills = (state?.plugin_skills ?? []).filter((s) => s.plugin_id === pluginId);
  if (skills.length === 0) return null;
  return (
    <Section title={t.skillsTab} hint={t.setPluginSkillsHint} testId="plugin-skills">
      {skills.map((s) => <SkillRow key={s.slug} skill={s} action={t.setCustomize} onOpen={() => setDraft({ ...draftOf(s), slug: undefined, scope: "global" })} onChanged={load} />)}
      <Stay>{draft ? <SkillForm start={draft} onClose={() => setDraft(null)} onSaved={load} /> : null}</Stay>
    </Section>
  );
}

/** Written instructions an assistant can follow: one's own, and what it learned itself. Those of plugins are on the plugin's page. */
export function Skills({ query }: { query: string }) {
  const t = useT();
  const setSettings = useStore((s) => s.setSettings);
  const { state, error, load } = useSkills();
  const [draft, setDraft] = useState<Draft | null>(null);
  const file = useRef<HTMLInputElement>(null);

  const importFile = async (f: File | undefined) => {
    const content = await f?.text().catch(() => "");
    if (f && content?.trim()) setDraft({ scope: "global", name: f.name.replace(/\.(md|markdown|txt)$/i, ""), description: "", tags: "", content });
  };
  if (error) return <p role="alert" className="text-err">{error}</p>;
  if (!state) return <Empty>{t.loading}</Empty>;
  const match = (s: { name?: string; title?: string; description?: string }) => `${s.name ?? s.title} ${s.description ?? ""}`.toLowerCase().includes(query);
  const own = state.custom_skills.filter(match);
  const included = state.plugin_skills ?? [];
  const plugins = [...new Set(included.map((s) => s.plugin_id ?? ""))].filter((id) => id && included.some((s) => s.plugin_id === id && match(s)));
  return (
    <>
      <Section title={t.setSkillsTitle} hint={t.setSkillsHint} testId="skills" action={(
        <span className="flex shrink-0 gap-2">
          <input ref={file} type="file" accept=".md,.markdown,.txt" className="hidden" aria-label={t.importMarkdown} onChange={(e) => { void importFile(e.target.files?.[0]); e.target.value = ""; }} />
          <Button size="sm" variant="ghost" onClick={() => file.current?.click()}><Upload aria-hidden="true" />{t.setImport}</Button>
          <Button size="sm" variant="outline" data-testid="new-skill" onClick={() => setDraft({ scope: "global", name: "", description: "", tags: "", content: "" })}><Plus aria-hidden="true" />{t.newSkill}</Button>
        </span>
      )}>
        {own.length === 0 ? <Empty>{query ? t.noResults : t.noSkillsYet}</Empty> : own.map((s) => <SkillRow key={`${s.scope} ${s.slug}`} skill={s} action={t.edit} onOpen={() => setDraft(draftOf(s))} onChanged={load} />)}
      </Section>
      {plugins.length > 0 ? (
        <Section title={t.setPluginSkills}>
          {plugins.map((id) => {
            const name = getPluginDisplayName({ id });
            const names = included.filter((s) => s.plugin_id === id).map((s) => s.name).join(", ");
            return (
              <SettingRow key={id} label={name} hint={names}>
                <Button size="sm" variant="ghost" aria-label={`${t.setManage} ${name}`} onClick={() => setSettings(true, "plugins", id)}>{t.setManage}</Button>
              </SettingRow>
            );
          })}
        </Section>
      ) : null}
      <Learned skills={state.learned_skills.filter(match)} onChanged={load} />
      <Stay>{draft ? <SkillForm start={draft} onClose={() => setDraft(null)} onSaved={load} /> : null}</Stay>
    </>
  );
}
