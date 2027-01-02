// @vitest-environment happy-dom
// The line "New" (SPEC §6) above the first thing that came without the owner: while the chat was
// closed, the page hidden or the connection down. Where the chat stands with it is measured in real
// browsers (new-mark.browser.test.tsx).

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { options, render } from 'preact';
import { act } from 'preact/test-utils';
import type { AppState } from '../src/app';
import { memoryHistoryCache } from '../src/historycache';
import { parseEvent, type HqcEvent } from '../src/proto';
import { FeedBlocks } from '../src/ui/cards';
import type { SessionSubscriber } from '../src/ws';
import { renderChat, setupChat } from './chat-harness';

/** An event of s1 as the hub sends it. */
const event = (seq: number, type: string, payload: object, more: object = {}): HqcEvent =>
  parseEvent({
    session_id: 's1',
    event_id: `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, '0')}`,
    seq,
    ts: new Date(Date.parse('2026-12-28T10:00:00Z') + seq * 1000).toISOString(),
    author: { kind: 'agent', id: 's1' },
    type,
    payload,
    ...more,
  });
const answer = (seq: number) => event(seq, 'agent.message', { text: `answer ${seq}`, final: true });
const answers = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, i) => answer(from + i));
/** A `user.message`, typed in the input unless `payload` says otherwise. */
const message = (seq: number, payload: object = { human: true }, more: object = {}) =>
  event(seq, 'user.message', { text: `message ${seq}`, artifact_ids: [], ...payload }, {
    author: { kind: 'user', id: '0199f3a2-7c10-7000-8000-0000000000aa' },
    delivery: 'delivered',
    ...more,
  });
const status = (seq: number) => event(seq, 'status', { state: 'idle' });

let root: HTMLElement;
let sub: SessionSubscriber;

beforeEach(() => {
  root = document.createElement('div');
  document.body.appendChild(root);
});
afterEach(() => {
  render(null, root);
  document.body.innerHTML = '';
  delete (document as { visibilityState?: unknown }).visibilityState;
  localStorage.clear();
});

const line = () => root.querySelector<HTMLElement>('.feed-new');
/** The `seq` of the block the line stands above. */
const above = () => {
  const el = line()?.nextElementSibling as HTMLElement | null | undefined;
  return el ? Number(el.dataset.seq) : undefined;
};

/** The chat of s1, whose subscription the hub has not answered yet: `caughtUp` is its answer. */
async function mount(history: HqcEvent[], last_read_seq: number) {
  const { api, app } = setupChat('idle', { history, last_read_seq });
  Object.assign(app.socket, { subscribe: (_id: string, s: SessionSubscriber) => ((sub = s), () => {}) });
  await renderChat(app, root);
  return { api, app };
}
const caughtUp = () => act(async () => sub.onSubscribed!());
async function open(history: HqcEvent[], last_read_seq: number) {
  const opened = await mount(history, last_read_seq);
  await caughtUp();
  return opened;
}

const come = (...events: HqcEvent[]) => act(async () => events.forEach((e) => sub.onEvent(e)));
const show = (visible: boolean) =>
  act(async () => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: visible ? 'visible' : 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
  });
/** The hub's word on the session, as it follows what another device read. */
const readElsewhere = (app: AppState, last_seq: number, last_read_seq: number, whole = false) =>
  act(async () =>
    app.mergeSummary(
      [{ session_id: 's1', project_id: 'p1', title: 'test 12', state: 'idle', queue_len: 0, unread: 0, last_seq, last_read_seq }],
      whole,
    ),
  );

describe('what came while the owner was away', () => {
  it('a chat opened with what came while it was closed has the line above the first of it', async () => {
    await open(answers(1, 8), 5);
    expect(above()).toBe(6);
    expect(root.querySelectorAll('.feed-new')).toHaveLength(1);
    expect(line()!.getAttribute('role')).toBe('separator');
    expect(line()!.getAttribute('aria-label')).toBe('New');
    // Its word is the style's: the feed has no text for a selection or a reaction to count.
    expect(line()!.textContent).toBe('');
  });

  it('a chat loaded ahead has it in its first frame', async () => {
    const { app } = setupChat('idle', { history: answers(1, 8), last_read_seq: 5 });
    app.prefetchChat('s1');
    await vi.waitUntil(() => app.chat('s1').loaded);
    const opened = renderChat(app, root);
    expect(above()).toBe(6);
    await opened;
    expect(above()).toBe(6);
  });

  it('what comes while the page is hidden gets the line once the page is back; what comes while it is watched does not', async () => {
    const { api } = await open(answers(1, 8), 8);
    await come(answer(9));
    expect(line()).toBeNull();
    await show(false);
    await come(...answers(10, 12));
    expect(line()).toBeNull();
    expect(api.readCursor).toHaveBeenLastCalledWith('s1', 9);
    await show(true);
    expect(above()).toBe(10);
    expect(api.readCursor).toHaveBeenLastCalledWith('s1', 12);
    await come(answer(13));
    expect(above()).toBe(10);
  });

  it('what a page the system froze gets only once it is back is above the line, by the hub\'s answer', async () => {
    const { api, app } = await open(answers(1, 8), 8);
    let answerPing: (() => void) | undefined;
    app.socket.ping = (fn) => ((answerPing = fn), true);
    await show(false);
    await come(answer(9));
    api.readCursor.mockClear();
    await show(true);
    await come(...answers(10, 12));
    expect(api.readCursor).not.toHaveBeenCalled();
    await act(async () => answerPing!());
    expect(above()).toBe(9);
    expect(api.readCursor).toHaveBeenLastCalledWith('s1', 12);
    await show(false);
    await show(true);
    await come(...answers(13, 14));
    expect(above()).toBe(9);
    await act(async () => answerPing!());
    expect(above()).toBe(13);
    await come(answer(15));
    expect(above()).toBe(13);
    expect(api.readCursor).toHaveBeenLastCalledWith('s1', 15);
  });

  it('what came while the page was hidden has no line when another device read it meanwhile, and a lost connection ends the wait', async () => {
    const { app } = await open(answers(1, 8), 8);
    let answerPing: (() => void) | undefined;
    app.socket.ping = (fn) => ((answerPing = fn), true);
    await show(false);
    await come(answer(9));
    await show(true);
    expect(line(), 'before the hub has answered').toBeNull();
    await come(answer(10));
    await readElsewhere(app, 10, 10);
    await act(async () => answerPing!());
    expect(line()).toBeNull();
    await show(false);
    await show(true);
    await act(async () => sub.onReset());
    await come(...answers(11, 12));
    await caughtUp();
    expect(above()).toBe(11);
  });

  it('what came while the connection was down gets the line', async () => {
    await open(answers(1, 8), 8);
    await act(async () => sub.onReset());
    await come(...answers(9, 11));
    await caughtUp();
    expect(above()).toBe(9);
  });

  it('a long backfill in parts has the line above its first part, and is read once it is in', async () => {
    const { api } = await open(answers(1, 8), 8);
    api.readCursor.mockClear();
    await act(async () => sub.onReset());
    for (const from of [9, 19, 29]) {
      await come(...answers(from, from + 9));
      // Each part is drawn before the next one comes.
      await vi.waitUntil(() => root.querySelector(`.feed-block[data-seq="${from + 9}"]`));
      await act(async () => {});
      expect(above()).toBe(9);
      expect(api.readCursor).not.toHaveBeenCalled();
    }
    await caughtUp();
    expect(above()).toBe(9);
    expect(api.readCursor.mock.calls).toEqual([['s1', 38]]);
  });

  it('what was read on another device meanwhile is not new', async () => {
    const { app } = await open(answers(1, 8), 8);
    await show(false);
    await come(...answers(9, 12));
    await readElsewhere(app, 12, 10);
    await show(true);
    expect(above()).toBe(11);
    await show(false);
    await come(...answers(13, 14));
    await readElsewhere(app, 14, 14);
    await show(true);
    expect(above()).toBe(11);
  });

  it('what was watched here is not new though the hub has not noted it yet', async () => {
    const { app } = await open(answers(1, 8), 8);
    await come(...answers(9, 10));
    await show(false);
    // The summary of the new answers, sent before the cursor this chat reported.
    await readElsewhere(app, 10, 8);
    await come(answer(11));
    await show(true);
    expect(above()).toBe(11);
  });

  it('after the connection was down, nothing is new before the hub says what was read meanwhile', async () => {
    const { app } = await open(answers(1, 8), 8);
    await show(false);
    await come(...answers(9, 10));
    await act(async () => sub.onReset());
    app.upToDate = false;
    await show(true);
    expect(line()).toBeNull();
    await readElsewhere(app, 12, 11, true);
    expect(line()).toBeNull();
    await come(...answers(11, 12));
    await caughtUp();
    expect(above()).toBe(12);
  });

  it('a chat never read has no line; what comes after its first visit has', async () => {
    await open(answers(1, 8), 0);
    expect(line()).toBeNull();
    await show(false);
    await come(answer(9));
    await show(true);
    expect(above()).toBe(9);
  });

  it('history that reaches the last read event only some pages back loads down to it', async () => {
    // Most of it shows nothing, as drawing it all is not what is tested.
    const quiet = Array.from({ length: 1400 }, (_, i) => status(22 + i));
    const { api, app } = await mount([...answers(1, 21), ...quiet, ...answers(1422, 1500)], 20);
    await vi.waitUntil(() => app.chat('s1').timeline.olderFrom <= 20, { timeout: 5000 });
    await act(async () => {});
    expect(api.eventsBefore.mock.calls).toEqual([
      ['s1', undefined, 100],
      ['s1', 1401, 1000],
      ['s1', 401, 1000],
    ]);
    expect(above()).toBe(21);
  });

  it('is not loaded down to when too much came', async () => {
    const quiet = Array.from({ length: 4920 }, (_, i) => status(22 + i));
    const { api } = await open([...answers(1, 21), ...quiet, ...answers(4942, 5041)], 20);
    // The pages that fill the window are of 200.
    expect(api.eventsBefore.mock.calls.filter(([, , limit]) => limit === 1000)).toEqual([]);
  });

  it('is not gone to from the copy on the device, which the hub may be far ahead of', async () => {
    const copy = memoryHistoryCache();
    await copy.put('s1', answers(1, 30));
    const openCopy = async (history: HqcEvent[]) => {
      const { api, app } = setupChat('idle', { history, last_read_seq: 20 });
      const pages = api.eventsBefore.getMockImplementation()!;
      api.eventsBefore.mockImplementation(async (...a) => {
        // After the copy is drawn.
        await new Promise((r) => setTimeout(r, 100));
        const p = await pages(...a);
        return { ...p, raw: p.events };
      });
      Object.assign(app, { historyCache: () => copy });
      await renderChat(app, root);
      await vi.waitUntil(() => app.chat('s1').timeline.lastSeq === history.length);
      await act(async () => {});
      return api;
    };
    const quiet = Array.from({ length: 5000 }, (_, i) => status(31 + i));
    const api = await openCopy([...answers(1, 30), ...quiet, ...answers(5031, 5130)]);
    // The first page after the newest one fills the window in any case.
    await vi.waitUntil(() => api.eventsBefore.mock.calls.length > 2, { timeout: 5000 });
    expect(api.eventsBefore.mock.calls.filter(([, , limit]) => limit === 1000)).toEqual([]);
    expect(line()).toBeNull();
    render(null, root);
    await copy.put('s1', answers(1, 30));
    await openCopy(answers(1, 40));
    expect(above()).toBe(21);
  });

  it('is not above the request a phone shows on its sheet', async () => {
    const request = event(9, 'approval.request', {
      request_id: 'r1',
      tool: 'Bash',
      args_preview: '{"command":"ls"}',
      description: 'ls',
      options: [{ id: 'allow', label: 'Allow', canonical: 'once' }],
      expires_at: '2099-01-01T00:00:00Z',
    });
    const { app } = setupChat('waiting', { history: [...answers(1, 8), request], last_read_seq: 8 });
    await renderChat(app, root, { phone: true });
    expect(root.querySelector('.perm-sheet')).not.toBeNull();
    expect(line()).toBeNull();
    await renderChat(app, root);
    expect(above()).toBe(9);
  });

  it('history loaded down to the last read event with nothing to show in it has no line, nor has what comes live then', async () => {
    const quiet = Array.from({ length: 130 }, (_, i) => status(21 + i));
    const { app } = await mount([...answers(1, 20), ...quiet], 20);
    await vi.waitUntil(() => app.chat('s1').timeline.olderFrom <= 20, { timeout: 5000 });
    await caughtUp();
    await come(answer(151));
    expect(root.querySelector('.feed-block[data-seq="151"]')).not.toBeNull();
    expect(line()).toBeNull();
    await show(false);
    await come(answer(152));
    await show(true);
    expect(above()).toBe(152);
  });
});

describe('the first block that is new', () => {
  it("is not the owner's own message, typed here or in VS Code, nor a request's answer its card shows", async () => {
    const asked = event(5, 'approval.request', { request_id: 'r1', tool: 'Bash', description: 'ls', options: [] });
    const allowed = event(6, 'approval.response', { request_id: 'r1', option_id: 'once', by: '0199f3a2-7c10-7000-8000-0000000000aa' });
    for (const own of [[answer(5), message(6)], [answer(5), message(6, {})], [asked, allowed]]) {
      await open([...answers(1, 4), ...own, answer(7)], 5);
      expect(above()).toBe(7);
      render(null, root);
    }
  });

  it("is none when only the owner's own came: the line stays where it was", async () => {
    await open(answers(1, 8), 7);
    expect(above()).toBe(8);
    await show(false);
    await come(message(9), status(10));
    await show(true);
    expect(above()).toBe(8);
    // What comes after, live, is not new either.
    await come(answer(11));
    expect(above()).toBe(8);
  });

  it('can be a run of a schedule or a note of the hub, which the owner did not write', async () => {
    await open([...answers(1, 4), message(5, { schedule_id: '0199f3a2-7c10-7000-8000-0000000000bb' }), answer(6)], 4);
    expect(above()).toBe(5);
    render(null, root);
    await open([...answers(1, 4), message(5, { text: '[hqc] This session was moved' }), answer(6)], 4);
    expect(above()).toBe(5);
  });
});

describe('the line', () => {
  it('moves to what came on a later absence', async () => {
    await open(answers(1, 8), 5);
    await show(false);
    await come(...answers(9, 10));
    expect(above()).toBe(6);
    await show(true);
    expect(above()).toBe(9);
    expect(root.querySelectorAll('.feed-new')).toHaveLength(1);
  });

  it('goes as the owner sends a message, and as they leave the chat', async () => {
    const { api, app } = await open(answers(1, 8), 5);
    Object.assign(api, { input: async () => message(9) });
    expect(above()).toBe(6);
    const area = root.querySelector<HTMLTextAreaElement>('.composer-input')!;
    await act(() => {
      area.value = 'go on';
      area.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(above()).toBe(6);
    await act(async () => root.querySelector<HTMLButtonElement>('.composer button[type=submit]')!.click());
    expect(line()).toBeNull();

    await show(false);
    await come(message(9), answer(10));
    await show(true);
    expect(above()).toBe(10);
    render(null, root);
    await renderChat(app, root);
    await caughtUp();
    expect(root.querySelector('.feed-block[data-seq="10"]')).not.toBeNull();
    expect(line()).toBeNull();
  });

  it('renders the feed once as it comes, and nothing when the owner is back to what they had read', async () => {
    await open(answers(1, 8), 8);
    await show(false);
    await come(answer(9));
    let feeds = 0;
    const before = options.diffed;
    options.diffed = (vnode) => {
      if (vnode.type === FeedBlocks) feeds++;
      before?.(vnode);
    };
    try {
      // The feed is two lists of blocks: above and under the text being written.
      await show(true);
      expect(above()).toBe(9);
      expect(feeds).toBe(2);
      feeds = 0;
      await show(false);
      await show(true);
      await act(async () => sub.onReset());
      feeds = 0;
      await caughtUp();
      expect(feeds).toBe(0);
    } finally {
      options.diffed = before;
    }
  });
});
