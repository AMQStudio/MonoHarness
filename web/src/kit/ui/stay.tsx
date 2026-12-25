import { createContext, useContext, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { cn } from "../../lib/utils";

const Held = createContext<{ open: boolean; gone: () => void } | null>(null);

/**
 * Whether something is still on screen: true while `open`, and after that until the movements that
 * its `data-leaving` state started have ended. Opening again turns them round where they are.
 * What leaves is `inert`, so focus and screen readers never wait for it.
 */
export function useStay(open: boolean, ref: RefObject<HTMLElement | null>): {
  shown: boolean;
  leaving: true | undefined;
  open: boolean;
  /** It was there from the start: `data-still` keeps it from coming in. */
  still: true | undefined;
} {
  const held = useContext(Held);
  const wanted = open && (held?.open ?? true);
  const [stays, setStays] = useState(wanted);
  const [still, setStill] = useState(wanted);
  if (!wanted && still) setStill(false);
  if (wanted && !stays) setStays(true);
  const gone = useRef(held?.gone);
  gone.current = held?.gone;
  useLayoutEffect(() => {
    if (wanted || !stays) return;
    let stale = false;
    const done = () => { if (!stale) { setStays(false); gone.current?.(); } };
    const moves = (ref.current?.getAnimations?.() ?? []).filter((a) => a instanceof CSSTransition || a.id === "settle");
    if (moves.length === 0) done();
    else void Promise.allSettled(moves.map((a) => a.finished)).then(done);
    return () => { stale = true; };
  }, [wanted, stays, ref]);
  return { shown: wanted || stays, leaving: wanted ? undefined : true, open: wanted, still: still || undefined };
}

/** Keeps its last child, a `Dialog` or a `Toast`, on the page until that has left. */
export function Stay({ children, onGone }: { children: ReactNode; onGone?: () => void }) {
  const open = Boolean(children);
  const last = useRef(children);
  const [away, setAway] = useState(!open);
  if (open) last.current = children;
  if (open && away) setAway(false);
  if (!open && away) return null;
  return <Held.Provider value={{ open, gone: () => { setAway(true); onGone?.(); } }}>{last.current}</Held.Provider>;
}

/** What is inside something that stays decides for itself when it leaves. */
export function Inside({ children }: { children: ReactNode }) {
  return <Held.Provider value={null}>{children}</Held.Provider>;
}

/** Grows to the height of its child and shrinks when that is gone; what is below moves along. */
export function Reveal({ children, className }: { children: ReactNode; className?: string }) {
  const ref = useRef<HTMLDivElement | null>(null);
  const open = Boolean(children);
  const last = useRef(children);
  if (open) last.current = children;
  const { shown, leaving, still } = useStay(open, ref);
  if (!shown) return null;
  return (
    <div ref={ref} inert={leaving} data-leaving={leaving} data-still={still} className={cn("mono-reveal", className)}>
      <div className="min-h-0 min-w-0 overflow-clip [overflow-clip-margin:4px]">{last.current}</div>
    </div>
  );
}

/**
 * A list whose items come and leave with movement: downwards, or `across` in a row that wraps. One
 * that leaves keeps its place until it has.
 */
export function Each<T>({ of, id, across, children }: { of: T[]; id: (item: T) => string; across?: boolean; children: (item: T) => ReactNode }) {
  const [kept, setKept] = useState(of);
  const [first] = useState(() => new Set(of.map(id)));
  const now = new Map(of.map((item) => [id(item), item]));
  // The order is that of the list; what is leaving stays behind the one it stood behind.
  const all = [...of];
  kept.forEach((item, i) => {
    if (now.has(id(item))) return;
    const before = i === 0 ? -1 : all.findIndex((x) => id(x) === id(kept[i - 1]));
    all.splice(before + 1, 0, item);
  });
  if (all.length !== kept.length || all.some((item, i) => item !== kept[i])) setKept(all);
  return all.map((item) => (
    <Stay key={id(item)} onGone={() => setKept((was) => was.filter((x) => id(x) !== id(item)))}>
      {now.has(id(item)) ? <Item still={first.has(id(item))} across={across}>{children(item)}</Item> : null}
    </Stay>
  ));
}

function Item({ still, across, children }: { still: boolean; across?: boolean; children: ReactNode }) {
  const ref = useRef<HTMLDivElement | null>(null);
  const { shown, leaving } = useStay(true, ref);
  if (!shown) return null;
  return (
    <div ref={ref} inert={leaving} data-leaving={leaving} data-still={still || undefined} className={across ? "mono-reveal-x" : "mono-reveal"}>
      <div className="min-h-0 min-w-0 overflow-clip">{children}</div>
    </div>
  );
}
