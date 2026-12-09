/** The trim stays between 0 and twice this many pixels and moves by it when it would leave them.
 *  A whole number of CSS pixels, so that at a zoom of 1 such a move leaves the scroll range whole.
 *  At a page zoom a pixel of the scroll position is not a CSS pixel and the move leaves a fraction
 *  of one; the next round of `toEnd` takes it, and the band of twice the span keeps that round from
 *  moving the trim back (with a band of one span, a move up and a move down would take turns at
 *  some heights and leave the end off). */
const TRIM_SPAN = 4;

/** Scrolls `el` to the end of its content, the content's end at the window's end.
 *
 *  A browser holds a scroll position in whole pixels, rounded: WebKit in its own (CSS pixels, at a
 *  page zoom the zoomed ones), Chromium in the screen's. At the bottom of content whose height has
 *  a finer fraction (a line of a phone's feed is 19.6 px in the Compact look), the content's end
 *  stood up to half a pixel above or under the window's end, a different fraction after every line
 *  added above it, and a feed that follows its bottom jumped up and down by it while a thinking was
 *  written. `trim`, an empty block first in the content, takes the fraction: the scroll range
 *  is then whole and the end stays at the window's end. */
export function toEnd(el: HTMLElement, trim: HTMLElement | null): void {
  el.scrollTop = el.scrollHeight;
  const last = el.lastElementChild;
  if (!trim || !last || last === trim) return;
  let height = parseFloat(trim.style.height) || 0;
  const css = getComputedStyle(el);
  const pad = parseFloat(css.paddingBottom) || 0;
  const border = parseFloat(css.borderBottomWidth) || 0;
  const margin = parseFloat(getComputedStyle(last).marginBottom) || 0;
  // Content no taller than its window without the trim has no end to keep at the window's end.
  // Measured from the boxes, not from `scrollHeight`: that is rounded with the trim in it, so
  // content as high as its window under a trim of 2.5 px reads 303 - 2.5 and keeps the trim.
  const box = el.getBoundingClientRect();
  const content =
    (parseFloat(css.paddingTop) || 0) + last.getBoundingClientRect().bottom + margin + pad - trim.getBoundingClientRect().bottom;
  const shown = box.height - (parseFloat(css.borderTopWidth) || 0) - border;
  if (content <= shown + 1 / 128) {
    if (height) trim.style.height = '';
    return;
  }
  // One round puts the end right; at a page zoom, after the trim moved by `TRIM_SPAN`, a second.
  for (let round = 0; round < 3; round++) {
    const off = last.getBoundingClientRect().bottom + margin + pad - (box.bottom - border);
    if (Math.abs(off) < 1 / 128) return;
    // An offset past the span is no rounding: the window's end is not where it is measured (a
    // horizontal scrollbar takes the bottom of the box), and the trim cannot put it right.
    if (Math.abs(off) > TRIM_SPAN) return;
    height -= off;
    if (height < 0) height += TRIM_SPAN;
    else if (height >= 2 * TRIM_SPAN) height -= TRIM_SPAN;
    trim.style.height = `${height}px`;
    el.scrollTop = el.scrollHeight;
  }
}
