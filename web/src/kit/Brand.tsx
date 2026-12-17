import { useEffect, useState } from "react";

/** Brand rules: never retype the wordmark; use official SVGs. Flat below 32px, lockup min-width 96px. */
export function useIsDark(): boolean {
  const [dark, setDark] = useState<boolean>(
    typeof document !== "undefined" ? document.documentElement.classList.contains("dark") : false,
  );
  useEffect(() => {
    const el = document.documentElement;
    const update = () => setDark(el.classList.contains("dark"));
    update();
    const obs = new MutationObserver(update);
    obs.observe(el, { attributes: true, attributeFilter: ["class"] });
    return () => obs.disconnect();
  }, []);
  return dark;
}

export function BrandLockup({
  width = 120,
  className,
  variant = "harness",
}: {
  width?: number;
  className?: string;
  /** "harness" (default, MonoHarness wordmark) or "mono" (consumer wordmark, CSS dark-variant lockup). */
  variant?: "harness" | "mono";
}) {
  const dark = useIsDark();
  const w = Math.max(96, width);
  if (variant === "mono") {
    return (
      <span role="img" aria-label="Mono" className={`inline-block ${className ?? ""}`} style={{ width: w }}>
        <img src="/brand/mono-lockup-gradient-on-light.svg" alt="" width={w} className="block h-auto dark:hidden" draggable={false} />
        <img src="/brand/mono-lockup-gradient-on-dark.svg" alt="" width={w} className="hidden h-auto dark:block" draggable={false} />
      </span>
    );
  }
  return (
    <img
      src={dark ? "/brand/harness-lockup-gradient-on-dark.svg" : "/brand/harness-lockup-gradient-on-light.svg"}
      alt="MonoHarness"
      width={w}
      className={className}
      style={{ width: w, height: "auto" }}
      draggable={false}
    />
  );
}

export function BrandSymbol({ size = 40, className }: { size?: number; className?: string }) {
  const dark = useIsDark();
  const flat = size < 32;
  const src = flat
    ? dark ? "/brand/mono-symbol-flat-on-dark.svg" : "/brand/mono-symbol-flat-on-light.svg"
    : dark ? "/brand/mono-symbol-gradient-on-dark.svg" : "/brand/mono-symbol-gradient-on-light.svg";
  return (
    <img
      src={src}
      alt=""
      aria-hidden="true"
      width={size}
      height={size}
      className={className}
      style={{ width: size, height: size }}
      draggable={false}
    />
  );
}

export function BrandSymbolForTheme({ size = 40, dark, className }: { size?: number; dark: boolean; className?: string }) {
  const flat = size < 32;
  const src = flat
    ? dark ? "/brand/mono-symbol-flat-on-dark.svg" : "/brand/mono-symbol-flat-on-light.svg"
    : dark ? "/brand/mono-symbol-gradient-on-dark.svg" : "/brand/mono-symbol-gradient-on-light.svg";
  return <img src={src} alt="" aria-hidden="true" width={size} height={size} className={className} style={{ width: size, height: size }} draggable={false} />;
}
