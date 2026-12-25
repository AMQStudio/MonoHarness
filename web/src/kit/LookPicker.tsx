import { Camera } from "lucide-react";
import { useRef, useState } from "react";
import type { Soul } from "../api/types";
import { COLORS, ICONS, type Look } from "../lib/look";
import { cn, focusRing } from "../lib/utils";
import { BotAvatar, resizeAvatar } from "./BotAvatar";
import { Button } from "./ui/button";
import { Reveal } from "./ui/stay";
import { useT } from "./useT";

const SWATCH = cn(focusRing, "grid place-items-center p-[3px] outline-offset-0 transition-transform active:scale-95 aria-checked:ring-2 aria-checked:ring-fg");

/** The face of an assistant: an icon on a colour, or a photo of one's own. */
export function LookPicker({ soul, look, photo, onLook, onPhoto }: {
  soul: Pick<Soul, "name"> & Partial<Soul>;
  look: Look;
  photo?: string;
  onLook: (look: Look) => void;
  onPhoto: (photo: string | undefined) => void;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const file = useRef<HTMLInputElement | null>(null);
  const take = async (picked: File | undefined) => { if (picked) onPhoto(await resizeAvatar(picked)); };
  const face = { ...soul, is_default: soul.is_default ?? false };
  return (
    <div
      className="flex flex-col items-center gap-3"
      onDragOver={(e) => e.preventDefault()}
      onDrop={(e) => { e.preventDefault(); void take(e.dataTransfer.files?.[0]); }}
    >
      <BotAvatar soul={{ ...face, look, avatar_url: photo }} size={76} />
      <div className="flex gap-2">
        <Button size="sm" variant="outline" onClick={() => file.current?.click()}><Camera aria-hidden="true" />{photo ? t.changePhoto : t.uploadPhoto}</Button>
        {photo
          ? <Button size="sm" variant="outline" onClick={() => onPhoto(undefined)}>{t.useIcon}</Button>
          : <Button size="sm" variant="outline" aria-expanded={open} onClick={() => setOpen(!open)}>{t.changeIcon}</Button>}
      </div>
      <input ref={file} type="file" accept="image/*" className="hidden" aria-label={t.profilePhoto} data-testid="bot-avatar-input" onChange={(e) => { void take(e.target.files?.[0]); e.target.value = ""; }} />
      <div className="w-full">
        <Reveal>{open && !photo ? (
          <div className="grid gap-2.5 rounded-2xl bg-surface2 p-3">
            <div role="radiogroup" aria-label={t.icon} className="grid grid-cols-8 justify-items-center gap-1">
              {ICONS.map((icon, i) => (
                <button key={icon} type="button" role="radio" aria-checked={look.icon === icon} aria-label={`${t.icon} ${i + 1}`} onClick={() => onLook({ ...look, icon })} className={cn(SWATCH, "rounded-[14px]")}>
                  <BotAvatar soul={{ ...face, avatar_url: undefined, look: { ...look, icon } }} size={36} />
                </button>
              ))}
            </div>
            <div role="radiogroup" aria-label={t.colour} className="grid grid-cols-8 justify-items-center gap-1">
              {COLORS.map(([color], i) => (
                <button key={color} type="button" role="radio" aria-checked={look.color === color} aria-label={`${t.colour} ${i + 1}`} onClick={() => onLook({ ...look, color })} className={cn(SWATCH, "rounded-full")}>
                  <span className="block size-6 rounded-full" style={{ background: color }} />
                </button>
              ))}
            </div>
          </div>
        ) : null}</Reveal>
      </div>
    </div>
  );
}
