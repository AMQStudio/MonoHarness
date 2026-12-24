const FENCE = /^\s*```/;
const START = /^[#>\s]+|^[-*+] /g;
const MARKS = /[*`~](?=\S)|(?<=\S)[*`~]/g;
const LINK = /\[([^\][]*)\]\([^()]*\)/g;

/** The words of a message in one line, without Markdown marks. Code and diagrams are left out, unless there is nothing else. */
export function plainWords(markdown: string): string {
  const words: string[] = [];
  const code: string[] = [];
  let fenced = false;
  for (const line of markdown.split("\n")) {
    if (FENCE.test(line)) fenced = !fenced;
    else if (fenced) code.push(line);
    else words.push(line.replace(START, "").replace(MARKS, "").replace(LINK, "$1"));
  }
  const one = (lines: string[]) => lines.join(" ").replace(/\s+/g, " ").trim();
  return one(words) || one(code);
}

/** A value as lines a person can read: every name and value is there, without the brackets of JSON. */
export function asLines(value: unknown, indent = ""): string {
  // Text that would read as something else keeps its quotes.
  const one = (v: unknown) => (typeof v === "string" && v !== "" && v === v.trim() && !/[\n,:"[\]{}]/.test(v) && !/^(?:true|false|null|-?\d[\d.eE+-]*)$/.test(v) ? v : JSON.stringify(v));
  const plain = (v: unknown) => v === null || typeof v !== "object" || Object.keys(v).length === 0;
  if (plain(value)) return indent + one(value);
  const rows: [string, unknown][] = Array.isArray(value) ? value.map((v) => ["-", v]) : Object.entries(value as object).map(([k, v]) => [`${one(k)}:`, v]);
  return rows.map(([name, v]) => {
    if (plain(v)) return `${indent}${name} ${one(v)}`;
    if (Array.isArray(v) && v.every(plain)) return `${indent}${name} ${v.map(one).join(", ")}`;
    return `${indent}${name}\n${asLines(v, `${indent}  `)}`;
  }).join("\n");
}
