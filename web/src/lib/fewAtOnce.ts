/** Runs at most `most` jobs together; the others wait for their turn, the newest first: that is what the person looks at now. */
export function fewAtOnce(most: number) {
  const waiting: (() => void)[] = [];
  let running = 0;
  const next = () => {
    running -= 1;
    waiting.pop()?.();
  };
  return async <T>(job: () => Promise<T>): Promise<T> => {
    if (running >= most) await new Promise<void>((go) => { waiting.push(go); });
    running += 1;
    try {
      return await job();
    } finally {
      next();
    }
  };
}
