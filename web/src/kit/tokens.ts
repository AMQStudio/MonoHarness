/** Neutral roles per theme; the values of src/index.css, for places CSS variables cannot reach (plugin frames). */
export const THEME = {
  light: {
    canvas: "#faf9f6", sidebar: "#f1efe9", surface: "#ffffff", surface2: "#f1efe9", hover: "#e9e6de",
    fg: "#111111", fg2: "#41413e", mutedfg: "#67655e", border: "#e1ded5", borderstrong: "#bbb8b0", control: "#85827a",
    accent: "#111111", accentfg: "#faf9f6", ok: "#2f6b4f", warn: "#7a5d10", err: "#9b3a32", diffadd: "#e4eee6", diffremove: "#f5e5e2",
  },
  dark: {
    canvas: "#131312", sidebar: "#191918", surface: "#1f1f1d", surface2: "#1a1a19", hover: "#292926",
    fg: "#faf9f6", fg2: "#d3d0c7", mutedfg: "#a19e95", border: "#2d2d2a", borderstrong: "#4a4a46", control: "#7d7b73",
    accent: "#faf9f6", accentfg: "#111111", ok: "#86bd9f", warn: "#d9b45b", err: "#e5958b", diffadd: "#1d2a22", diffremove: "#33211f",
  },
} as const;
