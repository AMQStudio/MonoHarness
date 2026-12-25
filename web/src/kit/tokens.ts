/** Neutral roles per theme; the values of src/index.css, for places CSS variables cannot reach (plugin frames). */
export const THEME = {
  light: {
    canvas: "#ffffff", sidebar: "#efeeea", surface: "#ffffff", surface2: "#f1f0ec", hover: "#e6e5df",
    fg: "#161616", fg2: "#3b3b39", mutedfg: "#64635f", border: "#e6e5df", borderstrong: "#b9b8b0", control: "#85837b",
    accent: "#232322", accentfg: "#ffffff", ok: "#14703a", warn: "#7d5300", err: "#b8341d", diffadd: "#e0f1e5", diffremove: "#fae5e0",
  },
  dark: {
    canvas: "#1c1c1f", sidebar: "#000000", surface: "#29292d", surface2: "#29292d", hover: "#36363b",
    fg: "#f7f6f3", fg2: "#d8d7d4", mutedfg: "#a6a5ac", border: "#333338", borderstrong: "#55555c", control: "#85858d",
    accent: "#f0efeb", accentfg: "#161616", ok: "#4cc97d", warn: "#ffb020", err: "#ff8b7a", diffadd: "#17301f", diffremove: "#3b201c",
  },
} as const;
