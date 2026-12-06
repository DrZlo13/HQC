// A key in the composer leaves the feed above it where it was: the field is measured at one line on
// every key, and the form held for that moment must not be shorter than it is, or WebKit clamps the
// feed's scroll by a pixel (the feed jitters while one types). A form height with a fraction, as a
// page zoom of 0.9 in the macOS app gives it, at many heights of the feed. Measured in a real
// browser, Chromium and WebKit (`npm run test:browser`; happy-dom has no layout).

import { afterEach, beforeAll, describe, expect, it } from 'vitest';
import { page, userEvent } from 'vitest/browser';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { parseEvent, type HqcEvent } from '../src/proto';
import { applyLook, applyTheme } from '../src/theme';
import { renderChat, setupChat } from './chat-harness';
import '../src/styles.css';

/** An event of s1 as the hub sends it, a second after the one before. */
const event = (seq: number, type: string, payload: object, author: 'user' | 'agent' = 'agent') =>
  parseEvent({
    session_id: 's1',
    event_id: `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, '0')}`,
    seq,
    ts: new Date(Date.parse('2026-11-28T10:00:00Z') + seq * 1000).toISOString(),
    author: { kind: author, id: author === 'user' ? '0199f3a2-7c10-7000-8000-0000000000aa' : 's1' },
    type,
    payload,
    ...(author === 'user' ? { delivery: 'delivered', delivered_at: '2026-11-28T10:00:01Z' } : {}),
  });

/** A history taller than the feed: twelve questions, each answered in two paragraphs. */
function history(): HqcEvent[] {
  const out: HqcEvent[] = [];
  for (let i = 0; i < 12; i++) {
    out.push(event(out.length + 1, 'user.message', { text: `Step ${i + 1}?`, artifact_ids: [] }, 'user'));
    const answer = [1, 2]
      .map((p) => `Answer ${i + 1}, paragraph ${p}: the build broke on the power nets of the import, so each net is listed with its pins and fixed where it went to the wrong pad.`)
      .join('\n\n');
    out.push(event(out.length + 1, 'agent.message', { text: answer, final: true }));
  }
  return out;
}

/** A draft of three lines and more, as the field holds it while one types on. */
const DRAFT =
  '> I did not make a new trigger but changed the old one that showed and hid DeepL: changed its keys and the action, and the settings stayed in the field.\n\nwrite the root cause ';

let layout: HTMLElement | undefined;
let main: HTMLElement | undefined;

beforeAll(async () => {
  applyTheme(document.documentElement, 'teal', 'warm');
  await Promise.all(['400', '500', '600'].map((w) => document.fonts.load(`${w} 16px Inter`, 'Aя')));
});

afterEach(() => {
  if (main) render(null, main);
  layout?.remove();
  layout = main = undefined;
  localStorage.clear();
});

const frames = () => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r, 50))));

/** The chat at a computer's width in the Compact look, its feed returned. */
async function open(): Promise<HTMLElement> {
  await page.viewport(1280, 800);
  applyLook(document.documentElement, 'compact', {});
  layout = document.createElement('div');
  layout.id = 'app';
  layout.innerHTML = '<div class="layout route-session"><nav class="rail"></nav><aside class="sidebar"></aside><main class="main"></main></div>';
  document.body.appendChild(layout);
  main = layout.querySelector<HTMLElement>('main')!;
  const { app } = setupChat('idle', { history: history() });
  await renderChat(app, main, { phone: false });
  await frames();
  return main.querySelector<HTMLElement>('.timeline')!;
}

describe('a key in the composer', () => {
  it('leaves the feed at its bottom with a form height that has a fraction', async () => {
    const moved: string[] = [];
    // The space under the composer in sixteenths of a pixel: the feed's height crosses its pixels.
    for (let under = 0; under < 16; under++) {
      const feed = await open();
      const form = main!.querySelector<HTMLFormElement>('.composer')!;
      // 0.375 px over a whole height: offsetHeight rounds it down.
      form.style.paddingBottom = `${parseFloat(getComputedStyle(form).paddingBottom) + 0.375}px`;
      const wrap = main!.querySelector<HTMLElement>('.composer-wrap')!;
      wrap.style.paddingBottom = `${parseFloat(getComputedStyle(wrap).paddingBottom) + under / 16}px`;
      const area = main!.querySelector<HTMLTextAreaElement>('.composer-input')!;
      area.focus();
      await act(() => {
        area.value = DRAFT;
        area.setSelectionRange(area.value.length, area.value.length);
        area.dispatchEvent(new Event('input', { bubbles: true }));
      });
      await frames();
      expect(form.getBoundingClientRect().height % 1).toBeCloseTo(0.375, 2);
      for (let key = 0; key < 3; key++) {
        // At the bottom, as a render of the chat leaves it.
        feed.scrollTop = feed.scrollHeight;
        const before = feed.scrollTop;
        await userEvent.keyboard('p');
        await frames();
        if (feed.scrollTop !== before) moved.push(`${under}/16 key ${key}: ${before} → ${feed.scrollTop}`);
      }
      // The keys reached the field: a key that did not would leave the feed where it was too.
      expect(area.value).toBe(`${DRAFT}ppp`);
      render(null, main!);
      layout!.remove();
      layout = main = undefined;
    }
    expect(moved).toEqual([]);
  }, 120_000);

  // A page zoom makes every height fractional, and WebKit's rounded `offsetHeight` is off by more
  // than a pixel at some (0.7, at few heights): at every zoom of the macOS app (0.5 to 3 in steps of
  // 0.1) and every 1/64 px over three pixels of the form's height, the form held while the field is
  // measured is not shorter than it.
  it('holds the form no shorter than it is at every page zoom of the macOS app', async () => {
    const short: string[] = [];
    const scrollHeight = Object.getOwnPropertyDescriptor(Element.prototype, 'scrollHeight')!;
    try {
      for (let step = 5; step <= 30; step++) {
        document.documentElement.style.zoom = String(step / 10);
        await open();
        const form = main!.querySelector<HTMLFormElement>('.composer')!;
        const area = main!.querySelector<HTMLTextAreaElement>('.composer-input')!;
        const base = parseFloat(getComputedStyle(form).paddingBottom);
        // The form's height at the moments the field is measured at one line.
        let held: number[] = [];
        Object.defineProperty(area, 'scrollHeight', {
          configurable: true,
          get() {
            held.push(form.getBoundingClientRect().height);
            return scrollHeight.get!.call(this);
          },
        });
        await act(() => {
          area.value = DRAFT;
          area.dispatchEvent(new Event('input', { bubbles: true }));
        });
        for (let part = 0; part < 192; part++) {
          form.style.paddingBottom = `${base + part / 64}px`;
          const height = form.getBoundingClientRect().height;
          held = [];
          await act(() => {
            area.value += 'p';
            area.dispatchEvent(new Event('input', { bubbles: true }));
          });
          if (held.length === 0) short.push(`zoom ${step / 10}, ${part}/64: not measured`);
          else if (Math.min(...held) < height - 1e-3) short.push(`zoom ${step / 10}, ${part}/64: ${height} held at ${Math.min(...held)}`);
        }
        render(null, main!);
        layout!.remove();
        layout = main = undefined;
      }
    } finally {
      document.documentElement.style.zoom = '';
    }
    expect(short).toEqual([]);
  }, 300_000);
});
