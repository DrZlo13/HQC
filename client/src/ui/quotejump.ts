// A click on a quote in the owner's message takes the chat back to the text it quotes, as in
// Telegram: the source is looked for in the session's events (the feed renders only part of
// them) and in their Markdown files, then in the DOM of its block.

import type { ArtifactStore } from '../artifacts';
import type { HqcEvent } from '../proto';
import { handoverRequest, type Timeline } from '../timeline';
import { unfolds } from './attachments';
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
  /** The file of the event whose text the quote is in; absent: the event's own text. */
  file?: string;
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
      // The text the opened call shows, without the `[image]` lines of its thumbnails, and the
      // diff of its change.
      const shown = besideImages(e.payload.result_preview, e.payload.artifact_ids.length);
      const diff = e.payload.patch?.hunks.flatMap((h) => h.lines) ?? [];
      const text = [e.payload.error_text, shown, ...diff].filter(Boolean).join('\n');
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

/** The `seq` of the newest event before `before` whose text holds `key`. */
export function findQuoteSource(events: readonly HqcEvent[], t: Pick<Timeline, 'callFor'>, key: string, before?: number): number | undefined {
  for (let i = events.length - 1; i >= 0; i--) {
    const e = events[i];
    if ((before === undefined || e.seq! < before) && eventKey(e, t).includes(key)) return e.seq;
  }
  return undefined;
}

/** The files of an event of this session that the feed draws as its cards: of a reply to
 *  `hqc_ask`, those that arrived. */
function eventFiles(e: HqcEvent, t: Pick<Timeline, 'callFor'>): string[] {
  switch (e.type) {
    case 'attachment':
      return [e.payload.artifact_id];
    case 'user.message':
    case 'peer.message':
      return e.payload.artifact_ids;
    case 'tool.result': {
      const call = t.callFor(e.payload.call_id);
      if (!call || hqcTool(call.payload.tool) !== 'ask') return [];
      return askResult(e).files.flatMap((f) => (f.artifact_id && !f.error ? [f.artifact_id] : []));
    }
    default:
      return [];
  }
}

/** Of `files`, those whose cards unfold; not one whose record does not load. */
async function unfolding<F extends { file: string }>(store: ArtifactStore, files: readonly F[]): Promise<F[]> {
  const does = await Promise.all(files.map((f) => store.meta(f.file).then(unfolds, () => false)));
  return files.filter((_, i) => does[i]);
}

/** The key the Markdown file `id` is compared by, as `eventKey` compares a Markdown text; none
 *  for one that does not load. */
const fileKey = (store: ArtifactStore, id: string): Promise<string | undefined> =>
  store.text(id).then(
    (text) => quoteKey(stripMarkdown(text)),
    () => undefined,
  );

/** Whether the event is shown as what a call was given or gave back, not as a message. */
const isRaw = (e: HqcEvent, t: Pick<Timeline, 'callFor'>) =>
  e.type === 'approval.request' || e.type === 'approval.handover' || ((e.type === 'tool.call' || e.type === 'tool.result') && !eventText(e, t).markdown);

/** Where a quote comes from: the newest event before `before` whose text, or a Markdown file of
 *  which (`file`), holds the whole quote, else its first paragraph. A message that has the whole
 *  quote is the answer at once. The files are read when a call has it or nothing does: the
 *  arguments and the output of a call hold a file's text when the agent wrote the file or read
 *  it, so a file goes before a call whichever is newer. They are read newest first, one at a
 *  time, until one has the whole quote; those older than a message that has it are not read. */
export async function findQuote(
  events: readonly HqcEvent[],
  t: Pick<Timeline, 'callFor'>,
  keys: QuoteKeys,
  store: ArtifactStore,
  before?: number,
): Promise<{ seq: number; file?: string } | undefined> {
  const newest = (key: string) => {
    const text = findQuoteSource(events, t, key, before);
    const said = text === undefined ? undefined : findQuoteSource(events.filter((e) => !isRaw(e, t)), t, key, before);
    return { text, said };
  };
  const { text, said = -1 } = newest(keys.full);
  if (text === said) return { seq: said };
  const files = events
    .filter((e) => (before === undefined || e.seq! < before) && e.seq! > said)
    .reverse()
    .flatMap((e) => eventFiles(e, t).map((file) => ({ seq: e.seq!, file })));
  let leadFile: (typeof files)[number] | undefined;
  for (const f of await unfolding(store, files)) {
    const key = await fileKey(store, f.file);
    if (key?.includes(keys.full)) return f;
    if (keys.first && key?.includes(keys.first)) leadFile ??= f;
  }
  if (text !== undefined) return { seq: text };
  const lead = keys.first ? newest(keys.first) : undefined;
  if (leadFile && leadFile.seq > (lead?.said ?? -1)) return leadFile;
  return lead?.text === undefined ? undefined : { seq: lead.text };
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
 *  several texts it has are one run of letters and digits. A text of a file of the event
 *  (`keys.file`) is looked for in that file's alone, and a piece of the event's own text in no
 *  file's. */
function quoteRange(block: HTMLElement, keys: QuoteKeys, seq?: number): Range | undefined {
  let roots = [block];
  if (keys.file !== undefined || (keys.piece && seq !== undefined)) {
    const text = keys.file === undefined ? `[data-rx-text="${seq}"]` : '[data-rx-file]';
    roots = [...block.querySelectorAll<HTMLElement>(text)].filter((r) => r.dataset.rxFile === keys.file);
    if (!roots.length) return undefined;
  }
  // The source under a diagram is hidden: a quote is not looked for in it, a reaction's piece
  // counts its letters and is not shown in it.
  const skip = keys.piece ? KEY_LEFT_OUT : `${LEFT_OUT}, .msg-quote, [hidden]`;
  // The texts the key is looked for in, and their letters and digits as one run, as
  // `reactionTarget` counts them.
  const texts = roots.map((r) => keyedText(r, (n) => n.matches(skip)));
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
  if (chars[i].node.parentElement?.closest('[hidden]')) return undefined;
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
 *  highlights. `seq`: the event a reaction's piece or a file's text is in. */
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

/** The card of the file `file` in `block`. */
function fileCard(block: HTMLElement, file: string): HTMLElement | undefined {
  return [...block.querySelectorAll<HTMLElement>('[data-file]')].find((c) => c.dataset.file === file);
}

/** Whether the record or the text of the card of `file` in `block` is on its way. */
export function fileBusy(block: HTMLElement, file: string): boolean {
  return fileCard(block, file)?.getAttribute('aria-busy') === 'true';
}

/** Opens a fold of `block` that does not keep its body in the DOM while closed, for a piece of
 *  text inside it: the card of `file` when the block holds it, else the first closed run of calls
 *  or end card. False when none is closed. */
export function openFold(block: HTMLElement, file?: string): boolean {
  const card = file === undefined ? undefined : fileCard(block, file);
  const head = card
    ? card.querySelector<HTMLElement>('.attachment-head[aria-expanded="false"]')
    : block.querySelector<HTMLElement>('.tool-group-head[aria-expanded="false"], .subagent-head[aria-expanded="false"]');
  head?.click();
  return !!head;
}
