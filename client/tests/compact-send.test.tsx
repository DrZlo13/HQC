// @vitest-environment happy-dom
// Compact and send (SPEC 0.316): the session posts `/compact` and the message after it, one POST
// after the other; the composer's button. The chat's own rules for showing the button are in
// chat.test.tsx.

import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import type { Api } from '../src/api';
import { parseEvent, type HqcEvent } from '../src/proto';
import { ChatSession } from '../src/session';
import { Composer } from '../src/ui/Chat';
import { useReached } from '../src/ui/hooks';
import type { HubSocket } from '../src/ws';

const flush = () => act(async () => new Promise((r) => setTimeout(r, 0)));

const stored = (op: string, text: string): HqcEvent =>
  parseEvent({
    session_id: 's1',
    event_id: '0199f3a2-7c10-7000-8000-000000000301',
    seq: 1,
    ts: '2026-12-03T10:00:00Z',
    author: { kind: 'user', id: 'u' },
    type: 'user.message',
    payload: { text, artifact_ids: [] },
    client_op_id: op,
    delivery: 'pending',
  });

describe('ChatSession.sendAfterCompact', () => {
  const session = (api: Partial<Api>) => new ChatSession(api as Api, { subscribe: () => () => {} } as unknown as HubSocket, 's1');
  const texts = (chat: ChatSession) => chat.timeline.items().map((i) => (i.kind === 'pending' ? [i.pending.text, i.pending.status] : [i.kind]));

  it('shows both bubbles at once, and starts the message\'s POST only after the first one is answered', async () => {
    const answers: Array<() => void> = [];
    const input = vi.fn((_s: string, text: string, op: string) => new Promise<HqcEvent>((r) => answers.push(() => r(stored(op, text)))));
    const chat = session({ input });
    chat.sendAfterCompact('go on', []);
    expect(texts(chat)).toEqual([
      ['/compact', 'sending'],
      ['go on', 'sending'],
    ]);
    await flush();
    expect(input.mock.calls.map((c) => c[1])).toEqual(['/compact']);
    answers[0]();
    await flush();
    expect(input.mock.calls.map((c) => c[1])).toEqual(['/compact', 'go on']);
  });

  it('does not post the message when /compact fails, and shows it unsent with the reason', async () => {
    const input = vi.fn(async (): Promise<HqcEvent> => Promise.reject(new Error('offline')));
    const chat = session({ input });
    chat.sendAfterCompact('go on', []);
    await flush();
    await flush();
    expect(input).toHaveBeenCalledTimes(1);
    expect(texts(chat)).toEqual([
      ['/compact', 'failed'],
      ['go on', 'failed'],
    ]);
    const second = chat.timeline.items()[1];
    expect(second.kind === 'pending' && second.pending.error).toBe('/compact was not sent');
  });
});

describe('the Compact and send button of the composer', () => {
  let root: HTMLElement;
  const mount = (ui: preact.VNode) => {
    root = document.createElement('div');
    document.body.appendChild(root);
    render(ui, root);
    return root;
  };
  afterEach(() => {
    render(null, root);
    document.body.innerHTML = '';
  });
  const btn = () => root.querySelector<HTMLButtonElement>('.btn-compact');
  const type = (text: string) =>
    act(() => {
      const a = root.querySelector<HTMLTextAreaElement>('.composer-input')!;
      a.value = text;
      a.dispatchEvent(new Event('input', { bubbles: true }));
    });

  it('stands before Send only with the handler, a text to send, and no slash command', async () => {
    mount(<Composer onSend={() => {}} onCompactSend={() => {}} />);
    expect(btn(), 'nothing to send').toBeNull();
    await type('go on');
    expect(btn()!.getAttribute('aria-label')).toBe('Compact and send');
    expect(btn()!.nextElementSibling!.classList.contains('btn-send')).toBe(true);
    await type('/context');
    expect(btn()).toBeNull();
    await type('/Users/me/part.stl');
    expect(btn(), 'a file path is no command').not.toBeNull();
    render(null, root);
    mount(<Composer onSend={() => {}} />);
    await type('go on');
    expect(btn(), 'no handler').toBeNull();
  });

  it('is not offered while sending is not allowed', async () => {
    mount(<Composer initial="go on" wait="creating the session" onSend={() => {}} onCompactSend={() => {}} />);
    expect(btn()).toBeNull();
  });

  it('stands right before Send in a phone\'s one-line row (the column shapes are measured in composer.browser.test.tsx)', async () => {
    mount(<Composer phone onSend={() => {}} onCompactSend={() => {}} />);
    await type('go on');
    expect(btn()!.nextElementSibling!.classList.contains('btn-send')).toBe(true);
  });

  it('a press hands the text to onCompactSend, not onSend, and clears the field', async () => {
    const onSend = vi.fn();
    const onCompactSend = vi.fn();
    mount(<Composer onSend={onSend} onCompactSend={onCompactSend} />);
    await type('  go on ');
    await act(async () => btn()!.click());
    expect(onCompactSend).toHaveBeenCalledWith('go on');
    expect(onSend).not.toHaveBeenCalled();
    expect(root.querySelector<HTMLTextAreaElement>('.composer-input')!.value).toBe('');
  });
});

describe('useReached', () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('sets a new timer when its timeout fires before the wall clock reaches the time', async () => {
    // The timeout runs on the monotonic clock and the time on the wall clock: they can disagree.
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    let wall = 1_000_000;
    vi.spyOn(Date, 'now').mockImplementation(() => wall);
    const box = document.createElement('div');
    const Probe = () => <span>{String(useReached(1_001_000))}</span>;
    await act(async () => render(<Probe />, box));
    expect(box.textContent).toBe('false');
    // The timer fires while the wall clock is 100 ms short: still not reached, and re-armed.
    wall = 1_000_900;
    await act(async () => void vi.advanceTimersByTime(1000));
    expect(box.textContent).toBe('false');
    wall = 1_001_100;
    await act(async () => void vi.advanceTimersByTime(200));
    expect(box.textContent).toBe('true');
    render(null, box);
  });

  it('never asks for a timeout longer than a browser keeps, which would fire at once', async () => {
    // A cache end 30 days ahead (a device clock far behind, an absurd TTL from a worker).
    const timeout = vi.spyOn(globalThis, 'setTimeout');
    const box = document.createElement('div');
    const Probe = () => <span>{String(useReached(Date.now() + 30 * 86_400_000))}</span>;
    await act(async () => render(<Probe />, box));
    expect(box.textContent).toBe('false');
    const delays = timeout.mock.calls.map((c) => c[1] ?? 0);
    expect(delays.length).toBeGreaterThan(0);
    expect(Math.max(...delays)).toBeLessThanOrEqual(2_147_483_647);
    render(null, box);
  });
});
