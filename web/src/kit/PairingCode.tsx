import { Check, Copy } from "lucide-react";
import QRCode from "qrcode";
import { useMemo } from "react";
import { useCopyToClipboard } from "../lib/useCopyToClipboard";
import { Button } from "./ui/button";
import { useT } from "./useT";

export function QrCode({ value, label }: { value: string; label: string }) {
  const qr = useMemo(() => { try { return QRCode.create(value, { errorCorrectionLevel: "M" }).modules; } catch { return null; } }, [value]);
  if (!qr) return null;
  const cells = Array.from({ length: qr.size * qr.size }, (_, i) => i).filter((i) => qr.data[i]);
  return (
    <svg viewBox={`-2 -2 ${qr.size + 4} ${qr.size + 4}`} width={200} height={200} role="img" aria-label={label} data-testid="pairing-qr" className="rounded-lg bg-white">
      <path d={cells.map((i) => `M${i % qr.size},${Math.floor(i / qr.size)}h1v1h-1z`).join("")} fill="#111" />
    </svg>
  );
}

/** A short code that the person types into another app. */
export function CodeToType({ code }: { code: string }) {
  const t = useT();
  const { isCopied, copyToClipboard } = useCopyToClipboard();
  return (
    <p className="flex items-center gap-2">
      <code className="rounded-md bg-surface2 px-3 py-1.5 font-mono text-lg tracking-widest">{code}</code>
      <Button size="sm" variant="ghost" onClick={() => copyToClipboard(code)}>{isCopied ? <Check aria-hidden="true" /> : <Copy aria-hidden="true" />}{isCopied ? t.copied : t.copy}</Button>
    </p>
  );
}
