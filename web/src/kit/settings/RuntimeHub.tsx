import { useCallback, useEffect, useState } from "react";
import {
  Activity, AlertTriangle, CheckCircle2, ExternalLink, Loader2, RefreshCw, ShieldCheck,
  Sparkles, Users, XCircle,
} from "lucide-react";
import { isInternalExpectationFragment } from "../../api/client";
import type { ScheduleJob } from "../../api/types";
import { DICTS } from "../../i18n";
import { useStore } from "../../store";
import { useMonoApi } from "../MonoClientProvider";
import { Button } from "../ui/button";
import { cn } from "../../lib/utils";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

type HubTab = "doctor" | "usage" | "people" | "promises" | "activity" | "policy" | "updates";

function str(v: unknown, fallback = ""): string {
  if (v == null || v === "") return fallback;
  return typeof v === "string" ? v : String(v);
}

function num(v: unknown): number {
  return typeof v === "number" && Number.isFinite(v) ? v : 0;
}

function normalizeCheckStatus(raw: unknown): "pass" | "warn" | "fail" {
  const s = str(raw).toLowerCase();
  if (s === "pass" || s === "ok" || s === "healthy") return "pass";
  if (s === "warn" || s === "warning") return "warn";
  return "fail";
}

function friendlyCheckTitle(name: string, t: ReturnType<typeof useT>): string {
  switch (name.trim().toLowerCase()) {
    case "gateway": return t.checkGatewayTitle;
    case "providers": return t.checkProvidersTitle;
    case "plugins": return t.checkPluginsTitle;
    case "data_dir": return t.checkDataDirTitle;
    case "souls": return t.checkSoulsTitle;
    case "store": return t.checkStoreTitle;
    default:
      return name
        .split(/[-_\s]+/)
        .filter(Boolean)
        .map((w) => w.charAt(0).toUpperCase() + w.slice(1))
        .join(" ") || name;
  }
}

function friendlyDetail(detail: string): string {
  // Linear scan instead of /(\d+) soul\(s\) registered/gi, whose digit run can
  // backtrack super-linearly on crafted detail strings (S8786).
  const needle = " soul(s) registered";
  const lower = detail.toLowerCase();
  let result = "";
  let cursor = 0;
  let searchFrom = 0;
  let idx = lower.indexOf(needle, searchFrom);
  while (idx !== -1) {
    let digitStart = idx;
    while (
      digitStart > cursor &&
      detail.charCodeAt(digitStart - 1) >= 48 &&
      detail.charCodeAt(digitStart - 1) <= 57
    ) {
      digitStart -= 1;
    }
    if (digitStart === idx) {
      searchFrom = idx + 1;
    } else {
      const n = detail.slice(digitStart, idx);
      result += detail.slice(cursor, digitStart);
      result += Number(n) === 1 ? "1 assistant active" : `${n} assistants active`;
      cursor = idx + needle.length;
      searchFrom = cursor;
    }
    idx = lower.indexOf(needle, searchFrom);
  }
  return result + detail.slice(cursor);
}

function formatCostUsd(cost: unknown): string {
  if (typeof cost !== "number" || !Number.isFinite(cost)) return "$0.00";
  if (cost === 0) return "$0.00";
  if (cost < 0.01) return `$${cost.toFixed(4)}`;
  return `$${cost.toFixed(2)}`;
}

function formatTime(iso: unknown): string | null {
  if (typeof iso === "number" && Number.isFinite(iso)) {
    const d = new Date(iso);
    if (!Number.isNaN(d.getTime())) {
      return new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" }).format(d);
    }
  }
  const raw = str(iso).trim();
  if (!raw) return null;
  const numeric = /^\d{10,15}$/.test(raw) ? Number(raw) : Number.NaN;
  const d = Number.isFinite(numeric) ? new Date(numeric) : new Date(raw);
  if (Number.isNaN(d.getTime())) return raw;
  return new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" }).format(d);
}

function EmptyState({ message }: { message: string }) {
  return (
    <div className="rounded-xl border border-dashed border-border bg-surface2/30 px-4 py-6 text-center text-sm text-mutedfg">
      {message}
    </div>
  );
}

/**
 * Runtime hub: Doctor, Usage & Cost, People & Identity Links, Promises,
 * Activity & Event/Trace Inspector, Cedar Policy Viewer, and Update Checker.
 */
export function RuntimeHub() {
  const t = useT();
  const api = useMonoApi();
  const toast = useStore((s) => s.toast);
  const setSettings = useStore((s) => s.setSettings);
  const [tab, setTab] = useState<HubTab>("doctor");
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [doctor, setDoctor] = useState<Record<string, unknown>>({});
  const [usage, setUsage] = useState<Record<string, unknown>>({});
  const [people, setPeople] = useState<Record<string, unknown>[]>([]);
  const [promises, setPromises] = useState<Record<string, unknown>[]>([]);
  const [jobs, setJobs] = useState<ScheduleJob[]>([]);
  const [activity, setActivity] = useState<Record<string, unknown>[]>([]);
  const [policy, setPolicy] = useState<Record<string, unknown>>({});
  const [updates, setUpdates] = useState<Record<string, unknown>>({});
  const [explain, setExplain] = useState<Record<string, unknown> | null>(null);
  const [nonce, setNonce] = useState(0);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [d, u, p, pr, jb, a, pol] = await Promise.allSettled([
        api.getDoctor(),
        api.getUsage(),
        api.getPeople(),
        api.getPromises(),
        typeof api.listJobs === "function" ? api.listJobs() : Promise.resolve([] as ScheduleJob[]),
        api.getActivity(),
        api.getPolicy(),
      ]);
      if (d.status === "fulfilled") setDoctor(d.value);
      if (u.status === "fulfilled") setUsage(u.value);
      if (p.status === "fulfilled") setPeople(p.value);
      if (pr.status === "fulfilled") setPromises(pr.value);
      if (jb.status === "fulfilled") setJobs(jb.value);
      if (a.status === "fulfilled") setActivity(a.value);
      if (pol.status === "fulfilled") setPolicy(pol.value);
      if ([d, u, p, pr, a, pol].every((x) => x.status === "rejected")) setError(t.errorGeneric);
    } finally {
      setLoading(false);
    }
  }, [api, nonce, t.errorGeneric]);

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
  const issueCount = checks.filter((c) => normalizeCheckStatus(c.status) !== "pass").length;

  const purposes = (Array.isArray(usage.purposes) ? usage.purposes : []) as Record<string, unknown>[];
  const byModel = (Array.isArray(usage.by_model) ? usage.by_model : []) as Record<string, unknown>[];
  const usageRows = byModel.length > 0 ? byModel : purposes;

  const totalTokens = typeof usage.total_tokens === "number"
    ? usage.total_tokens
    : purposes.reduce((acc, row) => acc + num(row.input_tokens) + num(row.output_tokens), 0);
  const totalCost = usage.total_cost_usd ?? usage.cost_usd ?? 0;
  const totalRequests = typeof usage.calls === "number"
    ? usage.calls
    : typeof usage.request_count === "number"
      ? usage.request_count
      : typeof usage.requests === "number"
        ? usage.requests
        : purposes.reduce((acc, row) => acc + num(row.calls), 0);

  const visibleReminders = [
    ...jobs.map((j) => ({
      id: j.id,
      title: j.label || j.title || j.id,
      detail: j.prompt || "",
      status: j.status || "active",
      cron: j.cron,
      due: formatTime(j.due_at ?? j.next_due_ms),
    })),
    ...promises
      .filter((pr) => !isInternalExpectationFragment(pr))
      .map((pr, i) => ({
        id: str(pr.id, `pr-${i}`),
        title: str(pr.label, str(pr.title, str(pr.text, str(pr.summary, str(pr.id))))),
        detail: str(pr.prompt),
        status: str(pr.status, "open"),
        cron: pr.cron ? str(pr.cron) : undefined,
        due: formatTime(pr.due_at ?? pr.next_due_ms ?? pr.due_ms),
      })),
  ];

  const policies = (
    Array.isArray(policy.policies)
      ? policy.policies
      : Array.isArray(policy.rules)
        ? policy.rules
        : []
  ) as Record<string, unknown>[];
  const policyEngineLabel = str(
    policy.engine,
    policy.valve_mode ? `Cedar · ${str(policy.valve_mode)}` : "",
  );
  const policyRbac = policy.rbac && typeof policy.rbac === "object"
    ? (policy.rbac as Record<string, unknown>)
    : null;
  const currentVersion = str(updates.current_version, "0.1.0");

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
              "rounded-full border px-2.5 py-1 text-[13px] font-medium transition-colors",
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
            <div className="space-y-3" data-testid="doctor-panel">
              {checks.length > 0 ? (
                <div
                  data-testid="doctor-summary-banner"
                  className={cn(
                    "flex items-center gap-2.5 rounded-xl border px-3.5 py-2.5 text-sm font-medium",
                    issueCount === 0
                      ? "border-ok/30 bg-ok/10 text-ok"
                      : "border-warn/40 bg-warn/10 text-warn",
                  )}
                >
                  {issueCount === 0 ? (
                    <CheckCircle2 className="size-4 shrink-0" aria-hidden="true" />
                  ) : (
                    <AlertTriangle className="size-4 shrink-0" aria-hidden="true" />
                  )}
                  <span>
                    {issueCount === 0
                      ? t.allSystemsHealthy
                      : (issueCount === 1 ? t.attentionNeededCount : t.attentionNeededPlural).replace("{n}", String(issueCount))}
                  </span>
                </div>
              ) : null}

              <ul className="space-y-2">
                {checks.map((c, i) => {
                  const rawName = str(c.name, `check-${i}`);
                  const status = normalizeCheckStatus(c.status);
                  const detail = friendlyDetail(str(c.detail));
                  const hint = typeof c.hint === "string" ? c.hint.trim() : "";
                  const isProvidersFailure = rawName.trim().toLowerCase() === "providers" && status !== "pass";

                  return (
                    <li
                      key={`${rawName}-${i}`}
                      className="rounded-xl border border-border bg-surface p-3"
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <span className="text-sm font-semibold text-fg">
                          {friendlyCheckTitle(rawName, t)}
                        </span>
                        <span
                          className={cn(
                            "inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-medium",
                            status === "pass"
                              ? "border-ok/35 bg-ok/10 text-ok"
                              : status === "warn"
                                ? "border-warn/40 bg-warn/10 text-warn"
                                : "border-err/40 bg-err/10 text-err",
                          )}
                        >
                          {status === "pass" ? (
                            <CheckCircle2 className="size-3" aria-hidden="true" />
                          ) : status === "warn" ? (
                            <AlertTriangle className="size-3" aria-hidden="true" />
                          ) : (
                            <XCircle className="size-3" aria-hidden="true" />
                          )}
                          {status === "pass" ? t.statusHealthy : status === "warn" ? t.statusWarning : t.statusActionNeeded}
                        </span>
                      </div>
                      {detail ? <p className="mt-1 text-xs leading-relaxed text-fg2">{detail}</p> : null}
                      {hint ? <p className="mt-1 text-xs text-mutedfg">{hint}</p> : null}
                      {isProvidersFailure ? (
                        <div className="mt-2">
                          <Button
                            size="xs"
                            variant="outline"
                            onClick={() => setSettings(true, "global", "providers")}
                          >
                            {t.openAiProvidersArrow}
                          </Button>
                        </div>
                      ) : null}
                    </li>
                  );
                })}
              </ul>
              {checks.length === 0 ? <EmptyState message={t.noResults} /> : null}
            </div>
          ) : null}

          {tab === "usage" ? (
            <div className="space-y-3" data-testid="usage-panel">
              <div className="grid gap-2.5 sm:grid-cols-3">
                <div className="rounded-xl border border-border bg-surface p-3">
                  <p className="text-xs text-mutedfg">{t.totalTokens}</p>
                  <p className="mt-1 text-lg font-semibold tabular-nums text-fg">
                    {totalTokens.toLocaleString()}
                  </p>
                </div>
                <div className="rounded-xl border border-border bg-surface p-3">
                  <p className="text-xs text-mutedfg">{t.estimatedCost}</p>
                  <p className="mt-1 text-lg font-semibold tabular-nums text-fg">
                    {formatCostUsd(totalCost)}
                  </p>
                </div>
                <div className="rounded-xl border border-border bg-surface p-3">
                  <p className="text-xs text-mutedfg">{t.totalRequests}</p>
                  <p className="mt-1 text-lg font-semibold tabular-nums text-fg">
                    {totalRequests.toLocaleString()}
                  </p>
                </div>
              </div>

              {usageRows.length > 0 ? (
                <div className="space-y-1.5">
                  <p className="text-xs font-semibold uppercase tracking-wide text-mutedfg">
                    {t.modelBreakdown}
                  </p>
                  <ul className="space-y-1.5">
                    {usageRows.map((row, i) => {
                      const modelName = str(row.model, str(row.purpose, `Model ${i + 1}`));
                      const provider = str(row.provider);
                      const tokens = typeof row.tokens === "number"
                        ? row.tokens
                        : num(row.input_tokens) + num(row.output_tokens);
                      return (
                        <li
                          key={`${modelName}-${i}`}
                          className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-border bg-surface px-3 py-2.5 text-sm"
                        >
                          <div className="min-w-0">
                            <p className="truncate font-medium text-fg">{modelName}</p>
                            {provider ? <p className="text-xs text-mutedfg">{provider}</p> : null}
                          </div>
                          <div className="flex items-center gap-3 text-xs tabular-nums text-fg2">
                            <span>{tokens.toLocaleString()} tok</span>
                            <span className="font-medium text-fg">{formatCostUsd(row.cost_usd)}</span>
                          </div>
                        </li>
                      );
                    })}
                  </ul>
                </div>
              ) : (
                <EmptyState message={t.noUsageYet} />
              )}
            </div>
          ) : null}

          {tab === "people" ? (
            people.length > 0 ? (
              <ul className="space-y-2">
                {people.map((person, i) => {
                  const name = str(person.name, str(person.id, `Contact ${i + 1}`));
                  const places = Array.isArray(person.places)
                    ? person.places.map((p) => str(p)).filter(Boolean)
                    : Array.isArray(person.accounts)
                      ? person.accounts.map((a) => (typeof a === "object" && a ? str((a as Record<string, unknown>).body_id) : str(a))).filter(Boolean)
                      : [];
                  const linked = Boolean(person.linked);
                  return (
                    <li key={`${name}-${i}`} className="rounded-xl border border-border bg-surface p-3">
                      <div className="flex items-center justify-between gap-2">
                        <span className="flex items-center gap-2 text-sm font-medium text-fg">
                          <Users className="size-3.5 text-mutedfg" aria-hidden="true" />
                          {name}
                        </span>
                        <span
                          className={cn(
                            "rounded-full border px-2 py-0.5 text-[11px] font-medium",
                            linked ? "border-ok/35 bg-ok/10 text-ok" : "border-border bg-surface2 text-mutedfg",
                          )}
                        >
                          {linked ? t.linkedBadge : t.unlinkedBadge}
                        </span>
                      </div>
                      {places.length > 0 ? (
                        <div className="mt-1.5 flex flex-wrap gap-1">
                          {places.map((pl) => (
                            <span key={pl} className="rounded-md border border-border bg-surface2 px-1.5 py-0.5 font-mono text-[11px] text-fg2">
                              {pl}
                            </span>
                          ))}
                        </div>
                      ) : null}
                    </li>
                  );
                })}
              </ul>
            ) : (
              <EmptyState message={t.noPeopleYet} />
            )
          ) : null}

          {tab === "promises" ? (
            visibleReminders.length > 0 ? (
              <ul className="space-y-2" data-testid="reminders-list">
                {visibleReminders.map((item, i) => (
                  <li key={`${item.id}-${i}`} className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-border bg-surface p-3">
                    <div className="min-w-0 flex-1">
                      <p className="text-sm font-medium text-fg">{item.title}</p>
                      {item.detail && item.detail !== item.title ? (
                        <p className="mt-0.5 text-xs text-fg2">{item.detail}</p>
                      ) : null}
                      {item.due ? <p className="mt-0.5 text-xs text-mutedfg">{t.scheduleDuePrefix}: {item.due}</p> : null}
                    </div>
                    <div className="flex shrink-0 items-center gap-1.5">
                      {item.cron ? (
                        <span className="rounded-full border border-border bg-surface2 px-2 py-0.5 font-mono text-[10px] text-fg2">
                          {item.cron}
                        </span>
                      ) : null}
                      <span className="rounded-full border border-border bg-surface2 px-2 py-0.5 text-[11px] font-medium text-fg2">
                        {item.status}
                      </span>
                    </div>
                  </li>
                ))}
              </ul>
            ) : (
              <EmptyState message={t.noPromisesYet} />
            )
          ) : null}

          {tab === "activity" ? (
            <div className="space-y-2.5">
              {activity.length > 0 ? (
                <ul className="space-y-2">
                  {activity.map((ev, i) => {
                    const id = str(ev.id);
                    const summary = str(ev.summary, str(ev.type, `Event ${i + 1}`));
                    const kind = str(ev.type ?? ev.kind);
                    const when = formatTime(ev.created_at ?? ev.timestamp);
                    return (
                      <li key={`${id || i}`} className="rounded-xl border border-border bg-surface p-3">
                        <div className="flex flex-wrap items-start justify-between gap-2">
                          <div className="min-w-0 flex-1">
                            <p className="flex items-center gap-1.5 text-sm font-medium text-fg">
                              <Activity className="size-3.5 shrink-0 text-mutedfg" aria-hidden="true" />
                              <span className="truncate">{summary}</span>
                            </p>
                            <p className="mt-0.5 text-xs text-mutedfg">
                              {kind ? <span>{kind}</span> : null}
                              {kind && when ? " · " : null}
                              {when ? <span>{when}</span> : null}
                            </p>
                          </div>
                          {id ? (
                            <Button size="xs" variant="outline" onClick={() => void explainEvent(id)}>
                              {t.inspectTrace}
                            </Button>
                          ) : null}
                        </div>
                      </li>
                    );
                  })}
                </ul>
              ) : (
                <EmptyState message={t.noActivityYet} />
              )}

              {explain ? (
                <div className="rounded-xl border border-border bg-surface2/60 p-3" data-testid="event-explain">
                  <p className="text-xs font-semibold text-fg">{str(explain.summary, str(explain.id))}</p>
                  {Array.isArray(explain.events) && explain.events.length > 0 ? (
                    <ul className="mt-2 space-y-1">
                      {(explain.events as Record<string, unknown>[]).map((sub, i) => (
                        <li key={i} className="text-xs text-fg2">
                          • {str(sub.summary, str(sub.type))}
                        </li>
                      ))}
                    </ul>
                  ) : null}
                </div>
              ) : null}
            </div>
          ) : null}

          {tab === "policy" ? (
            <div className="space-y-3">
              {policyEngineLabel ? (
                <div className="flex items-center justify-between rounded-xl border border-border bg-surface2/50 px-3 py-2 text-xs">
                  <span className="flex items-center gap-1.5 font-medium text-fg">
                    <ShieldCheck className="size-3.5 text-accent" aria-hidden="true" />
                    {t.policyEngine}
                  </span>
                  <span className="font-medium uppercase tracking-wide text-fg2">{policyEngineLabel}</span>
                </div>
              ) : null}
              {policyRbac ? (
                <div className="flex flex-wrap items-center gap-2 rounded-xl border border-border bg-surface px-3 py-2 text-xs text-fg2">
                  {Array.isArray(policyRbac.roles) && policyRbac.roles.length > 0 ? (
                    <span>Roles: {(policyRbac.roles as unknown[]).map((r) => str(r)).filter(Boolean).join(", ")}</span>
                  ) : null}
                  {policyRbac.fallback_role ? (
                    <span className="ml-auto font-mono text-[11px] text-mutedfg">
                      fallback: {str(policyRbac.fallback_role)}
                    </span>
                  ) : null}
                </div>
              ) : null}
              {policies.length > 0 ? (
                <ul className="space-y-2">
                  {policies.map((pol, i) => {
                    const id = str(pol.id, `policy-${i + 1}`);
                    const effect = str(pol.effect ?? pol.kind).toLowerCase();
                    const desc = str(pol.description ?? pol.source);
                    return (
                      <li key={`${id}-${i}`} className="rounded-xl border border-border bg-surface p-3">
                        <div className="flex items-center justify-between gap-2">
                          <span className="font-mono text-xs font-semibold text-fg">{id}</span>
                          {effect ? (
                            <span
                              className={cn(
                                "rounded-full border px-2 py-0.5 text-[11px] font-medium",
                                effect === "permit" || effect === "allow"
                                  ? "border-ok/35 bg-ok/10 text-ok"
                                  : "border-err/40 bg-err/10 text-err",
                              )}
                            >
                              {effect}
                            </span>
                          ) : null}
                        </div>
                        {desc ? <p className="mt-1 whitespace-pre-wrap font-mono text-[11px] leading-relaxed text-fg2">{desc}</p> : null}
                      </li>
                    );
                  })}
                </ul>
              ) : (
                <EmptyState message={t.noPoliciesYet} />
              )}
            </div>
          ) : null}

          {tab === "updates" ? (
            <div className="space-y-3 rounded-xl border border-border bg-surface p-4">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <p className="text-xs text-mutedfg">{t.currentVersion}</p>
                  <p className="mt-0.5 flex items-center gap-1.5 text-base font-semibold text-fg">
                    <Sparkles className="size-4 text-fg" aria-hidden="true" />
                    v{currentVersion}
                  </p>
                </div>
                <span
                  className={cn(
                    "rounded-full border px-2.5 py-0.5 text-xs font-medium",
                    updates.update_available
                      ? "border-warn/40 bg-warn/10 text-warn"
                      : "border-ok/35 bg-ok/10 text-ok",
                  )}
                >
                  {updates.update_available
                    ? t.updateAvailable
                    : updates.checked
                      ? t.upToDate
                      : t.updatesOk}
                </span>
              </div>
              {Object.keys(updates).length === 0 ? (
                <p className="text-xs text-mutedfg">{t.notCheckedYet}</p>
              ) : null}
              <div className="flex flex-wrap items-center gap-2">
                <Button size="sm" variant="outline" disabled={loading} onClick={() => void checkUpdates()}>
                  {t.checkUpdates}
                </Button>
                {typeof updates.releases_url === "string" && updates.releases_url ? (
                  <a
                    href={updates.releases_url}
                    target="_blank"
                    rel="noreferrer"
                    className="inline-flex items-center gap-1 text-xs font-medium text-fg2 underline-offset-2 hover:text-fg hover:underline"
                  >
                    Releases <ExternalLink className="size-3" aria-hidden="true" />
                  </a>
                ) : null}
              </div>
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
