// Reactions to pieces of an agent's text (SPEC 0.303) in a real browser, where the layout is: the
// panel of the reaction emoji stands over a word that was dragged with the mouse (a computer), and on
// the side of a selection where iOS's own menu is not (a phone: the upper half of the screen, the
// lower one, and the band between the two middles); a press sends the reaction, tints the piece,
// stands a chip right after it and puts a line at the feed's bottom. In Chromium and in WebKit,
// in both looks (`npm run test:browser`; happy-dom has no layout and no selection by the pointer).

import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { commands, page } from 'vitest/browser';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { noArtifactCache } from '../src/artifactcache';
import { parseEvent, type HqcEvent, type LookName, type Me, type ReactionOption, type Theme } from '../src/proto';
import { applyLook, applyTheme } from '../src/theme';
import { renderChat, setupChat } from './chat-harness';
import '../src/styles.css';

const at = (seq: number) => new Date(Date.parse('2026-11-28T10:00:00Z') + seq * 60_000).toISOString();
const id = (seq: number) => `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, '0')}`;
const event = (seq: number, type: string, payload: object, author: 'user' | 'agent' = 'agent') =>
  parseEvent({
    session_id: 's1',
    event_id: id(seq),
    seq,
    ts: at(seq),
    author: { kind: author, id: author === 'user' ? '0199f3a2-7c10-7000-8000-0000000000aa' : 's1' },
    type,
    payload,
    ...(author === 'user' ? { delivery: 'delivered', delivered_at: at(seq) } : {}),
  });

const WORD = 'glassy';
const FIRST = `The celadon tiles came out ${WORD}, with a soft green where the glaze pooled in the incised lines.`;
const OWNER = 'Fire the celadon tiles tonight and tell me how the glaze moved.';
const SESSION: HqcEvent[] = [
  event(1, 'user.message', { text: OWNER, artifact_ids: [] }, 'user'),
  event(2, 'agent.message', { text: `${FIRST}\n\nThe shino crawled on the north shelf, where the kiln runs cooler.`, final: true }),
];
// Thirty short paragraphs, one line each: a piece at every height of a phone's screen.
const LONG: HqcEvent[] = [
  event(1, 'user.message', { text: OWNER, artifact_ids: [] }, 'user'),
  event(2, 'agent.message', { text: Array.from({ length: 40 }, (_, i) => `Shelf ${i + 1} holds some ${['celadon', 'shino', 'tenmoku', 'ash'][i % 4]} test tile.`).join('\n\n'), final: true }),
];

const REPORT = 'The report says the kiln held its temperature all night, with no drift at the top shelf.';
const THOUGHT = 'Weighing the temperature drift against the second firing before I answer.';
const WITH_REPORT: HqcEvent[] = [
  event(1, 'user.message', { text: OWNER, artifact_ids: [] }, 'user'),
  event(2, 'tool.call', { call_id: 'a1', tool: 'Agent', args_preview: JSON.stringify({ description: 'Check the kiln' }) }),
  event(3, 'system', { code: 'task_notification', text: REPORT, status: 'completed', call_id: 'a1' }),
];
const WITH_THOUGHT: HqcEvent[] = [
  event(1, 'user.message', { text: OWNER, artifact_ids: [] }, 'user'),
  event(2, 'agent.thinking', { text: THOUGHT }),
  event(3, 'agent.message', { text: 'The drift was small.', final: true }),
];

let layout: HTMLElement | undefined;
let main: HTMLElement | undefined;
let api: ReturnType<typeof setupChat>['api'] & { input: ReturnType<typeof vi.fn> };

beforeAll(async () => {
  await Promise.all(['400', '500', '600'].map((w) => document.fonts.load(`${w} 16px Inter`, 'Aя')));
});

afterEach(() => {
  getSelection()?.removeAllRanges();
  if (main) render(null, main);
  layout?.remove();
  layout = main = undefined;
  localStorage.clear();
  vi.restoreAllMocks();
  // The own property a test put over the screen's height.
  Reflect.deleteProperty(window.screen, 'height');
});

const frames = () => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r, 50))));

async function open(history: HqcEvent[], width: number, height: number, look: LookName, theme: Theme = 'warm', reactions?: ReactionOption[]) {
  await page.viewport(width, height);
  applyTheme(document.documentElement, 'teal', theme);
  applyLook(document.documentElement, look, {});
  const phone = width < 900;
  layout = document.createElement('div');
  layout.id = 'app';
  layout.innerHTML = phone
    ? '<div class="layout layout-phone route-session"><main class="main"></main></div>'
    : '<div class="layout route-session"><nav class="rail"></nav><aside class="sidebar"></aside><main class="main"></main></div>';
  document.body.appendChild(layout);
  main = layout.querySelector<HTMLElement>('main')!;
  const made = setupChat('idle', { history });
  made.app.me = { reactions: reactions ?? OPTIONS } as Me;
  Object.assign(made.api, { input: vi.fn(() => new Promise(() => {})) });
  api = made.api as typeof api;
  Object.assign(made.app, { artifactCache: noArtifactCache });
  const s1 = { ...made.app.sessions.get('s1')!, command_info: [] };
  made.app.sessions.set('s1', s1);
  await renderChat(made.app, main, { phone });
  await frames();
  return main.querySelector<HTMLElement>('.timeline')!;
}

const textNode = (scope: Element, text: string) => {
  const w = document.createTreeWalker(scope, NodeFilter.SHOW_TEXT);
  for (let n = w.nextNode(); n; n = w.nextNode()) if (n.textContent!.includes(text)) return n as Text;
  throw new Error(`no text «${text}»`);
};
/** The rectangle of `word` in the text node holding it. */
const rectOf = (node: Text, word: string) => {
  const r = document.createRange();
  const i = node.data.indexOf(word);
  r.setStart(node, i);
  r.setEnd(node, i + word.length);
  return r.getBoundingClientRect();
};
const panel = () => main!.querySelector<HTMLElement>('.rx-panel');

// The owner's list as the hub gives it until it is changed (SPEC 0.306).
const OPTIONS: ReactionOption[] = [
  { emoji: '👍', meaning: 'Done', quiet: false },
  { emoji: '👎', meaning: 'Done badly: I disagree with the decision', quiet: false },
  { emoji: '✋', meaning: 'Stop doing this, it is garbage', quiet: false },
  { emoji: '❓', meaning: 'Explain, I did not understand', quiet: false },
  { emoji: '👌', meaning: 'Noted: do not remind me of it again, I remember', quiet: true },
];

const LOOKS: LookName[] = ['spacious', 'compact'];

for (const look of LOOKS)
  describe(`${look} · 1280 px`, { timeout: 40_000 }, () => {
    it('a word dragged with the mouse gets the panel over it at the release; a press sends the reaction, tints the word, stands a chip after it and a line at the bottom', async () => {
      const feed = await open(SESSION, 1280, 900, look);
      const node = textNode(feed, WORD);
      const word = rectOf(node, WORD);
      const y = word.top + word.height / 2;
      await commands.drag([
        { x: word.left + 1, y },
        { x: word.left + word.width / 2, y },
        { x: word.right - 1, y },
      ]);
      expect(getSelection()!.toString()).toBe(WORD);
      await frames();
      const bar = panel()!;
      expect(bar, 'the panel').not.toBeNull();
      const box = bar.getBoundingClientRect();
      // Over the word, 8 px up, centred on it, and not over it.
      expect(box.bottom).toBeLessThanOrEqual(word.top);
      expect(word.top - box.bottom).toBeCloseTo(8, 0);
      expect(box.left + box.width / 2).toBeCloseTo(word.left + word.width / 2, 0);
      expect(feed.getBoundingClientRect().top).toBeLessThan(box.top);
      expect([...bar.querySelectorAll('.rx-em')].map((b) => b.textContent)).toEqual(['👍', '👎', '✋', '❓', '👌']);
      expect(bar.querySelector('.rx-em')!.getBoundingClientRect().width).toBe(34);

      await act(async () => void bar.querySelector<HTMLElement>('.rx-em')!.click());
      await frames();
      expect(api.input).toHaveBeenCalledWith('s1', `> ${WORD}\n\n👍 — Done`, expect.any(String), [], { emoji: '👍', meaning: 'Done', quiet: false, seq: 2, quote: WORD, at: quoteLetters(FIRST.slice(0, FIRST.indexOf(WORD))), len: quoteLetters(WORD) });
      expect(panel()).toBeNull();
      expect(getSelection()!.rangeCount).toBe(0);
      // The word stays tinted and the chip stands right after it, on its line.
      const tint = main!.querySelector<HTMLElement>('.msg-agent .rx-tint')!;
      expect(tint.textContent).toBe(WORD);
      expect(getComputedStyle(tint).backgroundColor).not.toBe('rgba(0, 0, 0, 0)');
      const chip = main!.querySelector<HTMLElement>('.msg-agent .rx-chips')!;
      expect(tint.nextElementSibling).toBe(chip);
      const [t, c] = [tint.getBoundingClientRect(), chip.getBoundingClientRect()];
      expect(c.left - t.right).toBeGreaterThanOrEqual(0);
      expect(c.left - t.right).toBeLessThan(10);
      expect(Math.abs(c.top + c.height / 2 - (t.top + t.height / 2))).toBeLessThan(10);
      // Its line at the bottom of the feed, under the message, one line tall.
      const line = main!.querySelector<HTMLElement>('.rx-line')!;
      const message = main!.querySelector<HTMLElement>('.msg-agent')!.getBoundingClientRect();
      expect(line.getBoundingClientRect().top).toBeGreaterThanOrEqual(message.bottom);
      expect(line.getBoundingClientRect().height).toBeLessThan(40);
      expect(line.querySelector('.rx-frag')!.textContent).toBe(`«${WORD}»`);
    });

    for (const [name, history, toggle, root, text, seq] of [
      ['an open subagent report', WITH_REPORT, '.subagent-end .subagent-head', '.subagent-end-text', REPORT, 3],
      ['an open thinking', WITH_THOUGHT, '.thinking summary', '.thinking-text', THOUGHT, 2],
    ] as const)
      it(`${name}: a word dragged with the mouse gets the panel, a press sends the reaction with the event's seq, tints the word and stands a chip after it`, async () => {
        const feed = await open(history, 1280, 900, look);
        await act(async () => void main!.querySelector<HTMLElement>(toggle)!.click());
        await frames();
        const scope = main!.querySelector<HTMLElement>(root)!;
        const node = textNode(scope, 'temperature');
        const word = rectOf(node, 'temperature');
        const y = word.top + word.height / 2;
        await commands.drag([
          { x: word.left + 1, y },
          { x: word.left + word.width / 2, y },
          { x: word.right - 1, y },
        ]);
        expect(getSelection()!.toString()).toBe('temperature');
        await vi.waitFor(() => expect(panel(), 'the panel').not.toBeNull());
        await frames();
        const bar = panel()!;
        const box = bar.getBoundingClientRect();
        expect(box.bottom).toBeLessThanOrEqual(word.top);
        expect(box.left + box.width / 2).toBeCloseTo(word.left + word.width / 2, 0);
        expect(feed.getBoundingClientRect().top).toBeLessThan(box.top);
        await act(async () => void bar.querySelector<HTMLElement>('.rx-em')!.click());
        await frames();
        expect(api.input).toHaveBeenCalledWith('s1', '> temperature\n\n👍 — Done', expect.any(String), [], {
          emoji: '👍',
          meaning: 'Done',
          quiet: false,
          seq,
          quote: 'temperature',
          at: quoteLetters(text.slice(0, text.indexOf('temperature'))),
          len: quoteLetters('temperature'),
        });
        const tint = main!.querySelector<HTMLElement>(`${root} .rx-tint`)!;
        expect(tint.textContent).toBe('temperature');
        expect(getComputedStyle(tint).backgroundColor).not.toBe('rgba(0, 0, 0, 0)');
        const chip = main!.querySelector<HTMLElement>(`${root} .rx-chips`)!;
        expect(tint.nextElementSibling).toBe(chip);
        const [t, c] = [tint.getBoundingClientRect(), chip.getBoundingClientRect()];
        expect(c.left - t.right).toBeGreaterThanOrEqual(0);
        expect(c.left - t.right).toBeLessThan(10);
        expect(Math.abs(c.top + c.height / 2 - (t.top + t.height / 2))).toBeLessThan(10);
        expect(main!.querySelector('.rx-line .rx-frag')!.textContent).toBe('«temperature»');
      });

    // WebKit on a Mac, its selection cleared and then, before its next paint, the selected text
    // replaced, keeps painting the selection on what of that text stays; the Linux WebKit here paints
    // it right, so the order is what is checked: when the tinted piece comes the selection is not
    // cleared yet (replacing the text has collapsed it to a caret, which the panel takes away after).
    it('takes the selection away only after the piece is rendered tinted', async () => {
      const feed = await open(SESSION, 1280, 900, look);
      const word = rectOf(textNode(feed, WORD), WORD);
      const y = word.top + word.height / 2;
      await commands.drag([
        { x: word.left + 1, y },
        { x: word.right - 1, y },
      ]);
      await vi.waitFor(() => expect(panel(), 'the panel').not.toBeNull());
      let atTint: number | undefined;
      const watch = new MutationObserver(() => {
        if (atTint === undefined && feed.querySelector('.msg-agent .rx-tint')) atTint = getSelection()!.rangeCount;
      });
      watch.observe(feed, { childList: true, subtree: true });
      // Not in `act`: the chat renders when it would on a press, in a microtask.
      panel()!.querySelector<HTMLElement>('.rx-em')!.click();
      await frames();
      watch.disconnect();
      expect(atTint, 'ranges of the selection when the tinted piece came').toBe(1);
      expect(getSelection()!.rangeCount).toBe(0);
      expect(panel()).toBeNull();
    });

    for (const theme of ['warm', 'graphite_light'] as Theme[])
      it(`has the panel's box and the tint in the colours of the ${theme} theme`, async () => {
        const feed = await open(SESSION, 1280, 900, look, theme);
        const word = rectOf(textNode(feed, WORD), WORD);
        await commands.drag([
          { x: word.left + 1, y: word.top + word.height / 2 },
          { x: word.right - 1, y: word.top + word.height / 2 },
        ]);
        await frames();
        const style = getComputedStyle(panel()!);
        const probe = document.createElement('i');
        probe.style.background = 'var(--surface)';
        document.body.appendChild(probe);
        expect(style.backgroundColor).toBe(getComputedStyle(probe).backgroundColor);
        probe.remove();
        expect(style.borderTopWidth).toBe('1px');
        expect(style.borderRadius).toBe('10px');
        await act(async () => void panel()!.querySelector<HTMLElement>('.rx-em')!.click());
        await frames();
        expect(getComputedStyle(main!.querySelector('.rx-tint')!).backgroundColor).toMatch(/^(rgba|color)\(/);
      });

    it('scrolled out of the feed, the piece takes the panel with it', async () => {
      const feed = await open(LONG, 1280, 500, look);
      const row = [...feed.querySelectorAll('.msg-agent .md p')].at(-1)!;
      const node = textNode(row, 'test tile');
      const r = document.createRange();
      r.selectNodeContents(node);
      getSelection()!.removeAllRanges();
      getSelection()!.addRange(r);
      document.dispatchEvent(new Event('selectionchange'));
      await new Promise((res) => setTimeout(res, 400));
      expect(panel()!.hidden).toBe(false);
      feed.scrollTop = 0;
      await frames();
      expect(panel()!.hidden, 'the piece is out of the feed').toBe(true);
      feed.scrollTop = feed.scrollHeight;
      await frames();
      expect(panel()!.hidden).toBe(false);
    });
  });

/** The letters and digits of `text`, counted as the quote key does. */
function quoteLetters(text: string): number {
  return text.replace(/[^\p{L}\p{N}]/gu, '').length;
}

for (const look of LOOKS)
  describe(`${look} · 390 px`, { timeout: 40_000 }, () => {
    const SCREEN = 844;
    // iOS Safari at 390 × 844 with a bar at the bottom: the page's window is 44 px shorter than the screen.
    const VIEW = 800;

    /** The panel over a piece in each of the three places on a phone's screen. */
    async function pieceAt(feed: HTMLElement, from: number, to: number) {
      const rows = [...feed.querySelectorAll<HTMLElement>('.msg-agent .md p')];
      const row = rows.find((p) => {
        const b = p.getBoundingClientRect();
        const c = b.top + b.height / 2;
        return c > from && c < to;
      });
      expect(row, `a line between ${from} and ${to}`).toBeDefined();
      const node = textNode(row!, 'test tile');
      const word = rectOf(node, 'test tile');
      const r = document.createRange();
      r.setStart(node, node.data.indexOf('test tile'));
      r.setEnd(node, node.data.indexOf('test tile') + 9);
      getSelection()!.removeAllRanges();
      getSelection()!.addRange(r);
      document.dispatchEvent(new Event('selectionchange'));
      await new Promise((res) => setTimeout(res, 400));
      return { word, bar: panel()!.getBoundingClientRect() };
    }

    it('stands on the side of the piece where iOS has no menu: over a piece in the upper half of the screen, under one in the lower, over it and past the menu between the middles', async () => {
      Object.defineProperty(window.screen, 'height', { value: SCREEN, configurable: true });
      const feed = await open(LONG, 390, VIEW, look);
      // The middles: 422 (the screen's) and 378 (under a bar at the top, 44 px lower).
      const upper = await pieceAt(feed, 200, 340);
      expect(panel()!.classList.contains('rx-touch')).toBe(true);
      expect(upper.bar.bottom).toBeCloseTo(upper.word.top - 18, 0);
      const lower = await pieceAt(feed, 470, 700);
      expect(lower.bar.top).toBeCloseTo(lower.word.bottom + 18, 0);
      const between = await pieceAt(feed, 385, 415);
      expect(between.bar.bottom).toBeCloseTo(between.word.top - 60 - 18, 0);
      // The touch size.
      expect(lower.bar.height).toBeGreaterThan(40);
      expect(panel()!.querySelector('.rx-em')!.getBoundingClientRect().width).toBe(40);
      // Wholly on the screen, across too.
      expect(lower.bar.left).toBeGreaterThanOrEqual(0);
      expect(lower.bar.right).toBeLessThanOrEqual(390);
    });

    it('a list of twelve reactions wraps into rows inside the feed and the press of the last still sends it', async () => {
      Object.defineProperty(window.screen, 'height', { value: SCREEN, configurable: true });
      const twelve = Array.from({ length: 12 }, (_, i) => ({ emoji: String.fromCodePoint(0x1f600 + i), meaning: `Meaning ${i}`, quiet: false }));
      const feed = await open(LONG, 390, VIEW, look, 'warm', twelve);
      const { bar } = await pieceAt(feed, 200, 340);
      const buttons = [...panel()!.querySelectorAll<HTMLElement>('.rx-em')];
      expect(buttons).toHaveLength(12);
      const rows = new Set(buttons.map((b) => Math.round(b.getBoundingClientRect().top)));
      expect(rows.size, 'more than one row').toBeGreaterThan(1);
      const box = feed.getBoundingClientRect();
      expect(bar.left).toBeGreaterThanOrEqual(box.left);
      expect(bar.right).toBeLessThanOrEqual(box.right);
      for (const b of buttons) {
        const r = b.getBoundingClientRect();
        expect(r.right, 'inside the panel').toBeLessThanOrEqual(bar.right);
      }
      await act(async () => void buttons[11].click());
      expect(api.input).toHaveBeenCalledWith('s1', `> test tile\n\n${twelve[11].emoji} — Meaning 11`, expect.any(String), [], expect.objectContaining({ emoji: twelve[11].emoji, meaning: 'Meaning 11' }));
    });

    it('a press sends the reaction and leaves the field, with no keyboard to raise', async () => {
      Object.defineProperty(window.screen, 'height', { value: SCREEN, configurable: true });
      const feed = await open(LONG, 390, VIEW, look);
      await pieceAt(feed, 200, 340);
      const field = main!.querySelector<HTMLTextAreaElement>('.composer-input')!;
      await act(async () => void panel()!.querySelector<HTMLElement>('.rx-em:nth-child(4)')!.click());
      expect(api.input).toHaveBeenCalledWith('s1', '> test tile\n\n❓ — Explain, I did not understand', expect.any(String), [], expect.objectContaining({ emoji: '❓', seq: 2, quote: 'test tile' }));
      expect(document.activeElement).not.toBe(field);
      expect(field.value).toBe('');
    });
  });
