// A live card's frame (SPEC 0.313) in a real browser, Chromium and WebKit (the macOS app is a
// WKWebView, the iPhone Safari), at a computer's width and a phone's (`npm run test:browser`).
// The page is served as the hub serves it from its artifact domain: another origin of the same
// site, with the hub's CSP (`sandbox allow-scripts`, an opaque origin). The test page below
// answers each message of the client with `echo` (and `ack`), and does what a `cmd` value it
// is sent asks: report a height, many heights at once, or a press of a button (two at once).

import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { commands, page } from 'vitest/browser';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { ApiError } from '../src/api';
import type { AppState } from '../src/app';
import { parseEvent, type HqcEvent, type LiveCard, type Me } from '../src/proto';
import { applyLook, applyTheme } from '../src/theme';
import { SessionList } from '../src/ui/SessionList';
import { renderChat, setupChat } from './chat-harness';
import '../src/styles.css';

const PAGE = `<!doctype html><html><head><meta charset="utf-8"><style>html, body { margin: 0 }</style></head><body><div>card</div><script>
var q = new URLSearchParams(location.search);
var ack = q.get('ack') !== '0';
function up(m) { parent.postMessage(Object.assign({ hqc: 1 }, m), '*'); }
addEventListener('message', function (e) {
  var m = e.data;
  if (e.source !== parent || !m || m.hqc !== 1) return;
  up({ type: 'echo', m: m });
  if (ack) up({ type: 'ack' });
  if (m.type === 'init') up({ type: 'height', h: +(q.get('h') || 120) });
  var cmd = m.type === 'set' && typeof m.values.cmd === 'string' ? m.values.cmd.split(':') : [];
  if (cmd[0] === 'height') up({ type: 'height', h: +cmd[1] });
  if (cmd[0] === 'burst') { for (var i = 1; i <= 50; i++) up({ type: 'height', h: i }); up({ type: 'height', h: +cmd[1] }); }
  if (cmd[0] === 'press') up({ type: 'press', id: cmd[1] });
  if (cmd[0] === 'presses') for (var j = 1; j <= +cmd[1]; j++) up({ type: 'press', id: 'p' + j });
});
</script></body></html>`;

/** A page of another origin that posts as a card's page would: not the card's frame. */
const FOREIGN = `<!doctype html><script>
parent.postMessage({ hqc: 1, type: 'press', id: 'evil' }, '*');
parent.postMessage({ hqc: 1, type: 'height', h: 777 }, '*');
parent.postMessage({ hqc: 1, type: 'ack' }, '*');
</script>`;

let port = 0;
let foreignPort = 0;
beforeAll(async () => {
  applyTheme(document.documentElement, 'teal', 'warm');
  port = await commands.serveDocument('/card.html', PAGE, true, 0);
  foreignPort = await commands.serveDocument('/foreign.html', FOREIGN, true, 1);
});

/** What the card pages echoed of the client's messages, oldest first. */
let echoes: { type: string; [k: string]: unknown }[] = [];
const onEcho = (e: MessageEvent) => {
  if (e.data?.type === 'echo') echoes.push(e.data.m);
};
addEventListener('message', onEcho);

let layout: HTMLElement | undefined;
let main: HTMLElement | undefined;
afterEach(() => {
  if (main) render(null, main);
  layout?.remove();
  layout = main = undefined;
  document.querySelectorAll('iframe.foreign').forEach((f) => f.remove());
  echoes = [];
  localStorage.clear();
  sessionStorage.clear();
});

const event = (seq: number, type: string, payload: object, author: 'user' | 'agent' | 'system' = 'agent') =>
  parseEvent({
    session_id: 's1',
    event_id: `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, '0')}`,
    seq,
    ts: new Date(Date.parse('2026-12-02T10:00:00Z') + seq * 1000).toISOString(),
    author: author === 'user' ? { kind: 'user', id: '0199f3a2-7c10-7000-8000-0000000000aa' } : author === 'system' ? { kind: 'system' } : { kind: 'agent', id: 's1' },
    type,
    payload,
    ...(author === 'user' ? { delivery: 'delivered', delivered_at: '2026-12-02T10:00:01Z' } : {}),
  });

const card = (id: string, over: Partial<LiveCard> = {}): LiveCard => ({
  card_id: id,
  session_id: 's1',
  title: `Taxi ${id}`,
  artifact_id: `page-${id}`,
  values: { status: 'wait' },
  started_at: new Date(Date.now() - 5000).toISOString(),
  ...over,
});

const frames = () => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r, 50))));

/** The chat of s1 at `width` with `history`; each card's page is served with `query` of its
 *  artifact (`h` its height, `ack=0` a page that never acks). */
async function open(width: number, { history = [], query = {}, theme }: { history?: HqcEvent[]; query?: Record<string, string>; theme?: string } = {}) {
  await page.viewport(width, 800);
  applyLook(document.documentElement, 'spacious', {});
  const phone = width < 900;
  layout = document.createElement('div');
  layout.id = 'app';
  layout.innerHTML = phone
    ? '<div class="layout layout-phone route-session"><main class="main"></main></div>'
    : '<div class="layout route-session"><nav class="rail"></nav><aside class="sidebar"></aside><main class="main"></main></div>';
  document.body.appendChild(layout);
  main = layout.querySelector<HTMLElement>('main')!;
  const { app, api } = setupChat('idle', { history });
  const extra = api as unknown as Record<string, unknown>;
  extra.artifactLink = vi.fn(async (id: string) => ({
    url: `http://localhost:${port}/card.html?${new URLSearchParams(query[id] ?? '')}`,
    expires_at: '2099-01-01T00:00:00Z',
  }));
  const pressCard = vi.fn(async (_card: string, _id: string) => {});
  extra.pressCard = pressCard;
  extra.stopCard = vi.fn(async () => {});
  extra.setTheme = vi.fn(async (t: string) => ({ ...(app.me ?? {}), theme: t }) as Me);
  if (theme) localStorage.setItem('hqc.theme', theme);
  app.sessions.set('s1', { ...app.sessions.get('s1')!, command_info: [] });
  await renderChat(app, main, { phone });
  await frames();
  return { app, pressCard };
}

async function live(app: AppState, cards: LiveCard[]) {
  await act(async () => app.cards.set(cards));
}

const frameOf = (id: string) => main!.querySelector<HTMLIFrameElement>(`.livecard[data-card="${id}"] iframe.livecard-frame`);
const echoed = (type: string) => echoes.filter((m) => m.type === type);
const waitFor = <T,>(f: () => T) => vi.waitFor(f, { timeout: 8000, interval: 20 });

for (const width of [1280, 390])
  describe(`${width} px`, () => {
    it('init, set, press, pressed and theme pass between the frame and the client; the page acks each', async () => {
      const { app, pressCard } = await open(width, { query: { 'page-c1': 'h=180' } });
      await live(app, [card('c1')]);
      const init = await waitFor(() => {
        const [m] = echoed('init');
        expect(m).toBeDefined();
        return m as unknown as { values: object; theme: { vars: Record<string, string> }; live: boolean };
      });
      expect(init.values).toEqual({ status: 'wait' });
      expect(init.live).toBe(true);
      expect(init.theme.vars['--hqc-accent']).toBeTruthy();
      const darkBg = init.theme.vars['--hqc-bg'];
      // Its height, from the page.
      await waitFor(() => expect(frameOf('c1')!.style.height).toBe('180px'));

      // A change of the values goes to the page as it came, without a render of the chat.
      await act(async () => app.cards.apply('c1', { status: 'here', cmd: 'height:240' }, false));
      await waitFor(() => expect(echoed('set')).toEqual([{ hqc: 1, type: 'set', values: { status: 'here', cmd: 'height:240' }, full: false }]));
      await waitFor(() => expect(frameOf('c1')!.style.height).toBe('240px'));

      // A press of the page's button goes to the hub; the page hears whether it was taken.
      await act(async () => app.cards.apply('c1', { cmd: 'press:go' }, false));
      await waitFor(() => expect(echoed('pressed')).toEqual([{ hqc: 1, type: 'pressed', id: 'go', ok: true }]));
      expect(pressCard).toHaveBeenCalledWith('c1', 'go');
      expect(main!.querySelector('.livecard-note')).toBeNull();
      pressCard.mockRejectedValueOnce(new ApiError(409, 'worker offline'));
      await act(async () => app.cards.apply('c1', { cmd: 'press:again' }, false));
      await waitFor(() => expect(echoed('pressed').at(-1)).toEqual({ hqc: 1, type: 'pressed', id: 'again', ok: false }));
      // Only the session's state says "worker offline"; the note stays until the next press.
      await waitFor(() => expect([...main!.querySelectorAll('.livecard-note')].map((n) => n.textContent)).toEqual(['Press not delivered']));
      await act(async () => app.cards.apply('c1', { cmd: 'press:third' }, false));
      await waitFor(() => expect(echoed('pressed').at(-1)).toEqual({ hqc: 1, type: 'pressed', id: 'third', ok: true }));
      await waitFor(() => expect(main!.querySelector('.livecard-note')).toBeNull());

      // The user's theme changes: the page gets the new variables, without a reload.
      await act(async () => app.setTheme('warm_light'));
      const themed = await waitFor(() => {
        const [m] = echoed('theme');
        expect(m).toBeDefined();
        return m as unknown as { vars: Record<string, string> };
      });
      expect(themed.vars['--hqc-bg']).not.toBe(darkBg);
      expect(themed.vars['color-scheme']).toBe('light');
      expect(echoed('init')).toHaveLength(1);
      // Every message acked, yet the frame is open: its mark is held, as a page that hangs later
      // in a timer of its own would leave it. The frame removed, the mark goes.
      const held = () => Object.keys(localStorage).filter((k) => k.startsWith('hqc.cardHang.'));
      expect(held()).toHaveLength(1);
      await act(async () => app.cards.set([]));
      await waitFor(() => expect(held()).toEqual([]));
    });

    it('a height goes on the frame at most once a frame of the page, and never above the chat', async () => {
      const { app } = await open(width);
      await live(app, [card('c1')]);
      await waitFor(() => expect(frameOf('c1')!.style.height).toBe('120px'));
      const f = frameOf('c1')!;
      let set = 0;
      const watch = new MutationObserver((l) => (set += l.length));
      watch.observe(f, { attributes: true, attributeFilter: ['style'] });
      let painted = 0;
      let counting = true;
      const count = () => {
        painted++;
        if (counting) requestAnimationFrame(count);
      };
      requestAnimationFrame(count);
      await act(async () => app.cards.apply('c1', { cmd: 'burst:150' }, false));
      await waitFor(() => expect(f.style.height).toBe('150px'));
      await frames();
      counting = false;
      watch.disconnect();
      // 51 heights came; each frame of the page set one at most.
      expect(set).toBeGreaterThan(0);
      expect(set).toBeLessThanOrEqual(painted);
      expect(set).toBeLessThan(51);
      // Taller than the chat: the frame stops at the chat's height, the page scrolls inside.
      await act(async () => app.cards.apply('c1', { cmd: 'height:5000' }, false));
      const chat = main!.querySelector<HTMLElement>('.chat')!;
      await waitFor(() => expect(f.style.height).toBe(`${chat.clientHeight}px`));
    });

    it('presses go to the hub one at a time in order; past eight waiting, one is answered not taken', async () => {
      const { app, pressCard } = await open(width);
      await live(app, [card('c1')]);
      await waitFor(() => expect(echoed('init')).toHaveLength(1));
      let take!: () => void;
      pressCard.mockImplementationOnce(() => new Promise<void>((r) => (take = r)));
      // p1 on its way, p2..p9 waiting, p10 past the queue.
      await act(async () => app.cards.apply('c1', { cmd: 'presses:10' }, false));
      await waitFor(() => expect(echoed('pressed')).toEqual([{ hqc: 1, type: 'pressed', id: 'p10', ok: false }]));
      expect(pressCard.mock.calls).toEqual([['c1', 'p1']]);
      await waitFor(() => expect(main!.querySelector('.livecard-note-error')?.textContent).toBe('Press not delivered'));
      take();
      await waitFor(() => expect(pressCard).toHaveBeenCalledTimes(9));
      expect(pressCard.mock.calls.map((c) => c[1])).toEqual(['p1', 'p2', 'p3', 'p4', 'p5', 'p6', 'p7', 'p8', 'p9']);
      await waitFor(() => expect(echoed('pressed')).toHaveLength(10));
      expect(echoed('pressed').filter((m) => m.ok).map((m) => m.id)).toEqual(['p1', 'p2', 'p3', 'p4', 'p5', 'p6', 'p7', 'p8', 'p9']);
    });

    it("a message from another frame or from the page itself is not the card's", async () => {
      const { app, pressCard } = await open(width);
      await live(app, [card('c1')]);
      await waitFor(() => expect(frameOf('c1')!.style.height).toBe('120px'));
      const other = document.createElement('iframe');
      other.className = 'foreign';
      other.setAttribute('sandbox', 'allow-scripts');
      other.src = `http://localhost:${foreignPort}/foreign.html`;
      const loaded = new Promise((r) => other.addEventListener('load', r));
      document.body.appendChild(other);
      await loaded;
      postMessage({ hqc: 1, type: 'press', id: 'self' }, '*');
      postMessage({ hqc: 1, type: 'height', h: 666 }, '*');
      await new Promise((r) => setTimeout(r, 300));
      await frames();
      expect(pressCard).not.toHaveBeenCalled();
      expect(frameOf('c1')!.style.height).toBe('120px');
    });

    it('the cards stand first in the block above the input, before the goal; all of them at most 45 % of the chat, scrolling inside', async () => {
      const goal = event(1, 'system', { text: 'Goal set', code: 'goal', goal: { condition: 'the taxi arrives', state: 'set', checks: 0 } }, 'system');
      const { app } = await open(width, { history: [goal], query: { 'page-c1': 'h=400', 'page-c2': 'h=400', 'page-c3': 'h=400' } });
      await live(app, [card('c1'), card('c2'), card('c3')]);
      await waitFor(() => expect(['c1', 'c2', 'c3'].map((id) => frameOf(id)?.style.height)).toEqual(['400px', '400px', '400px']));
      const block = main!.querySelector<HTMLElement>('.live-agents')!;
      expect([...block.children].map((c) => c.className)).toEqual(['livecards', 'live-agents-list']);
      expect(block.querySelector('.live-agents-list')!.firstElementChild!.classList.contains('live-goal')).toBe(true);
      const cards = block.querySelector<HTMLElement>('.livecards')!;
      const chat = main!.querySelector<HTMLElement>('.chat')!;
      expect(cards.getBoundingClientRect().height).toBeLessThanOrEqual(Math.floor(chat.clientHeight * 0.45) + 0.5);
      expect(cards.scrollHeight).toBeGreaterThan(cards.clientHeight + 400);
      // The head of each card fits its width: the title, Live, the time and ■ on one line.
      for (const head of block.querySelectorAll<HTMLElement>('.livecard-head')) {
        expect(head.scrollWidth).toBeLessThanOrEqual(head.clientWidth);
        expect(head.querySelector('.livecard-stop')!.getBoundingClientRect().right).toBeLessThanOrEqual(cards.getBoundingClientRect().right);
      }
      // Scrolled inside: the last card's frame comes into the block.
      cards.scrollTop = cards.scrollHeight;
      await frames();
      expect(frameOf('c3')!.getBoundingClientRect().bottom).toBeLessThanOrEqual(cards.getBoundingClientRect().bottom + 1);
    });

    it('a page that did not ack hangs its card after a reload: "Show page" instead of the frame', async () => {
      const first = await open(width, { query: { 'page-c1': 'ack=0' } });
      await live(first.app, [card('c1')]);
      await waitFor(() => expect(echoed('init')).toHaveLength(1));
      const marks = Object.keys(localStorage).filter((k) => k.startsWith('hqc.cardHang.c1.'));
      expect(marks).toHaveLength(1);
      const left = marks.map((k) => [k, localStorage.getItem(k)!] as const);
      // The page reloads (this tab's id is kept): a new app over the same storage. A page that
      // hangs runs no cleanup nor pagehide, so its mark stays as it was.
      render(null, main!);
      layout!.remove();
      for (const [k, v] of left) localStorage.setItem(k, v);
      echoes = [];
      const second = await open(width, { query: { 'page-c1': 'ack=0' } });
      await live(second.app, [card('c1')]);
      await frames();
      expect(frameOf('c1')).toBeNull();
      const show = main!.querySelector<HTMLButtonElement>('.livecard-hung button')!;
      expect(show.textContent).toBe('Show page');
      expect(main!.querySelector('.livecard-title')!.textContent).toBe('Taxi c1');
      expect(main!.querySelector('.livecard-stop')).not.toBeNull();
      await act(async () => show.click());
      await waitFor(() => expect(echoed('init')).toHaveLength(1));
      expect(frameOf('c1')).not.toBeNull();
    });

    it("a dark chat shows no white frame while the card's page is not yet themed; acked, the frame takes the chat's scheme", async () => {
      // A page that never acks stays as every page is before its `init` is acked: in the light
      // scheme, with no background of its own.
      const { app } = await open(width, { query: { 'page-c1': 'ack=0' } });
      await live(app, [card('c1')]);
      await waitFor(() => expect(echoed('init')).toHaveLength(1));
      await frames();
      const sel = '.livecard[data-card="c1"] iframe.livecard-frame';
      const png = await (await fetch(`data:image/png;base64,${await commands.elementShot(sel)}`)).blob();
      const img = await createImageBitmap(png);
      const canvas = new OffscreenCanvas(img.width, img.height);
      const g = canvas.getContext('2d')!;
      g.drawImage(img, 0, 0);
      // A corner, away from the page's text: the card's own background shows through.
      const corner = [...g.getImageData(img.width - 4, img.height - 4, 1, 1).data.slice(0, 3)];
      const bg = getComputedStyle(main!.querySelector('.livecard')!).backgroundColor.match(/\d+/g)!.map(Number);
      corner.forEach((c, i) => expect(Math.abs(c - bg[i]), `${corner} against the card's ${bg}`).toBeLessThanOrEqual(2));

      // A page that acks: from then on the frame is in the chat's (dark) scheme.
      await act(async () => app.cards.set([]));
      echoes = [];
      await live(app, [card('c2')]);
      await waitFor(() => expect(echoed('init')).toHaveLength(1));
      await waitFor(() => expect(getComputedStyle(frameOf('c2')!).colorScheme).toBe('dark'));
    });

    it('an ended card in the feed makes its frame only near the screen, with its last values and live off', async () => {
      const history: HqcEvent[] = [];
      const add = (type: string, payload: object, author?: 'user' | 'agent') => history.push(event(history.length + 1, type, payload, author));
      add('card', { card_id: 'c9', request_id: 'toolu_card', title: 'Heightmap', command: 'python3 scan.py', artifact_id: 'page-c9', boot_id: 'b1' });
      add('card.ended', { card_id: 'c9', state: 'failed', code: 2, error_tail: 'ValueError: no frame', values: { status: 'error' }, artifact_id: 'page-c9' });
      for (let i = 0; i < 14; i++) {
        add('user.message', { text: `Step ${i + 1}?`, artifact_ids: [] }, 'user');
        add('agent.message', { text: Array.from({ length: 3 }, (_, j) => `Answer ${i + 1}, paragraph ${j + 1}: the scan is redone with the new frame of the camera, checked against the last run and written to the log.`).join('\n\n'), final: true });
      }
      await open(width, { history });
      const ended = main!.querySelector<HTMLElement>('.livecard-ended[data-card="c9"]')!;
      expect(ended, 'the card is drawn').not.toBeNull();
      expect(ended.querySelector('.livecard-state')!.textContent).toBe('Failed · exit 2');
      expect(ended.querySelector('.livecard-tail')!.textContent).toBe('ValueError: no frame');
      // Far above the bottom the chat opens at: no frame yet.
      await new Promise((r) => setTimeout(r, 300));
      expect(ended.querySelector('iframe')).toBeNull();
      expect(echoed('init')).toHaveLength(0);
      const feed = main!.querySelector<HTMLElement>('.timeline')!;
      feed.scrollTop = 0;
      await waitFor(() => expect(echoed('init')).toHaveLength(1));
      expect(echoed('init')[0]).toMatchObject({ values: { status: 'error' }, live: false });
      expect(ended.querySelector('iframe.livecard-frame')).not.toBeNull();
    });
  });

describe('the card on the home screen, in a desktop\'s session column', () => {
  it('has a frame no higher than the list, which the list\'s own changes leave in place', async () => {
    await page.viewport(1280, 800);
    applyLook(document.documentElement, 'spacious', {});
    layout = document.createElement('div');
    layout.id = 'app';
    layout.innerHTML = '<div class="layout route-session"><nav class="rail"></nav><aside class="sidebar"></aside><main class="main"></main></div>';
    document.body.appendChild(layout);
    const side = layout.querySelector<HTMLElement>('aside')!;
    main = side;
    const { app, api } = setupChat('idle');
    const extra = api as unknown as Record<string, unknown>;
    // A page much taller than the list asks for its height.
    extra.artifactLink = vi.fn(async () => ({ url: `http://localhost:${port}/card.html?h=3000`, expires_at: '2099-01-01T00:00:00Z' }));
    extra.sessionOrder = vi.fn(async () => ({ mode: 'state', session_ids: [], sections: [] }));
    extra.archivedProjects = vi.fn(async () => []);
    extra.pressCard = vi.fn(async () => {});
    extra.stopCard = vi.fn(async () => {});
    app.projects.set('p1', { id: 'p1', name: 'Alpha', slug: 'alpha', description: '', is_personal: false, color: 'blue', quick_messages: [], created_at: '2026-01-01T00:00:00Z' });
    app.projects.set('p2', { id: 'p2', name: 'Bravo', slug: 'bravo', description: '', is_personal: false, color: 'moss', quick_messages: [], created_at: '2026-01-01T00:00:00Z' });
    app.currentProjectId = 'p1';
    await act(async () => void render(<SessionList app={app} />, side));
    await act(async () => app.cards.set([card('c1')]));
    await frames();
    const frame = () => side.querySelector<HTMLIFrameElement>('.group-livecards iframe.livecard-frame');
    const scroll = side.querySelector<HTMLElement>('.session-scroll')!;
    await waitFor(() => expect(frame()).not.toBeNull());
    const first = frame()!;
    // The page asks for 3000 px: the frame stops at the list's height.
    await waitFor(() => expect(first.style.height).toBe(`${scroll.clientHeight}px`));
    expect(scroll.clientHeight).toBeGreaterThan(100);
    expect(scroll.clientHeight).toBeLessThan(3000);
    const changed = () => (app as unknown as { changed(): void }).changed();
    // The list's own changes, a draft row and another project, do not make the frame again.
    await act(async () => changed());
    expect(frame()).toBe(first);
    await act(async () => {
      app.newSession = { projectId: 'p1', cwd: '' };
      changed();
    });
    await frames();
    expect(side.querySelector('.is-draft')).not.toBeNull();
    expect(frame()).toBe(first);
    await act(async () => {
      app.currentProjectId = 'p2';
      changed();
    });
    await frames();
    expect(frame()).toBe(first);
    expect(first.isConnected).toBe(true);
    expect(first.style.height).toBe(`${scroll.clientHeight}px`);
  });
});
