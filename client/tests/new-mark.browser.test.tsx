// Where the chat stands with the line "New" (SPEC §6): the line at the top of the window, 8 px below
// its edge, or the feed at its bottom when what came after the line fits; held there while the
// history above and the images load, until the owner scrolls. Measured in a real browser, Chromium
// and WebKit, with the real styles (`npm run test:browser`; happy-dom has no layout).

import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { page } from 'vitest/browser';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { memoryArtifactCache } from '../src/artifactcache';
import { memoryHistoryCache } from '../src/historycache';
import { parseEvent, type HqcEvent } from '../src/proto';
import { applyLook, applyTheme } from '../src/theme';
import type { SessionSubscriber } from '../src/ws';
import { renderChat, setupChat } from './chat-harness';
import '../src/styles.css';

/** An event of s1 as the hub sends it, a second after the one before. */
const event = (seq: number, type: string, payload: object, author: 'user' | 'agent' = 'agent') =>
  parseEvent({
    session_id: 's1',
    event_id: `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, '0')}`,
    seq,
    ts: new Date(Date.parse('2026-12-28T10:00:00Z') + seq * 1000).toISOString(),
    author: { kind: author, id: author === 'user' ? '0199f3a2-7c10-7000-8000-0000000000aa' : 's1' },
    type,
    payload,
    ...(author === 'user' ? { delivery: 'delivered', delivered_at: '2026-12-28T10:00:01Z' } : {}),
  });
const PARAGRAPH = 'the build broke on the power nets of the import, so each net is listed with its pins, checked against the schematic and fixed where it went to the wrong pad.';
/** An answer of `n` paragraphs, each a few lines at any width. */
const answer = (seq: number, n = 2) =>
  event(seq, 'agent.message', { text: Array.from({ length: n }, (_, i) => `Answer ${seq}, paragraph ${i + 1}: ${PARAGRAPH}`).join('\n\n'), final: true });
const answers = (from: number, to: number, n = 2) => Array.from({ length: to - from + 1 }, (_, i) => answer(from + i, n));
const image = (seq: number) => event(seq, 'attachment', { artifact_id: `image-${seq}`, kind: 'image', name: `shot-${seq}.png` });

/** An image 300 px high, which comes well after the chat has opened. */
const IMAGE_MS = 300;
let png: Blob;

let layout: HTMLElement | undefined;
let main: HTMLElement | undefined;
let sub: SessionSubscriber;

beforeAll(async () => {
  applyTheme(document.documentElement, 'teal', 'warm');
  await Promise.all(['400', '500', '600'].map((w) => document.fonts.load(`${w} 16px Inter`, 'Aя')));
  const canvas = Object.assign(document.createElement('canvas'), { width: 200, height: 300 });
  canvas.getContext('2d')!.fillRect(0, 0, 200, 300);
  png = await new Promise<Blob>((r) => canvas.toBlob((b) => r(b!), 'image/png'));
});

afterEach(() => {
  if (main) render(null, main);
  layout?.remove();
  layout = main = undefined;
  delete (document as { visibilityState?: unknown }).visibilityState;
  localStorage.clear();
  vi.unstubAllGlobals();
});

const frames = (ms = 50) => act(() => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r, ms)))));

interface Opened {
  feed: HTMLElement;
  api: ReturnType<typeof setupChat>['api'];
}

/** The chat of `history`, read up to `read`, as App.tsx lays a session out. `older`: resolves as an
 *  older page may come. `copy`: how much of the history the device has. */
async function open(
  history: HqcEvent[],
  read: number,
  { width = 1280, height = 800, look = 'spacious', focusSeq, older, copy }: { width?: number; height?: number; look?: 'compact' | 'spacious'; focusSeq?: number; older?: Promise<void>; copy?: number } = {},
): Promise<Opened> {
  await page.viewport(width, height);
  applyLook(document.documentElement, look, {});
  const phone = width < 900;
  layout = document.createElement('div');
  layout.id = 'app';
  layout.innerHTML = phone
    ? '<div class="layout layout-phone route-session"><main class="main"></main></div>'
    : '<div class="layout route-session"><nav class="rail"></nav><aside class="sidebar"></aside><main class="main"></main></div>';
  document.body.appendChild(layout);
  main = layout.querySelector<HTMLElement>('main')!;
  const { api, app } = setupChat('idle', { history, last_read_seq: read }, (s) => (sub = s));
  Object.assign(app, { artifactCache: memoryArtifactCache() });
  Object.assign(api, {
    artifact: async (id: string) => ({ id, kind: 'image', name: `${id}.png`, mime: 'image/png', size: png.size, sha256: '', created_at: '' }),
    artifactLink: async (id: string) => ({ url: `https://files.test/${id}`, expires_at: new Date(Date.now() + 600_000).toISOString() }),
  });
  const pages = api.eventsBefore.getMockImplementation()!;
  if (older)
    api.eventsBefore.mockImplementation(async (...a: Parameters<typeof pages>) => {
      if (a[1] !== undefined) await older;
      return pages(...a);
    });
  if (copy) {
    const device = memoryHistoryCache();
    await device.put('s1', history.slice(0, copy));
    Object.assign(app, { historyCache: () => device });
    api.eventsBefore.mockImplementation(async (...a: Parameters<typeof pages>) => {
      // After the copy is drawn.
      await new Promise((r) => setTimeout(r, 100));
      const p = await pages(...a);
      return { ...p, raw: p.events };
    });
  }
  vi.stubGlobal('fetch', async () => {
    await new Promise((r) => setTimeout(r, IMAGE_MS));
    return new Response(png);
  });
  app.sessions.set('s1', { ...app.sessions.get('s1')!, command_info: [] });
  await renderChat(app, main, { phone, focusSeq });
  await frames();
  return { feed: main.querySelector<HTMLElement>('.timeline')!, api };
}

const come = (...events: HqcEvent[]) => act(async () => events.forEach((e) => sub.onEvent(e)));
const show = async (visible: boolean) => {
  await act(async () => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: visible ? 'visible' : 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
  });
  await frames();
};
const line = () => main!.querySelector<HTMLElement>('.feed-new');
const block = (seq: number) => main!.querySelector<HTMLElement>(`.feed-block[data-seq="${seq}"]`)!;
const box = (el: Element) => el.getBoundingClientRect();
/** Where the line stands below the top of the feed's window. */
const lineTop = (feed: HTMLElement) => box(line()!).top - box(feed).top;
const below = (el: HTMLElement) => el.scrollHeight - el.scrollTop - el.clientHeight;
const atTop = (feed: HTMLElement) => expect(Math.abs(lineTop(feed) - 8), `the line ${lineTop(feed)} px below the window's top`).toBeLessThan(1.5);
/** Until the images of the feed near its window are drawn. */
async function imagesIn(n: number) {
  await vi.waitUntil(() => [...main!.querySelectorAll<HTMLImageElement>('.attachment-image img')].filter((i) => i.complete && i.naturalHeight).length >= n, { timeout: 5000 });
  await frames();
}

for (const width of [1280, 390])
  for (const look of ['compact', 'spacious'] as const)
    describe(`${width} px, ${look}`, () => {
      it('a long new part opens with the line at the top, over the feed’s width, in the gap between two blocks', async () => {
        const { feed } = await open(answers(1, 20), 12, { width, look });
        atTop(feed);
        expect(below(feed)).toBeGreaterThan(80);
        const l = line()!;
        expect((l.nextElementSibling as HTMLElement).dataset.seq).toBe('13');
        // The gap is the one between any two blocks.
        expect(box(block(13)).top - box(block(12)).bottom).toBeCloseTo(box(block(14)).top - box(block(13)).bottom, 1);
        expect(box(l).top).toBeGreaterThanOrEqual(box(block(12)).bottom - 0.1);
        expect(box(l).bottom).toBeLessThanOrEqual(box(block(13)).top + 0.1);
        const column = box(feed.querySelector('.feed')!);
        expect([box(l).left, box(l).right]).toEqual([column.left, column.right]);
        const unread = Object.assign(document.createElement('i'), { style: 'color: var(--unread)' });
        layout!.appendChild(unread);
        expect(getComputedStyle(l).color).toBe(getComputedStyle(unread).color);
        expect(getComputedStyle(l, '::before').content).toContain('New');
        // Nothing of it takes a press.
        expect(document.elementFromPoint(box(l).left + 4, (box(l).top + box(l).bottom) / 2)).not.toBe(l);
        // An answer that comes after does not pull it down.
        const scrolled = feed.scrollTop;
        await come(answer(21, 6));
        await frames();
        expect(block(21)).not.toBeNull();
        expect(feed.scrollTop).toBe(scrolled);
      });

      it('a short new part opens with the feed at its bottom, which it follows', async () => {
        const { feed } = await open([...answers(1, 12), answer(13, 1)], 12, { width, look });
        expect(below(feed)).toBeLessThan(2);
        expect(lineTop(feed)).toBeGreaterThan(100);
        expect((line()!.nextElementSibling as HTMLElement).dataset.seq).toBe('13');
        await come(...answers(14, 20));
        await frames();
        expect(below(feed)).toBeLessThan(2);
        expect(lineTop(feed)).toBeLessThan(0);
      });
    });

describe('the line above what is not drawn or not loaded', () => {
  it('opens there, with the blocks before it to scroll up to', async () => {
    const { feed, api } = await open(answers(1, 420), 50);
    await vi.waitUntil(line, { timeout: 5000 });
    await frames();
    expect(api.eventsBefore.mock.calls.map((c) => c.slice(1))).toEqual([
      [undefined, 100],
      [321, 1000],
    ]);
    atTop(feed);
    expect((line()!.nextElementSibling as HTMLElement).dataset.seq).toBe('51');
    expect(block(420)).not.toBeNull();
    expect(feed.scrollTop).toBeGreaterThan(400);
    expect(block(50)).not.toBeNull();
  });

  for (const copy of [undefined, 60])
    it(`with more after it than the chat draws by itself opens at the bottom${copy ? ', from a copy on the device too' : ''}`, async () => {
      const { feed, api } = await open(answers(1, 620), 50, { copy });
      await vi.waitUntil(() => api.eventsBefore.mock.calls.length > 1, { timeout: 5000 });
      await frames(300);
      expect(block(620)).not.toBeNull();
      expect(line()).toBeNull();
      expect(below(feed)).toBeLessThan(2);
      expect(main!.querySelectorAll('.feed-block').length).toBeLessThan(200);
    });

  it('a scroll or a press while the history down to it loads leaves the feed where it is', async () => {
    for (const how of ['scroll', 'press'] as const) {
      let come!: () => void;
      const { feed } = await open(answers(1, 300), 50, { older: new Promise<void>((r) => (come = r)) });
      expect(below(feed)).toBeLessThan(2);
      expect(line()).toBeNull();
      if (how === 'press') main!.querySelector('.composer-input')!.dispatchEvent(new KeyboardEvent('keydown', { key: 'a', bubbles: true }));
      else {
        await act(async () => void feed.dispatchEvent(new WheelEvent('wheel', { deltaY: -300, bubbles: true })));
        feed.scrollTop -= 300;
      }
      // Past the time the scroll takes to settle.
      await frames(500);
      const at = box(block(300)).top;
      come();
      await frames(200);
      expect(box(block(300)).top).toBeCloseTo(at, 0);
      // Scrolled up to, the line is there.
      for (let i = 0; i < 20 && !line(); i++) {
        feed.scrollTop = 0;
        await frames();
      }
      expect((line()!.nextElementSibling as HTMLElement).dataset.seq).toBe('51');
      render(null, main!);
      layout!.remove();
    }
  });

  it('a jump to an event goes to the event, and the line is drawn', async () => {
    const { feed } = await open(answers(1, 30), 8, { focusSeq: 20 });
    const found = main!.querySelector<HTMLElement>('.feed-block.is-found')!;
    expect(found.dataset.seq).toBe('20');
    const middle = (box(feed).top + box(feed).bottom) / 2;
    expect(Math.abs((box(found).top + box(found).bottom) / 2 - middle)).toBeLessThan(2);
    expect((line()!.nextElementSibling as HTMLElement).dataset.seq).toBe('9');
    // It stays there as the feed grows.
    const scrolled = feed.scrollTop;
    await come(answer(31));
    await frames();
    expect(feed.scrollTop).toBe(scrolled);
  });
});

describe('what loads once the chat stands at the line', () => {
  it('images above it do not push it away', async () => {
    const { feed } = await open([...answers(1, 8), image(9), image(10), ...answers(11, 20)], 10);
    atTop(feed);
    const height = feed.scrollHeight;
    await imagesIn(2);
    expect(feed.scrollHeight).toBeGreaterThan(height + 400);
    atTop(feed);
  });

  it('images after it that take the new part past the window leave it at the top', async () => {
    const { feed } = await open([...answers(1, 12), image(13), image(14), image(15)], 12);
    expect(below(feed)).toBeLessThan(2);
    expect(lineTop(feed)).toBeGreaterThan(100);
    await imagesIn(3);
    atTop(feed);
    expect(below(feed)).toBeGreaterThan(80);
  });

  it('nothing takes the owner back to it once they scrolled, by an input or not', async () => {
    for (const wheel of [true, false]) {
      const { feed } = await open([...answers(1, 8), image(9), image(10), ...answers(11, 30)], 10);
      atTop(feed);
      if (wheel) await act(async () => void feed.dispatchEvent(new WheelEvent('wheel', { deltaY: 900, bubbles: true })));
      feed.scrollTop += 900;
      await frames(500);
      await imagesIn(2);
      const read = box(block(25)).top;
      const scrolled = feed.scrollTop;
      await come(answer(31));
      await frames();
      expect(feed.scrollTop).toBe(scrolled);
      expect(box(block(25)).top).toBe(read);
      expect(lineTop(feed)).toBeLessThan(-500);
      render(null, main!);
      layout!.remove();
    }
  });
});

describe('back to a hidden page', () => {
  it('whose feed was at its bottom: the line goes to the top', async () => {
    const { feed } = await open(answers(1, 12), 12);
    expect(line()).toBeNull();
    expect(below(feed)).toBeLessThan(2);
    await show(false);
    await come(...answers(13, 20));
    await frames();
    expect(below(feed)).toBeLessThan(2);
    await show(true);
    atTop(feed);
    expect((line()!.nextElementSibling as HTMLElement).dataset.seq).toBe('13');
  });

  it('with a new part a little longer than the window: what comes then does not pull the feed to its bottom', async () => {
    const { feed: tall } = await open(answers(1, 20), 12);
    atTop(tall);
    const height = Math.round(800 + below(tall) - 40);
    render(null, main!);
    layout!.remove();
    const { feed } = await open(answers(1, 12), 12, { height });
    await show(false);
    await come(...answers(13, 20));
    await frames();
    await show(true);
    atTop(feed);
    expect(Math.abs(below(feed) - 40)).toBeLessThan(2);
    await come(answer(21));
    await frames();
    atTop(feed);
  });

  it('left at a short new part, the feed goes to the line of what came after it', async () => {
    const { feed } = await open([...answers(1, 12), answer(13, 1)], 12);
    expect(below(feed)).toBeLessThan(2);
    await show(false);
    await come(...answers(14, 20));
    await frames();
    await show(true);
    expect((line()!.nextElementSibling as HTMLElement).dataset.seq).toBe('14');
    atTop(feed);
  });

  it('whose feed was scrolled up: the line is drawn and the feed stays', async () => {
    const { feed } = await open(answers(1, 20), 20);
    await act(async () => void feed.dispatchEvent(new WheelEvent('wheel', { deltaY: -900, bubbles: true })));
    feed.scrollTop -= 900;
    await frames(500);
    const scrolled = feed.scrollTop;
    const read = box(block(15)).top;
    await show(false);
    await come(...answers(21, 26));
    await frames();
    await show(true);
    expect((line()!.nextElementSibling as HTMLElement).dataset.seq).toBe('21');
    expect(feed.scrollTop).toBe(scrolled);
    expect(box(block(15)).top).toBe(read);
  });
});

it('a selection over the line has no word of it', async () => {
  const { feed } = await open(answers(1, 20), 12);
  atTop(feed);
  const range = document.createRange();
  range.setStart(block(12), 0);
  range.setEnd(block(13), block(13).childNodes.length);
  document.getSelection()!.removeAllRanges();
  document.getSelection()!.addRange(range);
  const text = document.getSelection()!.toString();
  expect(text).toContain('Answer 12, paragraph 2');
  expect(text).toContain('Answer 13, paragraph 1');
  expect(text).not.toContain('New');
});
