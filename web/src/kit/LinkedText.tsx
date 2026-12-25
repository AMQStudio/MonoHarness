import { Fragment, useMemo } from "react";
import { textPieces } from "../lib/links";

/** What a person wrote, as it is, with web addresses that open in a new tab and the people it names. `myName` is who answers from the account of a connected app. */
export function LinkedText({ text, mentions, myName }: { text: string; mentions?: readonly { name: string; me?: boolean }[]; myName?: string }) {
  const pieces = useMemo(() => textPieces(text, mentions), [text, mentions]);
  return pieces.map((piece, i) => {
    if (piece.mention) return <b key={i} data-testid="mention" className="rounded-md bg-current/12 px-1 font-semibold">{piece.mention.me && myName ? `@${myName}` : piece.text}</b>;
    if (piece.href) return <a key={i} href={piece.href} target="_blank" rel="noopener noreferrer" className="break-all underline underline-offset-2">{piece.text}</a>;
    return <Fragment key={i}>{piece.text}</Fragment>;
  });
}
