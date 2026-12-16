// The letters and digits of a text as the key a quote is found by (quotejump.ts) and a mark on a
// piece of a text of the feed is placed by (Markdown.tsx, reactions.ts): Markdown marks, line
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
 *  else null. The rule of the marks in one text; `placeInTexts` keeps it over the texts of an
 *  event, for the marks and the jump alike. */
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

/** Where a reaction's piece is among the texts of one holder, which are one run of letters and
 *  digits (`keys`, in the order they are drawn): of the places `key` stands in wholly inside one
 *  text, the one at `at` of the run if it is there, else the nearest to `at` (the earlier of two
 *  as near); the text it is in, `at` counted from that text's start, and where it starts in the
 *  run. With none, the text where `at` falls, when `len` letters and digits fit there from it (a
 *  piece with a formula, whose quote is longer than its text); else null. One rule for the marks
 *  drawn on the texts and the jump to the piece. */
export function placeInTexts(keys: readonly string[], at: number, len: number, key: string): { text: number; at: number; from: number; len: number } | null {
  if (!key || len <= 0) return null;
  let start = 0;
  let best: { text: number; at: number; from: number; len: number } | null = null;
  keys.forEach((k, text) => {
    for (let i = k.indexOf(key); i >= 0; i = k.indexOf(key, i + 1)) {
      if (!best || Math.abs(start + i - at) < Math.abs(best.from - at)) best = { text, at: i, from: start + i, len: key.length };
    }
    start += k.length;
  });
  if (best) return best;
  start = 0;
  for (const [text, k] of keys.entries()) {
    if (at >= start && at < start + k.length) return at - start + len <= k.length ? { text, at: at - start, from: at, len } : null;
    start += k.length;
  }
  return null;
}
