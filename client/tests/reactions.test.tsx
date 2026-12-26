// @vitest-environment happy-dom
// Reactions to pieces of a text of the feed (SPEC 0.303): the text counted as Markdown builds it and
// as the DOM walk counts it, the marks and chips on the pieces, the panel at the selection, the
// reaction sent with its quote, and its line in the feed.

import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { parseEvent, type HqcEvent, type Me, type Reaction, type ReactionOption } from '../src/proto';
import { Timeline, type ReactionOn } from '../src/timeline';
import { memoryArtifactCache } from '../src/artifactcache';
import type { SessionSubscriber } from '../src/ws';
import { quoteKey } from '../src/ui/keychars';
import { Markdown, markdownKey, type TextMark } from '../src/ui/Markdown';
import { KEY_LEFT_OUT, keysBefore, placePanel, reactionTarget, textMarks, type PanelPlace } from '../src/ui/reactions';
import { renderChat, setupChat, type ChatSetupOptions } from './chat-harness';

const WIRE = join(import.meta.dirname, '../../crates/hqc-proto/examples/wire');
const ev = (name: string, seq: number, patch: (e: any) => void = () => {}): HqcEvent => {
  const e = JSON.parse(readFileSync(join(WIRE, `${name}.json`), 'utf8'));
  e.seq = seq;
  e.session_id = 's1';
  e.event_id = `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, '0')}`;
  patch(e);
  return parseEvent(e);
};
const agent = (seq: number, text: string) => ev('event.agent.message', seq, (e) => (e.payload.text = text));
const said = (seq: number, text: string, patch: (e: any) => void = () => {}) =>
  ev('event.user.message', seq, (e) => {
    e.payload = { text, artifact_ids: [], human: true };
    patch(e);
  });
const REACTION: Reaction = { emoji: '👍', meaning: 'Done', quiet: false, seq: 2, quote: 'tests', at: 3, len: 5 };
// The owner's list of reactions as the hub gives it until it is changed (SPEC 0.306).
const OPTIONS: ReactionOption[] = [
  { emoji: '👍', meaning: 'Done', quiet: false },
  { emoji: '👎', meaning: 'Done badly: I disagree with the decision', quiet: false },
  { emoji: '✋', meaning: 'Stop doing this, it is garbage', quiet: false },
  { emoji: '❓', meaning: 'Explain, I did not understand', quiet: false },
  { emoji: '👌', meaning: 'Noted: do not remind me of it again, I remember', quiet: true },
];
const reacted = (seq: number, reaction: Reaction, patch: (e: any) => void = () => {}) =>
  said(seq, `> ${reaction.quote}\n\n${reaction.emoji}`, (e) => {
    e.payload.reaction = reaction;
    patch(e);
  });

let root: HTMLElement;
afterEach(() => {
  if (root) render(null, root);
  document.body.innerHTML = '';
  document.getSelection()?.removeAllRanges();
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

/** The letters and digits of what stands in `el`, as the DOM walk counts them. */
function domKey(el: Element): string {
  let text = '';
  const walk = el.ownerDocument.createTreeWalker(el, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, {
    acceptNode: (n) => (n instanceof Element && n.matches(KEY_LEFT_OUT) ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT),
  });
  for (let n = walk.nextNode(); n; n = walk.nextNode()) if (n instanceof Text) text += n.data;
  return quoteKey(text);
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

async function paint(text: string, marks?: TextMark[]) {
  root = document.createElement('div');
  document.body.appendChild(root);
  await act(async () => void render(<Markdown text={text} marks={marks} />, root));
  return root.querySelector<HTMLElement>('.md')!;
}

const mark = (key: string, at: number, emoji = '👍', len = quoteKey(key).length): TextMark => ({ at, len, key: quoteKey(key), emoji, title: `title ${emoji}` });

describe('the count of letters and digits of a message', () => {
  const CORPUS = [
    'Plain **bold** and _em_ and ~~gone~~ text, 42 times.',
    'First paragraph.\n\nSecond one,\nwith a break.',
    '# Heading two\n\n1. one\n2. two\n   - nested **x**\n- [x] done task\n- [ ] open task',
    '`inline` and `src/main.rs:42` and [a link](https://example.com/a) and [the file](src/a.ts) and [abs](/abs/x.ts)',
    'An image ![the alt text](https://example.com/p.png) and a bare one ![](data.png)',
    '```rust\nfn main() { println!("hi"); }\n```\n\nafter the block',
    '| col a | col b |\n|---|---|\n| 1 | **two** |\n| `three` | [four](https://x.org) |',
    'A formula $x^2 + y$ and a block one:\n\n$$\\sum_{i=1}^{n} i$$\n\nand the end',
    '> a quote with *emphasis*\n\n---\n\nTom &amp; Jerry \\*not em\\* <b>html</b>',
    'Привет, мир: ёж 42 — ﬁne ① ２',
  ];

  it('is the same from the Markdown that builds the message and from the walk over its DOM, formulas, copied paths and chips left out', async () => {
    for (const src of CORPUS) {
      const md = await paint(src);
      const key = markdownKey(src);
      expect(key.length, src).toBeGreaterThan(0);
      expect(domKey(md), src).toBe(key);
      expect(keysBefore(md, md, md.childNodes.length), src).toBe(key.length);
      // The formula's MathML, once it is there, and a chip on a piece change nothing.
      await act(async () => void (await sleep(30)));
      expect(domKey(md), `${src} (after the formulas)`).toBe(key);
      const first = key.slice(0, 3);
      await act(async () => void render(<Markdown text={src} marks={[mark(first, 0), mark(key.slice(-3), key.length - 3, '❓')]} />, root));
      expect(domKey(root.querySelector('.md')!), `${src} (marked)`).toBe(key);
      render(null, root);
    }
  });

  it('does not count a formula, nor what a click on a path shows for a moment', async () => {
    expect(markdownKey('Value $x^2$ then $$y=z$$')).toBe('valuethen');
    const md = await paint('Open `src/main.rs` now');
    const before = domKey(md);
    vi.stubGlobal('isSecureContext', true);
    Object.defineProperty(window.navigator, 'clipboard', { value: { writeText: vi.fn(async () => {}) }, configurable: true });
    await act(async () => {
      md.querySelector<HTMLElement>('.md-path')!.click();
      await sleep(10);
    });
    expect(md.querySelector('.md-path-note')).not.toBeNull();
    expect(domKey(md)).toBe(before);
    expect(keysBefore(md, md, md.childNodes.length)).toBe(markdownKey('Open `src/main.rs` now').length);
  });

  it('counts the letters and digits before a point of the DOM, a chip and a tint in the way', async () => {
    const md = await paint('Alpha foo beta foo gamma', [mark('foo', 5)]);
    const last = md.querySelector('p')!.lastChild as Text;
    // Past the whole text: "alpha" + "foo" + "beta" + "foo" + "gamma", the chip not among it.
    expect(keysBefore(md, last, last.data.length)).toBe(20);
    expect(keysBefore(md, md, 0)).toBe(0);
    const tint = md.querySelector('.rx-tint')!;
    expect(keysBefore(md, tint.firstChild!, 2)).toBe(7);
  });
});

describe('marks on a message', () => {
  const tints = (md: Element) => [...md.querySelectorAll('.rx-tint')].map((t) => t.textContent);
  const chipsAfter = (md: Element) => [...md.querySelectorAll('.rx-chips')].map((c) => [c.previousSibling?.textContent, c.textContent]);

  it('tints the piece and puts a chip with its tooltip right after its last character', async () => {
    const md = await paint('Alpha foo beta foo gamma', [mark('foo', 12)]);
    expect(tints(md)).toEqual(['foo']);
    // The second "foo": the text before the tint is "Alpha foo beta ".
    expect(md.querySelector('.rx-tint')!.previousSibling!.textContent).toBe('Alpha foo beta ');
    const chips = md.querySelector('.rx-tint')!.nextElementSibling!;
    expect(chips.className).toBe('rx-chips');
    expect(chips.textContent).toBe('👍');
    expect(chips.querySelector('.rx-chip')!.getAttribute('title')).toBe('title 👍');
    expect(chips.nextSibling!.textContent).toBe(' gamma');
  });

  it('finds the piece at its place, else at its nearest occurrence, and no mark when it is not there', async () => {
    // The letters before the first "foo": 5, before the second: 12.
    expect((await paint('Alpha foo beta foo gamma', [mark('foo', 5)])).querySelector('.rx-tint')!.previousSibling!.textContent).toBe('Alpha ');
    expect((await paint('Alpha foo beta foo gamma', [mark('foo', 6)])).querySelector('.rx-tint')!.previousSibling!.textContent).toBe('Alpha ');
    expect((await paint('Alpha foo beta foo gamma', [mark('foo', 11)])).querySelector('.rx-tint')!.previousSibling!.textContent).toBe('Alpha foo beta ');
    expect((await paint('Alpha foo beta foo gamma', [mark('foo', 400)])).querySelector('.rx-tint')!.previousSibling!.textContent).toBe('Alpha foo beta ');
    const none = await paint('Alpha foo beta foo gamma', [mark('zzz', 400), { at: 0, len: 0, key: '', emoji: '👍', title: '' }]);
    expect(none.querySelector('.rx-tint, .rx-chips')).toBeNull();
  });

  it('puts the chips of reactions that end together in one group, in the order given, and tints the union of overlapping pieces with a chip at each end', async () => {
    let md = await paint('Do foo bar baz now', [mark('foobar', 2), mark('foobar', 2, '❓')]);
    expect(chipsAfter(md)).toEqual([['foo bar', '👍❓']]);
    md = await paint('Do foo bar baz now', [mark('foobar', 2), mark('barbaz', 5, '👎')]);
    expect(tints(md).join('')).toBe('foo bar baz');
    expect(chipsAfter(md)).toEqual([
      ['bar', '👍'],
      [' baz', '👎'],
    ]);
  });

  it('runs a piece through emphasis, a list, a table, a link and a path, counted by the same walk', async () => {
    let md = await paint('a **b** c', [mark('abc', 0)]);
    expect(tints(md)).toEqual(['a ', 'b', ' c']);
    expect(chipsAfter(md)).toEqual([[' c', '👍']]);
    md = await paint('- one\n- two **three**\n\nafter', [mark('twothree', 3)]);
    expect(tints(md)).toEqual(['two ', 'three']);
    md = await paint('| a | b |\n|---|---|\n| one | two |', [mark('onetwo', 2)]);
    expect(tints(md)).toEqual(['one', 'two']);
    md = await paint('See [the `src/a.ts` file](https://x.org/a) now', [mark('thesrcatsfile', 3)]);
    expect(tints(md).join('')).toBe('the src/a.ts file');
  });

  it('does not count or tint a formula, and does not tint a code block: a chip of a piece that ends in one stands after it', async () => {
    let md = await paint('Value $x^2$ then end', [mark('valuethenend', 0)]);
    expect(md.querySelector('.md-math')!.closest('.rx-tint')).toBeNull();
    expect(tints(md)).toEqual(['Value ', ' then end']);
    expect(chipsAfter(md)).toEqual([[' then end', '👍']]);
    md = await paint('before\n\n```js\nconst answer = 42;\n```\n\nafter', [mark('const answer = 42', 6)]);
    expect(md.querySelector('pre .rx-tint')).toBeNull();
    expect(md.querySelector('.md-code')!.nextElementSibling!.className).toBe('rx-chips-line');
    expect(md.querySelector('.rx-chips-line .rx-chip')!.textContent).toBe('👍');
    md = await paint('before\n\n```js\nconst answer = 42;\n```\n\nafter', [mark('beforeconstanswer42', 0)]);
    expect(tints(md)).toEqual(['before']);
    expect(md.querySelector('.md-code')!.nextElementSibling!.className).toBe('rx-chips-line');
  });

  it('is the same message without marks: no tint, no chip', async () => {
    expect((await paint('Alpha foo')).querySelector('.rx-tint, .rx-chips')).toBeNull();
    expect((await paint('Alpha foo', [])).querySelector('.rx-tint, .rx-chips')).toBeNull();
  });

  it('is made from the reactions of a timeline: stored ones in their order, then the ones being sent, with the time and what the emoji says', () => {
    const t = new Timeline();
    t.apply(agent(2, 'All tests pass.'));
    t.apply(reacted(4, REACTION));
    t.apply(reacted(5, { ...REACTION, emoji: '👌', meaning: 'Noted: no need to remind me, no answer', quiet: true, quote: 'pass', at: 8, len: 4 }, (e) => ((e.payload.quiet = true), (e.delivery = 'delivered'))));
    t.apply(said(6, 'plain'));
    t.addPending('op1', '> tests\n\n❓', undefined, { ...REACTION, emoji: '❓', meaning: 'Explain, I did not understand' });
    t.addPending('op2', '> x\n\n👎', undefined, { ...REACTION, emoji: '👎', seq: 9 });
    t.failPending('op2', 'down');
    const on = t.reactionsOn(2);
    expect(on.map((r) => [r.reaction.emoji, r.ts !== undefined])).toEqual([
      ['👍', true],
      ['👌', true],
      ['❓', false],
    ]);
    expect(t.reactionsOn(9), 'a failed one marks nothing').toEqual([]);
    expect(t.reactionsOn(3)).toEqual([]);
    const marks = textMarks(on);
    expect(marks.map((m) => [m.emoji, m.key, m.at])).toEqual([
      ['👍', 'tests', 3],
      ['👌', 'pass', 8],
      ['❓', 'tests', 3],
    ]);
    expect(marks[0].title).toMatch(/^Done · you, \d\d:\d\d$/);
    expect(marks[1].title).toMatch(/^Noted: no need to remind me, no answer · you, /);
    expect(marks[2].title).toBe('Explain, I did not understand · you');
    // A reaction stored before the list had meanings says no meaning, only whose and when.
    const bare = textMarks([{ reaction: { ...REACTION, meaning: '' }, ts: undefined } as ReactionOn]);
    expect(bare[0].title).toBe('you');
    // The same array while nothing changed.
    expect(t.reactionsOn(2)).toBe(on);
  });
});

describe('where the panel stands', () => {
  const rect = (left: number, top: number, width: number, height = 20) => ({ left, top, right: left + width, bottom: top + height, width });
  const base: PanelPlace = {
    rects: [rect(300, 400, 100)],
    feed: { left: 100, top: 100, right: 900, bottom: 700 },
    size: { w: 200, h: 40 },
    phone: false,
    viewport: 800,
    screen: 800,
  };

  it('stands over the first line, 8 px up, centred on it, within the feed', () => {
    expect(placePanel(base)).toEqual({ top: 352, left: 250 });
    expect(placePanel({ ...base, rects: [rect(110, 400, 20)] })!.left).toBe(104);
    expect(placePanel({ ...base, rects: [rect(880, 400, 20)] })!.left).toBe(696);
  });

  it('stands under the last line when the feed has no room above it', () => {
    // Under the last line (150), centred on it (330 - 100).
    expect(placePanel({ ...base, rects: [rect(300, 110, 100), rect(300, 130, 60)] })).toEqual({ top: 158, left: 230 });
  });

  it('is none when the piece is out of the feed', () => {
    expect(placePanel({ ...base, rects: [rect(300, 800, 100)] })).toBeNull();
    expect(placePanel({ ...base, rects: [rect(300, 40, 100)] })).toBeNull();
    expect(placePanel({ ...base, rects: [] })).toBeNull();
  });

  it('on a phone stands on the side where iOS has no menu: under the piece in the screen\'s upper half, over it in the lower', () => {
    const phone = { ...base, phone: true, feed: { left: 0, top: 80, right: 390, bottom: 760 }, viewport: 700, screen: 844, size: { w: 200, h: 40 } };
    // Upper half: iOS's menu goes under the selection, the panel over it (18 px up).
    expect(placePanel({ ...phone, rects: [rect(100, 200, 100)] })!.top).toBe(200 - 18 - 40);
    // Lower half: iOS's menu goes over the selection, the panel under it (18 px down).
    expect(placePanel({ ...phone, rects: [rect(100, 600, 100)] })!.top).toBe(620 + 18);
    // In the band between the two middles: past the menu's room, over it.
    expect(placePanel({ ...phone, rects: [rect(100, 380, 100)] })!.top).toBe(380 - 60 - 18 - 40);
    // No room over a piece in the upper half: under it, past the menu.
    expect(placePanel({ ...phone, rects: [rect(100, 90, 100)] })!.top).toBe(110 + 60 + 18);
  });
});

describe('in the chat', () => {
  let subscriber: SessionSubscriber | undefined;
  const HISTORY = [
    said(1, 'Run the tests'),
    agent(2, 'All tests pass.'),
    ev('event.agent.thinking', 3, (e) => (e.payload.text = 'Thinking about the next step.')),
    agent(4, 'Second paragraph here.\n\nThird paragraph there.'),
    agent(5, 'Another message entirely.'),
  ];

  function setup(opts: ChatSetupOptions & { state?: Parameters<typeof setupChat>[0]; reactions?: ReactionOption[] } = {}) {
    const { state = 'idle', reactions, ...rest } = opts;
    const made = setupChat(state, { history: HISTORY, ...rest }, (sub) => (subscriber = sub));
    made.app.me = { reactions: reactions ?? OPTIONS } as Me;
    Object.assign(made.api, { input: vi.fn(() => new Promise(() => {})) });
    return made as { app: typeof made.app; api: typeof made.api & { input: ReturnType<typeof vi.fn> } };
  }
  async function mount(app: ReturnType<typeof setup>['app'], phone = false) {
    root = document.createElement('div');
    document.body.appendChild(root);
    await renderChat(app, root, { phone });
  }
  const $ = (sel: string) => root.querySelector<HTMLElement>(sel);
  const area = () => $('.composer-input') as HTMLTextAreaElement;
  const textNode = (text: string, scope = '.feed') => {
    const w = document.createTreeWalker($(scope)!, NodeFilter.SHOW_TEXT);
    for (let n = w.nextNode(); n; n = w.nextNode()) if (n.textContent === text) return n;
    throw new Error(`no text «${text}»`);
  };
  const selectRange = (from: [Node, number], to: [Node, number]) =>
    act(async () => {
      const sel = document.getSelection()!;
      sel.removeAllRanges();
      const r = document.createRange();
      r.setStart(...from);
      r.setEnd(...to);
      sel.addRange(r);
      document.dispatchEvent(new Event('selectionchange'));
    });
  /** The selection inside `node`, as a drag by touch makes it: the panel shows once it holds still. */
  const select = async (node: Node, from = 0, to = node.textContent!.length) => {
    await selectRange([node, from], [node, to]);
    await act(async () => void (await sleep(300)));
  };
  const panel = () => $('.rx-panel');
  const press = (emoji: string) => [...root.querySelectorAll<HTMLButtonElement>('.rx-em')].find((b) => b.textContent === emoji)!;
  // happy-dom has no layout: a piece is a rectangle in the middle of the feed.
  const geometry = () => {
    vi.spyOn(Range.prototype, 'getClientRects').mockImplementation(() => [{ left: 200, top: 300, right: 260, bottom: 320, width: 60, height: 20 }] as unknown as DOMRectList);
    const rect = (r: Partial<DOMRect>) => ({ left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0, ...r }) as DOMRect;
    const real = Element.prototype.getBoundingClientRect;
    vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
      return this.classList.contains('timeline') ? rect({ left: 0, top: 100, right: 800, bottom: 700, width: 800, height: 600 }) : real.call(this);
    });
  };

  it('shows the five emoji over the selection of a piece of an agent message once it holds still, each with its meaning for its tooltip', async () => {
    geometry();
    const { app } = setup();
    await mount(app);
    expect(panel()).toBeNull();
    await selectRange([textNode('All tests pass.'), 4], [textNode('All tests pass.'), 9]);
    expect(panel(), 'not at once').toBeNull();
    await act(async () => void (await sleep(300)));
    expect(panel()).not.toBeNull();
    expect([...root.querySelectorAll('.rx-em')].map((b) => [b.textContent, b.getAttribute('title')])).toEqual([
      ['👍', 'Done'],
      ['👎', 'Done badly: I disagree with the decision'],
      ['✋', 'Stop doing this, it is garbage'],
      ['❓', 'Explain, I did not understand'],
      ['👌', 'Noted: do not remind me of it again, I remember'],
    ]);
    // Over the piece (300 - 8 up), not in the feed's way: placed by the geometry above.
    expect(panel()!.style.top).toBe(`${300 - 8 - 0}px`);
    // A piece that is gone: the panel is too.
    await selectRange([textNode('All tests pass.'), 4], [textNode('All tests pass.'), 4]);
    expect(panel()).toBeNull();
  });

  it('is not shown for a text across two messages, a text being written, a selection without a letter or digit, nor where the chat has no input', async () => {
    geometry();
    const { app } = setup();
    await mount(app);
    await selectRange([textNode('All tests pass.'), 4], [textNode('Another message entirely.'), 5]);
    await act(async () => void (await sleep(300)));
    expect(panel(), 'two messages').toBeNull();
    await act(async () => subscriber!.onEvent(ev('event.agent.delta', 0, (e) => ((e.payload.text = 'Being written now'), delete e.seq))));
    await select(textNode('Being written now'), 0, 5);
    expect(panel(), 'streaming').toBeNull();
    await select(textNode('All tests pass.'), 3, 4);
    expect(panel(), 'a space').toBeNull();
    await select(textNode('All tests pass.'), 14, 15);
    expect(panel(), 'a full stop').toBeNull();
    await select(textNode('All tests pass.'), 4, 9);
    expect(panel(), 'the control: a piece of an agent message').not.toBeNull();
    render(null, root);
    const locked = setup({ state: 'locked_vscode' });
    await mount(locked.app);
    await select(textNode('All tests pass.'), 4, 9);
    expect(panel(), 'no input').toBeNull();
  });

  it('waits for the mouse button: none while a drag goes on, at its release at once', async () => {
    geometry();
    const { app } = setup();
    await mount(app);
    await act(async () => void $('.feed')!.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, pointerType: 'mouse', button: 0 })));
    await select(textNode('All tests pass.'), 4, 9);
    expect(panel(), 'dragging').toBeNull();
    await act(async () => void $('.feed')!.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, pointerType: 'mouse', button: 0 })));
    expect(panel(), 'released').not.toBeNull();
    // WebKit can send the drag's last selectionchange after the release.
    await act(async () => void document.dispatchEvent(new Event('selectionchange')));
    expect(panel(), 'a selectionchange right after the release').not.toBeNull();
  });

  it('cuts a triple click\'s selection, which ends at the start of what follows, at the end of the text', () => {
    // The last paragraph selected whole, the end at the start of the next message.
    // (reactionTarget reads the live selection of the document.)
    return (async () => {
      const { app } = setup();
      await mount(app);
      await selectRange([textNode('Third paragraph there.'), 0], [textNode('Another message entirely.'), 0]);
      const t = reactionTarget($('.chat'));
      expect(t).not.toBeNull();
      expect([t!.seq, t!.quote, t!.at]).toEqual([4, 'Third paragraph there.', quoteKey('Second paragraph here.').length]);
    })();
  });

  it('a finger that comes down on an emoji reacts at once, closes the panel and cancels the touch; two fingers do not', async () => {
    geometry();
    const { app, api } = setup();
    await mount(app);
    await select(textNode('All tests pass.'), 4, 9);
    const finger = (n: number) => Array.from({ length: n }, (_, i) => ({ identifier: i, clientX: 0, clientY: 0 }));
    const pinch = Object.assign(new Event('touchstart', { bubbles: true, cancelable: true }), { touches: finger(2) });
    await act(async () => void press('👍').dispatchEvent(pinch));
    expect(api.input, 'two fingers').not.toHaveBeenCalled();
    expect(panel()).not.toBeNull();
    const start = Object.assign(new Event('touchstart', { bubbles: true, cancelable: true }), { touches: finger(1) });
    await act(async () => void press('👍').dispatchEvent(start));
    expect(api.input).toHaveBeenCalledTimes(1);
    expect(panel()).toBeNull();
    expect(start.defaultPrevented, 'the click of the touch would land under the panel').toBe(true);
  });

  it('a press sends the quote and the emoji with the reaction, takes the selection, and leaves the draft, the focus and the field as they were', async () => {
    geometry();
    const { app, api } = setup();
    await mount(app);
    area().value = 'a draft';
    await act(async () => void area().dispatchEvent(new Event('input', { bubbles: true })));
    area().focus();
    await select(textNode('All tests pass.'), 4, 9);
    const down = new PointerEvent('pointerdown', { bubbles: true, cancelable: true });
    await act(async () => void press('👍').dispatchEvent(down));
    expect(down.defaultPrevented, 'keeps the focus and the selection').toBe(true);
    // iOS clears the selection before the click: the panel stays for it.
    document.getSelection()!.removeAllRanges();
    await act(async () => void document.dispatchEvent(new Event('selectionchange')));
    expect(panel()).not.toBeNull();
    await act(async () => void press('👍').click());
    expect(api.input).toHaveBeenCalledTimes(1);
    expect(api.input).toHaveBeenCalledWith('s1', '> tests\n\n👍 — Done', expect.any(String), [], { emoji: '👍', meaning: 'Done', quiet: false, seq: 2, quote: 'tests', at: 3, len: 5 });
    expect(panel()).toBeNull();
    expect(document.getSelection()!.rangeCount).toBe(0);
    expect(area().value).toBe('a draft');
    expect(document.activeElement).toBe(area());
    // The line stands at the bottom at once, a clock for its time, not a bubble; the piece is marked.
    expect($('.rx-line .rx-chip')!.textContent).toBe('👍');
    expect($('.rx-line .msg-sending')).not.toBeNull();
    expect($('.msg-pending .msg-bubble')).toBeNull();
    expect(root.querySelector('.msg-agent .rx-tint')!.textContent).toBe('tests');
  });

  describe('on any text of the feed (SPEC 0.360)', () => {
    const fixture = (name: string, side: 'asker' | 'helper') =>
      (JSON.parse(readFileSync(join(import.meta.dirname, 'fixtures', name), 'utf8'))[side] as unknown[]).map((e) => parseEvent(e));
    const call = (seq: number, callId: string, tool: string, args: object) =>
      ev('event.tool.call', seq, (e) => (e.payload = { call_id: callId, tool, args_preview: JSON.stringify(args) }));
    const result = (seq: number, callId: string, text: string, patch: (p: any) => void = () => {}) =>
      ev('event.tool.result', seq, (e) => ((e.payload = { call_id: callId, result_preview: text, error: false }), patch(e.payload)));
    /** The text node of `scope` that holds `part`, and where in it `part` starts and ends. */
    const within = (part: string, scope = '.feed'): [Node, number, number] => {
      const w = document.createTreeWalker($(scope)!, NodeFilter.SHOW_TEXT);
      for (let n = w.nextNode(); n; n = w.nextNode()) {
        const i = n.textContent!.indexOf(part);
        if (i >= 0) return [n, i, i + part.length];
      }
      throw new Error(`no text with «${part}»`);
    };
    const pick = async (part: string, scope?: string) => {
      const [node, from, to] = within(part, scope);
      await selectRange([node, from], [node, to]);
      return reactionTarget($('.chat'));
    };

    it('takes a piece of the owner\'s own message', async () => {
      geometry();
      const { app, api } = setup();
      await mount(app);
      await select(textNode('Run the tests', '.msg-user'), 0, 3);
      expect(panel()).not.toBeNull();
      await act(async () => void press('👍').click());
      expect(api.input.mock.calls[0][4]).toMatchObject({ seq: 1, quote: 'Run', at: 0, len: 3 });
      expect($('.msg-user .msg-text .rx-tint')!.textContent).toBe('Run');
    });

    it('takes a piece of a message sent to another session, counted in its text, and tints it there', async () => {
      geometry();
      const { app, api } = setup({ history: fixture('t51-exchange.json', 'asker') });
      await mount(app);
      expect($('.relay-out [data-rx-text]')).not.toBeNull();
      const [node, from, to] = within('checking', '.relay-out');
      await select(node, from, to);
      expect(panel()).not.toBeNull();
      await act(async () => void press('👍').click());
      expect(api.input.mock.calls[0][4]).toMatchObject({ seq: 6, quote: 'checking', at: quoteKey('Hi! This is esp/session-4, we are ').length, len: 8 });
      expect($('.relay-out .rx-tint')!.textContent).toBe('checking');
    });

    it('takes the reply of another session and a send that went with a reply, each by its own event, and no selection across them', async () => {
      const { app } = setup({ history: fixture('t51-reply-send.json', 'helper') });
      await mount(app);
      const reply = await pick('don', '.relay-out');
      expect([reply?.seq, reply?.quote]).toEqual([5, 'don']);
      const joined = await pick('fix', '.relay-out');
      expect([joined?.seq, joined?.quote, joined?.at]).toEqual([3, 'fix', 0]);
      const [d, df] = within('done', '.relay-out');
      const [f, , ft] = within('fixed', '.relay-out');
      await selectRange([d, df], [f, ft]);
      expect(reactionTarget($('.chat')), 'across the reply and its send').toBeNull();
    });

    describe('with several texts in one element', () => {
      const MAIN = 'Main reply text.';
      const SENT = 'Joined send text.';
      const asked = [
        said(1, 'Ask it'),
        call(2, 'k1', 'mcp__hqc__hqc_ask', { session: 'other/one', text: 'Question?' }),
        result(3, 'k1', '', (p) => (p.result_preview = JSON.stringify({ from: 'other/one', reply: `${MAIN}\n\n--- sent with hqc_send while answering ---\n${SENT}` }))),
      ];

      it('takes the text the selection starts in, counting in it alone', async () => {
        const { app } = setup({ history: asked });
        await mount(app);
        expect(root.querySelectorAll('.relay-in [data-rx-text]').length).toBe(2);
        const second = await pick('send', '.relay-in .relay-sep ~ .text');
        // The two texts are one run: the first one's letters and digits count in `at`.
        expect([second?.seq, second?.quote, second?.at]).toEqual([3, 'send', quoteKey(MAIN).length + quoteKey('Joined ').length]);
        const first = await pick('reply', '.relay-in');
        expect([first?.seq, first?.at]).toEqual([3, quoteKey('Main ').length]);
        // From the line between them: the first text after the start.
        const [sep] = within('sent with hqc_send while answering', '.relay-in');
        const [text, , end] = within('Joined', '.relay-in .relay-sep ~ .text');
        await selectRange([sep, 0], [text, end]);
        const bridged = reactionTarget($('.chat'));
        expect([bridged?.quote, bridged?.at]).toEqual(['Joined', quoteKey(MAIN).length]);
        // Out of the first text into the second one: no piece.
        const [one] = within('Main', '.relay-in');
        await selectRange([one, 2], [text, end]);
        expect(reactionTarget($('.chat')), 'across the texts').toBeNull();
      });

      it('draws a mark in the text where its place says, else where its piece stands nearest to its place', async () => {
        const react = (seq: number, quote: string, at: number, own: number) => reacted(own, { ...REACTION, seq, quote, at, len: quoteKey(quote).length });
        // "text" stands in both texts: at its place in the second, then at no place (the first).
        const history = [...asked, react(3, 'Joined', 0, 4), react(3, 'text', quoteKey(MAIN).length + quoteKey('Joined send ').length, 5), react(3, 'reply', 99, 6)];
        const { app } = setup({ history });
        await mount(app);
        const [main, sent] = [...root.querySelectorAll<HTMLElement>('.relay-in [data-rx-text]')];
        expect([...main.querySelectorAll('.rx-tint')].map((t) => t.textContent)).toEqual(['reply']);
        expect([...sent.querySelectorAll('.rx-tint')].map((t) => t.textContent)).toEqual(['Joined', 'text']);
        expect(root.querySelectorAll('.relay-in .rx-chip').length).toBe(3);
        expect(domKey(main)).toBe(quoteKey(MAIN));
        expect(domKey(sent)).toBe(quoteKey(SENT));
      });
    });

    it('goes from the line of a reaction to the piece in the text it is in: a sent message, the second text of a reply, a result', async () => {
      const set: Record<string, Range[]> = {};
      vi.stubGlobal('CSS', { highlights: { set: (n: string, h: { ranges: Range[] }) => (set[n] = h.ranges), delete: () => {} } });
      vi.stubGlobal('Highlight', class { ranges: Range[]; constructor(...r: Range[]) { this.ranges = r; } });
      Element.prototype.scrollIntoView = () => {};
      const react = (seq: number, quote: string, at: number, own: number) => reacted(own, { ...REACTION, seq, quote, at, len: quoteKey(quote).length });
      const history = [
        said(1, 'Ask it'),
        call(2, 'k1', 'mcp__hqc__hqc_ask', { session: 'other/one', text: 'Question?' }),
        result(3, 'k1', '', (p) => (p.result_preview = JSON.stringify({ from: 'other/one', reply: 'Main reply text.\n\n--- sent with hqc_send while answering ---\nJoined send text.' }))),
        call(4, 'b1', 'Bash', { command: 'ls' }),
        result(5, 'b1', 'listing of files'),
        react(3, 'Joined', 0, 6),
        react(5, 'files', quoteKey('listing of ').length, 7),
        react(2, 'Question', 0, 8),
      ];
      const { app } = setup({ history });
      await mount(app);
      const frags = [...root.querySelectorAll<HTMLElement>('.rx-frag')];
      expect(frags.length).toBe(3);
      for (const [i, within_] of [
        [0, '.relay-in .relay-sep ~ .text'],
        [1, '.tool-row-body'],
        [2, '.relay-out'],
      ] as const) {
        await act(async () => void $('.tool-group-head')?.click());
        await act(async () => void frags[i].click());
        const range = set['quote-jump'].at(-1)!;
        expect(range.toString(), String(i)).toBe(['Joined', 'files', 'Question'][i]);
        expect(range.startContainer.parentElement!.closest(within_), String(i)).not.toBeNull();
      }
    });

    describe('where a piece is drawn when an event has more than one place for it', () => {
      const react = (seq: number, quote: string, at: number, own: number) => reacted(own, { ...REACTION, seq, quote, at, len: quoteKey(quote).length });

      it('counts an owner\'s message with a quote in the middle as one text: the second of two equal words, after the quote, is the one tinted', async () => {
        const { app } = setup({ history: [said(1, 'see foo\n> quoted\nfoo again'), react(1, 'foo', quoteKey('see foo').length, 2)] });
        await mount(app);
        const tints = [...root.querySelectorAll('.msg-user .msg-text .rx-tint')];
        expect(tints.map((t) => t.textContent)).toEqual(['foo']);
        expect(tints[0].previousSibling!.textContent, 'after the quote, not "see "').toBe('\n');
        expect(tints[0].nextElementSibling!.className).toBe('rx-chips');
        // The same count as the DOM walk makes over the message.
        expect(domKey($('.msg-text')!)).toBe(quoteKey('see foo' + 'foo again'));
      });

      it('draws an agent\'s mark on a peer message whose quote holds Markdown marks the text does not show, where its place says', async () => {
        const list = '1. Run tests\n2. Fix bug';
        const history = [
          ev('event.peer.message', 2, (e) => {
            e.payload = { from_session_id: 's2', from: 'hqc/session-9', text: list, mode: 'send' };
            delete e.delivery;
          }),
          ev('event.agent.reaction', 3, (e) => (e.payload = { seq: 2, from_session_id: 's9', from: 'hqc/session-1', emoji: '👍', quote: list, at: 0, len: quoteKey('Run tests Fix bug').length })),
        ];
        const { app } = setup({ history });
        await mount(app);
        expect($('.relay-in .rx-tint'), 'tinted').not.toBeNull();
        expect($('.relay-in .rx-chip')!.textContent).toBe('👍');
      });

      // The question's and the first option's letters and digits, before the second option.
      const ASKED_AT = quoteKey('Merge the branch?').length + quoteKey('Merge').length;
      const asked = (...marks: ReturnType<typeof reacted>[]) => [
        ev('event.clarify.request', 2, (e) => {
          e.payload = {
            request_id: 'req-9',
            questions: [{ id: 'q1', text: 'Merge the branch?', options: ['Merge', 'Merge and delete it'] }],
          };
        }),
        ...marks,
      ];

      it('draws a mark in the option where its piece stands at its place, not in the question or the option that has the same word at the same place of its own', async () => {
        const { app } = setup({ history: asked(react(2, 'Merge', ASKED_AT, 3)) });
        await mount(app);
        const labels = [...root.querySelectorAll<HTMLElement>('.choice-label')];
        expect(labels.map((l) => [...l.querySelectorAll('.rx-tint')].map((t) => t.textContent))).toEqual([[], ['Merge']]);
        // The question's own text starts with "Merge" too: the piece stands after it.
        expect(root.querySelector('.question-text .rx-tint')).toBeNull();
      });

      it('puts the tint and the jump in the same text when the count has drifted: the occurrence nearest to its place, in both', async () => {
        const set: Record<string, Range[]> = {};
        vi.stubGlobal('CSS', { highlights: { set: (n: string, h: { ranges: Range[] }) => (set[n] = h.ranges), delete: () => {} } });
        vi.stubGlobal('Highlight', class { ranges: Range[]; constructor(...r: Range[]) { this.ranges = r; } });
        Element.prototype.scrollIntoView = () => {};
        const { app } = setup({ history: asked(react(2, 'Merge', ASKED_AT, 3)) });
        await mount(app);
        // Picking the first option turns it into a field: its letters leave the count.
        await act(async () => void root.querySelectorAll<HTMLInputElement>('label.choice input')[0].click());
        const labels = [...root.querySelectorAll<HTMLElement>('label.choice')];
        expect(labels[0].querySelector('input[type="text"], textarea'), 'the first option is a field now').not.toBeNull();
        expect(root.querySelector('.question-text .rx-tint'), 'not in the question').toBeNull();
        expect([...labels[1].querySelectorAll('.rx-tint')].map((t) => t.textContent)).toEqual(['Merge']);
        await act(async () => void $('.rx-frag')!.click());
        const range = set['quote-jump'].at(-1)!;
        expect(range.toString()).toBe('Merge');
        expect(range.startContainer.parentElement!.closest('label.choice'), 'the jump is in the same option').toBe(labels[1]);
      });

      it('takes a piece selected in the second option for that option, counting in it alone', async () => {
        const { app } = setup({ history: asked() });
        await mount(app);
        const [node, from, to] = within('Merge', '.choice:nth-of-type(2) .choice-label');
        await selectRange([node, from], [node, to]);
        const t = reactionTarget($('.chat'));
        // The question's letters and digits and the first option's come before it.
        expect([t?.seq, t?.quote, t?.at]).toEqual([2, 'Merge', ASKED_AT]);
      });

      it('goes from the line of the reaction to the option it stands in', async () => {
        const set: Record<string, Range[]> = {};
        vi.stubGlobal('CSS', { highlights: { set: (n: string, h: { ranges: Range[] }) => (set[n] = h.ranges), delete: () => {} } });
        vi.stubGlobal('Highlight', class { ranges: Range[]; constructor(...r: Range[]) { this.ranges = r; } });
        Element.prototype.scrollIntoView = () => {};
        const { app } = setup({ history: asked(react(2, 'Merge', ASKED_AT, 3)) });
        await mount(app);
        await act(async () => void $('.rx-frag')!.click());
        const range = set['quote-jump'].at(-1)!;
        expect(range.toString()).toBe('Merge');
        expect(range.startContainer.parentElement!.closest('.choice')!.textContent).toContain('and delete it');
      });
    });

    it('takes the error text and the text of a result as the two texts of one holder, counted as one run', async () => {
      const history = [
        said(1, 'Go'),
        call(2, 'b1', 'Bash', { command: 'ls' }),
        result(3, 'b1', 'listing failed halfway', (p) => ((p.error = true), (p.error_text = 'Exit code one'))),
      ];
      const { app } = setup({ history });
      await mount(app);
      await act(async () => void $('.tool-group-head')!.click());
      expect(root.querySelectorAll('.tool-row-body [data-rx-seq="3"]').length, 'one holder').toBe(1);
      const err = await pick('code', '.error-text');
      const res = await pick('failed', 'pre[data-rx-text="3"]');
      expect([err?.seq, err?.quote, err?.at]).toEqual([3, 'code', quoteKey('Exit ').length]);
      expect([res?.seq, res?.quote, res?.at]).toEqual([3, 'failed', quoteKey('Exit code one').length + quoteKey('listing ').length]);
      const [a, af] = within('code', '.error-text');
      const [b, , bt] = within('failed', 'pre[data-rx-text="3"]');
      await selectRange([a, af], [b, bt]);
      expect(reactionTarget($('.chat')), 'across the two').toBeNull();
    });

    it('draws the mark of a piece of the result in the result and not in the error text that has the same word at the same place', async () => {
      const history = [
        said(1, 'Go'),
        call(2, 'b1', 'Bash', { command: 'ls' }),
        result(3, 'b1', 'Exit again', (p) => ((p.error = true), (p.error_text = 'Exit code one'))),
        reacted(4, { ...REACTION, seq: 3, quote: 'Exit', at: quoteKey('Exit code one').length, len: 4 }),
      ];
      const { app } = setup({ history });
      await mount(app);
      await act(async () => void $('.tool-group-head')!.click());
      expect($('.error-text .rx-tint')).toBeNull();
      expect($('pre[data-rx-text="3"] .rx-tint, .rx-chips-line .rx-chip'), 'in the result, as a chip after the block').not.toBeNull();
    });

    describe('the lines of the feed that are text', () => {
      const react = (seq: number, quote: string, at: number, own: number) => reacted(own, { ...REACTION, seq, quote, at, len: quoteKey(quote).length });

      it('draws a mark on a piece of a goal\'s reason in the reason, not in its words that have the same word at the same place', async () => {
        const words = 'Goal could not be achieved';
        const goal = ev('event.system.goal', 2, (e) => (e.payload = { code: 'goal', text: words, goal: { condition: 'c', state: 'failed', reason: 'Goal check says the kiln is cold' } }));
        const { app } = setup({ history: [said(1, 'Go'), goal, react(2, 'Goal', quoteKey(words).length, 3)] });
        await mount(app);
        const tints = [...root.querySelectorAll('.line-goal-failed .rx-tint')];
        expect(tints.map((t) => t.textContent)).toEqual(['Goal']);
        expect(tints[0].closest('.goal-reason'), 'in the reason').not.toBeNull();
        // And a selection in the reason counts the words before it.
        const t = await pick('kiln', '.goal-reason');
        expect([t?.seq, t?.at]).toEqual([2, quoteKey(words).length + quoteKey('Goal check says the ').length]);
      });

      it('takes a piece of the detail of a status error and of the message of an approver\'s answer', async () => {
        const status = ev('event.status', 2, (e) => (e.payload = { state: 'error', detail: 'Hub says the kiln is cold' }));
        const answer = ev('event.approval.response.approver', 3, (e) => {
          e.payload.message = 'Denied because the kiln is cold';
          delete e.payload.stopped;
        });
        const { app } = setup({ history: [said(1, 'Go'), status, answer] });
        await mount(app);
        const s = await pick('kiln', '.line-status');
        expect([s?.seq, s?.quote, s?.at]).toEqual([2, 'kiln', quoteKey('Hub says the ').length]);
        const a = await pick('kiln', '.line-approval');
        expect([a?.seq, a?.quote, a?.at]).toEqual([3, 'kiln', quoteKey('Denied because the ').length]);
      });
    });

    it('draws the mark of a reply with one text and a formula in its quote, as the jump finds it', async () => {
      const history = [
        said(1, 'Ask it'),
        call(2, 'k1', 'mcp__hqc__hqc_ask', { session: 'other/one', text: 'Question?' }),
        result(3, 'k1', '', (p) => (p.result_preview = JSON.stringify({ from: 'other/one', reply: 'The sum $x^2$ here.' }))),
        // The quote holds the formula's letters, which the text's count leaves out.
        reacted(4, { ...REACTION, seq: 3, quote: 'sum x^2', at: quoteKey('The ').length, len: quoteKey('sum x^2').length }),
      ];
      const { app } = setup({ history });
      await mount(app);
      expect($('.relay-in .rx-tint'), 'tinted').not.toBeNull();
    });

    it('does not toggle an option when a drag that selected some of its text ends in a click on its label', async () => {
      const { app } = setup({
        history: [
          ev('event.clarify.request', 2, (e) => {
            e.payload = { request_id: 'req-9', questions: [{ id: 'q1', text: 'Merge the branch?', options: ['Merge', 'Merge and delete it'] }] };
          }),
        ],
      });
      await mount(app);
      const click = () => {
        const e = new MouseEvent('click', { bubbles: true, cancelable: true });
        [...root.querySelectorAll<HTMLElement>('label.choice')][1].querySelector('.choice-label')!.dispatchEvent(e);
        return e.defaultPrevented;
      };
      const [node, from, to] = within('delete', 'label.choice:nth-of-type(2)');
      await selectRange([node, from], [node, to]);
      expect(click(), 'a selection inside the label').toBe(true);
      await selectRange([textNode('Merge', '.choice'), 0], [textNode('Merge', '.choice'), 3]);
      // The click of a choice (it turns the option into a field of its own, as a choice does).
      expect(click(), 'a selection in another option: the click is a choice').toBe(false);
    });

    it('takes the arguments and the result of a call, each by its own event', async () => {
      geometry();
      const history = [said(1, 'Go'), call(2, 'b1', 'Bash', { command: 'ls kiln-notes' }), result(3, 'b1', 'listing of files')];
      const { app, api } = setup({ history });
      await mount(app);
      await act(async () => void $('.tool-group-head')!.click());
      const args = await pick('kiln', '[data-rx-text="2"]');
      expect([args?.seq, args?.quote]).toEqual([2, 'kiln']);
      const [node, from, to] = within('listing', '[data-rx-text="3"]');
      await selectRange([node, from], [node, to]);
      const shown = reactionTarget($('.chat'));
      expect([shown?.seq, shown?.quote, shown?.at]).toEqual([3, 'listing', 0]);
      await select(node, from, to);
      await act(async () => void press('👍').click());
      expect(api.input.mock.calls[0][4]).toMatchObject({ seq: 3, quote: 'listing' });
      // A block of text is not cut into tinted pieces: the chip stands after it.
      expect($('.tool-row-body .rx-chips-line .rx-chip')!.textContent).toBe('👍');
    });
  });

  describe('on a thinking and on a subagent\'s report', () => {
    const THINK = 'Weighing the glaze against the second firing.';
    const REPORT = 'The report says the kiln held its temperature.';
    // A task's line shows a text of one line whole, with no open text to react on.
    const TASK_REPORT = `${REPORT}\n\nThe second firing is next.`;
    const call = (seq: number, callId: string, tool: string, args: object) =>
      ev('event.tool.call', seq, (e) => (e.payload = { call_id: callId, tool, args_preview: JSON.stringify(args) }));
    const result = (seq: number, callId: string, text: string) =>
      ev('event.tool.result', seq, (e) => (e.payload = { call_id: callId, result_preview: text, error: false }));
    const note = (seq: number, text: string, callId?: string) =>
      ev('event.system.task_notification', seq, (e) => (e.payload = { text, code: 'task_notification', status: 'completed', ...(callId ? { call_id: callId } : {}) }));
    const thought = ev('event.agent.thinking', 3, (e) => (e.payload.text = THINK));
    const asked = [said(1, 'Go'), thought, agent(4, 'Done.')];

    it('shows the panel over a piece of the open text of a stored thinking, and sends the reaction with its seq and place in the text', async () => {
      geometry();
      const { app, api } = setup({ history: asked });
      await mount(app);
      // Folded, its line is no text of the thinking.
      await select(textNode(THINK, '.thinking-peek'), 0, 7);
      expect(panel(), 'the folded line').toBeNull();
      await act(async () => void $('.thinking summary')!.click());
      await select(textNode(THINK, '.thinking-text'), 13, 18);
      expect(panel()).not.toBeNull();
      await act(async () => void press('❓').click());
      const at = quoteKey(THINK.slice(0, 13)).length;
      expect(api.input).toHaveBeenCalledWith('s1', '> glaze\n\n❓ — Explain, I did not understand', expect.any(String), [], {
        emoji: '❓',
        meaning: 'Explain, I did not understand',
        quiet: false,
        seq: 3,
        quote: 'glaze',
        at,
        len: 5,
      });
      // The piece is tinted in the thinking, its chip after it, the text is unchanged.
      expect($('.thinking-text .rx-tint')!.textContent).toBe('glaze');
      expect($('.thinking-text .rx-tint + .rx-chips')!.textContent).toBe('❓');
      expect(domKey($('.thinking-text')!)).toBe(quoteKey(THINK));
    });

    it('is not shown on a thinking being written, nor where the chat has no input', async () => {
      geometry();
      const { app } = setup({ history: asked });
      await mount(app);
      await act(async () => subscriber!.onEvent(ev('event.agent.delta', 0, (e) => ((e.payload.text = 'Writing a thought now'), (e.payload.thinking = true), delete e.seq))));
      await act(async () => void [...root.querySelectorAll<HTMLElement>('.thinking summary')].at(-1)!.click());
      await select(textNode('Writing a thought now'), 0, 7);
      expect(panel(), 'being written').toBeNull();
      render(null, root);
      const locked = setup({ state: 'locked_vscode', history: asked });
      await mount(locked.app);
      await act(async () => void $('.thinking summary')!.click());
      await select(textNode(THINK, '.thinking-text'), 13, 18);
      expect(panel(), 'no input').toBeNull();
    });

    it('takes a piece of a thinking inside a folded run of calls', async () => {
      geometry();
      const history = [said(1, 'Go'), call(2, 'c1', 'Bash', { command: 'ls' }), result(3, 'c1', 'ok'), ev('event.agent.thinking', 4, (e) => (e.payload.text = THINK)), call(5, 'c2', 'Bash', { command: 'pwd' }), result(6, 'c2', '/'), agent(7, 'Done.')];
      const { app, api } = setup({ history });
      Object.assign(app, { thinkingName: () => 'folded' });
      await mount(app);
      await act(async () => void $('.tool-group-head')!.click());
      await act(async () => void $('.tool-group-body .thinking summary')!.click());
      await select(textNode(THINK, '.tool-group-body .thinking-text'), 13, 18);
      expect(panel()).not.toBeNull();
      await act(async () => void press('👍').click());
      expect(api.input.mock.calls[0][4]).toMatchObject({ seq: 4, quote: 'glaze' });
      expect($('.tool-group-body .thinking-text .rx-tint')!.textContent).toBe('glaze');
    });

    it('takes a piece of a thinking inside a folded run of thinking only, which opens straight into its text', async () => {
      geometry();
      const { app, api } = setup({ history: asked });
      Object.assign(app, { thinkingName: () => 'folded' });
      await mount(app);
      await act(async () => void $('.tool-group-head')!.click());
      await select(textNode(THINK, '.tool-group-body .thinking-text'), 13, 18);
      expect(panel()).not.toBeNull();
      await act(async () => void press('👍').click());
      expect(api.input.mock.calls[0][4]).toMatchObject({ seq: 3, quote: 'glaze' });
      expect($('.tool-group-body .thinking-text .rx-tint')!.textContent).toBe('glaze');
    });

    it('takes a piece of the open text of the end card of a background subagent, and of a foreground one by its result', async () => {
      geometry();
      for (const [history, seq] of [
        [[said(1, 'Go'), call(2, 'a1', 'Agent', { description: 'Check the kiln' }), note(3, REPORT, 'a1')], 3],
        [[said(1, 'Go'), call(2, 'a1', 'Agent', { description: 'Check the kiln' }), result(3, 'a1', REPORT)], 3],
      ] as const) {
        const { app, api } = setup({ history: [...history] });
        await mount(app);
        // Folded, only its one-line peek stands there.
        expect($('.subagent-end-text')).toBeNull();
        await act(async () => void $('.subagent-end .subagent-head')!.click());
        await select(textNode(REPORT, '.subagent-end-text'), 4, 10);
        expect(panel(), String(history[2].type)).not.toBeNull();
        await act(async () => void press('👍').click());
        expect(api.input.mock.calls[0][4]).toMatchObject({ seq, quote: 'report', at: quoteKey('The ').length });
        expect($('.subagent-end-text .rx-tint')!.textContent).toBe('report');
        render(null, root);
      }
    });

    it('takes a piece of the open text of a background task\'s line whose subagent call is not loaded', async () => {
      geometry();
      const { app, api } = setup({ history: [said(1, 'Go'), note(2, TASK_REPORT)] });
      await mount(app);
      expect($('details.line-system-task_notification[data-rx-seq]')).not.toBeNull();
      // Closed: the text is in the DOM, off the screen, and takes no reaction.
      await select(textNode(REPORT, '.fold-text'), 4, 10);
      expect(panel(), 'closed').toBeNull();
      await act(async () => void ($('details.line-system-task_notification') as HTMLDetailsElement).setAttribute('open', ''));
      await select(textNode(REPORT, '.fold-text'), 4, 10);
      expect(panel()).not.toBeNull();
      await act(async () => void press('👍').click());
      expect(api.input.mock.calls[0][4]).toMatchObject({ seq: 2, quote: 'report' });
      expect($('.fold-text .rx-tint')!.textContent).toBe('report');
    });

    it('is not shown on the head of the end card', async () => {
      geometry();
      const { app } = setup({ history: [said(1, 'Go'), call(2, 'a1', 'Agent', { description: 'Check the kiln' }), note(3, REPORT, 'a1')] });
      await mount(app);
      await act(async () => void $('.subagent-end .subagent-head')!.click());
      await select(textNode('Check the kiln'), 0, 5);
      expect(panel(), 'the head').toBeNull();
    });
    describe('its line, from a reaction on a thinking or a subagent\'s report', () => {
      const highlights = () => {
        const set: Record<string, Range[]> = {};
        vi.stubGlobal('CSS', { highlights: { set: (n: string, h: { ranges: Range[] }) => (set[n] = h.ranges), delete: () => {} } });
        vi.stubGlobal('Highlight', class { ranges: Range[]; constructor(...r: Range[]) { this.ranges = r; } });
        Element.prototype.scrollIntoView = () => {};
        return set;
      };
      const react = (seq: number, quote: string, at: number, own = 9) => reacted(own, { ...REACTION, seq, quote, at, len: quoteKey(quote).length });

      it('opens the end card and shows the piece in its text, not the same word in its head', async () => {
        const set = highlights();
        const history = [said(1, 'Go'), call(2, 'a1', 'Agent', { description: 'report' }), note(3, REPORT, 'a1'), react(3, 'report', quoteKey('The ').length)];
        const { app } = setup({ history });
        await mount(app);
        expect($('.subagent-end-text')).toBeNull();
        await act(async () => void $('.rx-frag')!.click());
        expect($('.subagent-end-text'), 'opened').not.toBeNull();
        const range = set['quote-jump'][0];
        expect(range.toString()).toBe('report');
        expect(range.startContainer.parentElement!.closest('.subagent-end-text'), 'in the report').not.toBeNull();
      });

      it('opens the folded run and the thinking in it', async () => {
        const set = highlights();
        const history = [
          said(1, 'Go'),
          call(2, 'c1', 'Bash', { command: 'ls' }),
          result(3, 'c1', 'ok'),
          ev('event.agent.thinking', 4, (e) => (e.payload.text = THINK)),
          call(5, 'c2', 'Bash', { command: 'pwd' }),
          result(6, 'c2', '/'),
          agent(7, 'Done.'),
          react(4, 'glaze', quoteKey('Weighing the ').length),
        ];
        const { app } = setup({ history });
        Object.assign(app, { thinkingName: () => 'folded' });
        await mount(app);
        expect($('.tool-group-body')).toBeNull();
        await act(async () => void $('.rx-frag')!.click());
        expect($('.tool-group-body .thinking[open]'), 'run and thinking opened').not.toBeNull();
        const range = set['quote-jump'][0];
        expect(range.toString()).toBe('glaze');
        expect(range.startContainer.parentElement!.closest('.thinking-text'), 'in the thinking').not.toBeNull();
      });

      it('opens a folded run of thinking only to the quote in the thought', async () => {
        const set = highlights();
        const { app } = setup({ history: [...asked, react(3, 'glaze', quoteKey('Weighing the ').length, 10)] });
        Object.assign(app, { thinkingName: () => 'folded' });
        await mount(app);
        expect($('.tool-group-body')).toBeNull();
        await act(async () => void $('.rx-frag')!.click());
        expect($('.tool-group-body .thinking[open]'), 'run and thinking opened').not.toBeNull();
        const range = set['quote-jump'][0];
        expect(range.toString()).toBe('glaze');
        expect(range.startContainer.parentElement!.closest('.thinking-text'), 'in the thinking').not.toBeNull();
      });

      it('opens a task line and a thinking of its own', async () => {
        const set = highlights();
        const { app } = setup({ history: [said(1, 'Go'), note(2, TASK_REPORT), ev('event.agent.thinking', 3, (e) => (e.payload.text = THINK)), react(2, 'report', quoteKey('The ').length), react(3, 'glaze', quoteKey('Weighing the ').length, 10)] });
        await mount(app);
        const frags = [...root.querySelectorAll<HTMLElement>('.rx-frag')];
        await act(async () => void frags[0].click());
        expect(set['quote-jump'][0].toString()).toBe('report');
        // The open text, not the same word in the line's one-line peek.
        expect(set['quote-jump'][0].startContainer.parentElement!.closest('.fold-text'), 'in the open text').not.toBeNull();
        expect(($('details.line-system-task_notification') as HTMLDetailsElement).open).toBe(true);
        await act(async () => void frags[1].click());
        expect(set['quote-jump'][0].toString()).toBe('glaze');
        expect(set['quote-jump'][0].startContainer.parentElement!.closest('.thinking-text'), 'in the thinking').not.toBeNull();
        expect(($('.thinking') as HTMLDetailsElement).open).toBe(true);
      });
    });

  });

  it('every emoji sends its own text, the second on the same piece joining the first one\'s chips', async () => {
    geometry();
    const { app, api } = setup();
    await mount(app);
    for (const [i, emoji] of ['👎', '✋', '❓', '👌'].entries()) {
      // The piece again, now in the tint a reaction made of it, a chip after it.
      await select(i ? textNode('paragraph') : textNode('Second paragraph here.'), i ? 0 : 7, i ? 9 : 16);
      // The press takes the selection away on a timer, after the chat has drawn the tint: the next
      // piece is selected once it has.
      await act(async () => {
        press(emoji).click();
        await sleep(0);
      });
    }
    expect(api.input.mock.calls.map((c) => [c[1], c[4].emoji])).toEqual([
      ['> paragraph\n\n👎 — Done badly: I disagree with the decision', '👎'],
      ['> paragraph\n\n✋ — Stop doing this, it is garbage', '✋'],
      ['> paragraph\n\n❓ — Explain, I did not understand', '❓'],
      ['> paragraph\n\n👌 — Noted: do not remind me of it again, I remember', '👌'],
    ]);
    expect(api.input.mock.calls[0][4]).toEqual({ emoji: '👎', meaning: 'Done badly: I disagree with the decision', quiet: false, seq: 4, quote: 'paragraph', at: 6, len: 9 });
    expect([...root.querySelectorAll('.msg-agent .rx-chips')].map((c) => c.textContent)).toEqual(['👎✋❓👌']);
    expect(root.querySelectorAll('.rx-line').length).toBe(4);
  });

  it('shows the owner\'s own list, each emoji with its meaning as its tooltip, and sends the meaning with it', async () => {
    geometry();
    const own: ReactionOption[] = [
      { emoji: '🤡', meaning: 'This is a clown show', quiet: false },
      { emoji: '🙈', meaning: 'Seen, no answer needed', quiet: true },
    ];
    const { app, api } = setup({ reactions: own });
    await mount(app);
    await select(textNode('All tests pass.'), 4, 9);
    expect([...root.querySelectorAll('.rx-em')].map((b) => [b.textContent, b.getAttribute('title'), b.getAttribute('aria-label')])).toEqual([
      ['🤡', 'This is a clown show', 'This is a clown show'],
      ['🙈', 'Seen, no answer needed', 'Seen, no answer needed'],
    ]);
    await act(async () => void press('🙈').click());
    expect(api.input).toHaveBeenCalledWith('s1', '> tests\n\n🙈 — Seen, no answer needed', expect.any(String), [], { ...own[1], seq: 2, quote: 'tests', at: 3, len: 5 });
    // The line of the reaction and the mark carry the meaning.
    expect($('.rx-line .rx-chip')!.getAttribute('title')).toBe('Seen, no answer needed');
    expect($('.msg-agent .rx-chip')!.getAttribute('title')).toMatch(/^Seen, no answer needed · you/);
  });

  it('reads the list from the hub each time it comes: what another device changed shows', async () => {
    geometry();
    const { app, api } = setup();
    const changed: ReactionOption[] = [{ emoji: '🤡', meaning: 'This is a clown show', quiet: false }];
    const me = vi.fn(async () => ({ ...app.me!, reactions: changed }));
    Object.assign(api, { me });
    await mount(app);
    await select(textNode('All tests pass.'), 4, 9);
    await act(async () => void (await sleep(0)));
    expect(me).toHaveBeenCalledTimes(1);
    expect([...root.querySelectorAll('.rx-em')].map((b) => b.textContent)).toEqual(['🤡']);
  });

  it('stands at the selection when the list read again from the hub was empty before', async () => {
    geometry();
    const { app, api } = setup({ reactions: [] });
    const me = vi.fn(async () => ({ ...app.me!, reactions: [{ emoji: '🤡', meaning: 'This is a clown show', quiet: false }] }));
    Object.assign(api, { me });
    await mount(app);
    await select(textNode('All tests pass.'), 4, 9);
    await act(async () => void (await sleep(0)));
    expect([...root.querySelectorAll('.rx-em')].map((b) => b.textContent)).toEqual(['🤡']);
    // Over the piece (300 - 8 up), as the geometry above places it.
    expect(panel()!.style.top).toBe(`${300 - 8 - 0}px`);
  });

  it('has no panel when the owner took every reaction out of the list', async () => {
    geometry();
    const { app } = setup({ reactions: [] });
    await mount(app);
    await select(textNode('All tests pass.'), 4, 9);
    expect(panel()).toBeNull();
  });

  it('keeps the reaction when a failed send is tried again', async () => {
    geometry();
    const { app, api } = setup();
    api.input.mockRejectedValueOnce(new Error('down'));
    await mount(app);
    await select(textNode('All tests pass.'), 4, 9);
    await act(async () => void press('👍').click());
    await vi.waitFor(() => expect($('.send-alert')).not.toBeNull());
    expect($('.rx-line')).not.toBeNull();
    expect(root.querySelector('.msg-agent .rx-tint'), 'a failed one marks nothing').toBeNull();
    await act(async () => void $('.btn-resend')!.click());
    expect(api.input).toHaveBeenCalledTimes(2);
    expect(api.input.mock.calls[1][4]).toEqual(REACTION);
  });

  describe('its line', () => {
    const REACTED = [
      ...HISTORY,
      reacted(6, REACTION),
      reacted(7, { emoji: '👌', meaning: 'Noted', quiet: true, seq: 4, quote: 'Second paragraph', at: 0, len: 15 }, (e) => ((e.payload.quiet = true), (e.payload.joined_after = 5), (e.delivery = 'delivered'))),
      said(8, 'first typed'),
    ];

    it('is one line in place of the bubble: the emoji, the start of the piece, no turn, the time; no message buttons, not a swipe', async () => {
      const { app } = setup({ history: REACTED });
      await mount(app);
      const lines = [...root.querySelectorAll('.rx-line')];
      expect(lines.length).toBe(2);
      expect(lines[0].querySelector('.rx-chip')!.textContent).toBe('👍');
      expect(lines[0].querySelector('.rx-chip')!.getAttribute('title')).toBe('Done');
      expect(lines[0].querySelector('.rx-frag')!.textContent).toBe('«tests»');
      expect(lines[0].querySelector('.rx-quiet')).toBeNull();
      expect(lines[0].querySelector('.msg-time time')).not.toBeNull();
      expect(lines[1].querySelector('.rx-chip')!.textContent).toBe('👌');
      expect(lines[1].querySelector('.rx-quiet')!.textContent).toBe('no turn');
      expect(lines[1].querySelector('.rx-quiet')!.getAttribute('title')).toBe('The agent reads it with your next message');
      for (const line of lines) {
        expect(line.querySelector('.msg-buttons, button.btn-copy, .msg-bubble')).toBeNull();
        expect(line.closest('.feed-block')!.classList.contains('feed-swipe')).toBe(false);
      }
      // The control: the owner's own message is a bubble, which a swipe quotes.
      expect($('.msg-user .msg-bubble')).not.toBeNull();
      expect([...root.querySelectorAll('.feed-swipe .msg-user')].length).toBeGreaterThan(0);
    });

    it('marks the pieces in the agent\'s text: a tint and a chip with the time', async () => {
      const { app } = setup({ history: REACTED });
      await mount(app);
      const first = $('.feed-block[data-seq="2"] .rx-tint')!;
      expect(first.textContent).toBe('tests');
      expect(first.nextElementSibling!.querySelector('.rx-chip')!.textContent).toBe('👍');
      expect(first.nextElementSibling!.querySelector('.rx-chip')!.getAttribute('title')).toMatch(/^Done · you, \d\d:\d\d$/);
      const second = $('.feed-block[data-seq="4"] .rx-tint')!;
      expect(second.textContent).toBe('Second paragraph');
      expect(second.nextElementSibling!.textContent).toBe('👌');
    });

    it('goes to the text on a press of the piece\'s start', async () => {
      const { app } = setup({ history: REACTED });
      await mount(app);
      expect($('.feed-block.is-found')).toBeNull();
      await act(async () => void $('.rx-frag')!.click());
      expect($('.feed-block[data-seq="2"]')!.classList.contains('is-found')).toBe(true);
      await act(async () => void root.querySelectorAll<HTMLElement>('.rx-frag')[1].click());
      expect($('.feed-block[data-seq="2"]')!.classList.contains('is-found')).toBe(false);
      expect($('.feed-block[data-seq="4"]')!.classList.contains('is-found')).toBe(true);
    });

    it('is left out of what ArrowUp brings back', async () => {
      const { app } = setup({ history: REACTED });
      await mount(app);
      app.chat('s1').timeline.addPending('op1', '> tests\n\n❓', undefined, { ...REACTION, emoji: '❓', meaning: 'Explain, I did not understand' });
      await act(async () => {});
      const key = (k: string) => act(async () => void area().dispatchEvent(new KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true })));
      await key('ArrowUp');
      expect(area().value).toBe('first typed');
      await key('ArrowUp');
      // The oldest typed message is the first one, which is no text of the owner's: nothing further.
      expect(area().value).toBe('Run the tests');
      await key('ArrowUp');
      expect(area().value).toBe('Run the tests');
    });
  });

  describe('on the text of a Markdown file unfolded in its card', () => {
    const PLAN = '# Plan\n\nFire it twice.';
    const SAID = 'Fire it twice, see the plan.';
    const attached = (seq: number, id: string) =>
      ev('event.attachment', seq, (e) => (e.payload = { artifact_id: id, kind: 'file', name: `${id}.md` }));
    const mine = said(1, SAID, (e) => (e.payload.artifact_ids = ['plan']));
    const HISTORY = [mine, agent(2, 'Done.')];
    /** A reaction on 'Fire it twice' of the plan, which the owner's message has too. */
    const ON_FILE: Reaction = { ...REACTION, seq: 1, artifact_id: 'plan', quote: 'Fire it twice', at: quoteKey('Plan').length, len: 11 };

    /** The chat over a hub that has the files `texts` by id (a text of null does not load), each
     *  asked for when the test lets it be: `record` and `text` open the gate of each. */
    async function open(
      history: HqcEvent[],
      texts: Record<string, string | null> = { plan: PLAN },
      holding?: 'record' | 'text',
      state?: Parameters<typeof setupChat>[0],
    ) {
      const highlighted: Record<string, Range[]> = {};
      vi.stubGlobal('CSS', { highlights: { set: (n: string, h: { ranges: Range[] }) => (highlighted[n] = h.ranges), delete: () => {} } });
      vi.stubGlobal('Highlight', class { ranges: Range[]; constructor(...r: Range[]) { this.ranges = r; } });
      Element.prototype.scrollIntoView = () => {};
      const gates: Record<'record' | 'text', (() => void)[]> = { record: [], text: [] };
      const held = { record: holding === 'record', text: holding === 'text' };
      const gate = (kind: 'record' | 'text') => (held[kind] ? new Promise<void>((r) => gates[kind].push(r)) : Promise.resolve());
      const fetchImpl = vi.fn(async (url: string) => {
        await gate('text');
        const text = texts[url.split('/').pop()!];
        return text === null ? new Response('x', { status: 500 }) : new Response(text);
      });
      vi.stubGlobal('fetch', fetchImpl);
      const made = setup({ history, state });
      Object.assign(made.api, {
        artifact: vi.fn(async (id: string) => {
          await gate('record');
          return { id, kind: 'file', name: `${id}.md`, mime: '', size: 10, sha256: '', created_at: '' };
        }),
        artifactLink: vi.fn(async (id: string) => ({ url: `https://files.test/${id}`, expires_at: new Date(Date.now() + 600_000).toISOString() })),
      });
      Object.assign(made.app, { artifactCache: memoryArtifactCache() });
      await mount(made.app);
      await settle();
      return {
        ...made,
        fetchImpl,
        highlighted,
        hold: (kind: 'record' | 'text') => (held[kind] = true),
        release: async (kind: 'record' | 'text') => {
          held[kind] = false;
          gates[kind].splice(0).forEach((r) => r());
          await settle();
        },
      };
    }
    const settle = async () => {
      for (let i = 0; i < 6; i++) await act(async () => void (await sleep(0)));
    };
    const unfold = async (id: string) => {
      await act(async () => void $(`[data-file="${id}"] .attachment-head`)!.click());
      await settle();
    };
    const click = async (sel: string) => {
      await act(async () => void $(sel)!.click());
      await settle();
    };
    const pickIn = async (scope: string, part: string) => {
      const w = document.createTreeWalker($(scope)!, NodeFilter.SHOW_TEXT);
      for (let n = w.nextNode(); n; n = w.nextNode()) {
        const i = n.textContent!.indexOf(part);
        if (i < 0) continue;
        await selectRange([n, i], [n, i + part.length]);
        return reactionTarget($('.chat'));
      }
      throw new Error(`no text with «${part}»`);
    };
    /** The highlighted piece, when it stands in the file `id`. */
    const jumpedTo = (highlighted: Record<string, Range[]>, id: string) => {
      const range = highlighted['quote-jump']?.[0];
      return range?.startContainer.parentElement!.closest(`[data-rx-file="${id}"]`) ? range.toString() : undefined;
    };

    it('takes a piece of the file by its id, counted in the file alone, in a message with a text of its own', async () => {
      geometry();
      const { api } = await open(HISTORY);
      await unfold('plan');
      const target = await pickIn('.msg-user .attachment-text', 'twice');
      expect([target?.seq, target?.artifact_id, target?.at, target?.len]).toEqual([1, 'plan', quoteKey('Plan Fire it').length, 5]);
      const text = await pickIn('.msg-user .msg-text', 'twice');
      expect([text?.seq, text?.artifact_id, text?.at]).toEqual([1, undefined, quoteKey('Fire it').length]);
      await select(textNode('Fire it twice.', '.attachment-text'), 8, 13);
      await act(async () => void press('👍').click());
      expect(api.input.mock.calls[0][4]).toMatchObject({ seq: 1, artifact_id: 'plan', quote: 'twice' });
    });

    it('takes a piece of the file of an attachment, of a message from another session and of a reply', async () => {
      const call = ev('event.tool.call', 4, (e) => (e.payload = { call_id: 'k', tool: 'mcp__hqc__hqc_ask', args_preview: '{"session":"other/one","text":"Plan?"}' }));
      const reply = ev('event.tool.result', 5, (e) => (e.payload = { call_id: 'k', error: false, result_preview: JSON.stringify({ from: 'other/one', reply: 'Here.', files: [{ name: 'reply.md', artifact_id: 'reply', kind: 'file' }] }) }));
      const peer = ev('event.peer.message', 3, (e) => (e.payload.artifact_ids = ['peer']));
      await open([said(1, 'Go'), attached(2, 'own'), peer, call, reply], { own: PLAN, peer: PLAN, reply: PLAN });
      for (const [id, seq] of [['own', 2], ['peer', 3], ['reply', 5]] as const) {
        await unfold(id);
        const target = await pickIn(`[data-file="${id}"] .attachment-text`, 'twice');
        expect([target?.seq, target?.artifact_id], id).toEqual([seq, id]);
      }
    });

    it('keeps the marks of the message\'s text and of its file apart', async () => {
      await open([...HISTORY, reacted(3, ON_FILE), reacted(4, { ...ON_FILE, emoji: '👎', artifact_id: undefined, quote: 'see the plan', at: quoteKey('Fire it twice').length, len: 10 })]);
      await unfold('plan');
      const tints = (sel: string) => [...root.querySelectorAll(`${sel} .rx-tint`)].map((t) => t.textContent);
      const chips = (sel: string) => [...root.querySelectorAll(`${sel} .rx-chip`)].map((t) => t.textContent);
      expect(tints('.msg-user .msg-text')).toEqual(['see the plan']);
      expect(chips('.msg-user .msg-text')).toEqual(['👎']);
      expect(tints('.attachment-text')).toEqual(['Fire it twice']);
      expect(chips('.attachment-text')).toEqual(['👍']);
    });

    for (const waits of ['nothing', 'record', 'text'] as const) {
      it(`goes from the line of a reaction into the folded card and finds the piece (on its way: ${waits})`, async () => {
        // The record is asked for as the chat opens, so it is held from before.
        const made = await open([...HISTORY, reacted(3, ON_FILE)], undefined, waits === 'record' ? waits : undefined);
        if (waits === 'text') made.hold('text');
        await click('.rx-frag');
        if (waits !== 'nothing') {
          expect(made.highlighted['quote-jump']).toBeUndefined();
          expect($('.feed-block.is-found')).toBeNull();
          await made.release(waits);
        }
        expect($('.attachment-head')!.getAttribute('aria-expanded')).toBe('true');
        expect(jumpedTo(made.highlighted, 'plan')).toBe('Fire it twice');
        expect($('.feed-block.is-found')).toBeNull();
      });
    }

    it('takes no reaction where the chat has no input, and still goes to the piece of one', async () => {
      geometry();
      const made = await open([...HISTORY, reacted(3, ON_FILE)], undefined, undefined, 'locked_vscode');
      await click('.rx-frag');
      expect(jumpedTo(made.highlighted, 'plan')).toBe('Fire it twice');
      expect(await pickIn('.msg-user .attachment-text', 'twice')).toBeNull();
    });

    it('ends the jump on the message when the file does not load', async () => {
      const made = await open([...HISTORY, reacted(3, ON_FILE)], { plan: null });
      made.hold('text');
      await click('.rx-frag');
      expect($('.feed-block.is-found')).toBeNull();
      await made.release('text');
      expect($('.attachment-text, .card-attachment .error-text')!.textContent).toContain('HTTP 500');
      expect($('.feed-block[data-seq="1"]')!.classList.contains('is-found')).toBe(true);
      // Done: a later render of the chat does not take it up again.
      $('.feed-block.is-found')!.classList.remove('is-found');
      await act(async () => made.app.chat('s1').timeline.addPending('op', 'next'));
      await settle();
      expect($('.feed-block.is-found')).toBeNull();
    });

    it('goes from a quote to the piece of a file, unfolding its card', async () => {
      // The agent wrote the file itself: its text is in the call's arguments too.
      const wrote = ev('event.tool.call', 1, (e) => (e.payload = { call_id: 'w', tool: 'Write', args_preview: JSON.stringify({ file_path: '/w/plan.md', content: PLAN }) }));
      const made = await open([wrote, attached(2, 'old'), attached(3, 'plan'), said(4, '> Fire it twice.\n\nWhy?')], {
        old: 'Nothing here.',
        plan: PLAN,
      });
      await click('.msg-user blockquote.msg-quote');
      expect($('[data-file="plan"] .attachment-head')!.getAttribute('aria-expanded')).toBe('true');
      expect($('[data-file="old"] .attachment-head')!.getAttribute('aria-expanded')).toBe('false');
      expect(jumpedTo(made.highlighted, 'plan')).toBe('Fire it twice');
    });
  });

  describe('a piece placed by what the DOM walk counted', () => {
    const FORMULA = 'Value $x^2$ then the end of it.';
    const KILN = 'The kiln fired, then the kiln cooled, and the kiln rests.';

    it('marks a piece that holds a formula, selected across it, in the text it was selected in', async () => {
      geometry();
      const { app, api } = setup({ history: [said(1, 'go'), agent(2, FORMULA)] });
      await mount(app);
      await selectRange([textNode('Value '), 0], [textNode(' then the end of it.'), 5]);
      await act(async () => void (await sleep(300)));
      const target = reactionTarget($('.chat'))!;
      // The quote has the formula's text in it, the walk does not count it.
      expect(quoteKey(target.quote).length).toBeGreaterThan(target.len);
      expect([target.at, target.len]).toEqual([0, quoteKey('Value then').length]);
      await act(async () => void press('👍').click());
      expect(api.input.mock.calls[0][4]).toMatchObject({ at: 0, len: target.len, quote: target.quote });
      const tints = [...root.querySelectorAll('.msg-agent .rx-tint')].map((t) => t.textContent);
      expect(tints).toEqual(['Value ', ' then']);
      expect(root.querySelector('.msg-agent .md-math')!.closest('.rx-tint')).toBeNull();
      expect(root.querySelector('.msg-agent .rx-tint:last-of-type + .rx-chips, .msg-agent .rx-tint + .rx-chips')).not.toBeNull();
    });

    it('goes, from the line of a reaction on the third of three equal words, to the third', async () => {
      geometry();
      const set: Record<string, Range[]> = {};
      vi.stubGlobal('CSS', { highlights: { set: (n: string, h: { ranges: Range[] }) => (set[n] = h.ranges), delete: () => {} } });
      vi.stubGlobal('Highlight', class { ranges: Range[]; constructor(...r: Range[]) { this.ranges = r; } });
      Element.prototype.scrollIntoView = () => {};
      const { app, api } = setup({ history: [said(1, 'go'), agent(2, KILN)] });
      await mount(app);
      const third = KILN.lastIndexOf('kiln');
      await select(textNode(KILN), third, third + 4);
      await act(async () => void press('👌').click());
      expect(api.input.mock.calls[0][4]).toMatchObject({ quote: 'kiln', at: quoteKey(KILN.slice(0, third)).length, len: 4 });
      // The mark stands at the third.
      expect($('.msg-agent .rx-tint')!.previousSibling!.textContent).toBe(KILN.slice(0, third));
      await act(async () => void $('.rx-frag')!.click());
      const range = set['quote-jump'][0];
      expect(range.toString()).toBe('kiln');
      // The one inside the tint, which stands at the third (the first is in the text before it).
      expect(range.startContainer.parentElement!.classList.contains('rx-tint'), 'the third, not the first').toBe(true);
      vi.unstubAllGlobals();
    });
  });
});
