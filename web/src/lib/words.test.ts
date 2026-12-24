import { describe, expect, it } from "vitest";
import { asLines, plainWords } from "./words";

describe("the words of a message", () => {
  it("have no marks, and no code when there is something else", () => {
    expect(plainWords("## Done\n- `a.txt` holds **two** words, see [docs](https://x.test)\n```mermaid\nA --> B\n```")).toBe("Done a.txt holds two words, see docs");
    expect(plainWords("```sh\nls -la\n```")).toBe("ls -la");
    expect(plainWords("5 * 3 [not a link]")).toBe("5 * 3 [not a link]");
  });
});

describe("the lines of a request", () => {
  it("show every name and value without brackets", () => {
    expect(asLines({ action: "set", patch: { providers: ["brave", "searxng"], port: 8080 }, rows: [{ a: 1 }] }))
      .toBe("action: set\npatch:\n  providers: brave, searxng\n  port: 8080\nrows:\n  -\n    a: 1");
  });

  it("quote text that would read as something else", () => {
    expect(asLines({ a: "true", b: "12", c: "x\ny: z", d: "", e: [], f: null, g: true })).toBe('a: "true"\nb: "12"\nc: "x\\ny: z"\nd: ""\ne: []\nf: null\ng: true');
  });
});
