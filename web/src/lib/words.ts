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
