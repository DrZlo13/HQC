// A pinch on a computer's trackpad in the image viewer: the image grows around the pointer, the
// panel with it up to the window, and the whole of the zoomed image is in the scroll's reach.
// Measured in a real browser, Chromium and WebKit, with the real styles (`npm run test:browser`;
// happy-dom has no layout). The events are the page's own, of both kinds in both browsers: neither
// lets a test pinch a trackpad.

import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { page } from 'vitest/browser';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { noArtifactCache } from '../src/artifactcache';
import { ArtifactStore } from '../src/artifacts';
import { applyTheme } from '../src/theme';
import { ArtifactViewer } from '../src/ui/attachments';
import '../src/styles.css';

let host: HTMLElement | undefined;

beforeAll(() => applyTheme(document.documentElement, 'teal', 'warm'));
afterEach(() => {
  if (host) render(null, host);
  host?.remove();
  host = undefined;
});

const picture = (width: number, height: number) =>
  new Promise<Blob>((ok) => {
    const canvas = Object.assign(document.createElement('canvas'), { width, height });
    canvas.getContext('2d')!.fillRect(0, 0, width, height);
    canvas.toBlob((b) => ok(b!));
  });

const $ = (selector: string) => host!.querySelector<HTMLElement>(selector)!;
const rect = (selector: string) => $(selector).getBoundingClientRect();

/** The viewer of images of `width` × `height` in a window of 1000 × 800; the function shows the
 *  image `id` of its gallery in a window `windowWidth` wide, below 900 px in a phone's layout. */
async function open(width: number, height: number): Promise<(id: string, windowWidth?: number) => Promise<void>> {
  host = document.body.appendChild(document.createElement('div'));
  const blob = await picture(width, height);
  const api = { artifactLink: async (id: string) => ({ url: `/artifacts/${id}`, expires_at: new Date(Date.now() + 600_000).toISOString() }) };
  const store = new ArtifactStore(api as never, (async () => new Response(blob)) as never, undefined, undefined, undefined, noArtifactCache);
  const show = async (id: string, windowWidth = 1000) => {
    await page.viewport(windowWidth, 800);
    act(() =>
      render(
        <ArtifactViewer id={id} name={`${id}.png`} kind="image" gallery={['a', 'b']} store={store} phone={windowWidth < 900} onClose={vi.fn()} onDownload={vi.fn()} />,
        host!,
      ),
    );
    await vi.waitFor(() => expect($('.viewer-body img')).toHaveProperty('naturalWidth', width));
  };
  await show('a');
  return show;
}

const fire = (on: Element, type: string, x: number, y: number, more: object) => {
  const e = Object.assign(new MouseEvent(type, { bubbles: true, cancelable: true, clientX: x, clientY: y }), more);
  on.dispatchEvent(e);
  return e.defaultPrevented;
};

/** A pinch that ends at `scale` of its start, on `on` with the pointer at (`x`, `y`); whether every
 *  event's default action, the page's own zoom, was cancelled. */
const pinches = {
  'gesture events (WebKit)': (on: Element, scale: number, x: number, y: number) =>
    [
      fire(on, 'gesturestart', x, y, { scale: 1 }),
      fire(on, 'gesturechange', x, y, { scale: Math.sqrt(scale) }),
      fire(on, 'gesturechange', x, y, { scale }),
    ].every(Boolean),
  'a wheel with ctrlKey (Chromium)': (on: Element, scale: number, x: number, y: number) =>
    [1, 2].every(() => {
      const e = new WheelEvent('wheel', { bubbles: true, cancelable: true, ctrlKey: true, deltaY: -50 * Math.log(scale), clientX: x, clientY: y });
      on.dispatchEvent(e);
      return e.defaultPrevented;
    }),
};

describe.each(Object.entries(pinches))('a pinch by %s', (_, pinch) => {
  it('zooms the image around the pointer, the panel growing to the window', async () => {
    await open(1200, 2400);
    const rest = rect('.viewer-body img');
    // A point of the image off its middle, which must stay under the pointer.
    const x = rest.left + rest.width * 0.5;
    const y = rest.top + rest.height * 0.25;
    expect(pinch($('.viewer-body img'), 4, x, y)).toBe(true);
    const zoomed = rect('.viewer-body img');
    expect(zoomed.width).toBeCloseTo(rest.width * 4, 0);
    expect(zoomed.height).toBeCloseTo(rest.height * 4, 0);
    expect(Math.abs(zoomed.left + zoomed.width * 0.5 - x)).toBeLessThan(2);
    expect(Math.abs(zoomed.top + zoomed.height * 0.25 - y)).toBeLessThan(2);
    // The room around the panel is 56 px.
    expect(rect('.viewer').left).toBeCloseTo(56, 0);
    expect(rect('.viewer').right).toBeCloseTo(944, 0);
  });

  it('brings the point it began at back under the pointer once the panel has grown, and another after a scroll', async () => {
    await open(1000, 1000);
    const rest = rect('.viewer-body img');
    const [x, y] = [rest.left + rest.width * 0.1, rest.top + rest.height * 0.8];
    const under = () => {
      const now = rect('.viewer-body img');
      return [(x - now.left) / now.width, (y - now.top) / now.height];
    };
    for (let i = 0; i < 4; i++) pinch($('.viewer-body img'), 1.5, x, y);
    expect(under()[0]).toBeCloseTo(0.1, 2);
    expect(under()[1]).toBeCloseTo(0.8, 2);
    pinch($('.viewer-body img'), 0.6, x, y);
    $('.viewer-body').scrollBy(200, -300);
    const next = under();
    expect(next[0]).toBeGreaterThan(0.15);
    pinch($('.viewer-body img'), 1.5, x, y);
    expect(under()[0]).toBeCloseTo(next[0], 2);
    expect(under()[1]).toBeCloseTo(next[1], 2);
  });

  it('leaves every edge of the zoomed image in the reach of the scroll', async () => {
    await open(1200, 2400);
    pinch($('.viewer-body img'), 5, 500, 400);
    const body = $('.viewer-body');
    body.scrollTo(0, 0);
    expect(rect('.viewer-body img').left).toBeCloseTo(rect('.viewer-body').left, 0);
    expect(rect('.viewer-body img').top).toBeCloseTo(rect('.viewer-body').top, 0);
    body.scrollTo(1e5, 1e5);
    expect(Math.abs(rect('.viewer-body img').right - rect('.viewer-body').left - body.clientWidth)).toBeLessThan(2);
    expect(Math.abs(rect('.viewer-body img').bottom - rect('.viewer-body').top - body.clientHeight)).toBeLessThan(2);
  });

  it('stops at five times and at the fitted size, where the image fits the window again', async () => {
    await open(1200, 2400);
    const rest = rect('.viewer-body img');
    pinch($('.viewer-body img'), 9, 500, 400);
    expect(rect('.viewer-body img').width).toBeCloseTo(rest.width * 5, 0);
    pinch($('.viewer-body img'), 0.01, 500, 400);
    expect(rect('.viewer-body img').toJSON()).toEqual(rest.toJSON());
    expect($('.viewer-body img').getAttribute('style') ?? '').toBe('');
  });

  it('zooms the image from the head and from outside the panel too, never the page', async () => {
    await open(300, 200);
    for (const on of ['.viewer-head', '.modal-scrim']) expect(pinch($(on), 1.5, 5, 5), on).toBe(true);
    expect(rect('.viewer-body img').width).toBeCloseTo(300 * 1.5 * 1.5, 0);
    // It still fits: in the middle of the window, the panel around it.
    expect(rect('.viewer-body img').left + rect('.viewer-body img').right).toBeCloseTo(1000, 0);
  });

  it("zooms and scrolls the image in a narrow window, the phone's layout, too", async () => {
    const show = await open(1200, 2400);
    await show('a', 600);
    const rest = rect('.viewer-body img');
    const [x, y] = [rest.left + rest.width * 0.5, rest.top + rest.height * 0.25];
    expect(pinch($('.viewer-body img'), 4, x, y)).toBe(true);
    const zoomed = rect('.viewer-body img');
    expect(zoomed.width).toBeCloseTo(rest.width * 4, 0);
    expect(Math.abs(zoomed.top + zoomed.height * 0.25 - y)).toBeLessThan(2);
    expect(getComputedStyle($('.viewer-body')).overflow).toBe('auto');
  });

  it('is gone when the window gets narrow, and the image fits it', async () => {
    const show = await open(1200, 2400);
    pinch($('.viewer-body img'), 4, 500, 400);
    await show('a', 600);
    expect(rect('.viewer-body img').width).toBeLessThan(600);
    expect(rect('.viewer-body img').height).toBeLessThan(800);
  });

  it('is gone with the image turned to', async () => {
    const show = await open(1200, 2400);
    const rest = rect('.viewer-body img');
    pinch($('.viewer-body img'), 3, 500, 400);
    await show('b');
    expect(rect('.viewer-body img').toJSON()).toEqual(rest.toJSON());
    pinch($('.viewer-body img'), 2, 500, 400);
    expect(rect('.viewer-body img').width).toBeCloseTo(rest.width * 2, 0);
  });
});

it('a wheel without ctrlKey is the browser’s scroll', async () => {
  await open(1200, 2400);
  const rest = rect('.viewer-body img');
  const e = new WheelEvent('wheel', { bubbles: true, cancelable: true, deltaY: -100 });
  $('.viewer-body img').dispatchEvent(e);
  expect(e.defaultPrevented).toBe(false);
  expect(rect('.viewer-body img').toJSON()).toEqual(rest.toJSON());
});

it("WebKit's gesture events of two fingers on a phone's screen are left to the touch gestures", async () => {
  vi.stubGlobal('matchMedia', (media: string) => ({ matches: media === '(pointer: coarse)', media }));
  const show = await open(1200, 2400);
  await show('a', 390);
  const rest = rect('.viewer-body img');
  expect(pinches['gesture events (WebKit)']($('.viewer-body img'), 3, 200, 400)).toBe(false);
  expect(rect('.viewer-body img').toJSON()).toEqual(rest.toJSON());
  vi.unstubAllGlobals();
});
