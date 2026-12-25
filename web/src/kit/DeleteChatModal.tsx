import { Trash2 } from "lucide-react";
import { useState } from "react";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import { Dialog } from "./ui/dialog";
import { Button } from "./ui/button";

export function DeleteChatModal({
  open,
  sessionTitle,
  onClose,
  onConfirm,
}: {
  open: boolean;
  sessionTitle?: string;
  onClose: () => void;
  onConfirm: (deleteFiles: boolean) => void | Promise<void>;
}) {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const [deleteFiles, setDeleteFiles] = useState(false);
  const [busy, setBusy] = useState(false);

  async function handleConfirm() {
    if (busy) return;
    setBusy(true);
    try {
      await onConfirm(deleteFiles);
      setDeleteFiles(false);
      onClose();
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog open={open} onClose={onClose} title={t.deleteChatTitle}>
      <div className="space-y-4 px-5 py-4" data-testid="delete-chat-modal">
        <div className="flex items-start gap-3">
          <span className="flex size-9 shrink-0 items-center justify-center rounded-full bg-err/15 text-err" aria-hidden="true">
            <Trash2 className="size-4" />
          </span>
          <div className="min-w-0 flex-1 space-y-1">
            {sessionTitle ? (
              <p className="truncate text-sm font-semibold text-fg">{sessionTitle}</p>
            ) : null}
            <p className="text-sm leading-relaxed text-fg2">{t.deleteChatBody}</p>
          </div>
        </div>

        <label className="flex cursor-pointer items-center gap-2.5 rounded-xl border border-border bg-surface2/50 px-3 py-2.5 text-sm text-fg2 hover:text-fg">
          <input
            type="checkbox"
            checked={deleteFiles}
            onChange={(e) => setDeleteFiles(e.target.checked)}
            className="size-4 accent-err"
          />
          <span>{t.deleteChatFiles}</span>
        </label>

        <div className="flex justify-end gap-2 pt-1">
          <Button type="button" variant="outline" disabled={busy} onClick={onClose}>
            {t.cancel}
          </Button>
          <Button type="button" variant="destructive" disabled={busy} onClick={() => void handleConfirm()}>
            <Trash2 className="size-3.5" aria-hidden="true" />
            {t.deleteChatConfirm}
          </Button>
        </div>
      </div>
    </Dialog>
  );
}
