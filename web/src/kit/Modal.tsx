import { AnimatePresence, motion, useIsPresent } from "motion/react";
import { X } from "lucide-react";
import { useEffect, useId, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import { cn } from "../lib/utils";
import { Button } from "./ui/button";

function ModalCard({
  onClose, title, labelId, wide, className, children,
}: {
  onClose: () => void;
  title: string;
  labelId: string;
  wide?: boolean;
  className?: string;
  children: ReactNode;
}) {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const panelRef = { current: null as HTMLElement | null };
  const isPresent = useIsPresent();
  useEffect(() => {
    const prev = document.activeElement as HTMLElement | null;
    const timer = window.setTimeout(() => {
      const panel = panelRef.current;
      if (!panel) return;
      const textInput = panel.querySelector("input:not([type='hidden']), textarea, select") as HTMLElement | null;
      const first = panel.querySelector("button, [href], [tabindex]:not([tabindex='-1'])") as HTMLElement | null;
      (textInput ?? first ?? panel).focus();
    }, 0);
    return () => {
      window.clearTimeout(timer);
      if (prev && document.contains(prev)) prev.focus();
    };
  }, []);

  return (
    <motion.div
      className="fixed inset-0 z-50 flex items-end justify-center p-0 sm:items-center sm:p-6"
      style={{ pointerEvents: isPresent ? undefined : "none" }}
      initial={{ opacity: 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0 }} transition={{ duration: 0.18 }}
    >
      <button type="button" aria-label={t.close} className="absolute inset-0 bg-carbon/50 backdrop-blur-sm" onClick={onClose} />
      <motion.div
        ref={(el) => { panelRef.current = el; }}
        role="dialog" aria-modal="true" aria-labelledby={labelId} tabIndex={-1}
        className={cn(
          "mono-pop-in relative flex max-h-[92vh] w-full flex-col overflow-hidden rounded-t-2xl border border-border bg-surface shadow-2xl outline-none focus-visible:ring-2 focus-visible:ring-ring sm:rounded-2xl",
          wide ? "sm:max-w-4xl" : "sm:max-w-lg",
          className,
        )}
        initial={{ opacity: 0, y: 8, scale: 0.97 }} animate={{ opacity: 1, y: 0, scale: 1 }} exit={{ opacity: 0, y: 8, scale: 0.97 }}
        transition={{ type: "spring", stiffness: 380, damping: 32 }}
      >
        <div className="flex items-center justify-between gap-3 border-b border-border px-[21px] py-3.5">
          <h2 id={labelId} className="text-[15px] font-semibold text-fg">{title}</h2>
          <Button variant="ghost" size="icon-sm" onClick={onClose} aria-label={t.close}><X className="size-4" /></Button>
        </div>
        <div className="thin-scroll min-h-0 overflow-y-auto">{children}</div>
      </motion.div>
    </motion.div>
  );
}

export function Modal({
  open, onClose, title, children, wide, labelledBy, className,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  children: ReactNode;
  wide?: boolean;
  labelledBy?: string;
  className?: string;
}) {
  const autoLabelId = useId();
  const labelId = labelledBy ?? autoLabelId;
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") onClose(); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onClose]);

  // CRITICAL: portal to <body> so modals opened from the 288px sidebar
  // (Edit bot / New bot / Settings) are never squished inside <aside>.
  return createPortal(
    <AnimatePresence>
      {open ? (
        <ModalCard onClose={onClose} title={title} labelId={labelId} wide={wide} className={className}>
          {children}
        </ModalCard>
      ) : null}
    </AnimatePresence>,
    document.body,
  );
}
