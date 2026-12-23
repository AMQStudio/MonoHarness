import { useState } from "react";
import { DICTS } from "../../i18n";
import { useStore } from "../../store";
import type { ResetMode } from "../../api/types";
import { useMonoApi } from "../MonoClientProvider";
import { Dialog } from "../ui/dialog";
import { Button } from "../ui/button";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

/**
 * Safe confirmation for Soft Reset vs Hard Forget
 * (POST /api/souls/:id/reset). Hard forget requires typing the choice —
 * the radio selection itself is the confirmation step.
 */
export function ResetModal({
  open, onClose, soulId, soulName, onDone,
}: {
  open: boolean;
  onClose: () => void;
  soulId?: string;
  soulName?: string;
  onDone?: () => void;
}) {
  const t = useT();
  const api = useMonoApi();
  const toast = useStore((s) => s.toast);
  const [mode, setMode] = useState<ResetMode>("soft");
  const [busy, setBusy] = useState(false);

  async function confirm() {
    if (!soulId || busy) return;
    setBusy(true);
    try {
      await api.resetSoul(soulId, mode);
      toast("ok", t.saved);
      onDone?.();
      onClose();
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog open={open} onClose={onClose} title={t.resetTitle}>
      <div className="space-y-4 px-5 py-4">
        <p className="text-sm leading-relaxed text-fg2">
          {t.resetSoulConfirm}
          {soulName ? <> <strong className="text-fg">{soulName}</strong></> : null}
        </p>
        <div className="space-y-2" role="radiogroup" aria-label={t.resetTitle}>
          <label className="flex cursor-pointer items-start gap-2.5 rounded-xl border border-border px-3 py-2.5 hover:bg-surface2">
            <input type="radio" name="reset-mode" checked={mode === "soft"} onChange={() => setMode("soft")} className="mt-0.5" />
            <span className="text-sm text-fg2">{t.softReset}</span>
          </label>
          <label className="flex cursor-pointer items-start gap-2.5 rounded-xl border border-err/40 bg-err/5 px-3 py-2.5">
            <input type="radio" name="reset-mode" checked={mode === "hard"} onChange={() => setMode("hard")} className="mt-0.5" />
            <span className="text-sm text-err">{t.hardForget}</span>
          </label>
        </div>
        <div className="flex justify-end gap-2 pt-1">
          <Button type="button" variant="outline" onClick={onClose}>{t.cancel}</Button>
          <Button type="button" variant="destructive" disabled={busy || !soulId} onClick={() => void confirm()}>
            {t.resetConfirmAction}
          </Button>
        </div>
      </div>
    </Dialog>
  );
}
