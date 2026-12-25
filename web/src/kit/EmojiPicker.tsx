import { Car, Dog, Flag, Hash, Lightbulb, PersonStanding, Smile, Trophy, Utensils, type LucideIcon } from "lucide-react";
import { useMemo, useRef, useState } from "react";
import { countEmoji, emojiGroupTitle, findEmoji, oftenUsed, useEmoji, type EmojiGroupId } from "../lib/emoji";
import { useStore } from "../store";
import { IconButton } from "./ui/button";
import { Input } from "./ui/field";
import { useT } from "./useT";

const ICONS: Record<EmojiGroupId, LucideIcon> = { faces: Smile, people: PersonStanding, nature: Dog, food: Utensils, travel: Car, activities: Trophy, objects: Lightbulb, symbols: Hash, flags: Flag };

export function EmojiPicker({ onPick }: { onPick: (emoji: string, done: boolean) => void }) {
  const t = useT();
  const locale = useStore((s) => s.resolvedLocale);
  const groups = useEmoji(locale);
  const [query, setQuery] = useState("");
  const [often] = useState(oftenUsed);
  const page = useRef<HTMLDivElement>(null);
  const shown = useMemo(() => {
    if (!groups) return [];
    if (query.trim()) return [{ id: "found", title: "", list: findEmoji(groups, query).slice(0, 160) }];
    const byEmoji = new Map(groups.flatMap((g) => g.list).map((e) => [e.emoji, e]));
    const own = often.flatMap((emoji) => byEmoji.get(emoji) ?? []);
    return [{ id: "often", title: t.emojiOften, list: own }, ...groups.map((g) => ({ id: g.id, title: emojiGroupTitle(g.id, t), list: g.list }))];
  }, [groups, query, often, t]);
  const pick = (emoji: string, done: boolean) => { countEmoji(emoji); onPick(emoji, done); };
  const goTo = (id: string) => {
    const section = page.current?.querySelector<HTMLElement>(`[data-group="${id}"]`);
    if (section && page.current) page.current.scrollTop = section.offsetTop - page.current.offsetTop;
  };
  return (
    <div className="w-72">
      <Input autoFocus value={query} placeholder={t.emojiSearch} aria-label={t.emojiSearch} onChange={(e) => setQuery(e.target.value)} onKeyDown={(e) => {
        const first = shown[0]?.list[0];
        if (e.key === "Enter" && first) { e.preventDefault(); pick(first.emoji, true); }
      }} />
      <div ref={page} className="thin-scroll mt-2 h-64 overflow-y-auto">
        {shown.map((group) => (
          <section key={group.id} data-group={group.id} aria-label={group.title || t.emojiSearch} style={{ contentVisibility: "auto", containIntrinsicSize: `auto ${Math.ceil(group.list.length / 8) * 36 + 26}px` }}>
            {group.title ? <h3 className="px-1 pt-1.5 pb-1 text-xs text-mutedfg">{group.title}</h3> : null}
            <div className="grid grid-cols-8">
              {group.list.map(({ emoji, name }) => <button key={emoji} type="button" aria-label={name} title={name} onClick={() => pick(emoji, false)} className="grid h-9 place-items-center rounded-md text-xl transition-[background-color,scale] hover:bg-hover active:scale-90">{emoji}</button>)}
            </div>
          </section>
        ))}
        {!groups ? <p className="px-1 py-2 text-sm text-mutedfg">{t.loading}</p> : shown.every((g) => g.list.length === 0) ? <p className="px-1 py-2 text-sm text-mutedfg">{t.searchEmpty}</p> : null}
      </div>
      {groups && !query.trim() ? (
        <div className="mt-1.5 flex justify-between border-t border-border pt-1.5">
          {groups.map(({ id }) => { const Icon = ICONS[id]; return <IconButton key={id} size="icon-sm" label={emojiGroupTitle(id, t)} onClick={() => goTo(id)}><Icon aria-hidden="true" /></IconButton>; })}
        </div>
      ) : null}
    </div>
  );
}
