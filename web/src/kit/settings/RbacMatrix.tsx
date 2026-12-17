import { useEffect, useState } from "react";
import { DICTS } from "../../i18n";
import { useStore } from "../../store";
import type { RbacState } from "../../api/types";
import { useMonoApi } from "../MonoClientProvider";
import { PluginIcon, getPluginDisplayName } from "../PluginIcon";
import { Button } from "../ui/button";
import { Input } from "../ui/input";
import { cn } from "../../lib/utils";

function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}

export const CORE_CAPABILITIES = [
  "chat.converse", "memory.read", "memory.write", "workspace.read", "workspace.write",
  "delegations.submit", "artifacts.create", "tools.execute",
];

const DECISIONS = ["allow", "deny", "fallback"] as const;
type Decision = (typeof DECISIONS)[number];

/**
 * RBAC toggle matrix (TUI parity with crates/tui/src/views/rbac):
 * role selector, capability domains (core + installed plugins + custom
 * patterns), per-capability Allow / Deny / Fallback, and Actors & Places
 * assignments. Wired to GET/PATCH /api/rbac.
 */
export function RbacMatrix() {
  const t = useT();
  const api = useMonoApi();
  const toast = useStore((s) => s.toast);
  const plugins = useStore((s) => s.plugins);
  const [state, setState] = useState<RbacState>({ roles: ["owner", "member", "guest"], domains: [], custom_patterns: [], matrix: {}, actors: [], places: [] });
  const [role, setRole] = useState("owner");
  const [filter, setFilter] = useState("");
  const [pattern, setPattern] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let alive = true;
    void api.getRbac().then((r) => { if (alive) setState(r); }).catch(() => undefined);
    return () => { alive = false; };
  }, [api]);

  const pluginById = new Map(plugins.map((p) => [p.id, p]));
  const q = filter.trim().toLowerCase();
  const domains = [...new Set([...CORE_CAPABILITIES, ...plugins.map((p) => p.id), ...state.domains, ...state.custom_patterns])]
    .filter((d) => {
      if (!q) return true;
      if (d.toLowerCase().includes(q)) return true;
      const p = pluginById.get(d);
      return p ? getPluginDisplayName(p).toLowerCase().includes(q) : false;
    });

  async function patch(next: Partial<RbacState>, okMsg?: string) {
    setBusy(true);
    try {
      const saved = await api.patchRbac(next);
      setState(saved);
      if (okMsg) toast("ok", okMsg);
    } catch (e) {
      toast("err", e instanceof Error ? e.message : t.errorGeneric);
    } finally {
      setBusy(false);
    }
  }

  function setDecision(cap: string, decision: Decision) {
    const matrix = { ...state.matrix, [cap]: { ...(state.matrix[cap] ?? {}), [role]: decision } };
    void patch({ matrix });
  }

  function toggleActorRole(actorId: string, r: string) {
    const actors = state.actors.map((a) => {
      if (a.id !== actorId) return a;
      const roles = a.roles ?? [];
      return { ...a, roles: roles.includes(r) ? roles.filter((x) => x !== r) : [...roles, r] };
    });
    void patch({ actors }, t.saved);
  }

  function togglePlaceRole(placeId: string, r: string) {
    const places = state.places.map((p) => {
      if (p.id !== placeId) return p;
      const roles = p.roles ?? [];
      return { ...p, roles: roles.includes(r) ? roles.filter((x) => x !== r) : [...roles, r] };
    });
    void patch({ places }, t.saved);
  }

  return (
    <div className="space-y-4" data-testid="rbac-matrix">
      <div className="flex flex-wrap items-end gap-2">
        <label className="block flex-1 space-y-1.5">
          <span className="text-sm font-medium text-fg">{t.rbacRole}</span>
          <select
            value={role}
            onChange={(e) => setRole(e.target.value)}
            className="h-8 w-full rounded-lg border border-border bg-surface px-2 text-sm text-fg outline-none focus-visible:border-ring"
            aria-label={t.rbacRole}
          >
            {state.roles.map((r) => <option key={r} value={r}>{r}</option>)}
          </select>
        </label>
        <label className="block flex-1 space-y-1.5">
          <span className="text-sm font-medium text-fg">{t.capability}</span>
          <Input value={filter} onChange={(e) => setFilter(e.target.value)} placeholder={t.search} aria-label={t.capability} />
        </label>
      </div>

      <div className="overflow-hidden rounded-xl border border-border">
        <table className="w-full text-sm">
          <thead>
            <tr className="bg-surface2 text-left">
              <th className="px-3 py-2 font-medium">{t.rbacDomains}</th>
              <th className="px-3 py-2 text-right font-medium">{t.rbacRole}: {role}</th>
            </tr>
          </thead>
          <tbody>
            {domains.map((cap) => {
              const current = ((state.matrix[cap]?.[role] ?? "allow") as Decision);
              const plugin = pluginById.get(cap);
              const pluginLabel = plugin ? getPluginDisplayName(plugin) : null;
              return (
                <tr key={cap} className="border-t border-border">
                  <td className="px-3 py-2 text-xs text-fg">
                    {plugin && pluginLabel ? (
                      <div className="flex items-center gap-2">
                        <PluginIcon id={plugin.id} name={plugin.name} displayName={plugin.display_name} iconUrl={plugin.icon_url} iconSvg={plugin.icon_svg} size={18} />
                        <span className="font-medium text-fg">{pluginLabel}</span>
                        {pluginLabel.toLowerCase() !== plugin.id.toLowerCase() ? (
                          <span className="font-mono text-[11px] text-mutedfg">{plugin.id}</span>
                        ) : null}
                      </div>
                    ) : (
                      <span className="font-mono">{cap}</span>
                    )}
                  </td>
                  <td className="px-3 py-2">
                    <div className="flex justify-end gap-1" role="radiogroup" aria-label={`${cap}: ${role}`}>
                      {DECISIONS.map((d) => (
                        <Button
                          key={d}
                          size="xs"
                          variant={current === d ? "default" : "outline"}
                          aria-pressed={current === d}
                          disabled={busy}
                          onClick={() => setDecision(cap, d)}
                        >
                          {d === "allow" ? t.allow : d === "deny" ? t.deny : t.rbacFallback}
                        </Button>
                      ))}
                    </div>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>

      <div className="flex gap-2">
        <Input
          value={pattern}
          onChange={(e) => setPattern(e.target.value)}
          placeholder={`${t.customPattern} — notes.*`}
          aria-label={t.customPattern}
          className="flex-1 font-mono text-xs"
        />
        <Button
          size="sm"
          variant="outline"
          disabled={busy || !pattern.trim()}
          onClick={() => {
            void patch({ custom_patterns: [...state.custom_patterns, pattern.trim()] }, t.saved);
            setPattern("");
          }}
        >
          {t.addPattern}
        </Button>
      </div>

      <div className="grid gap-3 sm:grid-cols-2">
        <section className="rounded-xl border border-border p-3">
          <h3 className="mb-2 text-sm font-semibold text-fg">{t.actors}</h3>
          {state.actors.length === 0 ? <p className="text-sm text-mutedfg">{t.noResults}</p> : null}
          <ul className="space-y-2">
            {state.actors.map((a) => (
              <li key={a.id}>
                <p className="text-[13px] font-medium text-fg">{a.id}{a.kind ? <span className="ml-1 text-mutedfg">· {a.kind}</span> : null}</p>
                <div className="mt-1 flex flex-wrap gap-1">
                  {state.roles.map((r) => (
                    <button
                      key={r}
                      type="button"
                      aria-pressed={(a.roles ?? []).includes(r)}
                      onClick={() => toggleActorRole(a.id, r)}
                      className={cn(
                        "rounded-full border px-2 py-0.5 text-[11px]",
                        (a.roles ?? []).includes(r) ? "border-accent bg-accent text-accentfg" : "border-border bg-surface2 text-fg2 hover:text-fg",
                      )}
                    >
                      {r}
                    </button>
                  ))}
                </div>
              </li>
            ))}
          </ul>
        </section>
        <section className="rounded-xl border border-border p-3">
          <h3 className="mb-2 text-sm font-semibold text-fg">{t.places}</h3>
          {state.places.length === 0 ? <p className="text-sm text-mutedfg">{t.noResults}</p> : null}
          <ul className="space-y-2">
            {state.places.map((p) => (
              <li key={p.id}>
                <p className="font-mono text-[13px] font-medium text-fg">{p.id}</p>
                <div className="mt-1 flex flex-wrap gap-1">
                  {state.roles.map((r) => (
                    <button
                      key={r}
                      type="button"
                      aria-pressed={(p.roles ?? []).includes(r)}
                      onClick={() => togglePlaceRole(p.id, r)}
                      className={cn(
                        "rounded-full border px-2 py-0.5 text-[11px]",
                        (p.roles ?? []).includes(r) ? "border-accent bg-accent text-accentfg" : "border-border bg-surface2 text-fg2 hover:text-fg",
                      )}
                    >
                      {r}
                    </button>
                  ))}
                </div>
              </li>
            ))}
          </ul>
        </section>
      </div>
    </div>
  );
}
