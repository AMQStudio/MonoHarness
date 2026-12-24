/** A page out of sight this long lets its streams go; a quick look at another tab changes nothing. */
const GRACE_MS = 15_000;

const watchers = new Set<(asleep: boolean) => void>();
let asleep = false;
let falling: ReturnType<typeof setTimeout> | undefined;

function turn(to: boolean) {
  if (asleep === to) return;
  asleep = to;
  for (const tell of [...watchers]) tell(to);
}

if (typeof document !== "undefined") {
  document.addEventListener("visibilitychange", () => {
    clearTimeout(falling);
    if (document.hidden) falling = setTimeout(() => turn(true), GRACE_MS);
    else turn(false);
  });
}

/** Whether nobody has looked at this page for a while. A browser gives all its tabs six connections to one address. */
export function pageAsleep(): boolean {
  return asleep;
}

export function onPageSleep(tell: (asleep: boolean) => void): () => void {
  watchers.add(tell);
  return () => { watchers.delete(tell); };
}

/**
 * Waits until this page should listen to the server: when it is looked at, or when it is the one
 * sleeping page that listens for all of them. Gives back what ends that role.
 */
export function turnToListen(signal: AbortSignal): Promise<{ leads: boolean; free: () => void }> {
  const seen = { leads: false, free: () => undefined };
  if (!asleep || signal.aborted) return Promise.resolve(seen);
  return new Promise((resolve) => {
    const waiting = new AbortController();
    const stop = () => {
      off();
      signal.removeEventListener("abort", stop);
      waiting.abort();
      resolve(seen);
    };
    const off = onPageSleep(stop);
    signal.addEventListener("abort", stop);
    // Without locks (a page that is not on https or this computer) there are no notifications to send either.
    void navigator.locks?.request("mono-events", { signal: waiting.signal }, () => new Promise<void>((free) => {
      off();
      signal.removeEventListener("abort", stop);
      resolve({ leads: true, free });
    })).catch(() => undefined);
  });
}
