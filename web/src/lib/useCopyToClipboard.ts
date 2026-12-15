import { useCallback, useEffect, useRef, useState } from "react";

/** Clipboard copy helper with timed copied state (no external deps). */
export function useCopyToClipboard(copiedDuration = 2000) {
  const [isCopied, setIsCopied] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(
    () => () => {
      if (timer.current !== undefined) clearTimeout(timer.current);
    },
    [],
  );
  const copy = useCallback(
    (value: string) => {
      if (!value || typeof navigator === "undefined" || !navigator.clipboard) return;
      navigator.clipboard.writeText(value).then(
        () => {
          setIsCopied(true);
          if (timer.current !== undefined) clearTimeout(timer.current);
          timer.current = setTimeout(() => setIsCopied(false), copiedDuration);
        },
        () => {},
      );
    },
    [copiedDuration],
  );
  return { isCopied, copyToClipboard: copy };
}
