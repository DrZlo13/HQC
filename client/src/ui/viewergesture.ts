// The gestures of the image viewer and of the drawing. On a computer (`listenForTrackpadPinch`) a
// pinch on the trackpad zooms the image, in a phone's layout too, which a narrow window has. In the
// drawing, where one finger draws, two zoom the image and move it (`listenForTouchPinch`). In the
// viewer on a phone (`listenForImageGestures`) a pinch zooms the image alone (not the page with the
// header), one finger moves a zoomed image, and a pull down below the header on an unzoomed image
// closes the viewer, the panel following the finger and fading out.
//
// In the viewer on a phone:
//
// Touch events, not pointer events: Safari on iOS fires `pointercancel` as soon as a pan strays
// (w3c/pointerevents#303). All listeners are passive; the browser's own pan and zoom are switched
// off by `touch-action: none` on the viewer and on its body (styles.css). The start of a touch is
// heard on the scrim, so a second finger on the head joins a pinch; one finger that goes down
// outside the body neither pulls nor moves the image. The rest of a touch is heard on the node
// each finger went down on, as swipequote.ts does: such a node (the "Loading" placeholder,
// replaced by the image under a pulling finger) goes on receiving the finger's events after it is
// removed from the page, and they then bubble nowhere.

/** A finger that goes farther than this from where it went down has chosen its gesture. */
const SLOP_PX = 10;
/** A touch held this long before it moves is a long press: no pull (as in swipequote.ts). */
const HOLD_MS = 500;
/** A pull lifted past this closes the viewer. */
const CLOSE_PX = 100;
/** The pull at which the fade is complete (`--pull` is 1). */
const FADE_PX = 240;
/** A lift this fast (px per ms, downwards) closes from any length of pull. */
const FLICK_PX_PER_MS = 0.5;
/** The lift's speed is read from the moves of this last stretch of time. */
const VELOCITY_WINDOW_MS = 100;
const MAX_SCALE = 5;
/** A pinch let go below this scale is no zoom: the image goes back to its place. */
const MIN_ZOOM = 1.05;

type Mode = 'none' | 'undecided' | 'pull' | 'pan' | 'pinch' | 'ignored';
type Point = { x: number; y: number };

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));
const midpoint = (t: TouchList): Point => ({ x: (t[0].clientX + t[1].clientX) / 2, y: (t[0].clientY + t[1].clientY) / 2 });
const distance = (t: TouchList) => Math.hypot(t[0].clientX - t[1].clientX, t[0].clientY - t[1].clientY);
/** Where `p` is in `box`, as parts of its size. */
const partOf = (box: DOMRect, p: Point): Point => ({ x: (p.x - box.left) / box.width, y: (p.y - box.top) / box.height });

/** Listens to the touches on `scrim` and on `body` in it (the `.viewer-body` of a phone's image
 *  viewer) and calls `close` when a pull down is lifted for it. `scrim` carries the fade. Returns
 *  what removes the listeners and everything they set. */
export function listenForImageGestures(scrim: HTMLElement, body: HTMLElement, close: () => void): () => void {
  // The image's transform: its scale and its shift in px, from the centre of its place.
  let scale = 1;
  let tx = 0;
  let ty = 0;
  let mode: Mode = 'none';
  let img: HTMLImageElement | null = null;
  // Where and when the first finger went down, and the pull's moves of the last stretch of time.
  let from = { x: 0, y: 0, at: 0 };
  let pulled = 0;
  let samples: { y: number; at: number }[] = [];
  // What a pan starts from: the shift at its start and the finger's place then.
  let panFrom = { tx: 0, ty: 0, x: 0, y: 0 };
  // What a pinch starts from: the midpoint and the distance of the fingers, the scale and the
  // shift, and the centre of the image's place (it does not move with the scale or the shift).
  let pinchFrom = { m: { x: 0, y: 0 }, d: 1, scale: 1, tx: 0, ty: 0, c: { x: 0, y: 0 } };
  // The nodes the fingers of the touch in progress went down on, which hold its other listeners.
  const targets = new Set<EventTarget>();
  // The shift last written to the image: the image's rect is the image at this shift.
  const shown = { tx: 0, ty: 0 };

  const write = () => {
    if (!img) return;
    shown.tx = tx;
    shown.ty = ty;
    if (scale === 1 && tx === 0 && ty === 0) img.style.removeProperty('transform');
    else img.style.transform = `translate(${tx}px, ${ty}px) scale(${scale})`;
  };

  /** Keeps the image from being taken past its edges: a zoomed image may move only as far as it
   *  has more than the body shows, and an axis it does not overflow goes back to its rest place.
   *  The limits come from the rects, not from symmetry: the body's padding is not the same on every
   *  side, so the image's centre is not the body's. The image's rect is as last written (`shown`),
   *  so this is called before `write` and never after the shift was changed in the page. */
  const clampShift = () => {
    if (!img) return;
    if (scale === 1) {
      tx = 0;
      ty = 0;
      return;
    }
    const r = img.getBoundingClientRect();
    const b = body.getBoundingClientRect();
    tx = r.width > b.width ? clamp(tx, shown.tx + b.right - r.right, shown.tx + b.left - r.left) : 0;
    ty = r.height > b.height ? clamp(ty, shown.ty + b.bottom - r.bottom, shown.ty + b.top - r.top) : 0;
  };

  const snapBack = () => {
    scrim.style.removeProperty('--pull');
    body.style.removeProperty('transform');
  };

  const settle = () => {
    scale = clamp(scale, 1, MAX_SCALE);
    if (scale < MIN_ZOOM) scale = 1;
    clampShift();
    write();
  };

  const startPan = (t: Touch) => {
    mode = 'pan';
    panFrom = { tx, ty, x: t.clientX, y: t.clientY };
  };

  /** Takes the listeners off the nodes the fingers went down on. */
  const detach = () => {
    for (const t of targets) {
      t.removeEventListener('touchmove', move);
      t.removeEventListener('touchend', end);
      t.removeEventListener('touchcancel', end);
    }
    targets.clear();
  };

  const start = (e: TouchEvent) => {
    // A touch whose end never came is left over from before: it ends here, as its lift would.
    if (e.touches.length === 1 && mode !== 'none') {
      if (mode === 'pull') snapBack();
      else if (mode === 'pan' || mode === 'pinch') settle();
      scrim.classList.remove('is-touching');
      detach();
      mode = 'none';
    }
    img = body.querySelector('img');
    scrim.classList.add('is-touching');
    const target = e.target;
    if (target && !targets.has(target)) {
      targets.add(target);
      target.addEventListener('touchmove', move, { passive: true });
      target.addEventListener('touchend', end, { passive: true });
      target.addEventListener('touchcancel', end, { passive: true });
    }
    if (e.touches.length === 1) {
      // On the head (Download, Close) a finger is a tap, pressed by taps.ts on its lift, not a pull.
      if (!(target instanceof Node) || !body.contains(target)) {
        mode = 'ignored';
        return;
      }
      const t = e.touches[0];
      from = { x: t.clientX, y: t.clientY, at: performance.now() };
      samples = [];
      if (scale > 1) startPan(t);
      else mode = 'undecided';
      return;
    }
    // A second finger: the pull in progress goes back, and the two fingers pinch.
    if (mode === 'pull') snapBack();
    if (e.touches.length === 2 && img) {
      const rect = img.getBoundingClientRect();
      const m = midpoint(e.touches);
      pinchFrom = {
        m,
        d: Math.max(1, distance(e.touches)),
        scale,
        tx,
        ty,
        c: { x: rect.left + rect.width / 2 - tx, y: rect.top + rect.height / 2 - ty },
      };
      mode = 'pinch';
      return;
    }
    mode = 'ignored';
    settle();
  };

  // Both take an `Event`, which is what the listeners of any node are given; a move or a lift of
  // two fingers on two nodes is seen twice, and both are right with it: a pinch and a pan are
  // computed from the fingers' places, and a lift once the touch has ended is nothing.
  function move(ev: Event) {
    const e = ev as TouchEvent;
    if (mode === 'none' || mode === 'ignored') return;
    if (mode === 'pinch') {
      if (e.touches.length !== 2 || !img) return;
      const p = pinchFrom;
      const m = midpoint(e.touches);
      scale = clamp((p.scale * distance(e.touches)) / p.d, 1, MAX_SCALE);
      // The point of the image that was under the first midpoint stays under the current one.
      const k = scale / p.scale;
      tx = m.x - p.c.x - (p.m.x - p.c.x - p.tx) * k;
      ty = m.y - p.c.y - (p.m.y - p.c.y - p.ty) * k;
      write();
      return;
    }
    const t = e.touches[0];
    if (!t || e.touches.length !== 1) return;
    if (mode === 'pan') {
      tx = panFrom.tx + t.clientX - panFrom.x;
      ty = panFrom.ty + t.clientY - panFrom.y;
      clampShift();
      write();
      return;
    }
    const now = performance.now();
    const dx = t.clientX - from.x;
    const dy = t.clientY - from.y;
    if (mode === 'undecided') {
      if (Math.hypot(dx, dy) <= SLOP_PX) return;
      if (dy <= 0 || dy <= Math.abs(dx) || now - from.at > HOLD_MS) {
        mode = 'ignored';
        return;
      }
      mode = 'pull';
    }
    pulled = Math.max(0, dy);
    samples.push({ y: t.clientY, at: now });
    while (samples.length > 1 && now - samples[0].at > VELOCITY_WINDOW_MS) samples.shift();
    body.style.transform = `translateY(${pulled}px)`;
    scrim.style.setProperty('--pull', String(Math.min(1, pulled / FADE_PX)));
  }

  /** Whether the lift of the pull closes the viewer: a pull past CLOSE_PX does unless the finger is
   *  going back up fast, a fast flick down does from any length. A finger that has not moved for
   *  longer than the window (iOS sends no move for a still finger) has no speed. */
  const closes = () => {
    const first = samples[0];
    const last = samples[samples.length - 1];
    const span = first && last ? last.at - first.at : 0;
    const still = !last || performance.now() - last.at > VELOCITY_WINDOW_MS;
    const v = span > 0 && !still ? (last.y - first.y) / span : 0;
    return v >= FLICK_PX_PER_MS || (pulled >= CLOSE_PX && v > -FLICK_PX_PER_MS);
  };

  function end(ev: Event) {
    const e = ev as TouchEvent;
    if (mode === 'none') return;
    const cancelled = e.type === 'touchcancel';
    if (!cancelled && e.touches.length > 0) {
      // One finger of a pinch lifted: the image settles and the other finger moves it.
      if (mode === 'pinch' && e.touches.length === 1) {
        settle();
        if (scale > 1) startPan(e.touches[0]);
        else mode = 'ignored';
      }
      return;
    }
    scrim.classList.remove('is-touching');
    detach();
    if (mode === 'pull') {
      if (!cancelled && closes()) {
        // The pull is left as it is: the viewer unmounts in this same task (the owner's `close`
        // sets state, which renders in a microtask, before a frame is painted), and the cleanup
        // of its effect resets what the pull set.
        mode = 'none';
        close();
        return;
      }
      snapBack();
    } else if (mode === 'pan' || mode === 'pinch') {
      settle();
    }
    mode = 'none';
  }

  const stop = () => {
    scrim.removeEventListener('touchstart', start);
    detach();
  };

  scrim.addEventListener('touchstart', start, { passive: true });
  return () => {
    stop();
    snapBack();
    scrim.classList.remove('is-touching');
    img?.style.removeProperty('transform');
  };
}

/** The zoom of the image in `body` (the `.viewer-body` of the image viewer or of the drawing). The
 *  image gets a larger size, not a transform: the panel grows with it up to the window, then `body`
 *  scrolls it, as the browser scrolls anything or, where it is no scroller, by script alone. */
export function imageZoom(body: HTMLElement) {
  let scale = 1;
  // The image's size at the scale of 1, fitted to the window by styles.css, and the image it is of.
  let fitted = { width: 0, height: 0 };
  let sized: HTMLElement | null = null;

  /** The image on the screen; in a cropped drawing its part, in the image's place. None while it is
   *  not loaded, or is a HEIC being decoded: its box is that of the alternative text. */
  const shown = (): HTMLElement | null => {
    const img = body.querySelector('img');
    return body.querySelector<HTMLElement>('.draw-cut') ?? (img?.naturalWidth ? img : null);
  };

  /** Leaves the image's size to styles.css. */
  const fit = () => {
    scale = 1;
    for (const p of ['width', 'height', 'max-width', 'max-height']) sized?.style.removeProperty(p);
  };

  return {
    scale: () => scale,
    box: () => shown()?.getBoundingClientRect(),
    /** Zooms the image to the scale `to` with its point `part` (`partOf`) at `at` of the screen, as
     *  far as the image scrolls. */
    zoom(to: number, part: Point, at: Point) {
      const img = shown();
      if (!img) return;
      sized = img;
      if (scale === 1) fitted = img.getBoundingClientRect();
      scale = clamp(to, 1, MAX_SCALE);
      if (scale === 1) fit();
      else {
        img.style.width = `${fitted.width * scale}px`;
        img.style.height = `${fitted.height * scale}px`;
        img.style.maxWidth = img.style.maxHeight = 'none';
      }
      const after = img.getBoundingClientRect();
      body.scrollLeft += after.left + part.x * after.width - at.x;
      body.scrollTop += after.top + part.y * after.height - at.y;
    },
    fit,
  };
}

/** Listens to the touches on `scrim` of a drawing (so a small image is pinched from beside it too)
 *  and, with two fingers on the screen, zooms the image by how far apart they go and moves it with
 *  the point between them. `onPinch` is told when a second finger goes down and when
 *  fewer than two are left. By `touches`, not by pointer events: iOS can keep the end of a touch
 *  until the next one starts, and `touches` is right then. Returns what removes the listeners and
 *  the size they set. */
export function listenForTouchPinch(scrim: HTMLElement, image: ReturnType<typeof imageZoom>, onPinch: (on: boolean) => void): () => void {
  // What the pinch starts from: the distance of the fingers, the scale and the point between them.
  let from: { apart: number; scale: number; part: Point } | null = null;
  const end = () => {
    if (!from) return;
    from = null;
    onPinch(false);
  };
  const touch = (e: TouchEvent) => {
    if (e.touches.length < 2) return end();
    const middle = midpoint(e.touches);
    if (from && e.type === 'touchmove') return image.zoom((from.scale * distance(e.touches)) / from.apart, from.part, middle);
    // Anew from the fingers there are now: they may be other two than before.
    const box = image.box();
    if (!box) return;
    from = { apart: Math.max(1, distance(e.touches)), scale: image.scale(), part: partOf(box, middle) };
    onPinch(true);
  };
  const types = ['touchstart', 'touchmove', 'touchend', 'touchcancel'] as const;
  for (const type of types) scrim.addEventListener(type, touch, { passive: true });
  return () => {
    for (const type of types) scrim.removeEventListener(type, touch);
    end();
    image.fit();
  };
}

/** WebKit's event of a pinch, not in TypeScript's DOM types. `scale` is counted from its start. */
type GestureEvent = MouseEvent & { scale: number };

/** Listens to the pinches of a trackpad over `scrim` and zooms the image in `body` around the
 *  pointer. WebKit (Safari, the macOS app) sends a pinch as gesture events, the other browsers as a
 *  wheel with `ctrlKey`. Returns what removes the listeners and the size they set. */
export function listenForTrackpadPinch(scrim: HTMLElement, body: HTMLElement, image = imageZoom(body)): () => void {
  let scaleAtStart = 1;
  // The pointer, the point of the image nearest it (as parts of its size, and where it was on the
  // screen) and the scroll the last zoom left. A pinch keeps to the point it began at: while the
  // panel grows, the image stays in the window's middle and that point leaves the pointer.
  let aim = { x: NaN, y: NaN, part: { x: 0, y: 0 }, at: { x: 0, y: 0 }, left: 0, top: 0 };

  const zoom = (to: number, x: number, y: number) => {
    if (x !== aim.x || y !== aim.y || body.scrollLeft !== aim.left || body.scrollTop !== aim.top) {
      const box = image.box();
      if (!box) return;
      const at = { x: clamp(x, box.left, box.right), y: clamp(y, box.top, box.bottom) };
      aim = { ...aim, x, y, at, part: partOf(box, at) };
    }
    image.zoom(to, aim.part, aim.at);
    aim.left = body.scrollLeft;
    aim.top = body.scrollTop;
  };

  // The default action of each is the page's own zoom.
  const wheel = (e: WheelEvent) => {
    if (!e.ctrlKey) return;
    e.preventDefault();
    // Chromium's `deltaY` of a pinch is -100 times the natural logarithm of its scale.
    zoom(image.scale() * Math.exp(-e.deltaY / 100), e.clientX, e.clientY);
  };
  const gestureStart = (e: Event) => {
    e.preventDefault();
    scaleAtStart = image.scale();
  };
  const gestureChange = (ev: Event) => {
    const e = ev as GestureEvent;
    e.preventDefault();
    zoom(scaleAtStart * e.scale, e.clientX, e.clientY);
  };

  scrim.addEventListener('wheel', wheel, { passive: false });
  scrim.addEventListener('gesturestart', gestureStart);
  scrim.addEventListener('gesturechange', gestureChange);
  return () => {
    scrim.removeEventListener('wheel', wheel);
    scrim.removeEventListener('gesturestart', gestureStart);
    scrim.removeEventListener('gesturechange', gestureChange);
    image.fit();
  };
}
