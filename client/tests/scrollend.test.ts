// `toEnd` at a page zoom: the macOS app zooms its page from 0.5 to 3, and WebKit then holds a scroll
// position in whole pixels of the zoom (1/zoom CSS px), so moving the trim by its whole span of CSS
// pixels leaves a fraction of one. Playwright has no page zoom (the CSS `zoom` property gives the
// boxes' places in zoomed pixels and their lengths in CSS ones), so this is a box that scrolls as
// WebKit does at a page zoom, with nothing else of a layout.

import { afterEach, expect, it, vi } from 'vitest';
import { toEnd } from '../src/ui/scrollend';

/** A box 300 px high over a trim and `content` px of content, its scroll position held in whole
 *  pixels of `zoom`, rounded. */
function zoomedBox(zoom: number) {
  const shown = 300;
  let content = 0;
  let top = 0;
  const trim = {
    style: { height: '' },
    getBoundingClientRect: () => ({ bottom: (parseFloat(trim.style.height) || 0) - top }),
  };
  const total = () => (parseFloat(trim.style.height) || 0) + content;
  const last = { getBoundingClientRect: () => ({ bottom: total() - top }) };
  const el = {
    clientHeight: shown,
    lastElementChild: last,
    get scrollHeight() {
      return Math.round(total());
    },
    set scrollTop(v: number) {
      top = Math.round(Math.min(v, total() - shown) * zoom) / zoom;
    },
    getBoundingClientRect: () => ({ bottom: shown, height: shown }),
  };
  return {
    trim,
    el,
    grow(height: number) {
      content = height;
      toEnd(el as unknown as HTMLElement, trim as unknown as HTMLElement);
      return last.getBoundingClientRect().bottom - shown;
    },
  };
}

afterEach(() => vi.unstubAllGlobals());

it("keeps the content's end at the window's end at every page zoom of the macOS app", () => {
  vi.stubGlobal('getComputedStyle', () => ({ paddingBottom: '0px', borderBottomWidth: '0px', marginBottom: '0px' }));
  const off: string[] = [];
  for (let step = 5; step <= 30; step++) {
    const zoom = step / 10;
    const box = zoomedBox(zoom);
    const check = (height: number, what: string) => {
      const end = box.grow(height);
      if (Math.abs(end) > 1e-6) off.push(`zoom ${zoom}, ${what}: ${end.toFixed(3)}`);
    };
    // Eight pixels of growth by 1/64 px, then lines of a phone's Compact feed.
    for (let part = 0; part < 512; part++) check(1000 + part / 64, `${part}/64`);
    for (let line = 0; line < 64; line++) check(1008 + line * 19.6, `line ${line}`);
  }
  expect(off).toEqual([]);
});

it('drops the trim under content as high as its window, and keeps it under content a fraction higher', () => {
  vi.stubGlobal('getComputedStyle', () => ({ paddingBottom: '0px', borderBottomWidth: '0px', marginBottom: '0px' }));
  const wrong: string[] = [];
  for (const zoom of [1, 2]) {
    // Each of these leaves a trim with a fraction of half a pixel or more, which rounds the scroll
    // range up past the window when the content shrinks to the window's height.
    for (const before of [1000.3, 1000.4, 1000.5]) {
      const box = zoomedBox(zoom);
      box.grow(before);
      const trim = box.trim.style.height;
      box.grow(300);
      if (box.trim.style.height !== '' || box.el.scrollHeight > box.el.clientHeight)
        wrong.push(`zoom ${zoom}, ${before} then 300 under a trim of ${trim}: trim ${box.trim.style.height}`);
      // A fraction of a pixel higher than the window: the end at the window's end, the same trim
      // on the next call.
      const end = box.grow(300.6);
      const kept = box.trim.style.height;
      if (Math.abs(end) > 1e-6 || box.grow(300.6) !== end || box.trim.style.height !== kept)
        wrong.push(`zoom ${zoom}, 300.6 after ${before}: end ${end}, trim ${kept} then ${box.trim.style.height}`);
    }
  }
  expect(wrong).toEqual([]);
});
