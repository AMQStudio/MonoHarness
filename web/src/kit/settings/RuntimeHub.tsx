import { useCallback, useEffect, useState } from "react";
import { CheckCircle2, Loader2, RefreshCw, TriangleAlert, XCircle } from "lucide-react";
import { DICTS } from "../../i18n";
import { useStore } from "../../store";
import { useMonoApi } from "../MonoClientProvider";
import { Button } from "../ui/button";
import { cn } from "@/lib/utils";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

type HubTab = "doctor" | "usage" | "people" | "promises" | "activity" | "policy" | "updates";

function str(v: unknown, fallback = "—"): string {
  if (v == null || v === "") return fallback;
  return typeof v === "string" ? v : String(v);
}

function KvList({ data }: { data: Record<string, unknown> }) {
  const entries = Object.entries(data).filter(([, v]) => v == null || typeof v !== "object");
  return (
    <dl className="space-y-1.5">
      {entries.map(([k, v]) => (
        <div key={k} className="flex items-baseline gap-2 text-sm">
          <dt className="w-44 shrink-0 truncate font-mono text-xs text-mutedfg">{k}</dt>
          <dd className="min-w-0 flex-1 text-fg2">{str(v)}</dd>
        </div>
      ))}
    </dl>
  );
}

function RowList({ rows, primaryKey, secondaryKey }: { rows: Record<string, unknown>[]; primaryKey: string; secondaryKey?: string }) {
  if (rows.length === 0) return null;
  return (
    <ul className="space-y-1.5">
      {rows.map((r, i) => (
        <li key={i} className="rounded-lg border border-border bg-surface px-3 py-2 text-sm">
          <span className="font-medium text-fg">{str(r[primaryKey])}</span>
          {secondaryKey && r[secondaryKey] != null ? <span className="ml-2 text-fg2">{str(r[secondaryKey])}</span> : null}
          <span className="mt-0.5 block">
            {Object.entries(r)
              .filter(([k]) => k !== primaryKey && k !== secondaryKey && r[k] != null && typeof r[k] !== "object")
              .map(([k, v]) => (
                <span key={k} className="mr-2 font-mono text-[11px] text-mutedfg">{k}: {str(v)}</span>
              ))}
          </span>
        </li>
      ))}
    </ul>
  );
}

/**
 * Runtime hub (TUI parity with crates/tui/src/views/*): Doctor, Usage &
 * Cost, People & Identity Links, Promises, Activity & Event/Trace
 * Inspector, Cedar Policy Viewer, and Update Checker.
 */
export function RuntimeHub() {
  const t = useT();
  const api = useMonoApi();
  const toast = useStore((s) => s.toast);
  const [tab, setTab] = useState<HubTab>("doctor");
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [doctor, setDoctor] = useState<Record<string, unknown>>({});
  const [usage, setUsage] = useState<Record<string, unknown>>({});
  const [people, setPeople] = useState<Record<string, unknown>[]>([]);
  const [promises, setPromises] = useState<Record<string, unknown>[]>([]);
  const [activity, setActivity] = useState<Record<string, unknown>[]>([]);
  const [policy, setPolicy] = useState<Record<string, unknown>>({});
  const [updates, setUpdates] = useState<Record<string, unknown>>({});
  const [explain, setExplain] = useState<Record<string, unknown> | null>(null);
  const [nonce, setNonce] = useState(0);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [d, u, p, pr, a, pol] = await Promise.allSettled([
        api.getDoctor(), api.getUsage(), api.getPeople(), api.getPromises(), api.getActivity(), api.getPolicy(),
      ]);
      if (d.status === "fulfilled") setDoctor(d.value);
      if (u.status === "fulfilled") setUsage(u.value);
      if (p.status === "fulfilled") setPeople(p.value);
      if (pr.status === "fulfilled") setPromises(pr.value);
      if (a.status === "fulfilled") setActivity(a.value);
      if (pol.status === "fulfilled") setPolicy(pol.value);
      if ([d, u, p, pr, a, pol].every((x) => x.status === "rejected")) setError(t.errorGeneric);
    } finally {
      setLoading(false);
    }
  }, [api, nonce]);

  useEffect(() => { void load(); }, [load]);

  async function checkUpdates() {
    setLoading(true);
    try {
      setUpdates(await api.checkUpdates());
      toast("ok", t.updatesOk);
    } catch (e) {
      setError(e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setLoading(false);
    }
  }

  async function explainEvent(id: string) {
    try { setExplain(await api.explainEvent(id)); }
    catch { setExplain({ id, summary: t.errorGeneric }); }
  }

  const tabs: { id: HubTab; label: string }[] = [
    { id: "doctor", label: t.doctor },
    { id: "usage", label: t.usageCost },
    { id: "people", label: t.peopleIdentity },
    { id: "promises", label: t.promises },
    { id: "activity", label: t.activityTrace },
    { id: "policy", label: t.policyViewer },
    { id: "updates", label: t.updateChecker },
  ];

  const checks = (Array.isArray(doctor.checks) ? doctor.checks : []) as Record<string, unknown>[];
  const byModel = (Array.isArray(usage.by_model) ? usage.by_model : []) as Record<string, unknown>[];
  const policies = (Array.isArray(policy.policies) ? policy.policies : []) as Record<string, unknown>[];

  return (
    <div className="space-y-3" data-testid="runtime-hub">
      <div className="flex flex-wrap items-center gap-1.5" role="tablist" aria-label={t.tabRuntime}>
        {tabs.map((x) => (
          <button
            key={x.id}
            type="button"
            role="tab"
            aria-selected={tab === x.id}
            onClick={() => setTab(x.id)}
            className={cn(
              "rounded-full border px-2.5 py-1 text-[13px] font-medium",
              tab === x.id ? "border-accent bg-accent text-accentfg" : "border-border bg-surface2 text-fg2 hover:text-fg",
            )}
          >
            {x.label}
          </button>
        ))}
        <Button size="xs" variant="outline" className="ml-auto" disabled={loading} onClick={() => (tab === "updates" ? void checkUpdates() : setNonce((n) => n + 1))}>
          {loading ? <Loader2 className="size-3.5 animate-spin" aria-hidden="true" /> : <RefreshCw className="size-3.5" aria-hidden="true" />}
          {t.refresh}
        </Button>
      </div>

      {loading ? (
        <p className="flex items-center gap-2 text-sm text-mutedfg"><Loader2 className="size-4 animate-spin" aria-hidden="true" /> {t.loading}</p>
      ) : error ? (
        <p role="alert" className="rounded-xl border border-err/40 bg-err/10 px-3 py-2.5 text-sm text-err">{error}</p>
      ) : null}

      {!loading ? (
        <div role="tabpanel">
          {tab === "doctor" ? (
            <div className="space-y-3">
              <KvList data={doctor} />
              <RowList rows={checks} primaryKey="name" secondaryKey="status" />
              {checks.map((c, i) => (
                <span key={i} className={cn("mr-2 inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[11px]", c.status === "ok" ? "border-ok/40 bg-ok/10 text-ok" : c.status === "warn" ? "border-warn/40 bg-warn/10 text-warn" : "border-err/40 bg-err/10 text-err")}>
                  {c.status === "ok" ? <CheckCircle2 className="size-3" aria-hidden="true" /> : c.status === "warn" ? <TriangleAlert className="size-3" aria-hidden="true" /> : <XCircle className="size-3" aria-hidden="true" />}
                  {str(c.name)}: {str(c.detail, str(c.status))}
                </span>
              ))}
            </div>
          ) : null}
          {tab === "usage" ? (
            <div className="space-y-3">
              <KvList data={usage} />
              <RowList rows={byModel} primaryKey="model" />
            </div>
          ) : null}
          {tab === "people" ? <RowList rows={people} primaryKey="name" secondaryKey="id" /> : null}
          {tab === "promises" ? <RowList rows={promises} primaryKey="text" secondaryKey="status" /> : null}
          {tab === "activity" ? (
            <div className="space-y-2">
              <RowList rows={activity} primaryKey="summary" secondaryKey="type" />
              <div className="flex flex-wrap gap-1.5">
                {activity.map((a, i) => (
                  <Button key={i} size="xs" variant="outline" onClick={() => void explainEvent(str(a.id, ""))}>
                    {str(a.id, `event-${i}`)} · explain
                  </Button>
                ))}
              </div>
              {explain ? (
                <div className="rounded-xl border border-border bg-surface2/60 p-3" data-testid="event-explain">
                  <KvList data={explain} />
                  <RowList rows={(Array.isArray(explain.events) ? explain.events : []) as Record<string, unknown>[]} primaryKey="summary" secondaryKey="type" />
                </div>
              ) : null}
            </div>
          ) : null}
          {tab === "policy" ? (
            <div className="space-y-3">
              <KvList data={policy} />
              <RowList rows={policies} primaryKey="id" secondaryKey="description" />
            </div>
          ) : null}
          {tab === "updates" ? (
            Object.keys(updates).length ? <KvList data={updates} /> : <p className="text-sm text-mutedfg">{t.updatesOk}</p>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
