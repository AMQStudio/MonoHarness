import { AnimatePresence, motion, useIsPresent } from "motion/react";
import { ArrowRight, Check, X } from "lucide-react";
import { useEffect, type ReactNode } from "react";
import type { Approval } from "../api/types";
import { DICTS, type Dictionary } from "../i18n";
import { ApprovalSubject } from "./ApprovalSubject";
import { useStore } from "../store";
import { Button } from "./ui/button";
import { cn } from "../lib/utils";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

function DrawerCard({
  onClose, title, children,
}: {
  onClose: () => void;
  title: string;
  children: ReactNode;
}) {
  const t = useT();
  const isPresent = useIsPresent();
  const panelRef = { current: null as HTMLElement | null };
  useEffect(() => {
    const prev = document.activeElement as HTMLElement | null;
    const timer = window.setTimeout(() => {
      const panel = panelRef.current;
      if (!panel) return;
      const first = panel.querySelector("button, [href], input, select, textarea, [tabindex]:not([tabindex='-1'])") as HTMLElement | null;
      (first ?? panel).focus();
    }, 0);
    return () => {
      window.clearTimeout(timer);
      if (prev && document.contains(prev)) prev.focus();
    };
  }, []);

  return (
    <div className="fixed inset-0 z-50" style={{ pointerEvents: isPresent ? undefined : "none" }}>
      <motion.button
        type="button" aria-label={t.close} className="absolute inset-0 bg-carbon/40"
        initial={{ opacity: 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0 }}
        transition={{ duration: 0.24, ease: "easeOut" }}
        onClick={onClose}
      />
      <motion.aside
        ref={(el) => { panelRef.current = el; }}
        role="dialog" aria-modal="true" aria-label={title} tabIndex={-1}
        initial={{ opacity: 0, scale: 0.98, x: 24 }} animate={{ opacity: 1, scale: 1, x: 0 }} exit={{ opacity: 0, scale: 0.98, x: 24 }}
        transition={{ duration: 0.36, ease: [0.22, 1, 0.36, 1] }}
        className="absolute inset-y-0 right-0 flex w-full max-w-sm flex-col border-l border-border bg-surface shadow-2xl outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        <div className="flex items-center justify-between border-b border-border px-4 py-3">
          <h2 className="text-[15px] font-semibold text-fg">{title}</h2>
          <Button variant="ghost" size="icon-sm" onClick={onClose} aria-label={t.close}><X className="size-4" /></Button>
        </div>
        <div className="thin-scroll min-h-0 flex-1 overflow-y-auto p-4">{children}</div>
      </motion.aside>
    </div>
  );
}

function Drawer({
  open, onClose, title, children,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  children: ReactNode;
}) {
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") onClose(); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onClose]);

  return (
    <AnimatePresence initial={false}>
      {open ? (
        <DrawerCard onClose={onClose} title={title}>
          {children}
        </DrawerCard>
      ) : null}
    </AnimatePresence>
  );
}

function riskClass(tier?: string): string {
  switch (tier) {
    case "R3": return "border-err/40 bg-err/10 text-err";
    case "R2": return "border-warn/40 bg-warn/10 text-warn";
    case "R1": return "border-border bg-surface2 text-fg2";
    default: return "border-ok/40 bg-ok/10 text-ok";
  }
}

function approvalBotName(a: Approval): string {
  return a.soul_name?.trim() || a.soul_id?.trim() || "Mono";
}

function approvalHeadline(a: Approval, t: Dictionary): string {
  const prompt = a.human_prompt?.trim();
  if (prompt) return prompt;
  return t.approvalPermissionFallback
    .replace("{bot}", approvalBotName(a))
    .replace("{action}", a.action?.trim() || t.thisAction);
}

function formatApprovalTime(iso: string | undefined, locale: string): string | undefined {
  if (!iso) return undefined;
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(d);
}

export function ApprovalsDrawer() {
  const t = useT();
  const locale = useStore((s) => s.resolvedLocale);
  const open = useStore((s) => s.drawer === "approvals");
  const setDrawer = useStore((s) => s.setDrawer);
  const approvals = useStore((s) => s.approvals);
  const resolveApproval = useStore((s) => s.resolveApproval);
  const loadApprovals = useStore((s) => s.loadApprovals);

  useEffect(() => { if (open) void loadApprovals(); }, [open, loadApprovals]);

  return (
    <Drawer open={open} onClose={() => setDrawer(null)} title={t.approvals}>
      {approvals.length === 0 ? (
        <p className="text-sm text-mutedfg">{t.noApprovals}</p>
      ) : (
        <ol className="space-y-3">
          {approvals.map((a) => {
            const headline = approvalHeadline(a, t);
            const payloadText = a.payload == null ? undefined : typeof a.payload === "string" ? a.payload : JSON.stringify(a.payload, null, 2);
            const formattedTime = formatApprovalTime(a.created_at, locale);
            return (
              <li key={a.id} className="rounded-xl border border-border bg-surface2/60 p-3">
                <div className="mb-2 flex flex-wrap items-center gap-2">
                  <span className="text-xs font-semibold text-fg">{approvalBotName(a)}</span>
                  {a.risk_tier ? (
                    <span className={cn("rounded-full border px-2 py-0.5 text-[11px] font-semibold", riskClass(a.risk_tier))}>{a.risk_tier}</span>
                  ) : null}
                  <span className="text-[11px] uppercase tracking-wide text-mutedfg">{a.status}</span>
                  {formattedTime ? (
                    <span className="ml-auto text-[11px] text-mutedfg" title={a.created_at}>{formattedTime}</span>
                  ) : null}
                </div>
                <p className="text-[15px] font-medium leading-relaxed text-fg">{headline}</p>
                {a.summary && a.summary !== headline ? <p className="mt-0.5 text-sm text-fg2">{a.summary}</p> : null}
                <div className="mt-2"><ApprovalSubject approval={a} /></div>
                <details className="mt-2">
                  <summary className="cursor-pointer text-xs font-medium text-mutedfg transition-colors hover:text-fg">{t.technicalDetails}</summary>
                  <div className="mt-2 space-y-2 rounded-lg border border-border bg-surface p-2.5">
                    {a.h_act ? (
                      <div>
                        <p className="text-[11px] font-semibold uppercase tracking-wide text-mutedfg">H_act</p>
                        <p className="mt-0.5 break-all font-mono text-xs text-fg">{a.h_act}</p>
                      </div>
                    ) : null}
                    {a.action ? (
                      <div>
                        <p className="text-[11px] font-semibold uppercase tracking-wide text-mutedfg">{t.capability}</p>
                        <p className="mt-0.5 break-all font-mono text-xs text-fg">{a.action}</p>
                      </div>
                    ) : null}
                    {payloadText ? (
                      <div>
                        <p className="text-[11px] font-semibold uppercase tracking-wide text-mutedfg">{t.payload}</p>
                        <pre className="thin-scroll mt-0.5 max-h-44 overflow-auto whitespace-pre-wrap break-all font-mono text-[11px] leading-relaxed text-fg2">{payloadText}</pre>
                      </div>
                    ) : null}
                  </div>
                </details>
                {a.status === "pending" ? (
                  <div className="mt-3 flex gap-2">
                    <Button size="sm" disabled={!a.request} onClick={() => void resolveApproval(a.id, "approved")}>
                      <Check className="size-3.5" /> {t.approve}
                    </Button>
                    <Button size="sm" variant="destructive" onClick={() => void resolveApproval(a.id, "denied")}>
                      <X className="size-3.5" /> {t.denyAction}
                    </Button>
                  </div>
                ) : null}
              </li>
            );
          })}
        </ol>
      )}
    </Drawer>
  );
}

export function DelegationsDrawer() {
  const t = useT();
  const open = useStore((s) => s.drawer === "delegations");
  const setDrawer = useStore((s) => s.setDrawer);
  const delegations = useStore((s) => s.delegations);
  const loadDelegations = useStore((s) => s.loadDelegations);

  useEffect(() => { if (open) void loadDelegations(); }, [open, loadDelegations]);

  return (
    <Drawer open={open} onClose={() => setDrawer(null)} title={t.delegations}>
      {delegations.length === 0 ? (
        <p className="text-sm text-mutedfg">{t.noDelegations}</p>
      ) : (
        <ol className="relative space-y-4 border-l border-border pl-5">
          {delegations.map((d) => (
            <li key={d.id} className="relative">
              <span className="absolute -left-[25px] top-1 size-2.5 rounded-full border-2 border-surface bg-silver" />
              <p className="flex flex-wrap items-center gap-1.5 text-sm font-medium text-fg">
                <span>{d.from_soul}</span>
                <ArrowRight className="size-3.5 text-mutedfg" aria-label={t.delegationTo} />
                <span>{d.to_soul}</span>
                <span className="rounded-full border border-border bg-surface2 px-2 py-0.5 text-[11px] text-fg2">{d.status}</span>
              </p>
              {d.report?.result ? (
                <p className="mt-1 text-sm text-fg2">
                  <span className="text-mutedfg">{t.resultSummary}: </span>{d.report.result}
                </p>
              ) : null}
              {d.created_at ? <p className="mt-0.5 text-[11px] text-mutedfg">{d.created_at}</p> : null}
            </li>
          ))}
        </ol>
      )}
    </Drawer>
  );
}
