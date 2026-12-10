// The client knows which build it is, and an open page reloads onto the build the hub serves
// now. A hub update restarts the hub and replaces the client files, but a page already open (an
// iPhone's Home Screen app keeps its JS in memory for weeks) would live on with the old client.

import type { ConnState } from './ws';

declare const __HQC_SPEC__: string;
declare const __HQC_COMMIT__: string;

/** Baked in at build time (version.config.ts): the SPEC version and the commit it was built from. */
export const CLIENT_VERSION = { spec: __HQC_SPEC__, commit: __HQC_COMMIT__ };

interface Build {
  spec: string;
  commit: string;
}

/** Where the build a page reloaded for is kept, to reload for a build only once. */
const RELOADED_KEY = 'hqc.reloadedFor';
/** How long after the user's last touch of the page a reload still waits. */
const ACTIVE_MS = 5000;
const RETRY_MS = 1000;
const ACTIVITY_EVENTS = ['pointerdown', 'keydown', 'input', 'wheel', 'touchstart'];
/** Inputs that take no text: what they hold is a choice, not typed text. */
const NO_TEXT_INPUTS = new Set(['checkbox', 'radio', 'button', 'submit', 'reset', 'range', 'color', 'file', 'image']);

/** Set right before the page reloads itself onto a new build, read once by the next page. */
const SELF_RELOAD_KEY = 'hqc.selfReload';

/** The chat the page reloaded itself into (the one its `location.hash` names), until it has
 *  opened; null when the page was not reloaded by itself, its address names no chat, or the chat
 *  has opened. An address with no chat opens none by itself after the reload: a desktop's
 *  project address with a last session was replaced by that session's address already, and a
 *  phone's home or project list waits for a tap, which is the person's. */
let selfReloadedInto: string | null = null;

/** Takes the mark a self reload left (a page load calls this once). */
export function takeSelfReloadMark(win: Window): void {
  try {
    if (win.sessionStorage.getItem(SELF_RELOAD_KEY) === null) return;
    win.sessionStorage.removeItem(SELF_RELOAD_KEY);
    selfReloadedInto = /^#\/s\/([^/?]+)/.exec(win.location.hash)?.[1] ?? null;
  } catch {
    // No storage: no mark, and the chat visits as any other.
  }
}

/** Whether opening chat `sessionId` is the page's own reload, not the person's act: true once,
 *  for the chat the page reloaded into. */
export function openedBySelfReload(sessionId: string): boolean {
  if (selfReloadedInto === null || selfReloadedInto !== sessionId) return false;
  selfReloadedInto = null;
  return true;
}

let holds = 0;

/** Keeps the page from reloading until the returned function is called: for what a reload would
 *  lose and nothing stores (files attached to a message that is not sent). */
export function holdReload(): () => void {
  holds++;
  let held = true;
  return () => {
    if (!held) return;
    held = false;
    holds--;
  };
}

export interface WatchDeps {
  fetch?: typeof fetch;
  now?: () => number;
  setInterval?: (fn: () => void, ms: number) => unknown;
  clearInterval?: (id: unknown) => void;
  storage?: () => Pick<Storage, 'getItem' | 'setItem'>;
}

const buildKey = (b: Build) => `${b.spec} ${b.commit}`;

/** Whether the page holds input that a reload would lose: text in any field of the page, or an
 *  open dialog. What a field or a dialog holds lives in the page's memory only (a form not saved
 *  yet, an answer, a name), and a list of such forms kept by hand never ends, so the page itself
 *  is asked, focused or not. A field marked `data-kept` has its text stored elsewhere (the
 *  chat's draft, an open request card's answer) and counts only while it has the focus on a
 *  page on screen. */
export function unsavedInput(doc: Document): boolean {
  for (const el of doc.querySelectorAll('textarea, input')) {
    const field = el as HTMLTextAreaElement | HTMLInputElement;
    if (field.tagName === 'INPUT' && (NO_TEXT_INPUTS.has(field.type) || field.type === 'hidden')) continue;
    // A field the user cannot change shows what is already sent or stored (the text answer of
    // an answered question card, disabled by its fieldset: `disabled` reads the field's own
    // attribute only), not unsaved work.
    if (field.disabled || field.readOnly || field.closest('fieldset[disabled]')) continue;
    // A reload keeps such a field's text but would cut the typing: the keyboard goes, the caret
    // with it. Hidden, or in a window that is not the focused one, nobody is typing (on a
    // computer the chat puts the caret in it by itself, so the focus inside the page alone says
    // only that a draft is there).
    if (field.hasAttribute('data-kept') && (field !== doc.activeElement || doc.visibilityState === 'hidden' || !doc.hasFocus())) continue;
    if (field.value.trim() !== '') return true;
  }
  return doc.querySelector('[role="dialog"]') !== null;
}

/** Checks the hub's `version.json` when the socket opens (a hub update always reconnects it) and
 *  when the page comes back on screen, and reloads once it names another build, unless that would
 *  lose what the user is doing. Returns what stops it. */
export function watchClientVersion(
  win: Window,
  socket: { onState(fn: (s: ConnState) => void): () => void },
  deps: WatchDeps = {},
): () => void {
  const doc = win.document;
  const get = deps.fetch ?? win.fetch.bind(win);
  const now = deps.now ?? Date.now;
  const every = deps.setInterval ?? ((fn, ms) => win.setInterval(fn, ms));
  const stopEvery = deps.clearInterval ?? ((id) => win.clearInterval(id as number));
  const storage = deps.storage ?? (() => win.sessionStorage);

  let pending: Build | null = null;
  let checking = false;
  let timer: unknown = null;
  let touched = -Infinity;

  const hidden = () => doc.visibilityState === 'hidden';
  const busy = () => holds > 0 || unsavedInput(doc) || (!hidden() && now() - touched < ACTIVE_MS);

  /** No reload pending any more. */
  const forget = () => {
    pending = null;
    if (timer === null) return;
    stopEvery(timer);
    timer = null;
  };

  const reloadIfFree = () => {
    if (!pending || busy()) return;
    const build = pending;
    forget();
    try {
      storage().setItem(RELOADED_KEY, buildKey(build));
    } catch {
      // No storage, no guard against reloading for one build twice: behind a stale cache that
      // would reload on every open socket, so such a page stays as it is.
      return;
    }
    try {
      storage().setItem(SELF_RELOAD_KEY, '1');
    } catch {
      // Not marked: the reloaded page's chat visits.
    }
    win.location.reload();
  };

  const reloadedFor = (b: Build): boolean => {
    try {
      return storage().getItem(RELOADED_KEY) === buildKey(b);
    } catch {
      return false;
    }
  };

  const check = async () => {
    if (checking) return;
    checking = true;
    try {
      // An older hub has no file and a sign-in proxy answers with a redirect: neither says
      // anything about the build.
      const res = await get('version.json', { cache: 'no-store', redirect: 'manual' });
      if (!res.ok) return;
      const body: unknown = await res.json();
      const b = body as Partial<Build> | null;
      if (typeof b?.spec !== 'string' || typeof b.commit !== 'string') return;
      const remote = { spec: b.spec, commit: b.commit };
      // The page's own build (the hub rolled back before a pending reload came), or still older
      // after a reload for this very build (a cache in front of the hub serves the old files, and
      // reloading again would loop): nothing to reload for, a pending reload included.
      if ((remote.spec === CLIENT_VERSION.spec && remote.commit === CLIENT_VERSION.commit) || reloadedFor(remote)) {
        forget();
        return;
      }
      pending = remote;
      timer ??= every(reloadIfFree, RETRY_MS);
      reloadIfFree();
    } catch {
      // The hub was not reached: the next open socket or visible page checks again.
    } finally {
      checking = false;
    }
  };

  const touch = () => {
    touched = now();
  };
  // Hidden, the page may reload for a pending build at once (nobody is looking, the activity
  // rule is off); shown again, it checks the hub first.
  const onVisibility = () => {
    if (doc.visibilityState === 'visible') void check();
    reloadIfFree();
  };

  for (const ev of ACTIVITY_EVENTS) doc.addEventListener(ev, touch, { capture: true, passive: true });
  doc.addEventListener('visibilitychange', onVisibility);
  const offState = socket.onState((s) => {
    if (s === 'open') void check();
  });

  return () => {
    for (const ev of ACTIVITY_EVENTS) doc.removeEventListener(ev, touch, { capture: true });
    doc.removeEventListener('visibilitychange', onVisibility);
    offState();
    forget();
  };
}
