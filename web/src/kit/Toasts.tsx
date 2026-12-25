import { CheckCircle2, Info, X, XCircle } from "lucide-react";
import { useRef, useState } from "react";
import { useStore } from "../store";
import type { Toast } from "../store-types";
import { IconButton } from "./ui/button";
import { Stay, useStay } from "./ui/stay";
import { useT } from "./useT";

export function Toasts() {
  const toasts = useStore((s) => s.toasts);
  // Also those that are leaving, in their place.
  const [kept, setKept] = useState(toasts);
  const fresh = toasts.filter((x) => !kept.includes(x));
  if (fresh.length > 0) setKept([...kept, ...fresh]);
  return (
    <div className="pointer-events-none fixed right-4 top-4 z-[80] flex w-full max-w-sm flex-col items-end gap-2 px-2 sm:px-0" aria-live="polite">
      {kept.map((toast) => (
        <Stay key={toast.id} onGone={() => setKept((all) => all.filter((x) => x !== toast))}>
          {toasts.includes(toast) ? <ToastRow toast={toast} /> : null}
        </Stay>
      ))}
    </div>
  );
}

function ToastRow({ toast }: { toast: Toast }) {
  const t = useT();
  const dismiss = useStore((s) => s.dismissToast);
  const ref = useRef<HTMLDivElement | null>(null);
  const { shown, leaving } = useStay(true, ref);
  if (!shown) return null;
  return (
    <div
      ref={ref}
      inert={leaving}
      data-leaving={leaving}
      data-testid="toast"
      className="mono-float pointer-events-auto flex w-full items-center gap-2 rounded-xl border border-border bg-surface px-3.5 py-2.5 text-sm text-fg shadow-overlay"
    >
      {toast.kind === "ok" ? <CheckCircle2 className="size-4 shrink-0 text-ok" /> : toast.kind === "err" ? <XCircle className="size-4 shrink-0 text-err" /> : <Info className="size-4 shrink-0 text-mutedfg" />}
      <span className="min-w-0 flex-1 break-words">{toast.text}</span>
      <IconButton size="icon-sm" className="-my-1 -mr-1.5" label={t.close} onClick={() => dismiss(toast.id)}><X aria-hidden="true" /></IconButton>
    </div>
  );
}
