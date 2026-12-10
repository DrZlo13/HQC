// @vitest-environment happy-dom
// An open page reloads onto the build the hub serves, unless that would lose what the user is
// doing (src/version.ts).

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Window as HappyWindow } from 'happy-dom';
import { CLIENT_VERSION, holdReload, openedBySelfReload, takeSelfReloadMark, watchClientVersion, type WatchDeps } from '../src/version';
import type { ConnState } from '../src/ws';

describe('the page reloads onto the build the hub serves', () => {
  let win: HappyWindow;
  let reload: ReturnType<typeof vi.fn>;
  let clock: number;
  let tick: () => void;
  let stopped: unknown[];
  let remote: () => Promise<Response>;
  let fetches: number;
  let state: (s: ConnState) => void;
  let store: Map<string, string> | null;
  let stop: () => void;
  const releases: Array<() => void> = [];

  const other = { spec: CLIENT_VERSION.spec, commit: 'ffffffff' };
  const json = (body: unknown) => async () => new Response(JSON.stringify(body), { headers: { 'content-type': 'application/json' } });
  const flush = () => new Promise((r) => setTimeout(r, 0));
  const setVisibility = (v: 'visible' | 'hidden') => Object.defineProperty(win.document, 'visibilityState', { value: v, configurable: true });
  const touch = (type = 'pointerdown') => win.document.dispatchEvent(new win.Event(type, { bubbles: true }));

  beforeEach(() => {
    win = new HappyWindow({ url: 'http://hqc.test/' });
    setVisibility('visible');
    reload = vi.fn();
    clock = 1_000_000;
    tick = () => {};
    stopped = [];
    fetches = 0;
    remote = json(CLIENT_VERSION);
    store = new Map();
    const deps: WatchDeps = {
      fetch: (async (url: unknown, init: unknown) => {
        fetches++;
        expect(url).toBe('version.json');
        expect(init).toEqual({ cache: 'no-store', redirect: 'manual' });
        return remote();
      }) as typeof fetch,
      now: () => clock,
      setInterval: (fn) => {
        tick = fn;
        return 'timer';
      },
      clearInterval: (id) => stopped.push(id),
      storage: () => {
        if (!store) throw new Error('no storage');
        return { getItem: (k) => store!.get(k) ?? null, setItem: (k, v) => void store!.set(k, v) };
      },
    };
    const fake = {
      document: win.document,
      location: { reload },
    } as unknown as Window;
    const socket = {
      onState: (fn: (s: ConnState) => void) => {
        state = fn;
        return () => {};
      },
    };
    stop = watchClientVersion(fake, socket, deps);
  });

  afterEach(() => {
    stop();
    while (releases.length) releases.pop()!();
  });

  const open = async () => {
    state('open');
    await flush();
  };

  it('does nothing on the same build', async () => {
    await open();
    expect(fetches).toBe(1);
    expect(reload).not.toHaveBeenCalled();
  });

  it('reloads when the hub serves a build with another commit', async () => {
    remote = json(other);
    await open();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it('marks its own reload, so the page it loads knows the reload was not the person opening a chat', async () => {
    remote = json(other);
    await open();
    expect(reload).toHaveBeenCalledTimes(1);
    expect(store!.get('hqc.selfReload')).toBe('1');
  });

  it('marks nothing when the page does not reload', async () => {
    await open();
    expect(reload).not.toHaveBeenCalled();
    expect(store!.has('hqc.selfReload')).toBe(false);
  });

  it('reloads for another SPEC version too', async () => {
    remote = json({ spec: '999.1', commit: CLIENT_VERSION.commit });
    await open();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it.each([
    ['a missing file', async () => new Response('not found', { status: 404 })],
    ['an answer that is not JSON', async () => new Response('<html>', { status: 200 })],
    ['a JSON without the version', json({ spec: 1 })],
    ['a redirect of a sign-in proxy', async () => ({ ok: false, status: 0, type: 'opaqueredirect', json: async () => ({}) }) as unknown as Response],
    ['a failed fetch', async () => Promise.reject(new Error('offline'))],
  ])('does nothing on %s', async (_what, answer) => {
    remote = answer;
    await open();
    expect(fetches).toBe(1);
    expect(reload).not.toHaveBeenCalled();
  });

  it('checks when the page comes back on screen, not when it goes away', async () => {
    remote = json(other);
    setVisibility('hidden');
    win.document.dispatchEvent(new win.Event('visibilitychange'));
    await flush();
    expect(fetches).toBe(0);
    setVisibility('visible');
    win.document.dispatchEvent(new win.Event('visibilitychange'));
    await flush();
    expect(fetches).toBe(1);
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it('does not check on other socket states, and only one check at a time', async () => {
    let finish!: (r: Response) => void;
    remote = () => new Promise<Response>((r) => (finish = r));
    state('connecting');
    state('closed');
    await flush();
    expect(fetches).toBe(0);
    state('open');
    state('open');
    await flush();
    expect(fetches).toBe(1);
    finish(new Response(JSON.stringify(CLIENT_VERSION)));
  });

  it('waits while a textarea holds text, focused or not, reloads once it is emptied', async () => {
    const area = win.document.createElement('textarea');
    win.document.body.appendChild(area);
    area.value = 'half a message';
    remote = json(other);
    await open();
    expect(reload).not.toHaveBeenCalled();
    area.focus();
    tick();
    expect(reload).not.toHaveBeenCalled();
    area.value = '  ';
    tick();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it('waits while a text input holds text, focused or not, but not for a checkbox, a hidden input or an empty one', async () => {
    remote = json(other);
    const input = win.document.createElement('input');
    input.type = 'text';
    win.document.body.appendChild(input);
    input.value = 'abc';
    for (const [type, value] of [['checkbox', 'on'], ['hidden', 'x'], ['radio', 'on'], ['file', '']]) {
      const el = win.document.createElement('input');
      el.type = type;
      el.value = value;
      win.document.body.appendChild(el);
    }
    await open();
    expect(reload).not.toHaveBeenCalled();
    input.value = '';
    tick();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it('does not wait for a field marked data-kept (its text is stored elsewhere) unless it is being typed in', async () => {
    const area = win.document.createElement('textarea');
    area.setAttribute('data-kept', '');
    win.document.body.appendChild(area);
    area.value = 'a draft the chat keeps';
    area.focus();
    remote = json(other);
    await open();
    expect(reload).not.toHaveBeenCalled();
    area.blur();
    tick();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it('does not wait for a focused data-kept field while the window is not the focused one', async () => {
    const area = win.document.createElement('textarea');
    area.setAttribute('data-kept', '');
    win.document.body.appendChild(area);
    area.value = 'a draft the chat keeps';
    area.focus();
    // On screen, the user in another app: the caret stays in the field.
    win.document.hasFocus = () => false;
    remote = json(other);
    await open();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it('does not wait for a focused data-kept field on a hidden page', async () => {
    const area = win.document.createElement('textarea');
    area.setAttribute('data-kept', '');
    win.document.body.appendChild(area);
    area.value = 'a draft the chat keeps';
    area.focus();
    setVisibility('hidden');
    remote = json(other);
    await open();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it('does not wait for a disabled or read-only field: it shows what is sent already', async () => {
    const answered = win.document.createElement('textarea');
    answered.disabled = true;
    answered.value = 'the answer sent with the card';
    const shown = win.document.createElement('input');
    shown.type = 'text';
    shown.readOnly = true;
    shown.value = 'a stored value';
    // Disabled by its fieldset, as on a closed question card: its own `disabled` is false.
    const set = win.document.createElement('fieldset');
    set.disabled = true;
    const sent = win.document.createElement('input');
    sent.type = 'text';
    sent.value = 'an Other answer sent';
    set.appendChild(sent);
    win.document.body.append(answered, shown, set);
    remote = json(other);
    await open();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it('waits while a dialog is open, reloads once it is closed', async () => {
    const dialog = win.document.createElement('div');
    dialog.setAttribute('role', 'dialog');
    win.document.body.appendChild(dialog);
    remote = json(other);
    await open();
    expect(reload).not.toHaveBeenCalled();
    dialog.remove();
    tick();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it('waits while a reload is held, until the holder is released', async () => {
    const release = holdReload();
    releases.push(release);
    remote = json(other);
    await open();
    expect(reload).not.toHaveBeenCalled();
    tick();
    expect(reload).not.toHaveBeenCalled();
    release();
    release();
    tick();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it('waits 5 s after the last touch of the page, in every kind of touch', async () => {
    remote = json(other);
    touch('wheel');
    await open();
    expect(reload).not.toHaveBeenCalled();
    clock += 4900;
    tick();
    expect(reload).not.toHaveBeenCalled();
    clock += 200;
    tick();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it.each(['pointerdown', 'keydown', 'input', 'wheel', 'touchstart'])('counts %s as the user being active', async (type) => {
    remote = json(other);
    touch(type);
    await open();
    expect(reload).not.toHaveBeenCalled();
  });

  it('ignores the activity rule while the page is hidden', async () => {
    remote = json(other);
    touch();
    setVisibility('hidden');
    await open();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it('reloads for a pending build as the page goes away, not on the next tick', async () => {
    remote = json(other);
    touch();
    await open();
    expect(reload).not.toHaveBeenCalled();
    // A hidden iPhone page may never run its timer again: going away is the moment.
    setVisibility('hidden');
    win.document.dispatchEvent(new win.Event('visibilitychange'));
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it('does not reload twice for one build: the stored build ends the loop', async () => {
    remote = json(other);
    await open();
    expect(reload).toHaveBeenCalledTimes(1);
    expect(store!.get('hqc.reloadedFor')).toBe(`${other.spec} ${other.commit}`);
    // The reloaded page, still the old build: a cache in front of the hub.
    await open();
    expect(reload).toHaveBeenCalledTimes(1);
    // A build newer still is reloaded for.
    remote = json({ spec: other.spec, commit: 'eeeeeeee' });
    await open();
    expect(reload).toHaveBeenCalledTimes(2);
  });

  it('does not reload where there is no storage for the guard', async () => {
    store = null;
    remote = json(other);
    await open();
    expect(reload).not.toHaveBeenCalled();
    // Nor on the next tick: nothing is pending any more.
    tick();
    expect(reload).not.toHaveBeenCalled();
  });

  it("drops a pending reload when the hub serves the page's own build again (a rollback)", async () => {
    remote = json(other);
    touch();
    await open();
    expect(reload).not.toHaveBeenCalled();
    remote = json(CLIENT_VERSION);
    await open();
    expect(stopped).toEqual(['timer']);
    clock += 10_000;
    tick();
    expect(reload).not.toHaveBeenCalled();
    // The build rolled back from comes again later: it is reloaded for, nothing stored blocks it.
    remote = json(other);
    await open();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it('stops its timer and its listeners', async () => {
    remote = json(other);
    touch();
    await open();
    stop();
    expect(stopped).toEqual(['timer']);
    const before = fetches;
    win.document.dispatchEvent(new win.Event('visibilitychange'));
    await flush();
    expect(fetches).toBe(before);
  });
});

describe('the mark of a page that reloaded itself', () => {
  const page = (mark: string | null, hash: string) => {
    const removed: string[] = [];
    return {
      win: {
        sessionStorage: { getItem: () => mark, removeItem: (k: string) => void removed.push(k) },
        location: { hash },
      } as unknown as Window,
      removed,
    };
  };

  it('is taken once, and the chat the page reloaded into is the one that does not count as a visit', () => {
    const { win, removed } = page('1', '#/s/abc');
    takeSelfReloadMark(win);
    expect(removed).toEqual(['hqc.selfReload']);
    expect(openedBySelfReload('other')).toBe(false);
    expect(openedBySelfReload('abc')).toBe(true);
    expect(openedBySelfReload('abc')).toBe(false);
  });

  it('is no chat when the address names none: the next chat opens on a tap', () => {
    takeSelfReloadMark(page('1', '').win);
    expect(openedBySelfReload('first')).toBe(false);
    takeSelfReloadMark(page('1', '#/p/proj').win);
    expect(openedBySelfReload('first')).toBe(false);
  });

  it('is nothing when the page was not reloaded by itself', () => {
    takeSelfReloadMark(page(null, '#/s/abc').win);
    expect(openedBySelfReload('abc')).toBe(false);
  });
});
