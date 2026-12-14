import { AnimatePresence, motion } from "motion/react";
import { CheckCircle2, Info, X, XCircle } from "lucide-react";
import { useStore } from "../store";

export function Toasts() {
  const toasts = useStore((s) => s.toasts);
  const dismiss = useStore((s) => s.dismissToast);
  return (
    <div className="pointer-events-none fixed bottom-4 left-1/2 z-[80] flex w-full max-w-sm -translate-x-1/2 flex-col items-center gap-2 px-4" aria-live="polite">
      <AnimatePresence>
        {toasts.map((t) => (
          <motion.div
            key={t.id}
            layout
            initial={{ opacity: 0, y: 12 }} animate={{ opacity: 1, y: 0 }} exit={{ opacity: 0, y: 8 }}
            transition={{ type: "spring", stiffness: 420, damping: 30 }}
            className="pointer-events-auto flex w-full items-center gap-2 rounded-xl border border-border bg-surface px-3.5 py-2.5 text-sm text-fg shadow-lg"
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
