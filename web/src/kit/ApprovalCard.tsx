import { CircleAlert } from "lucide-react";
import { useState } from "react";
import type { Approval } from "../api/types";
import { actionSentence, sentenceText } from "../lib/steps";
import { cn, focusRing } from "../lib/utils";
import { asLines } from "../lib/words";
import { useStore } from "../store";
import { Button } from "./ui/button";
import { Reveal } from "./ui/stay";
import { useT } from "./useT";

const CODE = "thin-scroll max-h-44 overflow-auto rounded-md bg-surface2 px-3 py-2 font-mono text-xs leading-5 whitespace-pre-wrap break-all text-fg";
const MAX_EXTRA = 300;
const TITLES = { read: "askRead", write: "askChange", exec: "askRun", network: "askNetwork" } as const;

/**
 * What an assistant wants to do, in the page's words, with the exact action. The assistant's own
 * sentence is only quoted. Nothing here takes the focus, so no key pressed for the composer allows it.
 */
export function ApprovalCard({ approval, waiting }: { approval: Approval; waiting: number }) {
  const t = useT();
  const resolveApproval = useStore((s) => s.resolveApproval);
  const [busy, setBusy] = useState(false);
  const [all, setAll] = useState(false);
  const { request } = approval;
  const locale = useStore((s) => s.resolvedLocale);
  // One assistant is "Mono", as everywhere on the page; of several, the one that asks is named.
  const name = useStore((s) => (s.souls.length > 1 ? s.souls.find((x) => x.id === approval.soul_id)?.name ?? approval.soul_name : undefined)) ?? "Mono";
  const title = (request?.kind ? t[TITLES[request.kind]] : t.askUse).replace("{name}", name).replace("{label}", request?.label ?? t.stepTool);
  const place = request?.context;
  const where = typeof place === "object" ? place[locale] ?? place.en : place;
  const args = request && typeof request.arguments === "object" && request.arguments ? request.arguments : {};
  // Short extra arguments are part of the request and always shown; long ones wait behind a button.
  const extra = Object.values(args).filter((value) => value !== request?.subject);
  const long = JSON.stringify(extra).length > MAX_EXTRA;
  const answer = (decision: "approved" | "denied") => {
    setBusy(true);
    void resolveApproval(approval.id, decision).finally(() => setBusy(false));
  };
  const everything = <pre data-testid="approval-arguments" tabIndex={0} aria-label={t.askEverything} className={cn(focusRing, CODE)}>{asLines(request?.arguments)}</pre>;
  return (
    <section aria-label={title} data-testid="approval-request" className="space-y-2.5 p-4 text-sm">
      <div className="flex items-baseline justify-between gap-3">
        <h2 className="font-medium text-fg">{title}</h2>
        {waiting > 1 ? <span className="shrink-0 text-xs text-mutedfg">{t.askCount.replace("{n}", String(waiting))}</span> : null}
      </div>
      {request ? (
        <>
          {request.kind && request.kind !== "exec" ? <p className="text-fg2">{request.activity ? sentenceText(actionSentence(request, "running", locale, t)) : request.label}</p> : null}
          {request.subject ? <pre data-testid="approval-subject" tabIndex={0} aria-label={title} className={cn(focusRing, CODE)}>{request.subject}</pre> : everything}
          {where ? <p data-testid="approval-context" className="break-words text-fg2">{t.askIn.replace("{label}", where)}</p> : null}
          {request.subject && extra.length > 0 ? (
            <>
              {long ? <button type="button" aria-expanded={all} onClick={() => setAll(!all)} className={cn(focusRing, "min-h-6 rounded-sm text-xs text-fg2 underline underline-offset-2 hover:text-fg")}>
                {all ? t.askLess : t.askEverything}
              </button> : null}
              <Reveal>{all || !long ? everything : null}</Reveal>
            </>
          ) : null}
        </>
      ) : <p role="alert" className="text-err">{t.approvalNotDisplayable}</p>}
      {approval.warning ? <p data-testid="approval-warning" className="flex gap-2 text-err"><CircleAlert aria-hidden="true" className="mt-0.5 size-4 shrink-0" />{t.askNoWayBack}</p> : null}
      {approval.human_prompt ? <p className="break-words text-fg2">{t.askSays.replace("{name}", name).replace("{text}", approval.human_prompt)}</p> : null}
      <div className="flex gap-2 pt-1">
        <Button className="max-md:flex-1" disabled={!request || busy} onClick={() => answer("approved")}>{t.allowOnce}</Button>
        <Button className="max-md:flex-1" variant="outline" disabled={busy} onClick={() => answer("denied")}>{t.dontAllow}</Button>
      </div>
    </section>
  );
}
