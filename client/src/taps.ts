// iOS WebKit takes a tap for a hover, with no click, when a link or a button comes into view while
// it watches the tap (its ContentChangeObserver, over the whole page, offscreen parts included).
// It watches from the touchstart it dispatches to the page until the synthetic mouse events of the
// tap, and it dispatches touches only where the page listens to touch or pointer events.
//
// A scroll that began on a session row (the row listens to pointer events for the long press) left
// the watch open; the projects rendered after it were links that came into view, and the next tap
// on a project, where nothing listened, started no new watch: it only hovered the row, and a second
// tap opened the project. Every touch now reaches the page, so each tap is watched anew.
//
// While agents work the page renders new buttons all the time (a message's buttons on its
// delivery, the header's Stop on a change of state, a block in the feed), and any of them that
// appears during a tap takes its click: a press on Send was lost three times in a row. So a tap on
// a button or a link presses it itself when the finger is lifted, as a tap, and cancels the click
// iOS would or would not have made.
//
// On an iPhone iOS can keep the end of a touch until the next touch starts: the touchend
// comes then, with the next finger on the screen and not to be cancelled. For a button iOS still
// dispatches the mousedown of the tap while the touch is open, with no mouseup and no click after
// it, so that mousedown presses the button too. A cancelled pointerdown takes that mousedown away
// (the compatibility mouse events of Pointer Events): a button that keeps the input's focus keeps
// it on its mousedown.

/** What a tap presses: a button, a link, a details summary, an element in the role of a
 *  button, a menu item or an option (a slash command over the input). The innermost one under the
 *  finger. */
const PRESSABLE = 'button, a[href], summary, [role="button"], [role="menuitem"], [role="option"]';
/** What the browser's own press takes the focus from: a field being typed in. */
const TYPED = 'input, textarea, select, [contenteditable]';
/** A finger that goes farther than this from where it went down scrolls or drags: no press. */
const SLOP_PX = 10;
/** A touch held longer is a long press: no press, iOS and the page handle it as before. A phone row
 *  opens its menu at 450 ms; a lift between 450 and 500 ms presses the row, whose own click then
 *  sees its menu open and does not open the session. Measured between the touch events' own
 *  times: a page busy between the two runs its own clock past the finger's (a 79 ms tap read
 *  710 ms by `performance.now()` in the iOS simulator with the page stalled 700 ms). */
const HOLD_MS = 500;
/** A swipe whose finger was on the screen shorter than this, by the touch events' own times, is a
 *  fling: what it scrolled coasts on. After a drag held longer a tap on what still moves aims at
 *  what is under it and is pressed, which iOS does not do itself: on an iPhone a tap on a question
 *  card's answer 180 ms after a 31 px drag held 396 ms got no click from iOS, while the taps that
 *  reached the page on a feed still moving after a fling came after flings held 70–96 ms. */
const FLING_MS = 200;
/** Scroll events no farther apart than this after a fling are its momentum (in the iOS simulator a
 *  feed's come every 16 ms, 50–80 ms apart as it slows down); a finger that comes down in them on
 *  what scrolls stops the scroll, which iOS does not take for a tap: no press. */
const COAST_GAP_MS = 100;

/** Listens to every touch on the page (passive where a listener could hold up a scroll) and
 *  presses the button or link a tap was on when its finger is lifted, or on the mousedown iOS
 *  dispatches for it before that. */
export function listenForTaps(doc: Document = document): void {
  // The touch in progress: which one, where it went down, when, the pressable element it went down
  // on (none for a touch that stops a scroll), and whether its mousedown has pressed it.
  type Down = { id: number; x: number; y: number; at: number; el: Element | null; moved: boolean; pressed: boolean };
  let down: Down | null = null;
  // Whether scroll events have followed the last fling without a pause, when the last came, and
  // what it scrolled (the document or an element).
  let coasting = false;
  let scrolledAt = -Infinity;
  let scrolled: EventTarget | null = null;
  // Whether `e` ends a touch other than the one in progress: iOS delivers the end of an earlier
  // touch after the next one has started.
  const late = (e: TouchEvent) => !!down && !Array.from(e.changedTouches).some((t) => t.identifier === down!.id);
  // Whether the touch `d`, ending at `at`, presses what it went down on: a tap, not a scroll or a
  // drag, and not held for a long press, on an element that is not disabled.
  const presses = (d: Down, at: number): d is Down & { el: Element } =>
    !d.moved && !!d.el && at - d.at <= HOLD_MS && !d.el.matches(':disabled');
  // The touch `d` ends, lifted or cancelled, at `at` (its event's time); a fling leaves what it
  // scrolled coasting.
  const lifted = (d: Down | null, at: number) => {
    down = null;
    if (!d?.moved || at - d.at >= FLING_MS) return;
    coasting = true;
    scrolledAt = performance.now();
  };
  doc.addEventListener(
    'scroll',
    (e) => {
      const now = performance.now();
      if (now - scrolledAt > COAST_GAP_MS) coasting = false;
      scrolledAt = now;
      scrolled = e.target;
    },
    { capture: true, passive: true },
  );
  doc.addEventListener(
    'touchstart',
    (e) => {
      const now = performance.now();
      // A finger on what coasts stops it; one elsewhere (Send under a coasting feed) is a tap.
      const on = e.target instanceof Node && (scrolled === doc || (scrolled instanceof Node && scrolled.contains(e.target)));
      const stops = coasting && now - scrolledAt <= COAST_GAP_MS && on;
      if (on) coasting = false;
      const t = e.touches[0];
      // A second finger is a pinch or a gesture: no press for either.
      if (e.touches.length !== 1 || !t) {
        down = null;
        return;
      }
      const el = !stops && e.target instanceof Element ? e.target.closest(PRESSABLE) : null;
      down = { id: t.identifier, x: t.clientX, y: t.clientY, at: e.timeStamp, el, moved: false, pressed: false };
    },
    { passive: true },
  );
  doc.addEventListener(
    'touchmove',
    (e) => {
      const t = e.touches[0];
      if (!down || down.moved || !t) return;
      if (Math.hypot(t.clientX - down.x, t.clientY - down.y) > SLOP_PX) down.moved = true;
    },
    { passive: true },
  );
  doc.addEventListener(
    'touchcancel',
    (e) => {
      if (!late(e)) lifted(down, e.timeStamp);
    },
    { passive: true },
  );
  // A mousedown during the touch is the one iOS dispatches when it keeps the end of the touch. Its
  // default, what it does to the focus, is iOS's own. The mousedown of the press on touchend below
  // comes after the touch is forgotten.
  doc.addEventListener(
    'mousedown',
    (e) => {
      const d = down;
      if (!d || d.pressed || !presses(d, e.timeStamp)) return;
      if (!(e.target instanceof Node) || !d.el.contains(e.target)) return;
      (d.el as HTMLElement).click();
      d.pressed = true;
    },
    { passive: true },
  );
  // The click of iOS for a touch its mousedown has pressed: stopped before it reaches the element.
  doc.addEventListener(
    'click',
    (e) => {
      if (!down?.pressed || !(e.target instanceof Node) || !down.el?.contains(e.target)) return;
      e.preventDefault();
      e.stopImmediatePropagation();
    },
    { capture: true },
  );
  // Not passive: its preventDefault is what cancels the click of iOS.
  doc.addEventListener('touchend', (e) => {
    if (late(e)) return;
    const d = down;
    if (!d) return;
    lifted(d, e.timeStamp);
    // Pressed by its mousedown already: only the click of iOS is left to cancel.
    if (d.pressed) {
      if (e.cancelable) e.preventDefault();
      return;
    }
    const t = e.changedTouches[0];
    // (An element rendered away during the touch gets no end here: the end goes to the node the
    // touch went down on, inside it, and leaves the page.)
    if (!presses(d, e.timeStamp) || !t || e.touches.length > 0) return;
    const el = d.el;
    // A handler of the page took the touch, or iOS already made it a gesture of its own.
    if (e.defaultPrevented || !e.cancelable) return;
    // Lifted off the element (it moved from under the finger, or the finger slid off it).
    const r = el.getBoundingClientRect();
    if (t.clientX < r.left || t.clientX > r.right || t.clientY < r.top || t.clientY > r.bottom) return;
    e.preventDefault();
    // What the cancelled mousedown did: a press takes the focus from a field being typed in (a
    // title being renamed is saved on its blur; a phone's keyboard goes down), unless the page's
    // mousedown keeps it (the input's own buttons, a message's buttons).
    const active = doc.activeElement;
    const kept = !el.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true }));
    if (!kept && active instanceof HTMLElement && active.matches(TYPED) && !active.contains(el) && !el.contains(active)) active.blur();
    (el as HTMLElement).click();
  });
}
