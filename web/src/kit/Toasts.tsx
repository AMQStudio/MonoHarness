import { AnimatePresence, motion } from "motion/react";
import { CheckCircle2, Info, X, XCircle } from "lucide-react";
import { useStore } from "../store";

export function Toasts() {
  const toasts = useStore((s) => s.toasts);
  const dismiss = useStore((s) => s.dismissToast);
  return (
    <div className="pointer-events-none fixed right-4 top-4 z-[80] flex w-full max-w-sm flex-col items-end gap-2 px-2 sm:px-0" aria-live="polite">
      <AnimatePresence initial={false}>
        {toasts.map((t) => (
          <motion.div
            key={t.id}
            initial={{ opacity: 0, y: -6 }} animate={{ opacity: 1, y: 0 }} exit={{ opacity: 0, y: -6 }}
            transition={{ duration: 0.18, ease: "easeOut" }}
            data-testid="toast"
            className="pointer-events-auto flex w-full items-center gap-2 rounded-xl border border-border bg-surface px-3.5 py-2.5 text-sm text-fg shadow-overlay"
          >
            {t.kind === "ok" ? <CheckCircle2 className="size-4 shrink-0 text-ok" /> : t.kind === "err" ? <XCircle className="size-4 shrink-0 text-err" /> : <Info className="size-4 shrink-0 text-mutedfg" />}
            <span className="min-w-0 flex-1 break-words">{t.text}</span>
            <button type="button" aria-label="Dismiss" onClick={() => dismiss(t.id)} className="shrink-0 text-mutedfg hover:text-fg"><X className="size-3.5" /></button>
          </motion.div>
        ))}
      </AnimatePresence>
    </div>
  );
}
