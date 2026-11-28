// @vitest-environment happy-dom
// What only the page's memory holds keeps the page from reloading onto a new client (src/version.ts
// `holdReload`): a message the hub has not stored, the files attached to a message, and a download
// in a home-screen web app. These
// are in a file of their own: a hold a test leaves behind (a message that failed, a chat never
// closed) would stay for every later test of the file. The new session window, the skill
// upload, the sign-in and the question card are in the files of their screens; a field's text
// and an open dialog need no hold (`unsavedInput`), they are tested there too.

import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import type { Api } from '../src/api';
import { AppState } from '../src/app';
import { parseEvent, type HqcEvent } from '../src/proto';
import { ChatSession } from '../src/session';
import type { HubSocket } from '../src/ws';
import { renderChat, setupChat } from './chat-harness';
import { reloadIs } from './reload-probe';

const flush = () => act(async () => new Promise((r) => setTimeout(r, 0)));

describe('a message not stored on the hub', () => {
  const session = (api: Partial<Api>) => new ChatSession(api as Api, { subscribe: () => () => {} } as unknown as HubSocket, 's1');
  const stored = (op: string, text: string): HqcEvent =>
    parseEvent({
      session_id: 's1',
      event_id: '0199f3a2-7c10-7000-8000-000000000301',
      seq: 1,
      ts: '2026-11-28T10:00:00Z',
      author: { kind: 'user', id: 'u' },
      type: 'user.message',
      payload: { text, artifact_ids: [] },
      client_op_id: op,
      delivery: 'pending',
    });

  it('holds the reload from the send until the hub stores it', async () => {
    let store!: () => void;
    const api = { input: vi.fn((_s: string, text: string, op: string) => new Promise<HqcEvent>((r) => (store = () => r(stored(op, text))))) };
    const chat = session(api);
    await reloadIs(true);
    chat.send('hello');
    await reloadIs(false);
    store();
    await flush();
    await reloadIs(true);
  });

  it('holds a failed message with its Retry, once however often it fails, until it is stored or discarded', async () => {
    let fail = true;
    const api = {
      input: vi.fn(async (_s: string, text: string, op: string) => {
        if (fail) throw new Error('offline');
        return stored(op, text);
      }),
    };
    const chat = session(api);
    const op = chat.send('hello');
    await flush();
    expect(chat.timeline.items()[0]).toMatchObject({ kind: 'pending', pending: { status: 'failed' } });
    await reloadIs(false);
    // Retried and failed again: still one hold, so one release frees the page.
    chat.resend(op);
    await flush();
    await reloadIs(false);
    chat.discard(op);
    await reloadIs(true);
    chat.discard(op);
    await reloadIs(true);

    const second = chat.send('again');
    await flush();
    await reloadIs(false);
    fail = false;
    chat.resend(second);
    await flush();
    await reloadIs(true);
  });

  it('holds one per message, and the session forgotten holds none', async () => {
    const api = { input: vi.fn(async (): Promise<HqcEvent> => Promise.reject(new Error('offline'))) };
    const chat = session(api);
    const a = chat.send('one');
    chat.send('two');
    await flush();
    chat.discard(a);
    await reloadIs(false);
    chat.forget();
    await reloadIs(true);
  });

  // The POST fails (its answer was lost on the way) but the hub has the message: the socket's
  // echo and a page of history carry it with its op, and the "Not sent" bubble goes with it.
  const lost = async () => {
    let live: { onEvent(ev: HqcEvent, raw: unknown): void } | undefined;
    const socket = { subscribe: (_id: string, h: typeof live) => ((live = h), () => {}) } as unknown as HubSocket;
    const input = vi.fn(async (): Promise<HqcEvent> => Promise.reject(new Error('offline')));
    const chat = new ChatSession({ input } as unknown as Api, socket, 's1');
    (chat as unknown as { subscribe(): void }).subscribe();
    const op = chat.send('hello');
    await flush();
    expect(chat.timeline.items()[0]).toMatchObject({ kind: 'pending', pending: { status: 'failed' } });
    await reloadIs(false);
    return { chat, op, live: live! };
  };
  const pendingLeft = (chat: ChatSession) => chat.timeline.items().some((i) => i.kind === 'pending');

  it('lets go of a message the hub stored although its answer was lost, when the socket echoes it', async () => {
    const { chat, op, live } = await lost();
    const ev = stored(op, 'hello');
    live.onEvent(ev, ev);
    expect(pendingLeft(chat)).toBe(false);
    await reloadIs(true);
  });

  it('lets go of it too when a page of history brings it', async () => {
    const { chat, op } = await lost();
    (chat as unknown as { applyPage(p: unknown): void }).applyPage({ events: [stored(op, 'hello')], invalid: [], maxSeq: 1, count: 1 });
    expect(pendingLeft(chat)).toBe(false);
    await reloadIs(true);
  });

  it('keeps the hold when the stored event is another message', async () => {
    const { chat, live } = await lost();
    const ev = stored('another-op', 'something else');
    live.onEvent(ev, ev);
    expect(pendingLeft(chat)).toBe(true);
    await reloadIs(false);
    chat.dispose();
  });

  it('holds none after dispose', async () => {
    const api = { input: vi.fn(async (): Promise<HqcEvent> => Promise.reject(new Error('offline'))) };
    const chat = session(api);
    chat.send('one');
    chat.send('two');
    await flush();
    await reloadIs(false);
    chat.dispose();
    await reloadIs(true);
    // A late answer or a second dispose frees nothing twice.
    chat.dispose();
    await reloadIs(true);
  });
});

describe('the chats an app lets go of', () => {
  const failing = () => ({ input: vi.fn(async (): Promise<HqcEvent> => Promise.reject(new Error('offline'))) }) as unknown as Api;
  const socket = { onState: () => () => {}, subscribe: () => () => {} } as unknown as HubSocket;

  it('hold nothing once evicted past the chats kept', async () => {
    const app = new AppState(failing(), socket);
    app.chat('first').send('lost');
    await flush();
    await reloadIs(false);
    // Twelve more chats: the first, not open, goes.
    for (let i = 0; i < 12; i++) app.chat(`other-${i}`);
    await reloadIs(true);
  });

  it('keep the hold of an open chat past the chats kept', async () => {
    const app = new AppState(failing(), socket);
    const first = app.chat('first');
    first.isOpen = true;
    first.send('lost');
    await flush();
    for (let i = 0; i < 12; i++) app.chat(`other-${i}`);
    await reloadIs(false);
    first.isOpen = false;
    first.dispose();
  });

  it('hold nothing after the device is forgotten', async () => {
    const app = new AppState(failing(), socket);
    app.me = { id: 'u' } as AppState['me'];
    app.chat('s1').send('lost');
    await flush();
    await reloadIs(false);
    await app.forgetDevice();
    await reloadIs(true);
  });
});

describe('the chat composer', () => {
  let root: HTMLElement;
  afterEach(() => {
    render(null, root);
    document.body.innerHTML = '';
    // The draft stays on the device (`hqc.drafts`): the next test's composer would show it.
    localStorage.clear();
  });

  it('holds the reload for its text only while it is typed in: the draft is kept, and goes with the page', async () => {
    const { app } = setupChat('idle');
    root = document.createElement('div');
    document.body.appendChild(root);
    await renderChat(app, root);
    const area = root.querySelector<HTMLTextAreaElement>('.composer textarea')!;
    expect(area.hasAttribute('data-kept')).toBe(true);
    await act(async () => {
      area.value = 'half a message';
      area.dispatchEvent(new Event('input', { bubbles: true }));
    });
    area.focus();
    await reloadIs(false);
    area.blur();
    expect(area.value).toBe('half a message');
    await reloadIs(true);
  });
});

describe('files attached in the chat', () => {
  let root: HTMLElement;
  afterEach(() => {
    render(null, root);
    document.body.innerHTML = '';
  });

  it('hold the reload while one is attached, and let it go when the last is removed', async () => {
    const { app } = setupChat('idle');
    root = document.createElement('div');
    document.body.appendChild(root);
    await renderChat(app, root);
    await reloadIs(true);
    const input = root.querySelector<HTMLInputElement>('input[type=file]')!;
    Object.defineProperty(input, 'files', { value: [new File(['x'], 'note.txt', { type: 'text/plain' })], configurable: true });
    await act(async () => void input.dispatchEvent(new Event('change', { bubbles: true })));
    await vi.waitFor(() => expect(root.querySelector('.composer-files .attachment-chip')?.textContent).toContain('note.txt'));
    await reloadIs(false);
    await act(async () => root.querySelector<HTMLElement>('.composer-file-remove')!.click());
    expect(root.querySelector('.composer-files .attachment-chip')).toBeNull();
    await reloadIs(true);
  });
});

describe('a download in a home-screen web app', () => {
  const FILE = '0199f3a2-7c10-7000-8000-0000000000f1';
  let root: HTMLElement;
  afterEach(() => {
    render(null, root);
    document.body.innerHTML = '';
    vi.unstubAllGlobals();
    // @ts-expect-error: removes what the test defined
    delete navigator.standalone;
    // @ts-expect-error: removes what the test defined
    delete navigator.share;
  });

  it('holds the reload while it loads, while it waits for its Save and while its sheet is open', async () => {
    const card = parseEvent({
      session_id: 's1',
      event_id: '0199f3a2-7c10-7000-8000-000000000310',
      seq: 1,
      ts: '2026-11-28T10:00:00Z',
      author: { kind: 'agent', id: 's1' },
      type: 'attachment',
      payload: { artifact_id: FILE, kind: 'file', name: 'notes.txt' },
    });
    const { app, api } = setupChat('idle', { history: [card] });
    Object.assign(api, {
      artifact: vi.fn(async () => ({ id: FILE, kind: 'file', name: 'notes.txt', mime: 'text/plain', size: 5, sha256: '', created_at: '' })),
      artifactLink: vi.fn(async () => ({ url: 'https://hub.test/a/notes', expires_at: new Date(Date.now() + 600_000).toISOString() })),
    });
    let release!: () => void;
    const body = new Promise<void>((r) => (release = r));
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => {
        await body;
        return new Response('hello', { status: 200 });
      }),
    );
    // The sheet comes too late the first time, so the loaded file waits for a press of Save; the
    // sheet Save opens stays on screen until `closeSheet`.
    let closeSheet!: () => void;
    const share = vi
      .fn()
      .mockRejectedValueOnce(new DOMException('', 'NotAllowedError'))
      .mockImplementationOnce(() => new Promise<void>((r) => (closeSheet = r)));
    Object.defineProperty(navigator, 'share', { value: share, configurable: true });
    Object.defineProperty(navigator, 'standalone', { value: true, configurable: true });
    root = document.createElement('div');
    document.body.appendChild(root);
    await renderChat(app, root);
    const button = (text: string) => [...root.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.textContent?.trim() === text);
    await vi.waitFor(() => expect(button('Download')).toBeDefined());
    await reloadIs(true);
    await act(async () => void button('Download')!.click());
    await vi.waitFor(() => expect(root.querySelector('.notice-ready')?.textContent).toBe('Downloading notes.txt…'));
    await reloadIs(false);
    release();
    await vi.waitFor(() => expect(root.querySelector('.notice-ready')?.textContent).toBe('notes.txt is downloaded Save'));
    await reloadIs(false);
    await act(async () => void button('Save')!.click());
    expect(share).toHaveBeenCalledTimes(2);
    expect(root.querySelector('.notice-ready')).toBeNull();
    // The line is gone, the sheet is not: its touches never reach the page.
    await reloadIs(false);
    await act(async () => closeSheet());
    await reloadIs(true);
  });
});
