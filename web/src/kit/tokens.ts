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

/**
 * Golden-ratio (φ = 1.618) layout proportions — applied loosely per NN/g
 * guidance ("focus on creating a basic grid based on the ratio"):
 * - Macro spacing follows the Fibonacci/φ scale 4 · 8 · 13 · 21 · 34 · 55
 *   (section gaps, page insets); micro spacing stays on a 4pt grid.
 * - Content column : sidebar ≈ φ² : 1  (768 : 288 ≈ 2.67 ≈ φ² = 2.618).
 * - Type step: heading ≈ body × φ (15px → ~24px); reading line-height φ (1.618).
 * - Artifact pane default width = content column / φ (768 / 1.618 ≈ 475).
 */
export const GOLDEN = {
  phi: 1.618,
  spacing: [4, 8, 13, 21, 34, 55],
  contentColumnPx: 768,
  sidebarWidthPx: 288,
  sidebarCollapsedPx: 64,
  artifactPanePx: 475,
  readingLineHeight: 1.618,
} as const;
