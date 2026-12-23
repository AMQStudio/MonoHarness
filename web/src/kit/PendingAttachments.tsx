import { Loader2, RotateCcw, X } from "lucide-react";
import { cn, formatBytes } from "../lib/utils";
import { useStore } from "../store";
import { AttachmentTypeBadge } from "./AttachmentTypeBadge";
import { Button, IconButton } from "./ui/button";
import { useT } from "./useT";

/** Files that go with the next message. */
export function PendingAttachments() {
  const t = useT();
  const files = useStore((s) => s.pendingAttachments);
  const retry = useStore((s) => s.retryPending);
  const remove = useStore((s) => s.removePending);
  if (files.length === 0) return null;
  return (
    <div className="px-3 pt-3">
      <ul className="flex flex-wrap gap-2" data-testid="pending-attachments" aria-label={t.attach}>
        {files.map((a, i) => (
          <li key={`${a.file.name}:${i}`} data-testid="pending-attachment-tile" className={cn("flex max-w-full items-center gap-2 rounded-lg border bg-surface py-1.5 pr-1 pl-1.5 text-xs", a.error ? "border-err" : "border-border")}>
            {a.previewUrl && a.file.type.startsWith("image/")
              ? <img src={a.previewUrl} alt="" className="size-9 rounded-md object-cover" />
              : <AttachmentTypeBadge filename={a.file.name} mimeType={a.file.type} />}
            <span className="min-w-0">
              <span className="block max-w-40 truncate font-medium text-fg">{a.file.name}</span>
              <span className={cn("block", a.error ? "text-err" : "text-mutedfg")}>{a.error ?? formatBytes(a.file.size)}</span>
            </span>
            {a.uploading ? <Loader2 className="size-4 shrink-0 animate-spin motion-reduce:animate-none" aria-label={t.uploading} /> : null}
            {a.error ? <Button size="xs" variant="outline" onClick={() => retry(i)}><RotateCcw aria-hidden="true" />{t.retryUpload}</Button> : null}
            <IconButton size="icon-sm" label={`${t.removeAttachment}: ${a.file.name}`} onClick={() => remove(i)}><X aria-hidden="true" /></IconButton>
          </li>
        ))}
      </ul>
      {files.some((a) => a.error) ? <p role="status" className="mt-2 text-xs text-err">{t.uploadBlockedHint}</p> : null}
    </div>
  );
}
