/** Official Mono brand tokens (assets/Mono_Brand_Kit) — values mirror src/index.css. */
export const BRAND = {
  paper: "#FAF9F6",
  ivory: "#E7E5DD",
  silver: "#BBB8B0",
  graphite: "#41413E",
  carbon: "#111111",
  darkSurface: "#1A1A19",
  darkSurface2: "#222220",
  ok: "#2F6B4F",
  warn: "#8A6D1D",
  err: "#9B3A32",
} as const;

export const BRAND_ASSETS = {
  lockupGradientLight: "/brand/harness-lockup-gradient-on-light.svg",
  lockupGradientDark: "/brand/harness-lockup-gradient-on-dark.svg",
  lockupFlatLight: "/brand/harness-lockup-flat-on-light.svg",
  lockupFlatDark: "/brand/harness-lockup-flat-on-dark.svg",
  symbolGradientLight: "/brand/mono-symbol-gradient-on-light.svg",
  symbolGradientDark: "/brand/mono-symbol-gradient-on-dark.svg",
  symbolFlatLight: "/brand/mono-symbol-flat-on-light.svg",
  symbolFlatDark: "/brand/mono-symbol-flat-on-dark.svg",
  fontVariable: "/fonts/Figtree-Variable.ttf",
  fontVariableItalic: "/fonts/Figtree-Italic-Variable.ttf",
} as const;

/** Brand rules: flat symbol below 32px; lockup minimum width 96px. */
export const BRAND_RULES = {
  flatSymbolBelowPx: 32,
  lockupMinWidthPx: 96,
} as const;
