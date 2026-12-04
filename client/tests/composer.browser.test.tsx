// A phone's composer, measured in a real browser, Chromium and WebKit (the iPhone's Safari), with
// the real styles: the field's font, the composer's height empty, with one line and with more,
// the shape (a row of buttons, a column of them beside two lines and more) that never flips back
// while typing or erasing, and where the buttons stand (`npm run test:browser`; happy-dom has no
// layout).

import { afterEach, beforeAll, describe, expect, it } from 'vitest';
import { page } from 'vitest/browser';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { Composer } from '../src/ui/Chat';
import { applyTheme } from '../src/theme';
import '../src/styles.css';

let host: HTMLElement | undefined;

beforeAll(async () => {
  applyTheme(document.documentElement, 'teal', 'warm');
  // The fonts load as text needs them: loaded up front, so the lines wrap in Inter from the start.
  await Promise.all(['400', '500'].map((w) => document.fonts.load(`${w} 14px Inter`, 'Aя')));
});

afterEach(() => {
  document.documentElement.classList.remove('feed-column');
  if (host) render(null, host);
  host?.remove();
  host = undefined;
});

interface Opts {
  quick?: boolean;
  key?: boolean;
  quote?: boolean;
  /** "Compact and send" is offered (SPEC 0.316). */
  compact?: boolean;
  /** A computer's composer, not a phone's. */
  desktop?: boolean;
  /** The hub has voice input (SPEC 0.318). */
  voice?: boolean;
}

/** A phone's composer at `width` px, as the chat shows it. */
async function open(width: number, { quick = true, key = false, quote = false, compact = false, desktop = false, voice = false }: Opts = {}) {
  await page.viewport(width, 800);
  const el = (host = document.createElement('div'));
  el.className = 'chat-phone';
  document.body.appendChild(el);
  await act(async () =>
    render(
      <Composer
        phone={!desktop}
        onSend={() => {}}
        onCompactSend={compact ? () => {} : undefined}
        giveSecret={key ? async () => ({ note: '' }) as never : undefined}
        voice={voice ? { sample_rate: 16000 } : undefined}
        quoteSelection={quote ? { shown: true, text: () => 'q', press() {}, release() {} } : undefined}
        quick={quick ? { messages: ['Continue'], send() {}, refresh() {}, settingsHref: '#/settings', projectSettingsHref: '#/p/p1/settings' } : undefined}
      />,
      el,
    ),
  );
  return el;
}

const q = (sel: string) => host!.querySelector<HTMLElement>(sel)!;
const rect = (sel: string) => q(sel).getBoundingClientRect();
const area = () => q('.composer-input') as HTMLTextAreaElement;
const height = () => q('.composer').getBoundingClientRect().height;
const stack = () => host!.querySelector('.composer-stack');

/** The text in the field, as typing it leaves it. */
const type = (text: string) =>
  act(() => {
    area().value = text;
    area().dispatchEvent(new Event('input', { bubbles: true }));
  });

const PROSE =
  'The probe came down on the board a little to the left of where it was expected, so the touch was ' +
  'read as a miss, and the whole sequence had to be run again from the first point with the new offset.';

for (const width of [390, 375])
  describe(`a phone's composer at ${width} px`, () => {
    it('has the field at 14 px, and is 50 px high empty and with one line', async () => {
      await open(width);
      expect(getComputedStyle(area()).fontSize).toBe('14px');
      expect(height()).toBe(50);
      await type('Continue');
      expect(height()).toBe(50);
      expect(stack()).toBeNull();
    });

    it('is 82 px high with two lines, 92 with three, and a column of buttons from two', async () => {
      await open(width);
      await type('one\ntwo');
      expect(height()).toBe(82);
      expect(stack()).not.toBeNull();
      await type('one\ntwo\nthree');
      expect(height()).toBe(92);
      await type('one');
      expect(height()).toBe(50);
      expect(stack()).toBeNull();
    });

    it('grows while typing a long text and never shrinks, never going back to a row; erasing never grows it', async () => {
      await open(width);
      const heights: number[] = [];
      let column = false;
      for (let i = 1; i <= PROSE.length; i++) {
        await type(PROSE.slice(0, i));
        heights.push(height());
        if (stack()) column = true;
        expect(!!stack() || !column, `a row again at ${i} letters`).toBe(true);
      }
      expect(column, 'the text became a column').toBe(true);
      expect(heights.slice(1).every((h, i) => h >= heights[i]), `heights while typing: ${heights}`).toBe(true);
      const back: number[] = [];
      for (let i = PROSE.length - 1; i >= 0; i--) {
        await type(PROSE.slice(0, i));
        back.push(height());
      }
      expect(back.slice(1).every((h, i) => h <= back[i]), `heights while erasing: ${back}`).toBe(true);
      expect(back[back.length - 1]).toBe(50);
    });

    it('keeps attach and the key where they were when the first letter is typed; the bolt goes and the field takes its place', async () => {
      await open(width, { key: true });
      const before = { attach: rect('.btn-attach'), key: rect('.btn-secret'), area: rect('.composer-input'), bolt: rect('.btn-quick') };
      await type('a');
      for (const [name, sel] of [
        ['attach', '.btn-attach'],
        ['key', '.btn-secret'],
        ['area', '.composer-input'],
      ] as const) {
        const now = rect(sel);
        expect(now.top, `${name} top`).toBe(before[name].top);
        if (name !== 'area') expect(now.left, `${name} left`).toBe(before[name].left);
      }
      expect(rect('.composer-input').left, 'area left').toBe(before.bolt.left);
    });

    it('has the microphone as one more small button of attach\'s group, inside the composer and clear of the others in every shape', async () => {
      await open(width, { key: true, voice: true });
      for (const [shape, text] of [
        ['row', ''],
        ['col', 'one\ntwo'],
        ['col-key', 'one\ntwo\nthree\nfour'],
      ] as const) {
        await type(text);
        const c = rect('.composer');
        const row = q('.composer-row');
        expect(row.scrollWidth, `${shape}: the row does not overflow`).toBeLessThanOrEqual(row.clientWidth);
        expect(!!stack(), `${shape}: a column or a row`).toBe(shape !== 'row');
        expect(q('.btn-mic').parentElement, `${shape}: in attach's group`).toBe(q('.btn-attach').parentElement);
        const mic = rect('.btn-mic');
        expect([mic.width, mic.height], `${shape}: size`).toEqual([32, 28]);
        expect(mic.left >= c.left && mic.right <= c.right && mic.top >= c.top && mic.bottom <= c.bottom, `${shape}: inside`).toBe(true);
        const others = ['.btn-attach', '.btn-secret', '.btn-send', '.btn-quick', '.composer-input'].flatMap((sel) => (host!.querySelector(sel) ? [[sel, rect(sel)] as const] : []));
        for (const [sel, r] of others) {
          const apart = mic.right <= r.left || r.right <= mic.left || mic.bottom <= r.top || r.bottom <= mic.top;
          expect(apart, `${shape}: the microphone clear of ${sel}`).toBe(true);
        }
      }
    });

    it('puts the bolt in the row after attach and before the field, 32 x 28, and send always in its own slot, 40 x 36, gone from the column', async () => {
      await open(width, { key: true });
      const composer = () => rect('.composer');
      const place = (sel: string) => {
        const r = rect(sel);
        return { right: composer().right - r.right, bottom: composer().bottom - r.bottom, width: r.width, height: r.height };
      };
      const bolt = rect('.btn-quick');
      expect([bolt.width, bolt.height]).toEqual([32, 28]);
      expect(rect('.btn-attach').right).toBeLessThanOrEqual(bolt.left);
      expect(rect('.btn-secret').right).toBeLessThanOrEqual(bolt.left);
      expect(bolt.right).toBeLessThanOrEqual(rect('.composer-input').left);
      expect(rect('.btn-send').left).toBeGreaterThanOrEqual(rect('.composer-input').right);
      const slot = place('.btn-send');
      expect([slot.width, slot.height]).toEqual([40, 36]);
      await type('a');
      expect(host!.querySelector('.btn-quick')).toBeNull();
      expect(place('.btn-send')).toEqual(slot);
      await type('one\ntwo');
      expect(host!.querySelector('.btn-quick')).toBeNull();
      expect(place('.btn-send')).toEqual(slot);
      await type('one\ntwo\nthree\nfour');
      expect(host!.querySelector('.btn-quick')).toBeNull();
      expect(place('.btn-send')).toEqual(slot);
    });

    it('has attach and the key 32 x 28', async () => {
      await open(width, { key: true });
      for (const sel of ['.btn-attach', '.btn-secret']) {
        expect([rect(sel).width, rect(sel).height], sel).toEqual([32, 28]);
      }
    });

    it('keeps the key at the left through three lines and moves it into the column at four', async () => {
      await open(width, { key: true });
      const field = () => rect('.composer-input');
      await type('one\ntwo');
      expect(stack()!.querySelector('.btn-secret')).toBeNull();
      expect(rect('.btn-secret').right).toBeLessThanOrEqual(field().left);
      await type('one\ntwo\nthree');
      expect(stack()!.querySelector('.btn-secret')).toBeNull();
      await type('one\ntwo\nthree\nfour');
      expect(stack()!.querySelector('.btn-secret')).not.toBeNull();
      expect(host!.querySelector('.composer-row > .btn-secret')).toBeNull();
      expect(rect('.composer-stack').left).toBeGreaterThanOrEqual(field().right);
    });

    it('keeps Quote 4 px left of send, in a row and in a column', async () => {
      await open(width, { quote: true });
      for (const text of ['a', 'one\ntwo']) {
        await type(text);
        expect(rect('.btn-send').left - rect('.btn-quote').right, text).toBeCloseTo(4, 0);
      }
    });

    it('stands Compact and send just left of send in a row, 32 x 28, 4 px apart', async () => {
      await open(width, { compact: true });
      expect(host!.querySelector('.btn-compact'), 'nothing to send').toBeNull();
      await type('a');
      expect(stack()).toBeNull();
      expect(host!.querySelector('.composer-row > .btn-compact')).not.toBeNull();
      expect([rect('.btn-compact').width, rect('.btn-compact').height]).toEqual([32, 28]);
      expect(rect('.btn-send').left - rect('.btn-compact').right).toBeCloseTo(4, 0);
    });

    it('stands Compact and send in the column between attach and send, the field as high as the stack', async () => {
      await open(width, { compact: true });
      await type('one\ntwo');
      const inStack = q('.composer-stack').querySelector<HTMLElement>('.btn-compact');
      expect(inStack, 'in the stack').not.toBeNull();
      expect(rect('.btn-attach').bottom).toBeLessThanOrEqual(rect('.btn-compact').top);
      expect(rect('.btn-compact').bottom).toBeLessThanOrEqual(rect('.btn-send').top);
      expect(rect('.composer-stack').height).toBe(100);
      expect(rect('.composer-input').height).toBeCloseTo(rect('.composer-stack').height, 0);
    });

    it('measures the column again when Compact and send comes while the text stays', async () => {
      const el = await open(width);
      await type('one\ntwo');
      expect(rect('.composer-stack').height).toBe(68);
      expect(rect('.composer-input').height).toBeCloseTo(68, 0);
      await act(async () => render(<Composer phone onSend={() => {}} onCompactSend={() => {}} />, el));
      expect(rect('.composer-stack').height).toBe(100);
      expect(rect('.composer-input').height).toBeCloseTo(100, 0);
    });

    it('keeps Quote clear of Compact and send, 4 px left of it in a row', async () => {
      await open(width, { quote: true, compact: true });
      await type('a');
      const quote = rect('.btn-quote');
      const compact = rect('.btn-compact');
      expect(quote.right <= compact.left || quote.left >= compact.right, 'no overlap').toBe(true);
      expect(compact.left - quote.right).toBeCloseTo(4, 0);
      await type('one\ntwo');
      const col = rect('.btn-compact');
      const stackRect = rect('.composer-stack');
      expect(rect('.btn-quote').right).toBeLessThanOrEqual(stackRect.left);
      expect(col.left).toBeGreaterThanOrEqual(stackRect.left);
    });

    it('keeps the field, and its focus, through every change of shape', async () => {
      await open(width, { key: true });
      const field = area();
      field.focus();
      for (const text of ['a', 'one\ntwo', 'one\ntwo\nthree\nfour', 'one', '']) {
        await type(text);
        expect(area() === field, `the same field at ${JSON.stringify(text)}`).toBe(true);
        expect(document.activeElement === field, `the focus at ${JSON.stringify(text)}`).toBe(true);
      }
    });

    it('stays a row, 71 px high, while a text wraps only beside attach, then becomes a column', async () => {
      await open(width);
      let i = 1;
      while (height() === 50 && i < PROSE.length) await type(PROSE.slice(0, ++i));
      expect(stack(), `a column at ${i} letters`).toBeNull();
      expect(height()).toBe(71);
      while (!stack() && i < PROSE.length) await type(PROSE.slice(0, ++i));
      expect(height()).toBe(82);
    });

    it('stops the field at 200 px', async () => {
      await open(width);
      await type(`${PROSE} ${PROSE} ${PROSE}`);
      expect(area().getBoundingClientRect().height).toBe(200);
    });

    it('keeps the hidden copy of the field out of sight and the page from scrolling sideways', async () => {
      await open(width);
      await type(PROSE);
      expect(getComputedStyle(q('.composer-mirror')).visibility).toBe('hidden');
      expect(document.documentElement.scrollWidth).toBeLessThanOrEqual(innerWidth);
    });
  });

describe('Compact and send on a computer', () => {
  for (const look of ['Spacious', 'Compact']) {
    it(`keeps Quote 4 px left of it, and it 4 px left of send, in the ${look} look`, async () => {
      if (look === 'Compact') document.documentElement.classList.add('feed-column');
      await open(1280, { desktop: true, quote: true, compact: true });
      await type('a');
      const size = look === 'Compact' ? 28 : 36;
      expect([rect('.btn-compact').width, rect('.btn-compact').height]).toEqual([size, size]);
      expect(rect('.btn-send').left - rect('.btn-compact').right).toBeCloseTo(4, 0);
      const quote = rect('.btn-quote');
      const compact = rect('.btn-compact');
      expect(quote.right <= compact.left, 'no overlap').toBe(true);
      expect(compact.left - quote.right).toBeCloseTo(4, 0);
    });
  }
});
