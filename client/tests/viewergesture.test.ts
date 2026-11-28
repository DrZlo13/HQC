// @vitest-environment happy-dom
// The touch gestures of the image viewer on a phone (src/ui/viewergesture.ts): which touches close
// it, zoom the image or move it, and what the panel and the image carry meanwhile. The feel of it on
// a real screen is not checked here.

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { listenForImageGestures } from '../src/ui/viewergesture';

let scrim: HTMLElement;
let head: HTMLElement;
let body: HTMLElement;
let img: HTMLElement;
let closed: number;
let stop: () => void;
let now = 0;

// The body is 400 × `bodyH` and the image, at rest, 400 × `restH` with its centre at `restCY`
// (the body's middle unless its padding is uneven); its rect follows its scale and shift as a
// browser's does (origin at the middle).
const BODY_W = 400;
const REST_W = 400;
let bodyH = 800;
let restH = 300;
let restCY = 400;

beforeEach(() => {
  document.body.innerHTML = `<div id="scrim"><div id="head"></div><div id="body"><img id="img"></div></div>`;
  scrim = document.getElementById('scrim')!;
  head = document.getElementById('head')!;
  body = document.getElementById('body')!;
  img = document.getElementById('img')!;
  body.getBoundingClientRect = () =>
    ({ left: 0, top: 0, width: BODY_W, height: bodyH, right: BODY_W, bottom: bodyH, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect;
  img.getBoundingClientRect = () => {
    const m = /translate\((-?[\d.]+)px, (-?[\d.]+)px\) scale\(([\d.]+)\)/.exec(img.style.transform);
    const [x, y, s] = m ? [Number(m[1]), Number(m[2]), Number(m[3])] : [0, 0, 1];
    const w = REST_W * s;
    const h = restH * s;
    const left = BODY_W / 2 + x - w / 2;
    const top = restCY + y - h / 2;
    return { left, top, width: w, height: h, right: left + w, bottom: top + h, x: left, y: top, toJSON: () => ({}) } as DOMRect;
  };
  bodyH = 800;
  restH = 300;
  restCY = 400;
  closed = 0;
  now = 1000;
  vi.spyOn(performance, 'now').mockImplementation(() => now);
  stop = listenForImageGestures(scrim, body, () => closed++);
});
afterEach(() => {
  stop();
  vi.restoreAllMocks();
});

type P = { x: number; y: number };

/** A touch event on `target` with the fingers at `at` (a lift leaves `left`). */
function touch(target: EventTarget, type: string, at: P[], left: P[] = at) {
  const fingers = at.map((a) => ({ clientX: a.x, clientY: a.y }));
  const lift = type === 'touchend' || type === 'touchcancel';
  const changed = (lift ? left : at).map((a) => ({ clientX: a.x, clientY: a.y }));
  target.dispatchEvent(Object.assign(new Event(type, { bubbles: true }), { touches: fingers, changedTouches: changed }));
}

/** A finger down at (200, 100) on the image. */
const down = () => touch(img, 'touchstart', [{ x: 200, y: 100 }]);
const moveTo = (x: number, y: number) => touch(img, 'touchmove', [{ x, y }]);
const lift = () => touch(img, 'touchend', []);
/** Moves down to `y` in steps, `ms` apart. */
function pullTo(y: number, ms: number) {
  const steps = 5;
  for (let i = 1; i <= steps; i++) {
    now += ms / steps;
    moveTo(200, 100 + ((y - 100) * i) / steps);
  }
}

const pull = () => scrim.style.getPropertyValue('--pull');
/** Whether the panel shows a pull: moved down, or faded. */
const pulling = () => pull() !== '' || body.style.transform !== '';

describe('a pull down', () => {
  it('moves the panel with the finger and closes on a slow lift past 100 px, once', () => {
    down();
    pullTo(250, 1000);
    expect(body.style.transform).toBe('translateY(150px)');
    expect(pulling()).toBe(true);
    expect(pull()).toBe(String(150 / 240));
    now += 300;
    lift();
    expect(closed).toBe(1);
  });

  it('goes back on a lift before 100 px', () => {
    down();
    pullTo(150, 1000);
    expect(pulling()).toBe(true);
    now += 300;
    lift();
    expect(closed).toBe(0);
    expect(body.style.transform).toBe('');
    expect(pulling()).toBe(false);
    expect(pull()).toBe('');
  });

  it('closes on a fast flick of 40 px', () => {
    down();
    now += 40;
    moveTo(200, 120);
    now += 40;
    moveTo(200, 140);
    lift();
    expect(closed).toBe(1);
  });

  it('does not close on a pull past 120 px when the finger goes back up fast at the lift', () => {
    down();
    pullTo(240, 1000);
    now += 20;
    moveTo(200, 225);
    now += 20;
    moveTo(200, 210);
    // The pull is 110 px, past the 100, but the finger went 30 px up in 40 ms (-0.75 px/ms).
    expect(body.style.transform).toBe('translateY(110px)');
    lift();
    expect(closed).toBe(0);
    expect(body.style.transform).toBe('');
  });

  it('does not close on a quick flick when the finger then rests before the lift', () => {
    down();
    now += 20;
    moveTo(200, 120);
    now += 20;
    moveTo(200, 140);
    // iOS sends no move for a still finger: the flick is a second old at the lift.
    now += 300;
    lift();
    expect(closed).toBe(0);
    expect(body.style.transform).toBe('');
  });

  it('goes back on a cancelled touch, with nothing left on the panel', () => {
    down();
    pullTo(250, 1000);
    expect(pulling()).toBe(true);
    now += 300;
    touch(img, 'touchcancel', [], []);
    expect(closed).toBe(0);
    expect(body.style.transform).toBe('');
    expect(img.style.transform).toBe('');
    expect(pulling()).toBe(false);
    expect(scrim.classList.contains('is-touching')).toBe(false);
  });

  it('is nothing for a drag sideways or up, or a touch held 600 ms before it moves', () => {
    down();
    moveTo(300, 120);
    moveTo(300, 400);
    lift();
    down();
    moveTo(200, 20);
    moveTo(200, 400);
    lift();
    down();
    now += 600;
    moveTo(200, 300);
    moveTo(200, 400);
    lift();
    expect(closed).toBe(0);
    expect(body.style.transform).toBe('');
    expect(img.style.transform).toBe('');
    expect(pulling()).toBe(false);
  });

  it('goes back when the node the finger went down on is removed under it', () => {
    // The "Loading" placeholder replaced by the image: the node's own events reach no further.
    const holder = document.createElement('div');
    body.appendChild(holder);
    touch(holder, 'touchstart', [{ x: 200, y: 100 }]);
    now += 100;
    touch(holder, 'touchmove', [{ x: 200, y: 150 }]);
    expect(pulling()).toBe(true);
    holder.remove();
    touch(holder, 'touchmove', [{ x: 200, y: 160 }]);
    expect(body.style.transform).toBe('translateY(60px)');
    now += 300;
    touch(holder, 'touchend', []);
    expect(body.style.transform).toBe('');
    expect(pulling()).toBe(false);
    expect(scrim.classList.contains('is-touching')).toBe(false);
    expect(closed).toBe(0);
  });

  it('starts anew when the last touch never ended', () => {
    down();
    pullTo(250, 1000);
    expect(pulling()).toBe(true);
    // No touchend came (a lost event): the next touch ends the old one first.
    down();
    expect(pulling()).toBe(false);
    expect(body.style.transform).toBe('');
    pullTo(120, 100);
    expect(body.style.transform).toBe('translateY(20px)');
    now += 300;
    lift();
    expect(closed).toBe(0);
  });

  it('goes back when a second finger comes down, and closes nothing', () => {
    down();
    pullTo(250, 1000);
    expect(pulling()).toBe(true);
    touch(img, 'touchstart', [
      { x: 200, y: 250 },
      { x: 300, y: 250 },
    ]);
    expect(pulling()).toBe(false);
    expect(body.style.transform).toBe('');
    touch(img, 'touchend', [], []);
    expect(closed).toBe(0);
  });
});

describe('a pinch', () => {
  const two = (a: number, b: number): P[] => [
    { x: 250 - a, y: 400 },
    { x: 250 + b, y: 400 },
  ];
  /** Fingers 100 px apart around (250, 400), then 200 px apart. */
  function zoomIn() {
    touch(img, 'touchstart', two(50, 50));
    touch(img, 'touchmove', two(100, 100));
  }

  it('zooms the image around the midpoint and nothing else', () => {
    zoomIn();
    // The image's centre is (200, 400); the midpoint (250, 400) is 50 px right of it. At scale 2
    // the point under the midpoint is 50 px from the centre at rest and 100 px after: the image
    // moves 50 px left, t = m - c - (m0 - c - t0) * 2 = 50 - 100 = -50.
    expect(img.style.transform).toBe('translate(-50px, 0px) scale(2)');
    expect(pulling()).toBe(false);
    expect(body.style.transform).toBe('');
    expect(scrim.classList.contains('is-touching')).toBe(true);
    touch(img, 'touchend', [{ x: 150, y: 400 }], [{ x: 350, y: 400 }]);
    touch(img, 'touchend', []);
    expect(closed).toBe(0);
    expect(scrim.classList.contains('is-touching')).toBe(false);
  });

  it('is moved by one finger after it, within the image, and neither pulls nor closes', () => {
    zoomIn();
    touch(img, 'touchend', [{ x: 150, y: 400 }], [{ x: 350, y: 400 }]);
    touch(img, 'touchend', []);
    expect(img.style.transform).toBe('translate(-50px, 0px) scale(2)');
    down();
    // The image is 800 × 600 and the body 400 × 800: sideways it may move 200 px, up and down not at all.
    pullTo(300, 1000);
    expect(img.style.transform).toBe('translate(-50px, 0px) scale(2)');
    expect(body.style.transform).toBe('');
    moveTo(-300, 100);
    expect(img.style.transform).toBe('translate(-200px, 0px) scale(2)');
    now += 300;
    lift();
    expect(closed).toBe(0);
    expect(pulling()).toBe(false);
  });

  it('moves a zoomed image up and down while it is taller than the body', () => {
    restH = 1000;
    zoomIn();
    touch(img, 'touchend', [{ x: 150, y: 400 }], [{ x: 350, y: 400 }]);
    touch(img, 'touchend', []);
    down();
    moveTo(200, 500);
    expect(img.style.transform).toBe('translate(-50px, 400px) scale(2)');
    lift();
    expect(closed).toBe(0);
  });

  it('stays in its bounds when a third finger comes down and the fingers lift', () => {
    zoomIn();
    // The pinch carries the image past its edge (the midpoint 350 px to the right)...
    const far: P[] = [
      { x: 500, y: 400 },
      { x: 700, y: 400 },
    ];
    touch(img, 'touchmove', far);
    expect(img.getBoundingClientRect().left).toBeGreaterThan(0);
    // ...and a third finger ends the pinch: the image comes back within its edges.
    touch(img, 'touchstart', [...far, { x: 100, y: 600 }]);
    expect(img.getBoundingClientRect().left).toBeLessThanOrEqual(0);
    touch(img, 'touchmove', [...far, { x: 100, y: 700 }]);
    touch(img, 'touchend', [...far], [{ x: 100, y: 700 }]);
    touch(img, 'touchend', [{ x: 350, y: 400 }], [{ x: 150, y: 400 }]);
    touch(img, 'touchend', []);
    const m = /translate\((-?[\d.]+)px, (-?[\d.]+)px\) scale\(([\d.]+)\)/.exec(img.style.transform);
    const r = img.getBoundingClientRect();
    expect(m).not.toBeNull();
    expect(r.left).toBeLessThanOrEqual(0);
    expect(r.right).toBeGreaterThanOrEqual(BODY_W);
    expect(closed).toBe(0);
    expect(scrim.classList.contains('is-touching')).toBe(false);
  });

  it('is bounded by the body\'s rect, not by symmetry, when the padding is uneven', () => {
    // A bottom padding of 34 px (a home indicator): the image's centre sits 14 px above the body's.
    bodyH = 700;
    restCY = 336;
    restH = 1000;
    zoomIn();
    touch(img, 'touchend', [{ x: 150, y: 400 }], [{ x: 350, y: 400 }]);
    touch(img, 'touchend', []);
    down();
    moveTo(200, 2000);
    // Dragged down to the limit, the image's top edge is at the body's top, not above it.
    expect(img.getBoundingClientRect().top).toBe(0);
    moveTo(200, -3000);
    expect(img.getBoundingClientRect().bottom).toBe(bodyH);
    lift();
    expect(closed).toBe(0);
  });

  it('lets go of a pinch that stopped near scale 1 as no zoom, and the next pull closes', () => {
    touch(img, 'touchstart', two(50, 50));
    touch(img, 'touchmove', two(51, 51));
    expect(img.style.transform).not.toBe('');
    touch(img, 'touchend', []);
    expect(img.style.transform).toBe('');
    down();
    pullTo(250, 1000);
    now += 300;
    lift();
    expect(closed).toBe(1);
  });

  it('pinched in, settles at scale 1 with no transform on the last lift', () => {
    touch(img, 'touchstart', two(100, 100));
    touch(img, 'touchmove', two(25, 25));
    // At scale 1 and no shift the image carries no transform.
    expect(img.style.transform).toBe('');
    touch(img, 'touchend', []);
    expect(img.style.transform).toBe('');
    expect(closed).toBe(0);
  });
});

describe('a finger on the head', () => {
  it('alone neither pulls nor closes', () => {
    touch(head, 'touchstart', [{ x: 200, y: 20 }]);
    now += 100;
    touch(head, 'touchmove', [{ x: 200, y: 300 }]);
    expect(pulling()).toBe(false);
    now += 300;
    touch(head, 'touchend', []);
    expect(closed).toBe(0);
    expect(scrim.classList.contains('is-touching')).toBe(false);
  });

  it('joins a pinch begun on the image', () => {
    touch(img, 'touchstart', [{ x: 200, y: 300 }]);
    touch(head, 'touchstart', [
      { x: 200, y: 300 },
      { x: 200, y: 20 },
    ]);
    touch(img, 'touchmove', [
      { x: 200, y: 500 },
      { x: 200, y: 20 },
    ]);
    expect(img.style.transform).toMatch(/scale\(1\.7/);
    touch(img, 'touchend', [{ x: 200, y: 20 }], [{ x: 200, y: 500 }]);
    touch(head, 'touchend', []);
    expect(scrim.classList.contains('is-touching')).toBe(false);
  });

  it('that comes down during a pull leaves nothing pulled once both fingers lift', () => {
    down();
    pullTo(250, 1000);
    expect(pulling()).toBe(true);
    touch(head, 'touchstart', [
      { x: 200, y: 250 },
      { x: 300, y: 20 },
    ]);
    touch(img, 'touchend', [{ x: 300, y: 20 }], [{ x: 200, y: 250 }]);
    touch(head, 'touchend', []);
    expect(pulling()).toBe(false);
    expect(closed).toBe(0);
    expect(scrim.classList.contains('is-touching')).toBe(false);
  });
});

describe('the cleanup', () => {
  it('removes the classes, the variable and the transforms', () => {
    down();
    pullTo(150, 1000);
    expect(pulling()).toBe(true);
    stop();
    expect(pulling()).toBe(false);
    expect(scrim.classList.contains('is-touching')).toBe(false);
    expect(pull()).toBe('');
    expect(body.style.transform).toBe('');
    stop = listenForImageGestures(scrim, body, () => closed++);
    touch(img, 'touchstart', [
      { x: 150, y: 400 },
      { x: 350, y: 400 },
    ]);
    touch(img, 'touchmove', [
      { x: 50, y: 400 },
      { x: 450, y: 400 },
    ]);
    expect(img.style.transform).not.toBe('');
    stop();
    expect(img.style.transform).toBe('');
    expect(scrim.classList.contains('is-touching')).toBe(false);
  });
});
