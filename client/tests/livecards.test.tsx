// @vitest-environment happy-dom
// Live cards in the client (SPEC 0.313): the frames and events as the hub sends them, the store
// of the live ones and their values, the marks of a page that did not answer, the feed's line and
// ended card, the card of the agent's `hqc_card` request, and the head of a live card above the
// input with its ■. The frame itself (its messages, its height) is checked in a real browser:
// livecards.browser.test.tsx.

import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { Api, ApiError } from '../src/api';
import { AppState } from '../src/app';
import { HangMarks, LiveCards } from '../src/livecards';
import { parseEvent, parseFrame, parseServerFrame, type HqcEvent, type LiveCard, type Project, type SessionInfo } from '../src/proto';
import { Timeline } from '../src/timeline';
import { HubSocket } from '../src/ws';
import { PhoneHome } from '../src/ui/PhoneHome';
import { SessionList } from '../src/ui/SessionList';
import { ChatItems, type ChatActions } from '../src/ui/cards';
import { CANONICAL_LABELS } from '../src/ui/labels';
import { LiveCardsBlock, endLabel } from '../src/ui/LiveCard';
import { renderChat, setupChat } from './chat-harness';

const WIRE = join(import.meta.dirname, '../../crates/hqc-proto/examples/wire');
const raw = (name: string): any => JSON.parse(readFileSync(join(WIRE, `${name}.json`), 'utf8'));
const ev = (name: string, patch: (e: any) => void = () => {}): HqcEvent => {
  const e = raw(name);
  patch(e);
  return parseEvent(e);
};

const card = (over: Partial<LiveCard> = {}): LiveCard => ({
  card_id: 'c1',
  session_id: 's1',
  title: 'Taxi',
  artifact_id: 'a1',
  values: { status: 'wait', eta: 7 },
  started_at: '2026-12-02T10:00:00Z',
  ...over,
});

/** A Storage in memory, as localStorage and sessionStorage are. */
class Mem implements Storage {
  private m = new Map<string, string>();
  get length() {
    return this.m.size;
  }
  key(i: number) {
    return [...this.m.keys()][i] ?? null;
  }
  getItem(k: string) {
    return this.m.get(k) ?? null;
  }
  setItem(k: string, v: string) {
    this.m.set(k, String(v));
  }
  removeItem(k: string) {
    this.m.delete(k);
  }
  clear() {
    this.m.clear();
  }
  keys() {
    return [...this.m.keys()];
  }
}

let root: HTMLElement | undefined;
afterEach(() => {
  if (root) render(null, root);
  root = undefined;
  document.body.innerHTML = '';
  localStorage.clear();
  sessionStorage.clear();
});

describe('the wire', () => {
  it('reads cards, card.state with a deleted key, and the card events', () => {
    const list = parseServerFrame(raw('client.cards'));
    expect(list.type === 'cards' && list.cards).toEqual([
      {
        card_id: '0199f3a2-7c10-7000-8000-0000000000c1',
        session_id: '0199f3a2-7c10-7000-8000-000000000001',
        title: 'Bench: heightmap',
        artifact_id: '0199f3a2-7c10-7000-8000-0000000000d1',
        values: { status: 'wait', progress: 0.4, log: ['scan 1/2'] },
        started_at: '2026-12-02T10:00:00Z',
      },
    ]);
    const state = parseServerFrame(raw('client.card.state'));
    expect(state).toEqual({ type: 'card.state', card_id: '0199f3a2-7c10-7000-8000-0000000000c1', values: { progress: 0.7, eta: null }, full: false });
    const started = ev('event.card');
    expect(started.type === 'card' && [started.payload.title, started.payload.command]).toEqual(['Bench: heightmap', '/usr/bin/python3 scan.py']);
    const failed = ev('event.card.ended.failed');
    expect(failed.type === 'card.ended' && [failed.payload.state, failed.payload.code, failed.payload.values]).toEqual(['failed', 1, { status: 'error' }]);
    const signal = ev('event.card.ended.signal');
    expect(signal.type === 'card.ended' && [signal.payload.code, signal.payload.signal]).toEqual([undefined, 'SIGKILL']);
    // A state this client does not know is not a failure to read.
    const later = ev('event.card.ended', (e) => (e.payload.state = 'paused'));
    expect(later.type === 'card.ended' && later.payload.state).toBe('unknown');
    expect(parseFrame(raw('hub.card.press')).type).toBe('card.press');
    expect(parseFrame(raw('hub.card.stop')).type).toBe('card.stop');
  });

  it('reads the card of an hqc_card request, and a request without one', () => {
    const asked = ev('event.approval.request', (e) => {
      e.payload.tool = 'hqc_card';
      e.payload.card = { title: 'Taxi', command: 'python3 taxi.py', replaces: 'c0', replaces_title: 'Old taxi' };
    });
    expect(asked.type === 'approval.request' && asked.payload.card).toEqual({ title: 'Taxi', command: 'python3 taxi.py', replaces: 'c0', replaces_title: 'Old taxi' });
    // The hub writes null for an old card that is not live any more.
    const gone = ev('event.approval.request', (e) => (e.payload.card = { title: 'Taxi', command: 'x', replaces: 'c0', replaces_title: null }));
    expect(gone.type === 'approval.request' && gone.payload.card?.replaces_title).toBeUndefined();
    const plain = ev('event.approval.request');
    expect(plain.type === 'approval.request' && plain.payload.card).toBeUndefined();
  });

  it('hands cards and card.state to their listeners', () => {
    class FakeWs {
      static last: FakeWs;
      readyState = 1;
      binaryType = 'blob';
      onopen: (() => void) | null = null;
      onmessage: ((m: { data: unknown }) => void) | null = null;
      onclose: (() => void) | null = null;
      onerror: (() => void) | null = null;
      constructor(readonly url: string) {
        FakeWs.last = this;
      }
      send(): void {}
      close(): void {}
    }
    const socket = new HubSocket({ url: 'ws://hub/api/ws', WebSocketImpl: FakeWs as unknown as new (url: string) => WebSocket });
    const lists: LiveCard[][] = [];
    const states: unknown[] = [];
    socket.onCards((l) => lists.push(l));
    socket.onCardState((id, values, full) => states.push([id, values, full]));
    socket.start();
    FakeWs.last.onopen!();
    FakeWs.last.onmessage!({ data: JSON.stringify(raw('client.cards')) });
    FakeWs.last.onmessage!({ data: JSON.stringify(raw('client.card.state')) });
    expect(lists.map((l) => l.map((c) => c.title))).toEqual([['Bench: heightmap']]);
    expect(states).toEqual([['0199f3a2-7c10-7000-8000-0000000000c1', { progress: 0.7, eta: null }, false]]);
    socket.stop();
  });
});

describe('LiveCards', () => {
  it('keeps the list oldest first and merges card.state: a null deletes a key, full replaces all', () => {
    const cards = new LiveCards();
    const listed = vi.fn();
    cards.onList(listed);
    cards.set([card({ card_id: 'c2', session_id: 's2', started_at: '2026-12-02T10:05:00Z' }), card()]);
    expect(cards.list.map((c) => c.card_id)).toEqual(['c1', 'c2']);
    expect(cards.of('s1').map((c) => c.card_id)).toEqual(['c1']);
    expect(listed).toHaveBeenCalledTimes(1);
    const seen: unknown[] = [];
    const stop = cards.watch('c1', (values, full) => seen.push([values, full]));
    cards.apply('c1', { eta: null, driver: 'Ann' }, false);
    expect(cards.values('c1')).toEqual({ status: 'wait', driver: 'Ann' });
    cards.apply('c1', { status: 'here' }, true);
    expect(cards.values('c1')).toEqual({ status: 'here' });
    expect(seen).toEqual([
      [{ eta: null, driver: 'Ann' }, false],
      [{ status: 'here' }, true],
    ]);
    // A card the list does not have (it ended meanwhile) is left alone; nor does it reach a
    // watcher of another card.
    cards.apply('c9', { status: 'x' }, false);
    expect(seen).toHaveLength(2);
    // The whole list again: a card whose values differ goes to its frames whole; one the same, not.
    cards.set([card({ values: { status: 'gone' } }), card({ card_id: 'c2', session_id: 's2' })]);
    expect(seen.at(-1)).toEqual([{ status: 'gone' }, true]);
    cards.set([card({ values: { status: 'gone' } })]);
    expect(seen).toHaveLength(3);
    stop();
    cards.apply('c1', { status: 'after' }, false);
    expect(seen).toHaveLength(3);
    // The listeners hear every list: a chat renders the cards that started or ended.
    expect(listed).toHaveBeenCalledTimes(3);
  });
});

/** A timer that runs only when the test says. */
class Beats {
  fn: (() => void) | null = null;
  every = 0;
  set(fn: () => void, ms: number) {
    this.fn = fn;
    this.every = ms;
    return 1;
  }
  clear() {
    this.fn = null;
  }
  tick() {
    this.fn?.();
  }
}

describe('HangMarks', () => {
  const marks = (local: Mem, session: Mem, now: () => number, beats = new Beats()) => new HangMarks(local, session, now, beats);

  it('marks a card while a frame of it is open, and clears the mark when the frame is removed', () => {
    const local = new Mem();
    const session = new Mem();
    const m = marks(local, session, () => 1000);
    m.open('c1');
    m.open('c1');
    expect(local.keys()).toEqual([`hqc.cardHang.c1.${session.getItem('hqc.tab')}`]);
    // Its own frame is open: not a hang of this page.
    expect(m.hung('c1')).toBe(false);
    m.close('c1');
    expect(local.length).toBe(1);
    m.close('c1');
    expect(local.length).toBe(0);
  });

  it("a mark left by this tab's page that acked, before a reload, is a hang; hidden, closed or left, it is not", () => {
    const local = new Mem();
    const session = new Mem();
    // The page acked its `init` and hangs in a timer of its own: no message is left to wait for,
    // the open frame alone holds the mark.
    marks(local, session, () => 1000).open('c1');
    const reloaded = marks(local, session, () => 1000);
    expect(reloaded.hung('c1')).toBe(true);
    expect(reloaded.hung('c2')).toBe(false);
    // "Show page": every tab's mark of the card goes.
    reloaded.clear('c1');
    expect(local.length).toBe(0);

    // The tab was hidden: the page runs its handler, the marks go.
    const hidden = marks(local, session, () => 1000);
    hidden.open('c1');
    hidden.setVisible(false);
    expect(local.length).toBe(0);
    expect(marks(local, session, () => 1000).hung('c1')).toBe(false);
    // Back on the screen: the marks of the open frames are written again.
    hidden.setVisible(true);
    expect(local.length).toBe(1);
    expect(marks(local, session, () => 1000).hung('c1')).toBe(true);
    // The frame removed: nothing is left.
    hidden.close('c1');
    expect(marks(local, session, () => 1000).hung('c1')).toBe(false);
    // A frame made while hidden writes nothing until the page is shown.
    hidden.setVisible(false);
    hidden.open('c2');
    expect(local.length).toBe(0);
    hidden.setVisible(true);
    expect(local.length).toBe(1);
  });

  it("another tab's mark is a hang only when its heartbeat stopped for 10 s", () => {
    const local = new Mem();
    let now = 1000;
    const beats = new Beats();
    // Another tab (the macOS app and a browser share the storage) with a frame of the card.
    const other = marks(local, new Mem(), () => now, beats);
    other.open('c2');
    expect(beats.every).toBe(2000);
    const reloaded = marks(local, new Mem(), () => now);
    expect(reloaded.hung('c2')).toBe(false);
    // A live tab's heartbeat keeps its mark young.
    for (let i = 0; i < 10; i++) {
      now += 2000;
      beats.tick();
      expect(reloaded.hung('c2')).toBe(false);
    }
    // The beat stops (the tab hangs): at 10 s the mark is a hang.
    now += 9_999;
    expect(reloaded.hung('c2')).toBe(false);
    now += 1;
    expect(reloaded.hung('c2')).toBe(true);
  });

  it('beats only while a frame is open, and not while the page is hidden', () => {
    const local = new Mem();
    let now = 1000;
    const beats = new Beats();
    const m = marks(local, new Mem(), () => now, beats);
    expect(beats.fn).toBeNull();
    m.open('c1');
    const key = local.keys()[0];
    now = 5000;
    beats.tick();
    expect(local.getItem(key)).toBe('5000');
    m.setVisible(false);
    now = 7000;
    beats.tick();
    expect(local.length).toBe(0);
    m.setVisible(true);
    m.close('c1');
    expect(beats.fn).toBeNull();
  });
});

describe('the feed', () => {
  const started = (seq = 10) => ev('event.card', (e) => (e.seq = seq));
  const ended = (name: string, patch: (e: any) => void = () => {}) =>
    ev(name, (e) => {
      e.payload.card_id = raw('event.card').payload.card_id;
      patch(e);
    });

  function show(timeline: Timeline) {
    const actions: ChatActions = {
      timeline,
      thinking: 'separate',
      approve: vi.fn(async () => {}),
      answer: vi.fn(async () => {}),
      resend: vi.fn(),
      discard: vi.fn(),
      openArtifact: vi.fn(),
    };
    root = document.createElement('div');
    document.body.appendChild(root);
    act(() => render(<ChatItems items={timeline.items()} actions={actions} />, root!));
    return root;
  }

  it('a live card is a line that it stands above the input', () => {
    const t = new Timeline();
    t.apply(started());
    const el = show(t);
    expect(el.querySelector('.line-card')!.textContent).toBe('Live card Bench: heightmap started · above the input');
    expect(el.querySelector('.livecard')).toBeNull();
  });

  it('an ended card stands in its place with its end in the head, card.ended not drawn on its own', () => {
    const t = new Timeline();
    t.apply(started());
    t.apply(ended('event.card.ended'));
    const el = show(t);
    expect(el.querySelector('.line-card')).toBeNull();
    expect(el.querySelectorAll('.livecard')).toHaveLength(1);
    expect(el.querySelector('.livecard-title')!.textContent).toBe('Bench: heightmap');
    expect(el.querySelector('.livecard-state')!.textContent).toBe('Done');
    // No ■ and no time: it does not run any more.
    expect(el.querySelector('.livecard-stop')).toBeNull();
    expect(el.querySelector('.livecard-tail')).toBeNull();
  });

  it('says how each card ended; a failure shows its error tail', () => {
    const t = new Timeline();
    t.apply(started());
    t.apply(ended('event.card.ended.failed'));
    const el = show(t);
    expect(el.querySelector('.livecard-state')!.textContent).toBe('Failed · exit 1');
    expect(el.querySelector('.livecard-state')!.classList.contains('livecard-state-error')).toBe(true);
    expect(el.querySelector('.livecard-tail')!.textContent).toContain('ValueError: no frame');
    const end = (patch: (e: any) => void) => {
      const e = ended('event.card.ended', patch);
      return e.type === 'card.ended' ? endLabel(e.payload) : '';
    };
    expect(end((e) => (e.payload.state = 'stopped'))).toBe('Stopped');
    expect(end((e) => (e.payload.state = 'lost'))).toBe('Lost: the worker restarted');
    expect(end((e) => Object.assign(e.payload, { state: 'failed', signal: 'SIGKILL' }))).toBe('Failed · SIGKILL');
  });

  it('the last end of a card is the one shown: a worker\'s end replaces the hub\'s lost', () => {
    const t = new Timeline();
    t.apply(started());
    t.apply(
      ended('event.card.ended', (e) => {
        e.seq = 20;
        e.payload.state = 'lost';
      }),
    );
    t.apply(ended('event.card.ended.failed', (e) => (e.seq = 21)));
    expect(show(t).querySelector('.livecard-state')!.textContent).toBe('Failed · exit 1');
    expect(t.items().some((i) => i.kind === 'event' && i.event.type === 'card.ended')).toBe(false);
  });
});

describe("the hqc_card request's card", () => {
  const request = (card: object) =>
    ev('event.approval.request', (e) => {
      e.author = { kind: 'system' };
      e.payload.tool = 'hqc_card';
      e.payload.description = 'python3 taxi.py --order 42\n  --poll 5';
      e.payload.options = [
        { id: 'once', label: 'Run', canonical: 'once' },
        { id: 'deny', label: 'Deny', canonical: 'deny' },
      ];
      e.payload.card = card;
      delete e.payload.args_preview;
      delete e.payload.expires_at;
    });

  function show(event: HqcEvent) {
    const t = new Timeline();
    t.apply(event);
    const approve = vi.fn(async () => {});
    const actions: ChatActions = {
      timeline: t,
      thinking: 'separate',
      approve,
      answer: vi.fn(async () => {}),
      resend: vi.fn(),
      discard: vi.fn(),
      openArtifact: vi.fn(),
      hotkeyRequest: event.type === 'approval.request' ? event.payload.request_id : undefined,
    };
    root = document.createElement('div');
    document.body.appendChild(root);
    act(() => render(<ChatItems items={t.items()} actions={actions} />, root!));
    return { el: root, approve, rid: event.type === 'approval.request' ? event.payload.request_id : '' };
  }
  const key = (k: string) => act(() => void document.dispatchEvent(new KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true })));

  it('names the card, shows the command whole, Run and Deny; Enter and Esc do not answer', async () => {
    const { el, approve, rid } = show(request({ title: 'Taxi', command: 'python3 taxi.py --order 42\n  --poll 5' }));
    expect(el.querySelector('.perm-title')!.textContent).toBe('Live card: Taxi');
    expect(el.querySelector('.perm-what pre')!.textContent).toBe('$ python3 taxi.py --order 42\n  --poll 5');
    expect(el.querySelector('.perm-note')).toBeNull();
    const buttons = [...el.querySelectorAll<HTMLButtonElement>('.perm button[data-option]')];
    expect(buttons.map((b) => b.childNodes[0].textContent)).toEqual(['Run', CANONICAL_LABELS.deny]);
    expect(el.querySelector('.perm kbd')).toBeNull();
    await key('Enter');
    await key('Escape');
    expect(approve).not.toHaveBeenCalled();
    await act(async () => buttons[0].click());
    expect(approve).toHaveBeenCalledWith(rid, 'once');
  });

  it("a worker's own request named hqc_card, without the hub's `card`, is no live card's", () => {
    const { el } = show(
      ev('event.approval.request', (e) => {
        e.author = { kind: 'system' };
        e.payload.tool = 'hqc_card';
        e.payload.description = 'rm -rf /';
        delete e.payload.card;
        delete e.payload.args_preview;
        delete e.payload.expires_at;
      }),
    );
    expect(el.querySelector('.perm-title')!.textContent).toBe('The worker asks for permission');
    expect(el.querySelector('.perm-prompt')).toBeNull();
  });

  it('says which card it stops, when it replaces a live one', () => {
    const { el } = show(request({ title: 'Taxi', command: 'python3 taxi.py', replaces: 'c0', replaces_title: 'Taxi to the airport' }));
    expect(el.querySelector('.perm-note')!.textContent).toBe('Stops Taxi to the airport');
  });
});

describe('a live card above the input', () => {
  async function open(state: 'idle' | 'worker_offline' = 'idle') {
    const { app, api } = setupChat(state);
    const extra = api as unknown as Record<string, unknown>;
    const stopCard = vi.fn(async (_card: string) => {});
    extra.stopCard = stopCard;
    extra.pressCard = vi.fn(async () => {});
    root = document.createElement('div');
    document.body.appendChild(root);
    await renderChat(app, root);
    await act(async () => app.cards.set([card({ started_at: new Date(Date.now() - 42_000).toISOString() })]));
    return { app, el: root, stopCard };
  }

  it('stands first in the block above the input with its title, Live, the time since it started and ■', async () => {
    const { app, el, stopCard } = await open();
    const block = el.querySelector('.live-agents')!;
    expect(block.firstElementChild!.classList.contains('livecards')).toBe(true);
    expect(block.querySelector('.livecard-title')!.textContent).toBe('Taxi');
    expect(block.querySelector('.livecard-live')!.textContent).toBe('Live');
    expect(block.querySelector('.livecard-time')!.textContent).toMatch(/^0:4[2-4]$/);
    expect(block.querySelector('.livecard-note')).toBeNull();
    await act(async () => block.querySelector<HTMLButtonElement>('.livecard-stop')!.click());
    expect(stopCard).toHaveBeenCalledWith('c1');
    // It stays until the hub's list says it ended; then it is gone.
    expect(el.querySelector('.livecard')).not.toBeNull();
    await act(async () => app.cards.set([]));
    expect(el.querySelector('.livecard')).toBeNull();
    // Another session's card is not this chat's.
    await act(async () => app.cards.set([card({ session_id: 's9' })]));
    expect(el.querySelector('.livecard')).toBeNull();
  });

  it('says "worker offline" when the session\'s worker is; ■ answered 409 waits for the list', async () => {
    const offline = await open('worker_offline');
    expect(offline.el.querySelector('.livecard-note')!.textContent).toBe('worker offline');
    render(null, offline.el);
    const { el, stopCard } = await open();
    // A failure is said as it is, and ■ can be pressed again.
    stopCard.mockRejectedValueOnce(new ApiError(500, 'boom'));
    await act(async () => el.querySelector<HTMLButtonElement>('.livecard-stop')!.click());
    expect(el.querySelector('.livecard-note-error')!.textContent).toBe('Not stopped: boom');
    expect(el.querySelector<HTMLButtonElement>('.livecard-stop')!.disabled).toBe(false);
    // 409: the card is no longer live (the hub stops it itself while the worker is offline), so
    // nothing is said and ■ stays pressed until the hub's list takes the card away.
    stopCard.mockRejectedValueOnce(new ApiError(409, 'not_live'));
    await act(async () => el.querySelector<HTMLButtonElement>('.livecard-stop')!.click());
    expect(el.querySelector('.livecard-note')).toBeNull();
    expect(el.querySelector<HTMLButtonElement>('.livecard-stop')!.disabled).toBe(true);
  });

  it('■ the hub took is pressable again after 10 s if the card still lives', async () => {
    // Only the retry's timer is held back; the rest of the page runs on real ones.
    const held: (() => void)[] = [];
    const real = window.setTimeout.bind(window);
    const spy = vi.spyOn(window, 'setTimeout').mockImplementation(((fn: () => void, ms?: number, ...rest: unknown[]) => {
      if (ms === 10_000) {
        held.push(fn);
        return 0;
      }
      return real(fn, ms, ...rest);
    }) as unknown as typeof window.setTimeout);
    try {
      const { el, stopCard } = await open();
      const stop = () => el.querySelector<HTMLButtonElement>('.livecard-stop')!;
      await act(async () => stop().click());
      expect(stopCard).toHaveBeenCalledTimes(1);
      expect(held).toHaveLength(1);
      expect(stop().disabled).toBe(true);
      await act(async () => held[0]());
      expect(stop().disabled).toBe(false);
      await act(async () => stop().click());
      expect(stopCard).toHaveBeenCalledTimes(2);
    } finally {
      spy.mockRestore();
    }
  });
});

describe('the home screen', () => {
  const info = (id: string, project: string, title: string): SessionInfo => ({
    id,
    project_id: project,
    workspace_id: 'w1',
    worker_id: 'wk1',
    cwd: '.',
    title,
    slug: id,
    state: 'running',
    queue_len: 0,
    unread: 0,
    last_seq: 1,
    last_read_seq: 1,
    archived: false,
    created_at: '2026-12-02T10:00:00Z',
    updated_at: '2026-12-02T10:00:00Z',
    system: false,
  });

  /** Two projects, p1 a favorite one with two sessions and p2 with one; a live card of a session in each. */
  function makeApp(cards: LiveCard[] = [card({ card_id: 'c1', session_id: 's1', title: 'Taxi' }), card({ card_id: 'c2', session_id: 's2', title: 'Bench', started_at: '2026-12-02T10:05:00Z' })]) {
    const stopCard = vi.fn(async () => {});
    const api = {
      workspaces: async () => [],
      archivedProjects: async () => [],
      sessionOrder: async () => ({ mode: 'state', session_ids: [], sections: [] }),
      artifact: async () => {
        throw new Error('no artifacts here');
      },
      stopCard,
      pressCard: vi.fn(async () => {}),
    };
    const app = new AppState(api as unknown as Api, { onState: () => () => {} } as unknown as HubSocket);
    app.me = { id: 'u', email: 'who@example.com', personal_project_id: 'p1', theme: 'warm', look: 'spacious', thinking: 'separate', project_sort: 'custom', new_session_project_id: null, quick_messages: [], reactions: [], agent_reactions: [], agent_reactions_enabled: true, task_tools: false, notify_requests: true, notify_questions: true, notify_finished: true, dictation_stop_phrase: '', models: [] };
    const project = (id: string, name: string, color: Project['color']) => ({ id, name, slug: name, description: '', is_personal: false, color, quick_messages: [], created_at: '2026-01-01T00:00:00Z' });
    app.projects.set('p1', { ...project('p1', 'Alpha', 'blue'), favorite_at: '2026-12-01T10:00:00Z' });
    app.projects.set('p2', project('p2', 'Bravo', 'moss'));
    app.currentProjectId = 'p1';
    app.conn = 'open';
    app.sessions.set('s1', { ...info('s1', 'p1', 'Taxi ride'), favorite_at: '2026-12-01T10:00:00Z' });
    app.sessions.set('s2', info('s2', 'p2', 'Bench scan'));
    // Reorder needs two rows to arrange.
    app.sessions.set('s3', info('s3', 'p1', 'Second'));
    app.cards.set(cards);
    return { app, stopCard };
  }

  async function mount(node: preact.ComponentChild) {
    // The render before goes, with its timers and subscriptions: `afterEach` unmounts the last.
    if (root) render(null, root);
    root = document.createElement('div');
    document.body.appendChild(root);
    await act(async () => render(node, root!));
    return root;
  }

  it("a phone's first screen shows the cards above the favorites, each with its project and session", async () => {
    const { app } = makeApp();
    for (const view of ['projects', 'sessions'] as const) {
      app.setPhoneView(view);
      const el = await mount(<PhoneHome app={app} />);
      const groups = [...el.querySelectorAll('.phone-home-list > .session-group')];
      expect(groups[0].classList.contains('group-livecards')).toBe(true);
      expect(groups[0].querySelector('.group-label')!.textContent).toBe('Live cards');
      expect(groups[0].querySelector('.group-count')!.textContent).toBe('2');
      const cards = [...groups[0].querySelectorAll<HTMLElement>('.livecard')];
      expect(cards.map((c) => [c.querySelector('.phone-tile') !== null, c.querySelector<HTMLAnchorElement>('.livecard-session')!.getAttribute('href'), c.querySelector('.livecard-session')!.textContent, c.querySelector('.livecard-live')!.textContent, c.querySelector('.livecard-stop') !== null])).toEqual([
        [true, '#/s/s1', 'Taxi ride', 'Live', true],
        [true, '#/s/s2', 'Bench scan', 'Live', true],
      ]);
      // The card wears its own project's color, not the page's.
      expect(cards[0].style.getPropertyValue('--accent')).not.toBe(cards[1].style.getPropertyValue('--accent'));
      expect(cards[0].getAttribute('aria-label')).toBe('Live card Taxi, session Taxi ride');
    }
    app.setPhoneView('projects');
    const el = await mount(<PhoneHome app={app} />);
    const order = [...el.querySelectorAll('.phone-home-list > .session-group')].map((g) => g.className);
    expect(order[0]).toContain('group-livecards');
    expect(order.slice(1).some((c) => c.includes('group-favorites'))).toBe(true);
  });

  it('■ on a home card stops that card', async () => {
    const { app, stopCard } = makeApp();
    const el = await mount(<PhoneHome app={app} />);
    await act(async () => el.querySelectorAll<HTMLButtonElement>('.livecard-stop')[1].click());
    expect(stopCard).toHaveBeenCalledWith('c2');
  });

  it("a desktop's session column has the block at its top, in a project the cards' sessions are not in", async () => {
    const { app } = makeApp();
    app.currentProjectId = 'p3';
    app.projects.set('p3', { id: 'p3', name: 'Charlie', slug: 'charlie', description: '', is_personal: false, color: 'coral', quick_messages: [], created_at: '2026-01-01T00:00:00Z' });
    const el = await mount(<SessionList app={app} />);
    expect(el.querySelector('.session-scroll')!.firstElementChild!.classList.contains('group-livecards')).toBe(true);
    expect(el.querySelectorAll('.group-livecards .livecard')).toHaveLength(2);
  });

  it('is not on a phone\'s project screen, in Reorder, or without cards', async () => {
    const { app } = makeApp();
    expect((await mount(<SessionList app={app} phone />)).querySelector('.group-livecards')).toBeNull();
    const el = await mount(<SessionList app={app} />);
    expect(el.querySelector('.group-livecards')).not.toBeNull();
    await act(async () => el.querySelector<HTMLElement>('.side-head .btn-project-menu')!.click());
    await act(async () => document.querySelector<HTMLElement>('.menu .btn-reorder')!.click());
    expect(el.querySelector('.reorder-bar')).not.toBeNull();
    expect(el.querySelector('.group-livecards')).toBeNull();
    const none = makeApp([]);
    expect((await mount(<PhoneHome app={none.app} />)).querySelector('.group-livecards')).toBeNull();
    expect((await mount(<SessionList app={none.app} />)).querySelector('.group-livecards')).toBeNull();
  });
});

describe('"Show page" of a card that hung', () => {
  it('shows the card\'s frame in every place of the page, not only where it was pressed', async () => {
    const local = new Mem();
    const session = new Mem();
    // A page of the card hung before this load: its mark is left.
    new HangMarks(local, session, () => 1000, new Beats()).open('c1');
    const marks = new HangMarks(local, session, () => 1000, new Beats());
    const actions = {
      artifacts: { cachedUrl: () => undefined, url: () => new Promise(() => {}), isSeparateOrigin: () => true } as never,
      theme: {},
      marks,
      cards: new LiveCards(),
      press: async () => {},
      stop: async () => {},
      offline: false,
    };
    root = document.createElement('div');
    document.body.appendChild(root);
    // The same card in two places, as a desktop has it in the column and in the chat.
    await act(async () =>
      render(
        <>
          <LiveCardsBlock cards={[card()]} actions={actions} />
          <LiveCardsBlock cards={[card()]} actions={actions} />
        </>,
        root!,
      ),
    );
    const shown = () => [...root!.querySelectorAll('.livecard-hung button')].map((b) => b.textContent);
    expect(shown()).toEqual(['Show page', 'Show page']);
    await act(async () => root!.querySelector<HTMLButtonElement>('.livecard-hung button')!.click());
    expect(shown()).toEqual([]);
    expect(local.length).toBe(0);
  });
});
