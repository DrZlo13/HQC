// The card kit (SPEC 0.313, crates/hqc-hub/src/card_kit.{css,js}) in a real browser, Chromium and
// WebKit: the files the hub puts before an agent's page, wrapped as `cards::document` wraps them
// and served as the hub serves a page from its artifact domain (another origin, `sandbox
// allow-scripts`). The page under test is the agent's: it reports what it sees (`dom`) to the test
// page, which plays the client. A page that never leaves an `onSet` handler cannot be tried here
// (in WebKit it hangs the whole test page, which is the very fact `ack` exists for): what is
// checked is that the `ack` comes after the page's handlers, and also after one that throws.

import { afterEach, describe, expect, it, vi } from 'vitest';
import { commands } from 'vitest/browser';
import kitCss from '../../crates/hqc-hub/src/card_kit.css?raw';
import kitJs from '../../crates/hqc-hub/src/card_kit.js?raw';

/** As `cards::document` makes it. */
const documentOf = (page: string) =>
  `<!doctype html>\n<html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><style>\n${kitCss}</style></head><body>\n<script>\n${kitJs}</script>\n${page}\n</body></html>\n`;

/** The page's side: it reports the DOM after each message it is sent (its own listener comes
 *  after the kit's), and does what a `cmd` value asks. */
const PAGE_SCRIPT = `
function up(m) { parent.postMessage(Object.assign({ hqc: 1 }, m), '*'); }
function snap(why) {
  var b = document.querySelector('button');
  var q = function (s) { var e = document.querySelector(s); return e ? e.textContent : null; };
  up({ type: 'dom', why: why, text: q('#t'), weird: q('#w'), shown: document.querySelector('#s') ? !document.querySelector('#s').hidden : null,
       disabled: b ? b.disabled : null, vis: getComputedStyle(document.body).visibility,
       bg: getComputedStyle(document.body).backgroundColor, scheme: getComputedStyle(document.documentElement).colorScheme,
       at: document.querySelector('#t') ? [document.querySelector('#t').getBoundingClientRect().left, document.querySelector('#t').getBoundingClientRect().top] : null });
}
document.addEventListener('DOMContentLoaded', function () { snap('before'); });
addEventListener('message', function (e) { if (e.source === parent) snap('message'); });
hqc.onSet(function (c) {
  if (c.cmd === 'click') document.querySelector('button').click();
  if (c.cmd === 'throw') throw new Error('page bug');
  if (c.cmd === 'spin') { var t = Date.now(); while (Date.now() - t < 300) {} up({ type: 'spun' }); }
});
`;

const PAGES: Record<string, string> = {
  '/kit-bind.html': documentOf(`<div class="hqc-card"><span id="t" data-hqc="status"></span><i id="w" data-hqc="we&quot;ird&#10;key"></i><b id="s" data-hqc-show="flag" hidden>on</b><button data-hqc-send="go">Go</button></div><script>${PAGE_SCRIPT}</script>`),
  '/kit-tall.html': documentOf(`<style>body { min-height: 100vh; padding: 12px }</style><div id="t" data-hqc="status">x</div><script>${PAGE_SCRIPT}</script>`),
  '/kit-plain.html': documentOf(`<div id="t" data-hqc="status" style="font: 20px/30px sans-serif">x</div><script>${PAGE_SCRIPT}</script>`),
  '/kit-flush.html': documentOf(`<style>body { padding: 0 }</style><div id="t" data-hqc="status" style="font: 20px/30px sans-serif">x</div><script>${PAGE_SCRIPT}</script>`),
};

let port = 0;
async function serve(path: string): Promise<string> {
  if (!port) {
    for (const [p, html] of Object.entries(PAGES)) port = await commands.serveDocument(p, html, true, 2);
  }
  return `http://localhost:${port}${path}`;
}

type Message = { type: string; [k: string]: unknown };

let frame: HTMLIFrameElement | undefined;
let seen: Message[] = [];
const onMessage = (e: MessageEvent) => {
  if (frame && e.source === frame.contentWindow && e.data?.hqc === 1) seen.push(e.data);
};
addEventListener('message', onMessage);
afterEach(() => {
  frame?.remove();
  frame = undefined;
  seen = [];
});

/** The page in a frame as the client makes one, loaded; `before` is what it reported before any
 *  message. `fit`: the frame takes each reported height, as the client does. */
async function open(path: string, { height = 600, fit = false }: { height?: number; fit?: boolean } = {}) {
  const f = document.createElement('iframe');
  f.setAttribute('sandbox', 'allow-scripts');
  f.style.cssText = `width:360px;height:${height}px;border:0;display:block`;
  frame = f;
  if (fit)
    addEventListener('message', (e) => {
      if (e.source === f.contentWindow && e.data?.hqc === 1 && e.data.type === 'height') f.style.height = `${e.data.h}px`;
    });
  const loaded = new Promise((r) => f.addEventListener('load', r));
  f.src = await serve(path);
  document.body.appendChild(f);
  await loaded;
  await vi.waitFor(() => expect(seen.some((m) => m.type === 'dom' && m.why === 'before')).toBe(true), { timeout: 8000 });
  return f;
}

/** Sends `m` to the page and waits for the `dom` report it makes after it. */
async function send(f: HTMLIFrameElement, m: object): Promise<Message> {
  const at = seen.length;
  f.contentWindow!.postMessage({ hqc: 1, ...m }, '*');
  return vi.waitFor(
    () => {
      const d = seen.slice(at).find((x) => x.type === 'dom' && x.why === 'message');
      expect(d).toBeDefined();
      return d!;
    },
    { timeout: 8000, interval: 20 },
  );
}

const types = (from: number) => seen.slice(from).map((m) => m.type);

describe('the card kit', () => {
  it('shows nothing, not even a background or a colour scheme, until `init`', async () => {
    const f = await open('/kit-bind.html');
    const before = seen.find((m) => m.type === 'dom' && m.why === 'before')!;
    expect(before.vis).toBe('hidden');
    expect(before.bg).toBe('rgba(0, 0, 0, 0)');
    expect(before.scheme).toBe('normal');
    const after = await send(f, { type: 'init', values: {}, theme: { vars: {} }, live: true });
    expect(after.vis).toBe('visible');
    expect(after.bg).not.toBe('rgba(0, 0, 0, 0)');
    expect(after.scheme).toBe('dark');
  });

  it('renders data-hqc and data-hqc-show, also for a key with a quote and a line break', async () => {
    const f = await open('/kit-bind.html');
    const d = await send(f, { type: 'init', values: { status: 'wait', 'we"ird\nkey': 'odd', flag: 1 }, live: true });
    expect(d).toMatchObject({ text: 'wait', weird: 'odd', shown: true });
    const e = await send(f, { type: 'set', values: { status: 'here', flag: null }, full: false });
    expect(e).toMatchObject({ text: 'here', weird: 'odd', shown: false });
    const g = await send(f, { type: 'set', values: { status: 'again' }, full: true });
    expect(g).toMatchObject({ text: 'again', weird: '', shown: false });
  });

  it('a data-hqc-send button is off until `pressed`, and off for good when the card is not live', async () => {
    const f = await open('/kit-bind.html');
    expect(await send(f, { type: 'init', values: {}, live: true })).toMatchObject({ disabled: false });
    const at = seen.length;
    const clicked = await send(f, { type: 'set', values: { cmd: 'click' }, full: false });
    expect(clicked).toMatchObject({ disabled: true });
    expect(seen.slice(at).filter((m) => m.type === 'press')).toEqual([{ hqc: 1, type: 'press', id: 'go' }]);
    expect(await send(f, { type: 'pressed', id: 'go', ok: true })).toMatchObject({ disabled: false });
    // A card that ended: the same page, shown with its last values, with its buttons off.
    const ended = await open('/kit-bind.html');
    expect(await send(ended, { type: 'init', values: {}, live: false })).toMatchObject({ disabled: true });
    expect(await send(ended, { type: 'set', values: { status: 'x' }, full: false })).toMatchObject({ disabled: true });
    expect(await send(ended, { type: 'pressed', id: 'go', ok: true })).toMatchObject({ disabled: true });
  });

  it('keeps the height of a page with `body { min-height: 100vh; padding: 12px }` over several sets', async () => {
    const f = await open('/kit-tall.html', { fit: true });
    await send(f, { type: 'init', values: { status: 'x' }, live: true });
    const heights = () => seen.filter((m) => m.type === 'height').map((m) => m.h as number);
    await vi.waitFor(() => expect(heights().length).toBeGreaterThan(0), { timeout: 8000 });
    const first = heights()[0];
    // The 24 px of padding and a line of text, not the frame's 600 px.
    expect(first).toBeGreaterThan(24);
    expect(first).toBeLessThan(100);
    for (const status of ['a', 'b', 'c', 'd', 'e']) {
      await send(f, { type: 'set', values: { status }, full: false });
      await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
    }
    await new Promise((r) => setTimeout(r, 200));
    // Whatever was reported, it is the same, and the frame took it without growing.
    expect(new Set(heights())).toEqual(new Set([first]));
    expect(f.getBoundingClientRect().height).toBe(first);
  });

  it('keeps a page 12 px off the border, `.hqc-card` too, unless the page sets `body { padding: 0 }`', async () => {
    const heights = () => seen.filter((m) => m.type === 'height').map((m) => m.h as number);
    // A page with no styles of its own: its line 12 px in, and the padding counted in its height.
    const plain = await open('/kit-plain.html');
    expect(await send(plain, { type: 'init', values: { status: 'x' }, live: true })).toMatchObject({ at: [12, 12] });
    await vi.waitFor(() => expect(heights().at(-1)).toBe(30 + 24), { timeout: 8000 });
    // The kit's own card is not padded twice. Each frame goes before the next opens: a frame below
    // the window gets no animation frames in WebKit, so it would report no height.
    plain.remove();
    const card = await open('/kit-bind.html');
    expect(await send(card, { type: 'init', values: { status: 'x' }, live: true })).toMatchObject({ at: [12, 12] });
    // A page that draws edge to edge.
    card.remove();
    seen = [];
    const flush = await open('/kit-flush.html');
    expect(await send(flush, { type: 'init', values: { status: 'x' }, live: true })).toMatchObject({ at: [0, 0] });
    await vi.waitFor(() => expect(heights().at(-1)).toBe(30), { timeout: 8000 });
  });

  it('acks each message after the page\'s handlers ran, also after one that throws', async () => {
    const f = await open('/kit-bind.html');
    await send(f, { type: 'init', values: {}, live: true });
    const at = seen.length;
    await send(f, { type: 'set', values: { cmd: 'spin' }, full: false });
    // The page's handler ended (`spun`) before the ack.
    expect(types(at).filter((t) => t === 'spun' || t === 'ack')).toEqual(['spun', 'ack']);
    const bug = seen.length;
    await send(f, { type: 'set', values: { cmd: 'throw' }, full: false });
    expect(types(bug).filter((t) => t === 'ack')).toHaveLength(1);
  });
});
