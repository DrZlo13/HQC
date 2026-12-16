// A click on a quote in the owner's message takes the chat back to the text it quotes, as in
// Telegram: the source is looked for in the session's events (the feed renders only part of
// them), then in the DOM of its block.

import type { HqcEvent } from '../proto';
import { handoverRequest, type Timeline } from '../timeline';
import { askResult, besideImages, callArgs, foregroundEnd, hqcTool, peerArgs } from './feed';
import { keyChars, placeInTexts, quoteKey } from './keychars';
import { KEY_LEFT_OUT } from './reactions';
import { LEFT_OUT, withoutQuoteLines } from './selection';

export { quoteKey };

/** The `system` lines the feed draws as text, not through Markdown. */
const PLAIN_SYSTEM = new Set(['worker_log', 'goal', 'session_created']);

/** The keys a quote is looked for by: its whole text, and its first paragraph when it has more
 *  than one (a quote taken across several messages is not found whole). */
export interface QuoteKeys {
  full: string;
  first?: string;
  /** A reaction's piece: where it stands among the letters and digits of its event's text (the
   *  walk of `KEY_LEFT_OUT`), by the rule of `placeInTexts`; the first occurrence of `full` would
   *  be the wrong one when the quote is in the text more than once. */
  piece?: { at: number; len: number };
}

/** A click on a quote: what it quotes and the event of the message that quotes (the source is
 *  before it; none for a message not stored yet). */
export interface QuoteClick {
  keys: QuoteKeys;
  before?: number;
}

/** The raw Markdown of a message without what its rendering does not show as text and the quote
 *  does not carry: the targets of links and images, the numbers of an ordered list, the fence
 *  lines (their info string with them). Linear in the length of `text`. */
export function stripMarkdown(text: string): string {
  // A target runs from `](` to the next `)`; with no `)` after it, the rest stays as it is.
  let linked = '';
  let at = 0;
  for (;;) {
    const open = text.indexOf('](', at);
    const close = open < 0 ? -1 : text.indexOf(')', open + 2);
    if (close < 0) break;
    linked += `${text.slice(at, open)}]`;
    at = close + 1;
  }
  linked += text.slice(at);
  // `[ \t]`, not `\s`: with `m`, `\s` crosses line breaks and the scan of each line start grows
  // with the blank lines after it.
  return linked.replace(/^[ \t]*\d+[.)]\s+/gm, '').replace(/^[ \t]*(?:```|~~~).*$/gm, '');
}

/** The text of an event the feed shows (a quoted text may come from any of them), and whether
 *  the feed renders it as Markdown (`markdown`: then its marks are not in the quote). */
export function eventText(e: HqcEvent, t: Pick<Timeline, 'callFor'>): { text: string; markdown: boolean } {
  const md = (text: string) => ({ text, markdown: true });
  const plain = (text: string) => ({ text, markdown: false });
  switch (e.type) {
    case 'agent.message':
    case 'peer.message':
      return md(e.payload.text);
    // The thinking is drawn as text, not through Markdown.
    case 'agent.thinking':
      return plain(e.payload.text);
    case 'user.message':
      return plain(withoutQuoteLines(e.payload.text));
    // The owner's text instead of a request.
    case 'approval.response':
      return plain(withoutQuoteLines(e.payload.message ?? ''));
    case 'side.question':
      return plain(withoutQuoteLines(e.payload.text));
    case 'side.answer':
      return md(e.payload.text ?? '');
    case 'system':
      return PLAIN_SYSTEM.has(e.payload.code) ? plain(e.payload.text) : md(e.payload.text);
    case 'approval.request': {
      // What the card shows: the description, the reason and the values of the call's arguments.
      const { description, reason, args_preview } = e.payload;
      return plain([description, reason, ...stringValues(args_preview)].filter(Boolean).join('\n'));
    }
    // The card of a request handed to the owner reads as that request does.
    case 'approval.handover':
      return eventText(handoverRequest(e), t);
    case 'clarify.request':
      return plain(
        [
          e.payload.message,
          ...e.payload.questions.flatMap((q) => [q.header, q.text, ...(q.options ?? []), ...(q.option_descriptions ?? []), ...(q.option_previews ?? [])]),
        ]
          .filter(Boolean)
          .join('\n'),
      );
    case 'tool.call': {
      const { tool, args_preview } = e.payload;
      if (hqcTool(tool) !== undefined) return md(peerArgs(args_preview).text);
      return plain(stringValues(args_preview).join('\n'));
    }
    case 'tool.result': {
      const call = t.callFor(e.payload.call_id);
      if (call && hqcTool(call.payload.tool) === 'ask') return md(askResult(e).reply);
      // The text the opened call shows, without the `[image]` lines of its thumbnails.
      const shown = besideImages(e.payload.result_preview, e.payload.artifact_ids.length);
      const text = [e.payload.error_text, shown].filter(Boolean).join('\n');
      return call && foregroundEnd(call, e) ? md(text) : plain(text);
    }
    default:
      return plain('');
  }
}

/** The key an event is compared by: its text, without the marks of Markdown when the feed renders
 *  it as Markdown. */
function eventKey(e: HqcEvent, t: Pick<Timeline, 'callFor'>): string {
  const { text, markdown } = eventText(e, t);
  return quoteKey(markdown ? stripMarkdown(text) : text);
}

/** The string values of a call's arguments, not the raw JSON: its escapes (`\n`) would add
 *  letters. */
function stringValues(argsPreview: string | undefined): string[] {
  return Object.values(callArgs(argsPreview ?? '')).filter((v): v is string => typeof v === 'string');
}

/** The `seq` of the event a quote comes from: the newest before `before` whose text holds the
 *  whole quote, else the newest that holds its first paragraph. */
export function findQuoteSource(events: readonly HqcEvent[], t: Pick<Timeline, 'callFor'>, keys: QuoteKeys, before?: number): number | undefined {
  let firstHit: number | undefined;
  for (let i = events.length - 1; i >= 0; i--) {
    const e = events[i];
    if (before !== undefined && e.seq! >= before) continue;
    const key = eventKey(e, t);
    if (key.includes(keys.full)) return e.seq;
    if (keys.first && firstHit === undefined && key.includes(keys.first)) firstHit = e.seq;
  }
  return firstHit;
}

/** The `seq` of the oldest event after `after` whose text holds the quote (whole or its first
 *  paragraph): the source of a quote taken from an answer still being written, which is stored
 *  after the message that quotes it. */
export function findQuoteAfter(events: readonly HqcEvent[], t: Pick<Timeline, 'callFor'>, keys: QuoteKeys, after: number): number | undefined {
  for (const e of events) {
    if (e.seq === undefined || e.seq <= after) continue;
    const key = eventKey(e, t);
    if (key.includes(keys.full) || (keys.first !== undefined && key.includes(keys.first))) return e.seq;
  }
  return undefined;
}

/** The quote under a click on the chat's feed, or undefined when the click is not a jump: not in
 *  a quote of the owner's message in this feed, ending a selection, or on a quote with no
 *  letters. */
export function quoteClick(e: MouseEvent, feed: HTMLElement): QuoteClick | undefined {
  const target = e.target instanceof Element ? e.target : null;
  const quote = target?.closest('.msg-user blockquote.msg-quote');
  if (!target || !quote || quote.closest('.feed') !== feed) return undefined;
  if (feed.ownerDocument.getSelection()?.isCollapsed === false) return undefined;
  const full = quoteKey(quote.textContent ?? '');
  if (!full) return undefined;
  const paragraphs = (quote.textContent ?? '').split(/\n\s*\n/);
  const lead = paragraphs.length > 1 ? quoteKey(paragraphs[0]) : '';
  const seq = quote.closest<HTMLElement>('.feed-block[data-seq]')?.dataset.seq;
  return { keys: { full, first: lead && lead !== full ? lead : undefined }, before: seq === undefined ? undefined : Number(seq) };
}

/** The letters and digits of the text under `root`, each with the text node and place it stands
 *  in, over what `skip` does not name. */
function keyedText(root: HTMLElement, skip: (el: Element) => boolean): { chars: { node: Text; at: number; len: number }[]; all: string } {
  const chars: { node: Text; at: number; len: number }[] = [];
  let all = '';
  const walk = root.ownerDocument.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, {
    acceptNode: (n) => (n instanceof Element && skip(n) ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT),
  });
  for (let n = walk.nextNode(); n; n = walk.nextNode()) {
    if (!(n instanceof Text)) continue;
    for (const { ch, at, len } of keyChars(n.data)) {
      all += ch;
      chars.push({ node: n, at, len });
    }
  }
  return { chars, all };
}

/** The range of the quoted text in the DOM of `block`: its whole key, else its first
 *  paragraph's, over the text that is there (not what `LEFT_OUT` names, nor the owner's quotes: an earlier
 *  message that quoted the same text has it in its own text, not in its quote). A reaction's piece
 *  (`keys.piece`) of the event `seq` is looked for in that event's text (`data-rx-text`) alone: the
 *  block may hold more (the head of a card, the text of other events of a folded run); the
 *  several texts it has are one run of letters and digits. */
function quoteRange(block: HTMLElement, keys: QuoteKeys, seq?: number): Range | undefined {
  // The texts the key is looked for in, and their letters and digits as one run.
  let texts: ReturnType<typeof keyedText>[];
  if (keys.piece && seq !== undefined) {
    // The event's texts are one run, as `reactionTarget` counts them.
    const roots = [...block.querySelectorAll<HTMLElement>(`[data-rx-text="${seq}"]`)];
    if (!roots.length) return undefined;
    texts = roots.map((r) => keyedText(r, (n) => n.matches(KEY_LEFT_OUT)));
  } else texts = [keyedText(block, keys.piece ? (n) => n.matches(KEY_LEFT_OUT) : (n) => n.matches(LEFT_OUT) || n.matches('.msg-quote'))];
  const chars = texts.flatMap((t) => t.chars);
  const all = texts.map((t) => t.all).join('');
  const found: [number, number][] = [];
  if (keys.piece) {
    const at = placeInTexts(texts.map((t) => t.all), keys.piece.at, keys.piece.len, keys.full);
    if (at) found.push([at.from, at.from + at.len]);
  } else {
    for (const key of [keys.full, keys.first]) {
      const i = key ? all.indexOf(key) : -1;
      if (i >= 0) found.push([i, i + key!.length]);
    }
  }
  if (!found.length) return undefined;
  const [i, end] = found[0];
  const last = chars[end - 1];
  const range = block.ownerDocument.createRange();
  range.setStart(chars[i].node, chars[i].at);
  range.setEnd(last.node, last.at + last.len);
  return range;
}

interface HighlightRegistry {
  set(name: string, h: unknown): void;
  delete(name: string): void;
}
/** As long as the `found` animation of a search hit (styles.css). */
const HIGHLIGHT_MS = 2400;
let fading: ReturnType<typeof setTimeout> | undefined;

/** Shows the quoted text in `block`: opens the folds it is in, centres it in `scroller` (top
 *  aligned when it is taller) and highlights exactly it for a moment. False when it cannot: the
 *  text is not in the DOM (a fold that does not render its body), or the browser has no custom
 *  highlights. `seq`: the event a reaction's piece is in. */
export function showQuote(block: HTMLElement, scroller: HTMLElement, keys: QuoteKeys, seq?: number): boolean {
  const registry = (globalThis as { CSS?: { highlights?: HighlightRegistry } }).CSS?.highlights;
  const Highlight = (globalThis as { Highlight?: new (...ranges: Range[]) => unknown }).Highlight;
  if (!registry || !Highlight) return false;
  const range = quoteRange(block, keys, seq);
  if (!range) return false;
  for (const end of [range.startContainer, range.endContainer])
    for (let d = end.parentElement?.closest('details'); d; d = d.parentElement?.closest('details')) d.open = true;
  const at = range.getBoundingClientRect();
  const view = scroller.getBoundingClientRect();
  scroller.scrollTop += at.top - view.top - (at.height < view.height ? (view.height - at.height) / 2 : 0);
  registry.set('quote-jump', new Highlight(range));
  clearTimeout(fading);
  fading = setTimeout(() => registry.delete('quote-jump'), HIGHLIGHT_MS);
  return true;
}

/** Opens the first fold of `block` that does not keep its body in the DOM while closed (a run of
 *  calls, a subagent's end card), for a piece of text inside it. False when none is closed. */
export function openFold(block: HTMLElement): boolean {
  const head = block.querySelector<HTMLElement>('.tool-group-head[aria-expanded="false"], .subagent-head[aria-expanded="false"]');
  head?.click();
  return !!head;
}
