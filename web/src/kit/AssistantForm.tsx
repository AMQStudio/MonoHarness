import { Camera } from "lucide-react";
import { useMemo, useRef, useState, type FormEvent } from "react";
import type { Soul } from "../api/types";
import { effortOptionsForModel } from "../lib/utils";
import { useStore } from "../store";
import { BotAvatar, resizeAvatar } from "./BotAvatar";
import { useMonoApi } from "./MonoClientProvider";
import { TimezonePicker } from "./TimezonePicker";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { Field, Input, Select, Textarea } from "./ui/field";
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
  const api = useMonoApi();
  const createSoul = useStore((s) => s.createSoul);
  const updateSoul = useStore((s) => s.updateSoul);
  const deleteSoul = useStore((s) => s.deleteSoul);
  const startDraftSession = useStore((s) => s.startDraftSession);
  const toast = useStore((s) => s.toast);
  const models = useStore((s) => s.models);
  const setSettings = useStore((s) => s.setSettings);
  const [form, setForm] = useState({
    name: editing?.name ?? "", bio: editing?.bio ?? "", instructions: editing?.instructions ?? "",
    model: editing?.model ?? "", effort: editing?.effort ?? "", timezone: editing?.timezone ?? "",
  });
  const [avatarUrl, setAvatarUrl] = useState(editing?.avatar_url);
  const [busy, setBusy] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const fileRef = useRef<HTMLInputElement | null>(null);
  const patch = (key: keyof typeof form) => (e: { target: { value: string } }) => setForm((f) => ({ ...f, [key]: e.target.value }));

  const choices = useMemo(() => models.filter((m) => !m.retired), [models]);
  const efforts = effortOptionsForModel(models.find((m) => m.alias === form.model), form.effort);
  const effortNames: Record<string, string> = {
    off: t.effortOff, minimal: t.effortMinimal, low: t.effortLow, medium: t.effortMedium, high: t.effortHigh, xhigh: t.effortXHigh, max: t.effortMax,
  };

  async function onPhoto(file: File | undefined) {
    if (!file) return;
    try {
      setAvatarUrl(await resizeAvatar(file));
      const att = await api.uploadAttachment(file);
      if (att.handle) setAvatarUrl(api.attachmentUrl(att.handle));
    } catch { /* the picture read from disk stays */ }
  }

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!form.name.trim() || busy) return;
    setBusy(true);
    const body = {
      name: form.name.trim(), bio: form.bio.trim() || undefined, instructions: form.instructions, avatar_url: avatarUrl,
      model: form.model || undefined, effort: form.effort || undefined, timezone: form.timezone || undefined,
    };
    if (editing) {
      await updateSoul(editing.id, body);
      toast("ok", t.saved);
    } else {
      const soul = await createSoul(body);
      setBusy(false);
      if (!soul) return;
      startDraftSession(soul.id);
    }
    onClose();
  }

  return (
    <form onSubmit={(e) => void submit(e)} className="space-y-5 px-5 pt-2 pb-5">
      <div
        className="flex items-center gap-4"
        onDragOver={(e) => e.preventDefault()}
        onDrop={(e) => { e.preventDefault(); void onPhoto(e.dataTransfer.files?.[0]); }}
      >
        <BotAvatar soul={{ id: editing?.id, name: form.name || "?", avatar_url: avatarUrl, is_default: editing?.is_default ?? false }} size={56} />
        <div className="flex flex-wrap gap-2">
          <Button size="sm" variant="outline" onClick={() => fileRef.current?.click()}><Camera aria-hidden="true" /> {avatarUrl ? t.changePhoto : t.profilePhoto}</Button>
          {avatarUrl ? <Button size="sm" variant="ghost" onClick={() => setAvatarUrl(undefined)}>{t.removePhoto}</Button> : null}
        </div>
        <input
          ref={fileRef}
          type="file"
          accept="image/*"
          className="hidden"
          aria-label={t.profilePhoto}
          data-testid="bot-avatar-input"
          onChange={(e) => { void onPhoto(e.target.files?.[0]); e.target.value = ""; }}
        />
      </div>
      <Field label={t.botName}><Input value={form.name} onChange={patch("name")} required data-testid="bot-name" /></Field>
      <Field label={t.bio} hint={t.bioHint}><Input value={form.bio} onChange={patch("bio")} placeholder={t.bioPlaceholder} data-testid="bot-bio" /></Field>
      <Field label={t.botInstructions}><Textarea value={form.instructions} onChange={patch("instructions")} rows={4} placeholder={t.botInstructionsHint} /></Field>
      <div className="grid gap-4 md:grid-cols-2">
        <Field label={t.modelOverride}>
          <Select value={form.model} onChange={patch("model")} data-testid="bot-model">
            <option value="">{t.auto}</option>
            {form.model && !choices.some((m) => m.alias === form.model) ? <option value={form.model}>{form.model}</option> : null}
            {choices.map((m) => <option key={m.alias} value={m.alias}>{m.display_name}</option>)}
          </Select>
        </Field>
        <Field label={t.effortOverride}>
          <Select value={form.effort} onChange={patch("effort")}>
            <option value="">{t.auto}</option>
            {efforts.map((x) => <option key={x} value={x}>{effortNames[x] ?? x}</option>)}
          </Select>
        </Field>
      </div>
      <div className="space-y-1.5">
        <span className="block text-sm font-medium text-fg">{t.timezone}</span>
        <TimezonePicker value={form.timezone} onChange={(timezone) => setForm((f) => ({ ...f, timezone }))} ariaLabel={t.timezone} />
      </div>
      {editing ? (
        <Button variant="outline" size="sm" onClick={() => { onClose(); setSettings(true, editing.id, "valve"); }}>{t.advancedSettings}</Button>
      ) : null}
      {confirmDelete && editing ? (
        <div role="alertdialog" aria-label={t.deleteBot} className="space-y-3 rounded-xl border border-err/40 p-4">
          <p className="text-sm text-fg">{t.deleteAssistantConfirm.replace("{name}", editing.name)}</p>
          <div className="flex gap-2">
            <Button autoFocus size="sm" variant="outline" onClick={() => setConfirmDelete(false)}>{t.cancel}</Button>
            <Button size="sm" variant="destructive" onClick={() => { void deleteSoul(editing.id); onClose(); }}>{t.deleteBot}</Button>
          </div>
        </div>
      ) : (
        <div className="flex flex-wrap items-center justify-end gap-2">
          {editing && !editing.is_default ? <Button variant="destructive" className="mr-auto" onClick={() => setConfirmDelete(true)}>{t.deleteBot}</Button> : null}
          <Button variant="outline" onClick={onClose}>{t.cancel}</Button>
          <Button type="submit" disabled={busy || !form.name.trim()}>{editing ? t.save : t.create}</Button>
        </div>
      )}
    </form>
  );
}
