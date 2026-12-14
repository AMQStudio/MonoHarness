import { useMemo, useState } from "react";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import { Modal } from "./Modal";
import { Input } from "./ui/input";

export function QuickSearch() {
  const t = DICTS[useStore((s) => s.resolvedLocale)];
  const open = useStore((s) => s.quickSearchOpen);
  const setOpen = useStore((s) => s.setQuickSearchOpen);
  const souls = useStore((s) => s.souls);
  const sessionsBySoul = useStore((s) => s.sessionsBySoul);
  const selectSession = useStore((s) => s.selectSession);
  const selectSoul = useStore((s) => s.selectSoul);
  const [query, setQuery] = useState("");

  const results = useMemo(() => {
    const q = query.trim().toLowerCase();
    const out: { kind: "soul" | "session"; label: string; sub: string; soulId: string; place?: string }[] = [];
    for (const soul of souls) {
      const sessions = sessionsBySoul[soul.id] ?? [];
      if (!q || soul.name.toLowerCase().includes(q)) {
        out.push({ kind: "soul", label: soul.name, sub: t.settings ? "Soul" : "Soul", soulId: soul.id });
      }
      for (const s of sessions) {
        if (!q || s.title.toLowerCase().includes(q) || soul.name.toLowerCase().includes(q)) {
          out.push({ kind: "session", label: s.title, sub: soul.name, soulId: soul.id, place: s.place });
        }
      }
    }
    return out.slice(0, 30);
  }, [query, souls, sessionsBySoul, t]);

  return (
    <Modal open={open} onClose={() => { setOpen(false); setQuery(""); }} title={t.quickSearch}>
      <div className="p-4">
        <Input
          autoFocus
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={t.search}
          aria-label={t.quickSearch}
        />
        <div className="thin-scroll mt-3 max-h-80 space-y-1 overflow-y-auto">
          {results.length === 0 ? (
            <p className="px-2 py-3 text-sm text-mutedfg">{t.noResults}</p>
          ) : (
            results.map((r, i) => (
              <button
                key={`${r.kind}-${r.soulId}-${r.place ?? i}`}
                type="button"
                className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left hover:bg-surface2"
                onClick={() => {
                  if (r.place) void selectSession(r.place, r.soulId);
                  else void selectSoul(r.soulId);
                  setOpen(false);
                  setQuery("");
                }}
              >
                <span className="min-w-0 flex-1 truncate text-sm text-fg">{r.label}</span>
                <span className="shrink-0 text-xs text-mutedfg">{r.sub}</span>
              </button>
            ))
          )}
        </div>
      </div>
    </Modal>
  );
}
