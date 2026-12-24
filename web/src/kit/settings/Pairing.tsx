import { Check, Copy, Loader2 } from "lucide-react";
import QRCode from "qrcode";
import { useEffect, useMemo, useRef, useState } from "react";
import { useCopyToClipboard } from "../../lib/useCopyToClipboard";
import { useMonoApi } from "../MonoClientProvider";
import { Button } from "../ui/button";
import { Reveal } from "../ui/stay";
import { useT } from "../useT";
import { SettingRow, errorText } from "./parts";

function QrCode({ value, label }: { value: string; label: string }) {
  const qr = useMemo(() => { try { return QRCode.create(value, { errorCorrectionLevel: "M" }).modules; } catch { return null; } }, [value]);
  if (!qr) return null;
  const cells = Array.from({ length: qr.size * qr.size }, (_, i) => i).filter((i) => qr.data[i]);
  return (
    <svg viewBox={`-2 -2 ${qr.size + 4} ${qr.size + 4}`} width={200} height={200} role="img" aria-label={label} data-testid="pairing-qr" className="rounded-lg bg-white">
      <path d={cells.map((i) => `M${i % qr.size},${Math.floor(i / qr.size)}h1v1h-1z`).join("")} fill="#111" />
    </svg>
  );
}

type State = { step: "idle" | "waiting" | "paired" | "failed"; qr?: string; code?: string; message?: string };

/** Pairs a plugin with an app or phone; the plugin sends a QR code or a code to type. */
export function Pairing({ pluginId, soulId, onPaired }: { pluginId: string; soulId?: string; onPaired: () => Promise<void> }) {
  const t = useT();
  const api = useMonoApi();
  const { isCopied: copied, copyToClipboard: copy } = useCopyToClipboard();
  const [state, setState] = useState<State>({ step: "idle" });
  const running = useRef<AbortController | null>(null);
  useEffect(() => () => running.current?.abort(), []);

  const pair = async () => {
    const { signal } = (running.current = new AbortController());
    setState({ step: "waiting" });
    try {
      for await (const ev of api.streamPairing(pluginId, soulId, signal)) {
        if (signal.aborted) return;
        const text = (key: string) => (typeof ev[key] === "string" && ev[key] ? String(ev[key]) : undefined);
        const step = text("state")?.toLowerCase();
        if (ev.type === "paired" || step === "paired") {
          setState({ step: "paired" });
          await onPaired();
          return;
        }
        if (step === "stopped" || text("error")) {
          setState({ step: "failed", message: text("error") ?? t.setPairingEnded });
          return;
        }
        const next = { qr: text("qr"), code: text("code") ?? text("pairing_code"), message: text("message") };
        setState((s) => ({ step: "waiting", qr: next.qr ?? (next.code ? undefined : s.qr), code: next.code ?? (next.qr ? undefined : s.code), message: next.message }));
      }
      if (!signal.aborted) setState((s) => (s.step === "waiting" ? { step: "failed", message: t.setPairingEnded } : s));
    } catch (e) {
      if (!signal.aborted) setState({ step: "failed", message: errorText(e, t.errorGeneric) });
    }
  };

  const waiting = state.step === "waiting";
  return (
    <div data-testid="pairing">
      <SettingRow label={state.step === "paired" ? t.paired : t.setPairLabel} hint={state.step === "paired" ? undefined : t.setPairHint} error={state.step === "failed" ? state.message : undefined}>
        {state.step === "paired" ? <Check className="size-4 text-ok" aria-hidden="true" /> : (
          <Button size="sm" variant="outline" disabled={waiting} onClick={() => void pair()}>{waiting ? <Loader2 className="animate-spin" aria-hidden="true" /> : null}{state.step === "failed" ? t.setPairAgain : t.setPair}</Button>
        )}
      </SettingRow>
      <Reveal>{waiting ? (
        <div className="space-y-3 pb-4" role="status">
          {state.qr ? <QrCode value={state.qr} label={t.setPairQr} /> : null}
          {state.code ? (
            <p className="flex items-center gap-2">
              <code className="rounded-md bg-surface2 px-3 py-1.5 font-mono text-lg tracking-widest">{state.code}</code>
              <Button size="sm" variant="ghost" onClick={() => copy(state.code ?? "")}>{copied ? <Check aria-hidden="true" /> : <Copy aria-hidden="true" />}{copied ? t.copied : t.copy}</Button>
            </p>
          ) : null}
          <p className="text-xs text-mutedfg">{state.message ?? (state.qr ? t.scanQr : t.pairingWaiting)}</p>
        </div>
      ) : null}</Reveal>
    </div>
  );
}
