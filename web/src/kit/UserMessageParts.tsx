import { type TextMessagePartProps } from "@assistant-ui/react";
import { Download } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type FC } from "react";
import { type AttachmentInfo } from "../api/types";
import { useMonoApi } from "./MonoClientProvider";
import { Button, buttonVariants } from "./ui/button";
import { Dialog } from "./ui/dialog";
import { extractAttachmentMarkers } from "./attachmentMarkers";
import { LinkedText } from "./LinkedText";
import { useT } from "./useT";
import { classifyAttachmentMeta, AttachmentTypeBadge } from "./AttachmentTypeBadge";

const LONG = { lines: 20, letters: 1600 };
const SHOWN = { lines: 8, letters: 600 };

/** The beginning of a text that would fill several screens; `null` for a shorter one. */
export function beginningOf(text: string): string | null {
  const lines = text.split("\n");
  if (lines.length <= LONG.lines && text.length <= LONG.letters) return null;
  return `${lines.slice(0, SHOWN.lines).join("\n").slice(0, SHOWN.letters).trimEnd()}…`;
}

/** What the person wrote. Of a long text, such as a pasted table, only the beginning until a press. */
export const UserText: FC<TextMessagePartProps> = ({ text }) => {
  const t = useT();
  const [all, setAll] = useState(false);
  const whole = extractAttachmentMarkers(text).text;
  const beginning = useMemo(() => beginningOf(whole), [whole]);
  return (
    <>
      <span className="whitespace-pre-wrap wrap-anywhere"><LinkedText text={all ? whole : beginning ?? whole} /></span>
      {beginning === null ? null : (
        <button type="button" aria-expanded={all} onClick={() => setAll(!all)} className="mt-1.5 block min-h-6 max-md:min-h-11 rounded-md text-sm font-medium underline underline-offset-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-current">
          {all ? t.showLess : t.showAll}
        </button>
      )}
    </>
  );
};

export function UserEditBox({ initial, onCancel, onSend }: { initial: string; onCancel: () => void; onSend: (text: string) => void }) {
  const t = useT();
  const [value, setValue] = useState(initial);
  const ref = useRef<HTMLTextAreaElement | null>(null);
  useEffect(() => { ref.current?.focus(); ref.current?.setSelectionRange(initial.length, initial.length); }, [initial]);
  const submit = () => { if (value.trim()) onSend(value.trim()); };
  return (
    <div className="mono-swap w-full rounded-3xl border border-border bg-surface2 p-3 focus-within:border-ring" data-testid="user-edit-box">
      <textarea
        ref={ref}
        value={value}
        rows={Math.min(8, Math.max(2, value.split("\n").length))}
        aria-label={t.editMessage}
        onChange={(e) => setValue(e.target.value)}
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing) return;
          if (e.key === "Escape") { e.preventDefault(); onCancel(); }
          // Like the composer: on a touch keyboard Enter is the only way to a new line.
          const newLine = e.shiftKey || (window.matchMedia("(pointer: coarse)").matches && !e.metaKey && !e.ctrlKey);
          if (e.key === "Enter" && !newLine) { e.preventDefault(); submit(); }
        }}
        className="no-scrollbar field-sizing-content block max-h-[40vh] w-full resize-none bg-transparent px-1.5 text-base leading-relaxed text-fg outline-none max-md:text-[16px]"
      />
      <div className="mt-2 flex justify-end gap-2">
        <Button type="button" size="sm" variant="outline" onClick={onCancel}>{t.cancel}</Button>
        <Button type="button" size="sm" disabled={!value.trim()} onClick={submit}>{t.send}</Button>
      </div>
    </div>
  );
}

export function UserAttachmentView({ att }: { att: AttachmentInfo }) {
  const api = useMonoApi();
  const t = useT();
  const [failed, setFailed] = useState(false);
  const [open, setOpen] = useState(false);
  const resolvedHandle = att.handle || (att as { id?: string }).id || "";
  const src = att.url ?? (resolvedHandle ? api.attachmentUrl(resolvedHandle) : "");
  const label = att.filename || resolvedHandle;
  if (att.kind === "file" || failed) {
    const meta = classifyAttachmentMeta(label, att.mime_type);
    return (
      <a
        href={src}
        download={att.filename || undefined}
        data-testid="user-attachment-file"
        className="inline-flex min-w-[min(220px,100%)] max-w-full sm:max-w-xs items-center gap-2.5 rounded-xl border border-border bg-surface2 px-3 py-2.5 text-left transition-colors hover:bg-surface"
      >
        <AttachmentTypeBadge filename={label} mimeType={att.mime_type} />
        <span className="min-w-0 flex-1">
          <span className="block truncate text-xs font-medium text-fg">{label}</span>
          <span className="block truncate text-2xs text-mutedfg">{meta.typeLabel}</span>
        </span>
        <Download className="size-3.5 shrink-0 text-mutedfg" aria-hidden="true" />
      </a>
    );
  }
  return (
    <>
      <button
        type="button"
        onClick={() => setOpen(true)}
        aria-label={label}
        className="block size-24 overflow-hidden rounded-xl border border-border p-0 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        <img
          src={src}
          alt={label}
          data-testid="user-attachment-image"
          onError={() => setFailed(true)}
          className="block size-24 cursor-zoom-in object-cover"
        />
      </button>
      <Dialog open={open} onClose={() => setOpen(false)} title={label} wide>
        <div className="flex flex-col items-center gap-3 px-5 pb-5" data-testid="attachment-lightbox">
          <img src={src} alt={label} className="max-h-[70vh] max-w-full rounded-xl object-contain" />
          <a href={src} download={att.filename || undefined} className={buttonVariants({ variant: "outline", size: "sm" })}><Download aria-hidden="true" />{t.download}</a>
        </div>
      </Dialog>
    </>
  );
}
