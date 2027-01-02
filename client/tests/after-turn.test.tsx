// @vitest-environment happy-dom
// A message for after the running turn: Ctrl+Enter and ⌘Enter in the composer, only where the
// session's worker holds such messages, and the note the waiting message carries (SPEC §6).

import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { Api } from '../src/api';
import { onMac } from '../src/keys';
import { parseEvent, type HqcEvent, type SessionState } from '../src/proto';
import { ChatSession } from '../src/session';
import type { HubSocket } from '../src/ws';
import { renderChat, setupChat } from './chat-harness';

const flush = () => act(async () => new Promise((r) => setTimeout(r, 0)));

const message = (payload: Record<string, unknown>, op = 'op', seq = 1): HqcEvent =>
  parseEvent({
    session_id: 's1',
    event_id: `0199f3a2-7c10-7000-8000-00000000030${seq}`,
    seq,
    ts: '2026-12-03T10:00:00Z',
    author: { kind: 'user', id: 'u' },
    type: 'user.message',
    payload: { artifact_ids: [], human: true, ...payload },
    client_op_id: op,
    delivery: 'pending',
  });

describe('a message for after the turn', () => {
  let root: HTMLElement;
  afterEach(() => {
    render(null, root);
    document.body.innerHTML = '';
  });

  async function open(state: SessionState, { holds = true, history = [] as HqcEvent[] } = {}) {
    const { api, app } = setupChat(state, { history });
    const input = vi.fn(async (_s: string, text: string, op: string) => message({ text }, op, 9));
    Object.assign(api, { input, workers: vi.fn(async () => [{ id: 'wk1', name: 'mac', capabilities: { after_turn: holds } }]) });
    await app.loadWorkers();
    root = document.createElement('div');
    document.body.appendChild(root);
    await renderChat(app, root);
    return { input };
  }

  const field = () => root.querySelector<HTMLTextAreaElement>('.composer-input')!;

  async function press(text: string, keys: KeyboardEventInit) {
    await act(async () => {
      field().value = text;
      field().dispatchEvent(new Event('input', { bubbles: true }));
    });
    await act(async () => void field().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...keys })));
    await flush();
  }

  /** What the input was posted with after its artifact ids: the reaction and `afterTurn`. */
  const extra = (input: ReturnType<typeof vi.fn>) => input.mock.calls.at(-1)!.slice(4);

  it('is what Ctrl+Enter and ⌘Enter send, and not Enter', async () => {
    const { input } = await open('running');
    await press('one', { ctrlKey: true });
    expect(extra(input)).toEqual([undefined, true]);
    await press('two', { metaKey: true });
    expect(extra(input)).toEqual([undefined, true]);
    await press('three', {});
    expect(extra(input)).toEqual([]);
    expect(input.mock.calls.map((c) => c[1])).toEqual(['one', 'two', 'three']);
  });

  it('is an ordinary message where the worker does not hold one', async () => {
    const { input } = await open('running', { holds: false });
    await press('one', { ctrlKey: true });
    expect(extra(input)).toEqual([]);
    expect(field().placeholder).toBe('Message · Enter to send, Shift+Enter for a new line');
  });

  it('is named by the placeholder only while a turn runs', async () => {
    await open('running');
    expect(field().placeholder).toBe(`Message · Enter to send, ${onMac() ? '⌘' : 'Ctrl'}+Enter to send after this turn`);
    render(null, root);
    await open('idle');
    expect(field().placeholder).toBe('Message · Enter to send, Shift+Enter for a new line');
  });

  it('says "after this turn" while it waits and the turn runs', async () => {
    const history = [message({ text: 'next', after_turn: true })];
    const note = () => root.querySelector('.msg-user .delivery')!.textContent;
    await open('running', { history });
    expect(note()).toBe(' · after this turn');
    render(null, root);
    await open('idle', { history });
    expect(note()).not.toBe(' · after this turn');
  });

  it('is posted again as one by Retry', async () => {
    const input = vi.fn(async (): Promise<HqcEvent> => Promise.reject(new Error('offline')));
    const chat = new ChatSession({ input } as unknown as Api, { subscribe: () => () => {} } as unknown as HubSocket, 's1');
    const op = chat.send('next', [], undefined, true);
    await flush();
    chat.resend(op);
    await flush();
    expect(input.mock.calls.map((c) => (c as unknown[]).slice(4))).toEqual([
      [undefined, true],
      [undefined, true],
    ]);
    chat.discard(op);
  });

  it('is sent to the hub as `after_turn`', async () => {
    const bodies: unknown[] = [];
    vi.stubGlobal('fetch', async (_url: string, init: RequestInit) => {
      bodies.push(JSON.parse(init.body as string));
      return new Response(JSON.stringify({ event: message({ text: 'next' }) }), { status: 201, headers: { 'content-type': 'application/json' } });
    });
    const api = new Api('');
    await api.input('s1', 'next', 'op-1', [], undefined, true);
    await api.input('s1', 'now', 'op-2');
    vi.unstubAllGlobals();
    expect(bodies).toEqual([
      { text: 'next', artifact_ids: [], client_op_id: 'op-1', after_turn: true },
      { text: 'now', artifact_ids: [], client_op_id: 'op-2' },
    ]);
  });
});
