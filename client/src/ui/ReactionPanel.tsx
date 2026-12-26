// The panel of the owner's reaction emoji at the piece of a text of the feed the owner selected (SPEC 0.303):
// one press sends the reaction, and the composer's text, files and focus stay as they were.

import type { RefObject } from 'preact';
import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import type { Reaction, ReactionOption } from '../proto';
import { placePanel, reactionTarget, type ReactionTarget } from './reactions';

/** This long after a mouse button's release the selection it made may still change: a double click's
 *  word, and a drag in WebKit, whose last `selectionchange` can come after the `pointerup`. */
const AFTER_RELEASE_MS = 400;
/** A selection that holds still this long on a touch screen (no button to release) is settled. */
const SETTLE_MS = 250;
/** A press on the panel is over this long after its pointer's release: a mouse's click comes right
 *  after the release. */
const PRESS_MS = 100;

/** The panel over the selection in `scope` (the chat) while `react` is given (where the chat has an
 *  input). It shows once the selection holds still: on the mouse's release (none while the button
 *  is down), otherwise `SETTLE_MS` after the last change; it follows the piece while the feed or the
 *  window moves and hides when the piece leaves the feed. A press takes what the selection was when
 *  the panel stood (iOS clears the selection before the click). */
export function ReactionPanel({
  scope,
  phone,
  options,
  refresh,
  react,
}: {
  scope: RefObject<HTMLElement | null>;
  phone: boolean;
  /** The owner's list of reactions, in the order the panel shows them (none: no panel). */
  options: readonly ReactionOption[];
  /** Reads the list from the hub again: another device may have changed it since the page read
   *  it (SPEC 0.306). Called each time the panel comes. */
  refresh?: () => void;
  react?: (reaction: Reaction) => void;
}) {
  const [target, setTarget] = useState<ReactionTarget | null>(null);
  const el = useRef<HTMLDivElement>(null);
  const touch = phone || (typeof matchMedia === 'function' && matchMedia('(pointer: coarse)').matches);

  // `react` is new on every render of the chat: the listeners follow whether there is one.
  const enabled = !!react;
  useEffect(() => {
    if (!enabled) return;
    const doc = scope.current?.ownerDocument ?? document;
    // The mouse button is down (a drag selects): no panel until it is released.
    let held = false;
    let releasedAt = 0;
    let pressing = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    // The end of a press on the panel, after its click (the effect's cleanup clears it too).
    let pressTimer: ReturnType<typeof setTimeout> | undefined;
    const show = () => {
      clearTimeout(timer);
      if (!held) setTarget(reactionTarget(scope.current));
    };
    const sync = () => {
      // A touch on the panel between its buttons clears the selection on iOS (a button presses on
      // its touchstart, before that): the panel stays for it.
      if (pressing) return;
      clearTimeout(timer);
      setTarget(null);
      if (held) return;
      if (Date.now() - releasedAt < AFTER_RELEASE_MS) show();
      else timer = setTimeout(show, SETTLE_MS);
    };
    const down = (e: PointerEvent) => {
      if ((e.target as Element | null)?.closest?.('.rx-panel')) pressing = true;
      else if (e.pointerType === 'mouse' && e.button === 0) held = true;
    };
    const up = (e: PointerEvent) => {
      if (pressing) {
        clearTimeout(pressTimer);
        pressTimer = setTimeout(() => {
          pressing = false;
          sync();
        }, PRESS_MS);
      } else if (e.pointerType === 'mouse' && held) {
        held = false;
        releasedAt = Date.now();
        show();
      }
    };
    // A press the browser took over (a swipe that began on the panel) has no click.
    const cancel = () => {
      held = false;
      pressing = false;
      sync();
    };
    doc.addEventListener('selectionchange', sync);
    doc.addEventListener('pointerdown', down, true);
    doc.addEventListener('pointerup', up, true);
    doc.addEventListener('pointercancel', cancel, true);
    return () => {
      clearTimeout(timer);
      clearTimeout(pressTimer);
      doc.removeEventListener('selectionchange', sync);
      doc.removeEventListener('pointerdown', down, true);
      doc.removeEventListener('pointerup', up, true);
      doc.removeEventListener('pointercancel', cancel, true);
      setTarget(null);
    };
  }, [scope, enabled]);

  // Where the panel stands, set on the element itself: it follows the scroll without a render.
  const place = useRef(() => {});
  place.current = () => {
    const node = el.current;
    if (!node || !target) return;
    const rects = [...target.range.getClientRects()].filter((r) => r.width > 1);
    // The part of the chat that scrolls: what of the piece is on screen.
    const feed = scope.current?.querySelector('.timeline');
    const view = window.visualViewport?.height ?? innerHeight;
    // A long list wraps into rows inside the feed (the size below is measured after it).
    if (feed) node.style.maxWidth = `${feed.getBoundingClientRect().width - 8}px`;
    const at = feed
      ? placePanel({
          rects,
          feed: feed.getBoundingClientRect(),
          size: { w: node.offsetWidth, h: node.offsetHeight },
          phone,
          viewport: view,
          screen: screen.height,
        })
      : null;
    node.hidden = !at;
    if (at) {
      node.style.top = `${at.top}px`;
      node.style.left = `${at.left}px`;
    }
  };
  // A list read again from the hub can have other buttons, so another size, or come to a panel
  // that had none: placed again.
  useLayoutEffect(() => place.current(), [target, phone, options]);
  // `refresh` is new on every render of the chat: only a new selection reads the list again.
  const refreshNow = useRef(refresh);
  refreshNow.current = refresh;
  useEffect(() => {
    if (target) refreshNow.current?.();
  }, [target]);
  useEffect(() => {
    if (!target) return;
    const go = () => place.current();
    document.addEventListener('scroll', go, true);
    addEventListener('resize', go);
    window.visualViewport?.addEventListener('resize', go);
    return () => {
      document.removeEventListener('scroll', go, true);
      removeEventListener('resize', go);
      window.visualViewport?.removeEventListener('resize', go);
    };
  }, [target]);

  if (!target || !react || !options.length) return null;
  const press = ({ emoji, meaning, quiet }: ReactionOption) => {
    react({ emoji, meaning, quiet, seq: target.seq, artifact_id: target.artifact_id, quote: target.quote, at: target.at, len: target.len });
    setTarget(null);
    // The selection goes only after the chat has rendered the piece tinted (Preact renders in a
    // microtask, a timer runs after it): WebKit on a Mac, its selection cleared and then, before
    // its next paint, the selected text replaced, keeps painting the selection on what of that
    // text stays until it is redrawn (a click on it); the text replaced while the selection is
    // still there, it paints none.
    const doc = scope.current?.ownerDocument;
    setTimeout(() => doc?.getSelection()?.removeAllRanges());
  };
  return (
    <div
      ref={el}
      class={`rx-panel${touch ? ' rx-touch' : ''}`}
      role="toolbar"
      aria-label="React to the selected text"
      // Keeps the selection and the focus where they are.
      onPointerDown={(e) => e.preventDefault()}
      onMouseDown={(e) => e.preventDefault()}
    >
      {options.map((option) => (
        <button
          key={option.emoji}
          type="button"
          class="rx-em"
          title={option.meaning}
          aria-label={option.meaning}
          onClick={() => press(option)}
          // On an iPhone iOS can keep the end of a touch until the next one, and for these buttons,
          // whose pointerdown the panel cancels to keep the selection, it dispatches nothing before
          // it: the touch itself presses. The panel goes with the press, and the touch's default is
          // cancelled: its click would land on what was under the panel.
          onTouchStart={(e) => {
            if (e.touches.length !== 1) return;
            e.preventDefault();
            press(option);
          }}
        >
          {option.emoji}
        </button>
      ))}
    </div>
  );
}
