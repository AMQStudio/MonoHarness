import { User } from "lucide-react";
import { useEffect, useMemo, useState, type ReactNode } from "react";
import { DICTS } from "../i18n";
import { SETTINGS_SECTIONS, useStore } from "../store";
import { sectionLabel as settingsLabel } from "./settings/Settings";
import type { FoundMessage, SettingDescriptor } from "../api/types";
import { fuzzyScore } from "./settings/SchemaForm";
import { BotAvatar } from "./BotAvatar";
import { ChatFace } from "./ChatRow";
import { Dialog } from "./ui/dialog";
import { useMonoApi } from "./MonoClientProvider";
import { panelKey } from "./SidePanel";
import { Input } from "./ui/field";
import { chatName, sortChats } from "../lib/chats";
import { cn, modShiftHintCombo } from "../lib/utils";

interface PaletteEntry {
  section: "chats" | "assistants" | "messages" | "settings" | "commands" | "plugins";
  icon?: ReactNode;
  label: string;
  sub: string;
  run: () => void;
}

const ORDER = ["assistants", "chats", "messages", "commands", "settings", "plugins"] as const;

/** Opens the conversation of a message and shows the message. */
async function showMessage(place: string, id: string) {
  await useStore.getState().selectSession(place);
  requestAnimationFrame(() => {
    const at = document.querySelector<HTMLElement>(`[data-message-id="${CSS.escape(id)}"]`);
    at?.scrollIntoView({ block: "center" });
    at?.focus({ preventScroll: true });
  });
}

/** Finds assistants, conversations, what was said in them, settings and commands. */
export function QuickSearch() {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const api = useMonoApi();
  const open = useStore((s) => s.quickSearchOpen);
  const setOpen = useStore((s) => s.setQuickSearchOpen);
  const souls = useStore((s) => s.souls);
  const conversations = useStore((s) => s.conversations);
  const selectSession = useStore((s) => s.selectSession);
  const setAssistantForm = useStore((s) => s.setAssistantForm);
  const setSettings = useStore((s) => s.setSettings);
  const setChannelForm = useStore((s) => s.setChannelForm);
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
  const [found, setFound] = useState<FoundMessage[]>([]);

  useEffect(() => {
    if (!open) return;
    setActive(0);
    let alive = true;
    void api.getConfigSchema().then((s) => { if (alive) setSchemaRows(s.settings); }).catch(() => undefined);
    return () => { alive = false; };
  }, [open, api]);

  useEffect(() => {
    if (!open || query.trim().length < 2) { setFound([]); return; }
    let alive = true;
    const wait = setTimeout(() => { void api.searchMessages(query.trim()).then((list) => { if (alive) setFound(list); }).catch(() => undefined); }, 200);
    return () => { alive = false; clearTimeout(wait); };
  }, [open, query, api]);

  const entries = useMemo<PaletteEntry[]>(() => {
    const close = () => { setOpen(false); setQuery(""); };
    const out: PaletteEntry[] = [];
    const push = (e: PaletteEntry) => {
      const score = fuzzyScore(query, `${e.label} ${e.sub}`);
      if (query.trim() && score == null) return;
      out.push({ ...e, label: e.label });
      (out[out.length - 1] as PaletteEntry & { score?: number }).score = score ?? 0;
    };

    for (const chat of sortChats(conversations, [])) {
      push({ section: chat.kind === "contact" ? "assistants" : "chats", label: chatName(chat, souls, t), sub: chat.last_message?.text ?? "", icon: <ChatFace chat={chat} souls={souls} size={24} />, run: () => { void selectSession(chat.place); close(); } });
    }

    // The server has already found these.
    for (const m of query.trim().length > 1 ? found : []) {
      const chat = conversations.find((c) => c.place === m.place);
      const by = souls.find((x) => x.id === m.soul_id);
      if (chat) out.push({ section: "messages", label: m.text, sub: chatName(chat, souls, t), icon: by ? <BotAvatar soul={by} size={24} /> : <User aria-hidden="true" className="mx-1 size-4 shrink-0 text-mutedfg" />, run: () => { void showMessage(m.place, m.message_id); close(); } });
    }

    const settingsSections = SETTINGS_SECTIONS.filter((id) => id !== "advanced" || !isManagedMode);
    for (const id of settingsSections) push({ section: "settings", label: settingsLabel(id, t), sub: t.settings, run: () => { setSettings(true, id); close(); } });
    // Exact keys are found by looking for them, and open under Advanced.
    if (query.trim() && !isManagedMode) {
      for (const d of schemaRows) push({ section: "settings", label: d.label, sub: d.key, run: () => { setSettings(true, "advanced", d.key); close(); } });
    }

    const cycleTheme = () => setTheme(theme === "light" ? "dark" : theme === "dark" ? "system" : "light");
    const builtins: PaletteEntry[] = [
      { section: "commands", label: t.settings, sub: modShiftHintCombo(), run: () => { setSettings(true); close(); } },
      { section: "commands", label: t.newBot, sub: "", run: () => { setAssistantForm("new"); close(); } },
      { section: "commands", label: t.newChannel, sub: "", run: () => { setChannelForm(true); close(); } },
      { section: "commands", label: isManagedMode ? t.connectors : t.plugins, sub: "", run: () => { setSettings(true, "plugins"); close(); } },
      { section: "commands", label: t.theme, sub: "", run: () => { cycleTheme(); close(); } },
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

    const order = Object.fromEntries(ORDER.map((id, i) => [id, i])) as Record<PaletteEntry["section"], number>;
    return out
      .sort((a, b) => order[a.section] - order[b.section] || (((b as PaletteEntry & { score?: number }).score ?? 0) - ((a as PaletteEntry & { score?: number }).score ?? 0)))
      .slice(0, 40);
  }, [query, souls, conversations, schemaRows, found, contributions, t, theme,
    setAssistantForm, selectSession, setSettings, setChannelForm,
    setTheme, setConnectModelOpen, isManagedMode, logout, openPanel, setOpen, api, toast]);

  const sectionLabel: Record<PaletteEntry["section"], string> = {
    commands: t.paletteCommands,
    assistants: t.paletteAssistants,
    chats: t.paletteRecentChats,
    messages: t.paletteMessages,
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
            ORDER.map((section) => {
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
                          className={cn("flex w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-left hover:bg-hover", idx === active && "bg-hover")}
                          onMouseEnter={() => setActive(idx)}
                          onClick={() => r.run()}
                        >
                          {r.icon}
                          <span className="min-w-0 flex-1 truncate text-sm text-fg">{r.label}</span>
                          <span className="max-w-2/5 shrink-0 truncate text-xs text-mutedfg">{r.sub}</span>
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
