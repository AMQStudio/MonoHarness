import { useState, type FormEvent } from "react";
import type { Soul } from "../api/types";
import { freeLook, lookOf } from "../lib/look";
import { useStore } from "../store";
import { LookPicker } from "./LookPicker";
import { TimezonePicker } from "./TimezonePicker";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { Field, Input, Textarea } from "./ui/field";
import { Reveal } from "./ui/stay";
import { useT } from "./useT";

/** Create, edit or delete an assistant; open while the store names one in `assistantForm`. */
export function AssistantForm() {
  const t = useT();
  const target = useStore((s) => s.assistantForm);
  const editing = useStore((s) => s.souls.find((x) => x.id === s.assistantForm));
  const setAssistantForm = useStore((s) => s.setAssistantForm);
  const close = () => setAssistantForm(null);
  return (
    <Dialog open={target === "new" || Boolean(editing)} onClose={close} title={editing ? t.editBotTitle : t.createBotTitle}>
      <Form key={target} editing={editing} onClose={close} />
    </Dialog>
  );
}

function Form({ editing, onClose }: { editing?: Soul; onClose: () => void }) {
  const t = useT();
  const createSoul = useStore((s) => s.createSoul);
  const updateSoul = useStore((s) => s.updateSoul);
  const deleteSoul = useStore((s) => s.deleteSoul);
  const selectSession = useStore((s) => s.selectSession);
  const toast = useStore((s) => s.toast);
  const [form, setForm] = useState({
    name: editing?.name ?? "", bio: editing?.bio ?? "", instructions: editing?.instructions ?? "",
    timezone: editing?.timezone ?? "",
  });
  const [photo, setPhoto] = useState(editing?.avatar_url);
  const [look, setLook] = useState(() => (editing ? lookOf(editing) : freeLook(useStore.getState().souls)));
  const [busy, setBusy] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const patch = (key: keyof typeof form) => (e: { target: { value: string } }) => { setError(null); setForm((f) => ({ ...f, [key]: e.target.value })); };

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!form.name.trim() || busy) return;
    setBusy(true);
    const body = {
      name: form.name.trim(), instructions: form.instructions, look, timezone: form.timezone || undefined,
      // `null` takes away what was there.
      bio: form.bio.trim() || null, avatar_url: photo === editing?.avatar_url ? undefined : photo ?? null,
    };
    if (editing) {
      const saved = await updateSoul(editing.id, body);
      setBusy(false);
      if (!saved) return;
      toast("ok", t.saved);
    } else {
      setError(null);
      const { soul, error: err } = await createSoul(body);
      setBusy(false);
      if (!soul) {
        setError(err ?? t.errorGeneric);
        return;
      }
      await selectSession(`web:${soul.id}`);
    }
    onClose();
  }

  return (
    <form onSubmit={(e) => void submit(e)} className="space-y-5 px-5 pt-2 pb-5">
      <LookPicker soul={{ ...editing, name: form.name || "?" }} look={look} photo={photo} onLook={setLook} onPhoto={setPhoto} />
      <Field label={t.botName}><Input value={form.name} onChange={patch("name")} required data-testid="bot-name" /></Field>
      <Field label={t.bio} hint={t.bioHint}><Input value={form.bio} onChange={patch("bio")} placeholder={t.bioPlaceholder} data-testid="bot-bio" /></Field>
      <Field label={t.botInstructions}><Textarea value={form.instructions} onChange={patch("instructions")} rows={4} placeholder={t.botInstructionsHint} /></Field>
      <div className="space-y-1.5">
        <span className="block text-sm font-medium text-fg">{t.timezone}</span>
        <TimezonePicker value={form.timezone} onChange={(timezone) => setForm((f) => ({ ...f, timezone }))} ariaLabel={t.timezone} />
      </div>
      <Reveal>{confirmDelete && editing ? (
        <div role="alertdialog" aria-label={t.deleteBot} className="space-y-3 rounded-xl border border-err/40 p-4">
          <p className="text-sm text-fg">{t.deleteAssistantConfirm.replace("{name}", editing.name)}</p>
          <div className="flex gap-2">
            <Button autoFocus size="sm" variant="outline" onClick={() => setConfirmDelete(false)}>{t.cancel}</Button>
            <Button size="sm" variant="destructive" onClick={() => { void deleteSoul(editing.id); onClose(); }}>{t.deleteBot}</Button>
          </div>
        </div>
      ) : null}</Reveal>
      {error ? <p role="alert" data-testid="bot-form-error" className="text-sm text-err">{error}</p> : null}
      <Reveal>{confirmDelete ? null : (
        <div className="flex flex-wrap items-center justify-end gap-2">
          {editing && !editing.is_default ? <Button variant="destructive" className="mr-auto" onClick={() => setConfirmDelete(true)}>{t.deleteBot}</Button> : null}
          <Button variant="outline" onClick={onClose}>{t.cancel}</Button>
          <Button type="submit" disabled={busy || !form.name.trim()}>{editing ? t.save : t.create}</Button>
        </div>
      )}</Reveal>
    </form>
  );
}
