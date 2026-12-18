import * as Dialog from "@radix-ui/react-dialog";
import { AnimatePresence, motion, useIsPresent } from "motion/react";
import { X } from "lucide-react";
import { useState, type ReactNode } from "react";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import { cn } from "../lib/utils";
import { Button } from "./ui/button";

function ModalCard({
  onClose, title, wide, className, children,
}: {
  onClose: () => void;
  title: string;
  wide?: boolean;
  className?: string;
  children: ReactNode;
}) {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const isPresent = useIsPresent();
  const [returnFocusTo] = useState(() => document.activeElement as HTMLElement | null);

  // CRITICAL: portal to <body> so modals opened from the 288px sidebar
  // (Edit bot / New bot / Settings) are never squished inside <aside>.
  return (
    <Dialog.Portal forceMount>
      <motion.div
        className="fixed inset-0 z-50 flex items-end justify-center p-0 sm:items-center sm:p-6"
        style={{ pointerEvents: isPresent ? undefined : "none" }}
        initial={{ opacity: 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0 }} transition={{ duration: 0.18 }}
      >
        <div className="absolute inset-0 bg-carbon/50 backdrop-blur-sm" />
        <Dialog.Content
          forceMount
          asChild
          aria-modal="true"
          aria-describedby={undefined}
          onOpenAutoFocus={(e) => {
            // Prefer the first text field over the header close button.
            const field = (e.currentTarget as HTMLElement).querySelector<HTMLElement>("input:not([type='hidden']), textarea, select");
            if (field) { e.preventDefault(); field.focus(); }
          }}
          onCloseAutoFocus={(e) => { e.preventDefault(); returnFocusTo?.focus(); }}
          onFocusOutside={(e) => e.preventDefault()}
        >
          <motion.div
            tabIndex={-1}
            className={cn(
              "mono-pop-in relative flex max-h-[92vh] w-full flex-col overflow-hidden rounded-t-2xl border border-border bg-surface shadow-2xl outline-none focus-visible:ring-2 focus-visible:ring-ring sm:rounded-2xl",
              wide ? "sm:max-w-4xl" : "sm:max-w-lg",
              className,
            )}
            initial={{ opacity: 0, y: 8, scale: 0.97 }} animate={{ opacity: 1, y: 0, scale: 1 }} exit={{ opacity: 0, y: 8, scale: 0.97 }}
            transition={{ type: "spring", stiffness: 380, damping: 32 }}
          >
            <div className="flex items-center justify-between gap-3 border-b border-border px-[21px] py-3.5">
              <Dialog.Title className="text-[15px] font-semibold text-fg">{title}</Dialog.Title>
              <Button variant="ghost" size="icon-sm" onClick={onClose} aria-label={t.close}><X className="size-4" /></Button>
            </div>
            <div className="thin-scroll min-h-0 overflow-y-auto overscroll-contain">{children}</div>
          </motion.div>
        </Dialog.Content>
      </motion.div>
    </Dialog.Portal>
  );
}

/** Radix dialog (Escape, backdrop dismiss, initial focus + focus return) with the Mono card styling.
 * Non-modal on purpose: siblings stay in the a11y tree while the card animates out. */
export function Modal({
  open, onClose, title, children, wide, className,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  children: ReactNode;
  wide?: boolean;
  className?: string;
}) {
  return (
    <Dialog.Root modal={false} open={open} onOpenChange={(next) => { if (!next) onClose(); }}>
      <AnimatePresence>
        {open ? (
          <ModalCard onClose={onClose} title={title} wide={wide} className={className}>
            {children}
          </ModalCard>
        ) : null}
      </AnimatePresence>
    </Dialog.Root>
  );
}
