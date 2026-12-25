/** A piece of a message: words, an address that can be opened, or somebody who is named. */
export interface TextPiece {
  text: string;
  href?: string;
  mention?: { name: string; me?: boolean };
}

const AFTER_AN_ADDRESS = ".,;:!?'\"”’*_~>]}";

/** Where the address in `word` ends: punctuation of the sentence is no part of it, nor is a bracket that was opened before it. */
function addressEnd(word: string): number {
  let end = word.length;
  while (end > 0) {
    const last = word[end - 1];
    const loose = last === ")" && !word.slice(0, end).includes("(");
    if (!loose && !AFTER_AN_ADDRESS.includes(last)) break;
    end -= 1;
  }
  return end;
}

function hrefOf(address: string): string | undefined {
  const href = /^www\./i.test(address) ? `https://${address}` : address;
  try {
    const { protocol, hostname } = new URL(href);
    return (protocol === "https:" || protocol === "http:") && hostname ? href : undefined;
  } catch {
    return undefined;
  }
}

/** Splits what somebody wrote into words, web addresses and the people it names. */
export function textPieces(text: string, mentions: readonly { name: string; me?: boolean }[] = []): TextPiece[] {
  const [mention, ...others] = mentions;
  if (!mention) return addresses(text);
  return text.split(`@${mention.name}`).flatMap((part, i) => [
    ...(i > 0 ? [{ text: `@${mention.name}`, mention }] : []),
    ...textPieces(part, others),
  ]);
}

function addresses(text: string): TextPiece[] {
  const pieces: TextPiece[] = [];
  const add = (words: string) => {
    const last = pieces.at(-1);
    if (last && !last.href) last.text += words;
    else if (words) pieces.push({ text: words });
  };
  for (const word of text.split(/(\s+)/)) {
    const start = word.search(/https?:\/\/|www\./i);
    const end = start < 0 ? 0 : start + addressEnd(word.slice(start));
    const address = word.slice(Math.max(start, 0), end);
    const href = address ? hrefOf(address) : undefined;
    if (!href) {
      add(word);
      continue;
    }
    add(word.slice(0, start));
    pieces.push({ text: address, href });
    add(word.slice(end));
  }
  return pieces;
}
