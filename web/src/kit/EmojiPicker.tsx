import { useMemo, useState } from "react";
import { EMOJI } from "../lib/emoji";
import { useStore } from "../store";
import { Input } from "./ui/field";
import { useT } from "./useT";

export function EmojiPicker({ onPick }: { onPick: (emoji: string, done: boolean) => void }) {
  const t = useT();
  const locale = useStore((s) => s.resolvedLocale);
  const [query, setQuery] = useState("");
  const found = useMemo(() => {
    const wanted = query.trim().toLowerCase();
    return EMOJI.map((group) => ({ title: group.title[locale], list: group.list.filter(([, words]) => words.includes(wanted)) })).filter((g) => g.list.length > 0);
  }, [query, locale]);
  return (
    <div className="w-72">
      <Input autoFocus value={query} placeholder={t.emojiSearch} aria-label={t.emojiSearch} onChange={(e) => setQuery(e.target.value)} onKeyDown={(e) => {
        const first = found[0]?.list[0];
        if (e.key === "Enter" && first) { e.preventDefault(); onPick(first[0], true); }
      }} />
      <div className="thin-scroll mt-2 max-h-60 overflow-y-auto">
        {found.map((group) => (
          <section key={group.title} aria-label={group.title}>
            <h3 className="px-1 pt-1.5 pb-1 text-xs text-mutedfg">{group.title}</h3>
            <div className="grid grid-cols-8">
              {group.list.map(([emoji, words]) => <button key={emoji} type="button" aria-label={words.split(" ")[0]} title={words.split(" ")[0]} onClick={() => onPick(emoji, false)} className="grid h-9 place-items-center rounded-md text-xl transition-[background-color,scale] hover:bg-hover active:scale-90">{emoji}</button>)}
            </div>
          </section>
        ))}
        {found.length === 0 ? <p className="px-1 py-2 text-sm text-mutedfg">{t.searchEmpty}</p> : null}
      </div>
    </div>
  );
}
