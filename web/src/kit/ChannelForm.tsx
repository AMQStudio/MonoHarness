import { useState, type FormEvent } from "react";
import type { ChannelBody, Conversation, Soul } from "../api/types";
import { cn } from "../lib/utils";
import { useStore } from "../store";
import { BotAvatar } from "./BotAvatar";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { Field, Input } from "./ui/field";
import { useT } from "./useT";

/** Makes a channel; open while the store asks for one. */
export function ChannelForm() {
  const t = useT();
  const open = useStore((s) => s.channelForm);
  const setOpen = useStore((s) => s.setChannelForm);
  return <Dialog open={open} onClose={() => setOpen(false)} title={t.newChannel}><Form onClose={() => setOpen(false)} /></Dialog>;
}

function Form({ onClose }: { onClose: () => void }) {
  const t = useT();
  const souls = useStore((s) => s.souls);
  const saveChannel = useStore((s) => s.saveChannel);
  const [title, setTitle] = useState("");
  const [who, setWho] = useState({ members: souls.filter((x) => x.is_default).map((x) => x.id), main: souls.find((x) => x.is_default)?.id ?? "" });
  const [busy, setBusy] = useState(false);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (busy || who.members.length === 0) return;
    setBusy(true);
    const made = await saveChannel(null, { title: title.trim() || who.members.map((id) => souls.find((x) => x.id === id)?.name).join(", "), ...who });
    setBusy(false);
    if (made) onClose();
  };
  return (
    <form onSubmit={(e) => void submit(e)} className="space-y-5 px-5 pt-2 pb-5">
      <Field label={t.channelName}><Input value={title} onChange={(e) => setTitle(e.target.value)} placeholder={t.channelNameHint} data-testid="channel-name" /></Field>
      <Members souls={souls} members={who.members} main={who.main} onChange={(next) => setWho({ members: next.members, main: next.main })} />
      <div className="flex justify-end gap-2">
        <Button variant="outline" onClick={onClose}>{t.cancel}</Button>
        <Button type="submit" disabled={busy || who.members.length === 0}>{t.create}</Button>
      </div>
    </form>
  );
}

/** Who is in a channel, and who of them answers when nobody else is meant. */
export function Members({ souls, members, main, onChange }: { souls: readonly Soul[]; members: string[]; main: string; onChange: (next: Pick<Conversation, "members" | "main"> & ChannelBody) => void }) {
  const t = useT();
  const toggle = (id: string) => {
    const next = members.includes(id) ? members.filter((x) => x !== id) : [...members, id];
    if (next.length > 0) onChange({ members: next, main: next.includes(main) ? main : next[0] });
  };
  return (
    <fieldset className="space-y-1.5">
      <legend className="text-sm font-medium text-fg">{t.channelMembers}</legend>
      <ul className="space-y-0.5">
        {souls.map((soul) => {
          const inside = members.includes(soul.id);
          return (
            <li key={soul.id} className="flex items-center gap-1">
              <label className={cn("flex min-w-0 flex-1 cursor-pointer items-center gap-3 rounded-md px-2 py-1.5 transition-[background-color,opacity] hover:bg-hover", !inside && "opacity-70")}>
                <BotAvatar soul={soul} size={34} />
                <span className="min-w-0 flex-1 truncate text-sm font-medium">{soul.name}</span>
                <input type="checkbox" checked={inside} onChange={() => toggle(soul.id)} className="size-4 accent-current" />
              </label>
              {inside && members.length > 1 ? (
                <Button size="sm" variant={main === soul.id ? "default" : "ghost"} aria-pressed={main === soul.id} onClick={() => onChange({ members, main: soul.id })}>{main === soul.id ? t.channelMain : t.channelMakeMain}</Button>
              ) : null}
            </li>
          );
        })}
      </ul>
      <p className="text-xs text-mutedfg">{t.channelMainHint}</p>
    </fieldset>
  );
}
