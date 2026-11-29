// What holds the page's reload for a new client (`holdReload`, src/version.ts), seen the way the
// page sees it: a watcher whose fetch answers another build, over the document under test (the
// test's own, since what a field or a dialog holds is read from the page) with no touch, so that
// only a hold or the page's own input can stop its reload.

import { expect, vi } from 'vitest';
import { CLIENT_VERSION, watchClientVersion } from '../src/version';
import type { ConnState } from '../src/ws';

const other = { spec: CLIENT_VERSION.spec, commit: 'ffffffff' };

/** Whether the page would reload now onto another build. A fresh watcher and storage each
 *  time, so an earlier call's reload does not stand for this one's. `doc` is the document the
 *  screen under test renders into. */
export async function wouldReload(doc: Document = document): Promise<boolean> {
  const reload = vi.fn();
  let state: (s: ConnState) => void = () => {};
  const store = new Map<string, string>();
  const stop = watchClientVersion(
    { document: doc, location: { reload } } as unknown as Parameters<typeof watchClientVersion>[0],
    {
      onState: (fn) => {
        state = fn;
        return () => {};
      },
    },
    {
      fetch: (async () => ({ ok: true, json: async () => other })) as unknown as typeof fetch,
      now: () => 1_000_000,
      setInterval: () => 'timer',
      clearInterval: () => {},
      storage: () => ({ getItem: (k) => store.get(k) ?? null, setItem: (k, v) => void store.set(k, v) }),
    },
  );
  state('open');
  // The check is a few promise steps long: no timer is needed for it, but let them all run.
  for (let i = 0; i < 5; i++) await new Promise((r) => setTimeout(r, 0));
  stop();
  return reload.mock.calls.length > 0;
}

/** Waits until the page's reload is (or is not) held as `reloads` says. Preact runs the effects
 *  that take and release a hold after the paint, up to a frame after the render that asked for
 *  them, so one look right after a render may see the hold of the render before. */
export async function reloadIs(reloads: boolean, doc: Document = document): Promise<void> {
  await vi.waitFor(async () => expect(await wouldReload(doc)).toBe(reloads), { timeout: 2000, interval: 20 });
}
