// Reactions to pieces of an agent's text (SPEC 0.303): the owner selects a piece and presses one
// of the emoji of their own list. This file finds what the selection is (a piece of the text of one
// event that takes reactions, where in that text), what the marks on the pieces say, and where the
// panel of the emoji stands.

import type { AgentReactionOn, ReactionOn } from '../timeline';
import { keyCount, quoteKey } from './keychars';
import { formatTime } from './labels';
import type { TextMark } from './Markdown';
import { LEFT_OUT, selectedText } from './selection';

/** What the count of letters and digits in the text of an event leaves out, as the count `Markdown`
 *  makes (`markdownKey`) does: what is not text of the event, the chips of the reactions among it
 *  (`LEFT_OUT`), a formula, and the note a copied path shows for a moment. */
export const KEY_LEFT_OUT = `${LEFT_OUT}, .md-math, .md-path-note`;

/** How many letters and digits stand in the text of `md` (the text root of an event) before the
 *  point `(node, offset)`: the `at` of a piece that starts there. */
export function keysBefore(md: Element, node: Node, offset: number): number {
  const doc = md.ownerDocument;
  const point = doc.createRange();
  point.setStart(node, offset);
  const walk = doc.createTreeWalker(md, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, {
    acceptNode: (n) => (n instanceof Element && n.matches(KEY_LEFT_OUT) ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT),
  });
  let n = 0;
  for (let t = walk.nextNode(); t; t = walk.nextNode()) {
    if (!(t instanceof Text)) continue;
    if (t === node) return n + keyCount(t.data.slice(0, offset));
    // A text that starts at the point or after it is not before it.
    if (point.comparePoint(t, 0) >= 0) break;
    n += keyCount(t.data);
  }
  return n;
}

/** A selection a reaction can be put on. */
export interface ReactionTarget {
  /** The part of the selection inside the event's text. */
  range: Range;
  /** The `seq` of the event the text is of. */
  seq: number;
  /** The selected text as Quote takes it. */
  quote: string;
  /** The letters and digits in the text before the piece. */
  at: number;
  /** The letters and digits in the piece, counted the same way. */
  len: number;
}

const elementOf = (n: Node) => (n instanceof Element ? n : n.parentElement);

/** Whether `range` holds no text of an event: nothing, or only what `LEFT_OUT` names (the time of
 *  the next message, between the end of this one's text and the start of that one). */
function bare(range: Range): boolean {
  const box = range.startContainer.ownerDocument!.createElement('div');
  box.append(range.cloneContents());
  for (const el of box.querySelectorAll(LEFT_OUT)) el.remove();
  return !box.textContent?.trim();
}

/** The selection in `scope` (the chat) as a target: wholly inside the open text (`data-rx-text`) of
 *  one element of the feed that takes reactions (`data-rx-seq`: an agent message, a stored
 *  thinking, a subagent's report; not the text being written, a room's post, the owner's
 *  message), with a letter or digit in it. A selection that runs out of the text with nothing
 *  selected there (a triple click ends at the start of what follows) is cut at the text's end.
 *  Null when it is none. */
export function reactionTarget(scope: HTMLElement | null): ReactionTarget | null {
  const sel = scope?.ownerDocument.getSelection();
  if (!scope || !sel || sel.isCollapsed || sel.rangeCount === 0) return null;
  const range = sel.getRangeAt(0);
  const holder = elementOf(range.startContainer)?.closest<HTMLElement>('[data-rx-seq]');
  const md = holder?.querySelector<HTMLElement>('[data-rx-text]');
  if (!holder || !md || !scope.contains(holder)) return null;
  // A folded block keeps its text in the DOM, off the screen.
  if (holder instanceof HTMLDetailsElement && !holder.open) return null;
  const seq = Number(holder.dataset.rxSeq);
  if (!Number.isInteger(seq) || seq < 0) return null;
  const clip = range.cloneRange();
  const doc = md.ownerDocument;
  if (!md.contains(range.startContainer)) {
    // Before the text (the time): fine when none of it is selected.
    if (!(md.compareDocumentPosition(range.startContainer) & Node.DOCUMENT_POSITION_PRECEDING)) return null;
    const out = doc.createRange();
    out.setStart(range.startContainer, range.startOffset);
    out.setEnd(md, 0);
    if (!bare(out)) return null;
    clip.setStart(md, 0);
  }
  if (!md.contains(range.endContainer)) {
    if (!(md.compareDocumentPosition(range.endContainer) & Node.DOCUMENT_POSITION_FOLLOWING)) return null;
    const out = doc.createRange();
    out.setStart(md, md.childNodes.length);
    out.setEnd(range.endContainer, range.endOffset);
    if (!bare(out)) return null;
    clip.setEnd(md, md.childNodes.length);
  }
  if (clip.collapsed) return null;
  const quote = selectedText(scope, clip);
  if (!quote || !quoteKey(quote)) return null;
  const at = keysBefore(md, clip.startContainer, clip.startOffset);
  const len = keysBefore(md, clip.endContainer, clip.endOffset) - at;
  return len > 0 ? { range: clip, seq, quote, at, len } : null;
}

/** A mark's tooltip: what the emoji says (nothing, on a reaction stored before the list had
 *  meanings), and when. */
function markTitle(r: ReactionOn): string {
  const said = r.reaction.meaning ? `${r.reaction.meaning} · ` : '';
  return r.ts ? `${said}you, ${formatTime(r.ts)}` : `${said}you`;
}

/** The marks `Markdown` draws on a message for its reactions. */
export function textMarks(on: readonly ReactionOn[]): TextMark[] {
  return on.map((r) => ({ at: r.reaction.at, len: r.reaction.len, key: quoteKey(r.reaction.quote), emoji: r.reaction.emoji, title: markTitle(r) }));
}

/** The tooltip of an agent's reaction (SPEC 0.311): the emoji, the meaning it was sent with, which
 *  session and when. */
export function agentMarkTitle(r: AgentReactionOn): string {
  const { emoji, meaning, from } = r.reaction;
  return `${emoji}${meaning ? ` ${meaning}` : ''} — ${from ?? 'the agent'}, ${formatTime(r.ts)}`;
}

/** The marks of the agent's reactions on a message (SPEC 0.311); one on the whole message (no
 *  quote) has an empty `key`: its chip stands at the end, nothing is tinted. */
export function agentTextMarks(on: readonly AgentReactionOn[]): TextMark[] {
  return on.map((r) => ({
    at: r.reaction.at,
    len: r.reaction.len,
    key: r.reaction.quote ? quoteKey(r.reaction.quote) : '',
    emoji: r.reaction.emoji,
    title: agentMarkTitle(r),
  }));
}

/** What the panel needs to know to be placed: the selection's rectangles (those a line of text
 *  gives), the part of the feed that is on screen, the panel's size, and for a phone the
 *  heights that tell where iOS puts its own menu. */
export interface PanelPlace {
  rects: readonly { left: number; top: number; right: number; bottom: number; width: number }[];
  feed: { left: number; top: number; right: number; bottom: number };
  size: { w: number; h: number };
  phone: boolean;
  /** The height of the page that is on screen (`visualViewport`, else the window). */
  viewport: number;
  /** The screen's height, which the page's own height tells the bars' room from. */
  screen: number;
}

/** Where the panel stands, or null when the piece is out of the feed (scrolled away). On a
 *  computer: over the first line of the piece, 8 px up, under the last line when the feed has no
 *  room above. On a phone: on the side of the piece where iOS's own menu (Copy, Look Up) is not,
 *  which it puts towards the screen's middle: under a piece in the upper half of the screen and
 *  over one in the lower half; the page is not told where on the screen it stands (Safari's bar at
 *  the bottom or at the top), so between the two possible middles the panel stands past the
 *  menu's room, on the side that has room. */
export function placePanel({ rects, feed: f, size, phone, viewport: vh, screen }: PanelPlace): { top: number; left: number } | null {
  const first = rects[0];
  const last = rects[rects.length - 1];
  if (!first || last.bottom < f.top || first.top > f.bottom) return null;
  const { w, h } = size;
  const top = Math.max(f.top, 0) + 4;
  const bottom = Math.min(f.bottom, vh) - 4;
  let above: boolean;
  let y: number;
  if (phone) {
    const hiMid = screen / 2;
    const loMid = hiMid - Math.min(Math.max(screen - vh, 0), 140);
    const c = (first.top + last.bottom) / 2;
    // Past iOS's selection handles, whose knobs stand out of the text; `menu`, iOS's menu with its gap.
    const gap = 18;
    const menu = 60;
    if (c < loMid) {
      above = first.top - gap - h >= top;
      y = above ? first.top - gap - h : last.bottom + menu + gap;
    } else if (c > hiMid) {
      above = last.bottom + gap + h > bottom;
      y = above ? first.top - menu - gap - h : last.bottom + gap;
    } else {
      above = first.top - menu - gap - h >= top;
      y = above ? first.top - menu - gap - h : last.bottom + menu + gap;
    }
  } else {
    above = first.top - 8 - h >= top;
    y = above ? first.top - 8 - h : last.bottom + 8;
  }
  const line = above ? first : last;
  const x = line.left + line.width / 2;
  return { top: y, left: Math.max(f.left + 4, Math.min(x - w / 2, f.right - w - 4)) };
}
