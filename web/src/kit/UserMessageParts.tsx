import { type TextMessagePartProps } from "@assistant-ui/react";
import { Download, X } from "lucide-react";
import { useEffect, useRef, useState, type FC } from "react";
import { type AttachmentInfo } from "../api/types";
import { useMonoApi } from "./MonoClientProvider";
import { Button } from "./ui/button";
import { extractAttachmentMarkers } from "./attachmentMarkers";
import { useT } from "./useT";
import { classifyAttachmentMeta, AttachmentTypeBadge } from "./AttachmentTypeBadge";

export const UserText: FC<TextMessagePartProps> = ({ text }) => (
  <span className="whitespace-pre-wrap break-words">{extractAttachmentMarkers(text).text}</span>
);

export function UserEditBox({ initial, onCancel, onSend }: { initial: string; onCancel: () => void; onSend: (text: string) => void }) {
  const t = useT();
  const [value, setValue] = useState(initial);
  const ref = useRef<HTMLTextAreaElement | null>(null);
  useEffect(() => { ref.current?.focus(); }, []);
  const submit = () => { if (value.trim()) onSend(value.trim()); };
  return (
    <div className="w-full min-w-[min(100%,18rem)] rounded-3xl border border-border bg-surface2 p-3" data-testid="user-edit-box">
      <textarea
        ref={ref}
        value={value}
        rows={Math.min(8, Math.max(2, value.split("\n").length))}
        aria-label={t.editMessage}
        onChange={(e) => setValue(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) { e.preventDefault(); submit(); }
          else if (e.key === "Escape") { e.preventDefault(); onCancel(); }
        }}
        className="w-full resize-none rounded-lg bg-transparent text-[15px] leading-relaxed text-fg outline-none focus-visible:ring-2 focus-visible:ring-ring"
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
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") setOpen(false); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open]);
  if (att.kind === "file" || failed) {
    const meta = classifyAttachmentMeta(label, att.mime_type);
    return (
      <a
        href={src}
        download={att.filename || undefined}
        data-testid="user-attachment-file"
        className="inline-flex min-w-[220px] max-w-xs items-center gap-2.5 rounded-xl border border-border bg-surface2 px-3 py-2.5 text-left transition-colors hover:bg-surface"
      >
        <AttachmentTypeBadge filename={label} mimeType={att.mime_type} />
        <span className="min-w-0 flex-1">
          <span className="block truncate text-xs font-medium text-fg">{label}</span>
          <span className="block truncate text-[11px] text-mutedfg">{meta.typeLabel}</span>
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
      {open ? (
        <div
          role="dialog"
          aria-modal="true"
          aria-label={label}
          data-testid="attachment-lightbox"
          className="fixed inset-0 z-[100] flex items-center justify-center p-4"
        >
          <button
            type="button"
            aria-label="Close"
            onClick={() => setOpen(false)}
            className="fixed inset-0 cursor-default bg-black/70"
          />
          <div className="relative z-10 flex max-h-full max-w-full flex-col items-center gap-3">
            <img src={src} alt={label} className="max-h-[80vh] max-w-full rounded-xl object-contain" />
            <div className="flex gap-2">
              <a href={src} download={att.filename || undefined} className="inline-flex items-center gap-1.5 rounded-full bg-surface px-3 py-1.5 text-xs text-fg">
                <Download className="size-3.5" aria-hidden="true" /> {t.download ?? "Download"}
              </a>
              <button type="button" aria-label="Close" onClick={() => setOpen(false)} className="inline-flex items-center gap-1.5 rounded-full bg-surface px-3 py-1.5 text-xs text-fg">
                <X className="size-3.5" aria-hidden="true" /> Close
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </>
  );
}
