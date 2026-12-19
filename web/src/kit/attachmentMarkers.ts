/** Linear-time scan for `[attachment:<handle>]` markers (no regex, no backtracking). */
export function extractAttachmentMarkers(text: string): { text: string; handles: string[] } {
  const OPEN = "[attachment:";
  const handles: string[] = [];
  let out = "";
  let i = 0;
  while (i < text.length) {
    const start = text.indexOf(OPEN, i);
    if (start < 0) break;
    const end = text.indexOf("]", start + OPEN.length);
    if (end < 0) break;
    const handle = text.slice(start + OPEN.length, end).trim();
    out += text.slice(i, start);
    if (handle && !handles.includes(handle)) handles.push(handle);
    i = end + 1;
  }
  out += text.slice(i);
  return { text: handles.length > 0 ? out.split("\n").map((line) => line.trimEnd()).join("\n").trim() : text, handles };
}
