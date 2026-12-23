import { describe, expect, it } from "vitest";
import { plainWords } from "./words";

describe("the words of a message", () => {
  it("have no marks, and no code when there is something else", () => {
    expect(plainWords("## Done\n- `a.txt` holds **two** words, see [docs](https://x.test)\n```mermaid\nA --> B\n```")).toBe("Done a.txt holds two words, see docs");
    expect(plainWords("```sh\nls -la\n```")).toBe("ls -la");
    expect(plainWords("5 * 3 [not a link]")).toBe("5 * 3 [not a link]");
  });
});
