// The letters and digits of a text as the key a quote is found by (quotejump.ts) and a mark on a
// piece of an agent's text is placed by (Markdown.tsx, reactions.ts): Markdown marks, line
// breaks, table tabs and list layout do not matter.

/** The letters and digits of `text`, lowercased and NFKC-normalized, each with where in `text` it
 *  stands, so Markdown marks, line breaks, table tabs and list layout do not matter. Per code
 *  point, so a position maps back to the text. */
export function* keyChars(text: string): Generator<{ ch: string; at: number; len: number }> {
  let at = 0;
  for (const c of text) {
    for (const ch of c.normalize('NFKC').toLowerCase()) if (/[\p{L}\p{N}]/u.test(ch)) yield { ch, at, len: c.length };
    at += c.length;
  }
}

/** `text` as the key a quote is compared by. */
export function quoteKey(text: string): string {
  let key = '';
  for (const { ch } of keyChars(text)) key += ch;
  return key;
}

/** How many characters of the key `text` has. */
export function keyCount(text: string): number {
  let n = 0;
  for (const _ of keyChars(text)) n++;
  return n;
}

/** Where a reaction's piece stands in `text`, the letters and digits of a message (the key the DOM
 *  walk and the render both count): `[at, at + len)` when the text there is the quote's `key`;
 *  else the occurrence of `key` nearest to `at`; else `[at, at + len)` still, when it fits (a piece
 *  that holds a formula, whose text the walk does not count, is longer in `key` than in `text`);
 *  else null. One rule for the marks on a message and the jump to a piece. */
export function placePiece(text: string, at: number, len: number, key: string): [number, number] | null {
  if (!key || len <= 0) return null;
  if (text.slice(at, at + len) === key) return [at, at + len];
  const after = text.indexOf(key, at);
  const before = text.lastIndexOf(key, at);
  if (after >= 0 || before >= 0) {
    const s = after < 0 ? before : before < 0 ? after : at - before <= after - at ? before : after;
    return [s, s + key.length];
  }
  return at + len <= text.length ? [at, at + len] : null;
}
