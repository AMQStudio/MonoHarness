import { useEffect, useMemo, useState } from "react";
import { DICTS } from "../i18n";
import { useStore, type SettingsTab } from "../store";
import type { SettingDescriptor } from "../api/types";
import { fuzzyScore } from "./settings/SchemaForm";
import { Dialog } from "./ui/dialog";
import { useMonoApi } from "./MonoClientProvider";
import { panelKey } from "./SidePanel";
import { Input } from "./ui/field";
import { cn, displaySessionTitle, modShiftHintCombo, sortSessionsRecentFirst } from "../lib/utils";

interface PaletteEntry {
  section: "chats" | "assistants" | "settings" | "commands" | "plugins";
  label: string;
  sub: string;
  run: () => void;
}

function tabForSection(section: string): { scope: "global" | "bot"; tab: SettingsTab } {
  switch (section) {
    case "appearance": return { scope: "global", tab: "appearance" };
    case "soul": case "embeddings": return { scope: "bot", tab: "soul" };
    case "model": return { scope: "global", tab: "model" };
    case "valve": return { scope: "bot", tab: "valve" };
    case "rbac": case "people": return { scope: "bot", tab: "rbac" };
    case "providers": case "secrets": return { scope: "global", tab: "providers" };
    case "plugins": return { scope: "global", tab: "plugins" };
    default: return { scope: "global", tab: "runtime" };
  }
}

/**
 * Ctrl+K command palette (mirrors crates/tui/src/palette.rs): fuzzy
 * search across chats/bots, settings rows (jump straight to the tab),
 * built-in commands, and plugin-contributed commands.
 */
export function QuickSearch() {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const api = useMonoApi();
  const open = useStore((s) => s.quickSearchOpen);
  const setOpen = useStore((s) => s.setQuickSearchOpen);
  const souls = useStore((s) => s.souls);
  const sessionsBySoul = useStore((s) => s.sessionsBySoul);
  const selectSession = useStore((s) => s.selectSession);
  const setAssistantForm = useStore((s) => s.setAssistantForm);
  const setPluginsDirectoryOpen = useStore((s) => s.setPluginsDirectoryOpen);
  const setSettings = useStore((s) => s.setSettings);
  const setSettingsQuery = useStore((s) => s.setSettingsQuery);
  const setDrawer = useStore((s) => s.setDrawer);
  const startDraftSession = useStore((s) => s.startDraftSession);
  const activeSoulId = useStore((s) => s.activeSoulId);
  const contributions = useStore((s) => s.contributions);
  const openPanel = useStore((s) => s.openPanel);
  const setConnectModelOpen = useStore((s) => s.setConnectModelOpen);
  const isManagedMode = useStore((s) => s.deploymentMode) === "managed";
  const logout = useStore((s) => s.logout);
  const setTheme = useStore((s) => s.setTheme);
  const theme = useStore((s) => s.theme);
  const toast = useStore((s) => s.toast);
  const [query, setQuery] = useState("");
  const [schemaRows, setSchemaRows] = useState<SettingDescriptor[]>([]);
  const [active, setActive] = useState(0);

  useEffect(() => {
    if (!open) return;
    setActive(0);
    let alive = true;
    void api.getConfigSchema().then((s) => { if (alive) setSchemaRows(s.settings); }).catch(() => undefined);
    return () => { alive = false; };
  }, [open, api]);

  const entries = useMemo<PaletteEntry[]>(() => {
    const close = () => { setOpen(false); setQuery(""); };
    const out: PaletteEntry[] = [];
    const push = (e: PaletteEntry) => {
      const score = fuzzyScore(query, `${e.label} ${e.sub}`);
      if (query.trim() && score == null) return;
      out.push({ ...e, label: e.label });
      (out[out.length - 1] as PaletteEntry & { score?: number }).score = score ?? 0;
    };

    for (const soul of souls) {
      push({ section: "assistants", label: soul.name, sub: t.botName, run: () => { startDraftSession(soul.id); close(); } });
      for (const s of sortSessionsRecentFirst(sessionsBySoul[soul.id] ?? [])) {
        push({ section: "chats", label: displaySessionTitle(s, t.untitledChat), sub: soul.name, run: () => { void selectSession(s.place, soul.id); close(); } });
      }
    }

    const labelCounts = new Map<string, number>();
    for (const d of schemaRows) labelCounts.set(d.label, (labelCounts.get(d.label) ?? 0) + 1);
    for (const d of schemaRows) {
      if (!query.trim()) continue;
      const target = tabForSection(d.section);
      const purposeMatch = d.key.match(/purposes\.([a-z0-9_-]+)/i);
      const prefix = purposeMatch ? purposeMatch[1] : (labelCounts.get(d.label) ?? 0) > 1 ? d.subsection : "";
      const label = prefix ? `${prefix.charAt(0).toUpperCase()}${prefix.slice(1)} · ${d.label}` : d.label;
      push({
        section: "settings",
        label,
        sub: `${t.settings} · ${d.subsection}`,
        run: () => {
          setSettingsQuery(d.label);
          setSettings(true, target.scope === "bot" ? (activeSoulId ?? "global") : "global", target.tab);
          close();
        },
      });
    }

    const cycleTheme = () => setTheme(theme === "light" ? "dark" : theme === "dark" ? "system" : "light");
    const builtins: PaletteEntry[] = [
      { section: "commands", label: t.newChat, sub: "", run: () => { startDraftSession(activeSoulId ?? undefined); close(); } },
      { section: "commands", label: t.settings, sub: modShiftHintCombo(), run: () => { setSettings(true, "global", "appearance"); close(); } },
      { section: "commands", label: t.newBot, sub: "", run: () => { setAssistantForm("new"); close(); } },
      { section: "commands", label: isManagedMode ? t.connectors : t.plugins, sub: "", run: () => { setPluginsDirectoryOpen(true); close(); } },
      { section: "commands", label: t.theme, sub: "", run: () => { cycleTheme(); close(); } },
      { section: "commands", label: t.approvals, sub: "", run: () => { setDrawer("approvals"); close(); } },
      { section: "commands", label: t.delegations, sub: "", run: () => { setDrawer("delegations"); close(); } },
      ...(isManagedMode ? [] : [{ section: "commands" as const, label: t.connectTitle, sub: "", run: () => { setConnectModelOpen(true); close(); } }]),
      { section: "commands", label: t.logOut, sub: "", run: () => { void logout(); close(); } },
    ];
    for (const b of builtins) push(b);
    for (const soul of souls) push({ section: "commands", label: `${t.editBot}: ${soul.name}`, sub: "", run: () => { setAssistantForm(soul.id); close(); } });

    for (const c of contributions?.commands ?? []) {
      push({
        section: "plugins",
        label: c.title,
        sub: c.plugin_name ?? c.plugin_id,
        run: () => {
          if (c.entry && /\.(html|htm)$/i.test(c.entry)) openPanel(panelKey(c));
          else void api.pluginUiInvoke(c.plugin_id, c.entry ?? c.id, {}).then(() => toast("ok", t.saved)).catch(() => undefined);
          close();
        },
      });
    }

    const order = { commands: 0, assistants: 1, chats: 2, settings: 3, plugins: 4 } as const;
    return out
      .sort((a, b) => order[a.section] - order[b.section] || (((b as PaletteEntry & { score?: number }).score ?? 0) - ((a as PaletteEntry & { score?: number }).score ?? 0)))
      .slice(0, 40);
  }, [query, souls, sessionsBySoul, schemaRows, contributions, t, activeSoulId, theme,
    setAssistantForm, setPluginsDirectoryOpen, selectSession, setSettings, setSettingsQuery, setDrawer, startDraftSession,
    setTheme, setConnectModelOpen, isManagedMode, logout, openPanel, setOpen, api, toast]);

  const sectionLabel: Record<PaletteEntry["section"], string> = {
    commands: t.paletteCommands,
    assistants: t.paletteAssistants,
    chats: t.paletteRecentChats,
    settings: t.paletteSettings,
    plugins: t.palettePlugins,
  };

  let flatIndex = -1;

  return (
    <Dialog open={open} onClose={() => { setOpen(false); setQuery(""); }} title={t.quickSearch} top>
      <div className="px-3 pt-1 pb-3">
        <Input
          autoFocus
          value={query}
          onChange={(e) => { setQuery(e.target.value); setActive(0); }}
          onKeyDown={(e) => {
            if (e.key === "ArrowDown") { e.preventDefault(); setActive((a) => Math.min(entries.length - 1, a + 1)); }
            else if (e.key === "ArrowUp") { e.preventDefault(); setActive((a) => Math.max(0, a - 1)); }
            else if (e.key === "Enter" && entries[active]) { e.preventDefault(); entries[active]?.run(); }
          }}
          placeholder={t.palettePlaceholder}
          aria-label={t.quickSearch}
          role="combobox"
          aria-expanded={open}
          aria-activedescendant={entries[active] ? `palette-item-${active}` : undefined}
        />
        <div className="thin-scroll mt-3 max-h-96 space-y-3 overflow-y-auto" role="listbox" aria-label={t.quickSearch}>
          {entries.length === 0 ? (
            <p className="px-2 py-3 text-sm text-mutedfg">{t.noResults}</p>
          ) : (
            (["commands", "assistants", "chats", "settings", "plugins"] as const).map((section) => {
              const items = entries.filter((e) => e.section === section);
              if (items.length === 0) return null;
              return (
                <div key={section}>
                  <p className="px-2.5 pb-1 text-2xs font-medium text-mutedfg">{sectionLabel[section]}</p>
                  <div className="space-y-0.5">
                    {items.map((r) => {
                      flatIndex += 1;
                      const idx = flatIndex;
                      return (
                        <button
                          key={`${r.section}-${idx}-${r.label}`}
                          id={`palette-item-${idx}`}
                          type="button"
                          role="option"
                          aria-selected={idx === active}
                          className={cn("flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left hover:bg-hover", idx === active && "bg-hover")}
                          onMouseEnter={() => setActive(idx)}
                          onClick={() => r.run()}
                        >
                          <span className="min-w-0 flex-1 truncate text-sm text-fg">{r.label}</span>
                          <span className="shrink-0 truncate text-xs text-mutedfg">{r.sub}</span>
                        </button>
                      );
                    })}
                  </div>
                </div>
              );
            })
          )}
        </div>
      </div>
    </Dialog>
  );
}
