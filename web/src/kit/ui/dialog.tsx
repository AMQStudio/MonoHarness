import * as RadixDialog from "@radix-ui/react-dialog";
import { X } from "lucide-react";
import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { pushBackLayer } from "../../lib/urlState";
import { cn } from "../../lib/utils";
import { useT } from "../useT";
import { IconButton } from "./button";
import { Inside, useStay } from "./stay";
import { useFocusReturn } from "./useFocusReturn";
import { useSheetDrag } from "./useSwipe";

/** Prefers the first text field over the close button of the header. */
function focusField(layer: HTMLElement): boolean {
  const field = layer.querySelector<HTMLElement>("input:not([type='hidden'],[type='file'],[type='checkbox']), textarea, select");
  field?.focus({ preventScroll: true });
  return Boolean(field);
}

/**
 * Modal dialog above a scrim: traps focus, closes on Escape or outside click, returns focus. On a
 * phone it is a sheet that can be dragged down.
 */
export function Dialog({
  open, onClose, title, children, wide, top, className,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  children: ReactNode;
  wide?: boolean;
  /** Keeps the top edge in place while the content grows and shrinks (search). */
  top?: boolean;
  className?: string;
}) {
  const t = useT();
  const sheet = useRef<HTMLDivElement | null>(null);
  // The owner may already have dropped what the closing dialog shows.
  const last = useRef({ title, children });
  const stay = useStay(open, sheet);
  if (stay.open) last.current = { title, children };
  const { leaving } = stay;
  // The portal mounts its content later than this component.
  const [panel, setPanel] = useState<HTMLDivElement | null>(null);
  const [mount] = useState(() => (el: HTMLDivElement | null) => { sheet.current = el; setPanel(el); });
  useSheetDrag(panel, stay.open, onClose);
  useFocusReturn(stay.open, sheet);
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  useLayoutEffect(() => (stay.open ? pushBackLayer(() => closeRef.current()) : undefined), [stay.open]);
  // Opened again while it was still leaving: its content is here already, so nothing else moves the focus in.
  useLayoutEffect(() => {
    if (stay.open && sheet.current && !sheet.current.contains(document.activeElement)) focusField(sheet.current);
  }, [stay.open]);
  return (
    <RadixDialog.Root open={stay.open} onOpenChange={(next) => { if (!next) onClose(); }}>
      {stay.shown ? (
        <RadixDialog.Portal forceMount>
          <RadixDialog.Overlay forceMount data-leaving={leaving} className="mono-scrim fixed inset-0 z-50 bg-scrim" />
          <div className={cn("pointer-events-none fixed inset-0 z-50 flex justify-center overflow-hidden max-md:items-end md:p-6", top ? "md:items-start md:pt-[12vh]" : "md:items-center")}>
            <RadixDialog.Content
              ref={mount}
              forceMount
              inert={leaving}
              data-leaving={leaving}
              aria-describedby={undefined}
              onOpenAutoFocus={(e) => {
                if (focusField(e.currentTarget as HTMLElement)) e.preventDefault();
              }}
              onCloseAutoFocus={(e) => e.preventDefault()}
              className={cn(
                "mono-sheet pointer-events-auto flex max-h-[92dvh] w-full flex-col overflow-hidden rounded-t-xl border border-border bg-surface text-fg shadow-overlay outline-none md:max-h-full md:rounded-xl",
                wide ? "md:max-w-4xl" : "md:max-w-lg",
                className,
              )}
            >
              <div className="flex shrink-0 items-center justify-between gap-3 py-2.5 pr-3 pl-5">
                <RadixDialog.Title className="min-w-0 truncate text-base font-semibold">{last.current.title}</RadixDialog.Title>
                <IconButton label={t.close} onClick={onClose}><X /></IconButton>
              </div>
              <div className="thin-scroll min-h-0 overflow-y-auto overscroll-contain max-md:pb-[env(safe-area-inset-bottom,0px)]"><Inside>{last.current.children}</Inside></div>
            </RadixDialog.Content>
          </div>
        </RadixDialog.Portal>
      ) : null}
    </RadixDialog.Root>
  );
}
