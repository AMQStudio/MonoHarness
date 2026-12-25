import { Loader2, RotateCcw, X } from "lucide-react";
import { cn, formatBytes } from "../lib/utils";
import { useShallow } from "zustand/react/shallow";
import { pendingHere, useStore } from "../store";
import { AttachmentTypeBadge } from "./AttachmentTypeBadge";
import { Button, IconButton } from "./ui/button";
import { Each, Reveal } from "./ui/stay";
import { useT } from "./useT";

/** Files that go with the next message. */
export function PendingAttachments() {
  const t = useT();
  const files = useStore(useShallow(pendingHere));
  const retry = useStore((s) => s.retryPending);
  const remove = useStore((s) => s.removePending);
  return (
    <Reveal>{files.length > 0 ? <div className="px-3 pt-3">
      <div role="list" className="-mr-2 -mb-2 flex flex-wrap" data-testid="pending-attachments" aria-label={t.attach}>
        <Each across of={files} id={(a) => a.id}>{(a) => (
          <div className="pr-2 pb-2"><div role="listitem" data-testid="pending-attachment-tile" className={cn("flex max-w-full items-center gap-2 rounded-lg border bg-surface py-1.5 pr-1 pl-1.5 text-xs", a.error ? "border-err" : "border-border")}>
            {a.previewUrl && a.file.type.startsWith("image/")
              ? <img src={a.previewUrl} alt="" className="size-9 rounded-md object-cover" />
              : <AttachmentTypeBadge filename={a.file.name} mimeType={a.file.type} />}
            <span className="min-w-0">
              <span className="block max-w-40 truncate font-medium text-fg">{a.file.name}</span>
              <span className={cn("block", a.error ? "text-err" : "text-mutedfg")}>{a.error ?? formatBytes(a.file.size)}</span>
            </span>
            {a.uploading ? <Loader2 className="size-4 shrink-0 animate-spin motion-reduce:animate-none" aria-label={t.uploading} /> : null}
            {a.error ? <Button size="xs" variant="outline" onClick={() => retry(a.id)}><RotateCcw aria-hidden="true" />{t.retryUpload}</Button> : null}
            <IconButton size="icon-sm" label={`${t.removeAttachment}: ${a.file.name}`} onClick={() => remove(a.id)}><X aria-hidden="true" /></IconButton>
          </div></div>
        )}</Each>
      </div>
      <Reveal>{files.some((a) => a.error) ? <p role="status" className="pt-3 text-xs text-err">{t.uploadBlockedHint}</p> : null}</Reveal>
    </div> : null}</Reveal>
  );
}
