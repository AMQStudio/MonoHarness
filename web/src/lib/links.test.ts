import { expect, it } from "vitest";
import { textPieces } from "./links";

it("finds web addresses in what somebody wrote", () => {
  expect(textPieces("lihat https://drive.google.com/file/d/1kk_tF0/view?usp=sharing.\nmakasih")).toEqual([
    { text: "lihat " },
    { text: "https://drive.google.com/file/d/1kk_tF0/view?usp=sharing", href: "https://drive.google.com/file/d/1kk_tF0/view?usp=sharing" },
    { text: ".\nmakasih" },
  ]);
  expect(textPieces("(www.contoh.id)")).toEqual([{ text: "(" }, { text: "www.contoh.id", href: "https://www.contoh.id" }, { text: ")" }]);
  expect(textPieces("https://id.wikipedia.org/wiki/Solo_(kota)")[0].href).toBe("https://id.wikipedia.org/wiki/Solo_(kota)");
});

it("finds whom a message names", () => {
  const mentions = [{ name: "Bu Ratih" }, { name: "+62811", me: true }];
  expect(textPieces("@Bu Ratih tolong @+62811", mentions)).toEqual([
    { text: "@Bu Ratih", mention: mentions[0] },
    { text: " tolong " },
    { text: "@+62811", mention: mentions[1] },
  ]);
});

it("opens nothing but web addresses", () => {
  for (const text of ["javascript:alert(1)", "https://", "harga 5.000", ""]) expect(textPieces(text).some((p) => p.href)).toBe(false);
});
