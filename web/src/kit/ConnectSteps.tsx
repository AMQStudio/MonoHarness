import { Loader2 } from "lucide-react";
import { useEffect, useState, type FormEvent } from "react";
import type { Interaction } from "../api/types";
import { useStore } from "../store";
import { useMonoApi } from "./MonoClientProvider";
import { CodeToType, QrCode } from "./PairingCode";
import { Button, buttonVariants } from "./ui/button";
import { Field, Input } from "./ui/field";
import { Segmented } from "./ui/tabs";
import { useT } from "./useT";

/** How often the card is read again; a plugin replaces its code every few seconds. */
const REFRESH_MS = 1000;
/** A phone can be linked at the moment the card is closed; the server knows it a little later. */
const CLOSED_LOOK_MS = 3000;

/** Follows the card `id` until it is answered. `null` when the server does not know it any more. */
export function useInteraction(id: string | undefined): Interaction | null | undefined {
  const api = useMonoApi();
  const [now, setNow] = useState<Interaction | null>();
  const over = now?.state.status === "completed" || now?.state.status === "cancelled" || now === null;
  const settled = now?.state.status === "completed" || now === null;
  useEffect(() => {
    if (!id || settled) return;
    let left = false;
    const read = () => api.interaction(id).then((next) => { if (!left) setNow(next ?? null); }, () => { /* the next look may work */ });
    if (over) {
      const last = setTimeout(() => void read(), CLOSED_LOOK_MS);
      return () => { left = true; clearTimeout(last); };
    }
    void read();
    const timer = setInterval(() => void read(), REFRESH_MS);
    return () => { left = true; clearInterval(timer); };
  }, [api, id, over, settled]);
  return now;
}

/** A phone cannot scan its own screen, so it starts with the code to type. */
const onPhone = () => typeof window !== "undefined" && !!window.matchMedia?.("(pointer: coarse) and (max-width: 767px)").matches;

/** A number as it is written at home, with the code of the country in front. */
function international(number: string, locale: string): string {
  const digits = number.replace(/\D/g, "");
  return digits.startsWith("0") && locale === "id" ? `62${digits.slice(1)}` : digits;
}

/** What connects a plugin: a code to scan, a code to type, or a page to open. */
export function ConnectSteps({ live }: { live: Interaction }) {
  const t = useT();
  const api = useMonoApi();
  const locale = useStore((s) => s.resolvedLocale);
  const toast = useStore((s) => s.toast);
  const { asks, kind: { qr_data: qr, code, url } } = live;
  const [typing, setTyping] = useState(onPhone);
  const [number, setNumber] = useState("");
  const [asked, setAsked] = useState(false);
  const [shown, setShown] = useState(false);
  const hasCode = !!qr || !!code;
  useEffect(() => { if (hasCode) setShown(true); }, [hasCode]);
  // The code goes away when the phone has read it.
  const linked = shown && !hasCode && live.kind.kind === "live_status";
  const ended = live.state.status === "failed";
  const byCode = !!asks && typing;
  const phone = asks?.key === "phone";

  const again = async (params: Record<string, string>) => {
    try {
      await api.interactionAgain(live.id, params);
    } catch (e) {
      setAsked(false);
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    }
  };
  const choose = (way: string) => {
    setTyping(way === "code");
    if (way === "scan" && asked) { setAsked(false); void again({}); }
  };
  const ask = (e: FormEvent) => {
    e.preventDefault();
    if (!asks) return;
    setAsked(true);
    void again({ [asks.key]: phone ? international(number, locale) : number.trim() });
  };
  const waiting = byCode && !asked ? undefined : ended ? (shown ? t.connectEnded : t.connectNoStart) : linked ? t.connectLinked : byCode ? (code ? t.connectType : t.connectPreparing) : qr ? t.connectScan : code ? t.connectType : url ? t.connectFinish : t.connectPreparing;

  return (
    <div className="space-y-3" role="status">
      {asks ? <Segmented label={t.connectHow} value={byCode ? "code" : "scan"} onChange={choose} items={[{ id: "scan", label: t.connectByScan }, { id: "code", label: t.connectByCode }]} /> : null}
      {byCode && !asked ? (
        <form onSubmit={ask} className="flex flex-wrap items-end gap-2">
          <div className="min-w-0 flex-1">
            <Field label={phone ? t.connectNumber : asks.label || asks.key}>
              <Input type={phone ? "tel" : "text"} autoComplete={phone ? "tel" : "off"} placeholder={phone ? "0812…" : undefined} value={number} onChange={(e) => setNumber(e.target.value)} />
            </Field>
          </div>
          <Button type="submit" size="sm" disabled={!number.trim()}>{t.connectGetCode}</Button>
        </form>
      ) : null}
      {!byCode && qr && !ended ? <QrCode value={qr} label={t.setPairQr} /> : null}
      {code && !ended ? <CodeToType code={code} /> : null}
      {url && !ended && /^https?:/i.test(url) ? <a className={buttonVariants({ size: "sm" })} href={url} target="_blank" rel="noreferrer">{t.connectOpenPage}</a> : null}
      {waiting ? (
        <p className="flex items-center gap-2 text-xs text-mutedfg">
          {ended ? null : <Loader2 className="size-3.5 shrink-0 animate-spin" aria-hidden="true" />}
          {waiting}
        </p>
      ) : null}
      {ended && !(byCode && !asked) ? <Button size="sm" onClick={() => { if (byCode) setAsked(false); else void again({}); }}>{t.connectAgain}</Button> : null}
    </div>
  );
}
