// @vitest-environment happy-dom
// The map of the owner's messages (SPEC §6, 0.388): the button, one request for all of them and
// one for the new ones, the text on hover, the jump. Layout and the marks of where the feed is:
// own-messages.browser.test.tsx.

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { parseEvent, type HqcEvent, type OwnMessage } from '../src/proto';
import type { SessionSubscriber } from '../src/ws';
import { renderChat, setupChat } from './chat-harness';

const event = (seq: number, type: string, payload: object, more: object = {}) =>
  parseEvent({
    session_id: 's1',
    event_id: `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, '0')}`,
    seq,
    ts: '2026-12-01T10:00:00Z',
    author: type === 'user.message' ? { kind: 'user', id: 'u' } : { kind: 'agent', id: 's1' },
    type,
    payload,
    ...more,
  });
const mine = (seq: number, text = `mine ${seq}`) =>
  event(seq, 'user.message', { text, artifact_ids: [], human: true }, { delivery: 'delivered' });
const answer = (seq: number) => event(seq, 'agent.message', { text: `answer ${seq}`, final: true });

let root: HTMLElement;
beforeEach(() => {
  root = document.createElement('div');
  document.body.appendChild(root);
  Element.prototype.scrollIntoView = () => {};
});
afterEach(() => {
  render(null, root);
  root.remove();
  localStorage.clear();
});

const tick = (ms = 0) => act(async () => void (await new Promise((r) => setTimeout(r, ms))));
const $ = <T extends HTMLElement = HTMLElement>(sel: string) => root.querySelector<T>(sel);
const rows = () => [...root.querySelectorAll('.own-map-row')].map((r) => r.textContent);
const row = (seq: number) => $(`.own-map-row[data-seq="${seq}"]`)!;

/** The chat over `history`, the owner's messages `own` on the hub. */
async function open(own: OwnMessage[], { history = [] as HqcEvent[], phone = false } = {}) {
  let sub!: SessionSubscriber;
  const { app, api } = setupChat('idle', { history }, (s) => (sub = s));
  const ownMessages = vi.fn(async (_id: string, after: number) => own.filter((m) => m.seq > after));
  Object.assign(api, { ownMessages });
  await renderChat(app, root, { phone });
  return { app, api, ownMessages, send: (e: HqcEvent) => act(async () => sub.onEvent(e, undefined)), sub };
}
const toggle = async () => {
  await act(async () => $('.btn-own-map')!.click());
  await tick(20);
};
const own = (seq: number, more: Partial<OwnMessage> = {}): OwnMessage => ({ seq, ts: '2026-12-01T10:00:00Z', text: `mine ${seq}`, ...more });

describe('the map of the own messages', () => {
  it('opens and closes by its button, asks for nothing before, and stays as it was left', async () => {
    const h = await open([own(1), own(3, { text: '> a quote\n> of two lines\n\nwhat I say of it' })]);
    expect($('.own-map')).toBeNull();
    expect(h.ownMessages).not.toHaveBeenCalled();
    await toggle();
    expect(h.ownMessages.mock.calls).toEqual([['s1', 0]]);
    expect(rows()).toEqual(['mine 1', 'what I say of it']);
    expect($('.btn-own-map')!.getAttribute('aria-pressed')).toBe('true');

    render(null, root);
    await open([own(1)]);
    await tick(20);
    expect(rows()).toEqual(['mine 1']);
    await toggle();
    expect($('.own-map')).toBeNull();
    expect(localStorage.getItem('hqc.ownMessagesOpen')).toBe('false');
  });

  it('is not on a phone, open on this device or not', async () => {
    localStorage.setItem('hqc.ownMessagesOpen', 'true');
    const h = await open([own(1)], { phone: true });
    expect($('.btn-own-map')).toBeNull();
    expect($('.own-map')).toBeNull();
    expect(h.ownMessages).not.toHaveBeenCalled();
  });

  it('a new message comes in with a request for what is after the last one, one taken back goes', async () => {
    const list = [own(1)];
    const h = await open(list, { history: [mine(1), answer(2)] });
    await toggle();
    expect(h.ownMessages).toHaveBeenCalledTimes(1);
    list.push(own(3));
    const sent = event(3, 'user.message', { text: 'mine 3', artifact_ids: [], human: true }, { delivery: 'pending' });
    await h.send(sent);
    await tick(20);
    expect(h.ownMessages.mock.calls.slice(1)).toEqual([['s1', 1]]);
    expect(rows()).toEqual(['mine 1', 'mine 3']);
    // The agent's messages ask for nothing.
    await h.send(answer(4));
    await tick(20);
    expect(h.ownMessages).toHaveBeenCalledTimes(2);
    await act(async () => void h.sub.onDelivery({ session_id: 's1', event_id: sent.event_id, seq: 3, delivery: 'withdrawn' }));
    expect(rows()).toEqual(['mine 1']);
  });

  it('says that it did not load, and loads on Retry', async () => {
    const h = await open([own(1)]);
    h.ownMessages.mockRejectedValueOnce(new Error('offline'));
    await toggle();
    expect($('.own-map')!.textContent).toBe('Not loaded Retry');
    await act(async () => $('.own-map .btn-link')!.click());
    await tick(20);
    expect(rows()).toEqual(['mine 1']);
    expect($('.own-map')!.textContent).not.toContain('Not loaded');
  });

  it('a hover shows the message whole, a cut one from its event alone', async () => {
    const h = await open([own(1), own(7, { text: 'the start', cut: true })]);
    h.api.events.mockImplementation(async () => ({ events: [mine(7, 'the start\nand the rest')], invalid: [], maxSeq: 7, count: 1 }));
    await toggle();
    const hover = async (seq: number) => {
      row(seq).dispatchEvent(new PointerEvent('pointerover', { bubbles: true }));
      await tick(150);
    };
    await hover(1);
    expect($('.own-map-body')!.textContent).toBe('mine 1');
    expect(h.api.events).not.toHaveBeenCalled();
    await hover(7);
    await tick(20);
    expect(h.api.events.mock.calls).toEqual([['s1', 6, 1]]);
    expect($('.own-map-body')!.textContent).toBe('the start\nand the rest');
    // Nothing of the history was asked for.
    expect(h.api.eventsBefore).toHaveBeenCalledTimes(1);
    await act(async () => void $('.own-map')!.dispatchEvent(new PointerEvent('pointerleave')));
    expect($('.own-map-whole')).toBeNull();
  });

  /** 2500 events, the first the owner's: three pages of 1000 at most behind the newest one. */
  const LONG = [mine(1), ...Array.from({ length: 2499 }, (_, i) => answer(i + 2))];

  it('a click loads the history down to the message, shows that it loads, and marks its block', async () => {
    const h = await open([own(1)], { history: LONG });
    await toggle();
    const page = h.api.eventsBefore.getMockImplementation()!;
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    h.api.eventsBefore.mockImplementation(async (...a: Parameters<typeof page>) => (await gate, page(...a)));
    await act(async () => row(1).click());
    expect(row(1).querySelector('.spinner')).not.toBeNull();
    release();
    for (let i = 0; i < 200 && !$('.feed-block.is-found'); i++) await tick(10);
    expect($('.feed-block.is-found')!.dataset.seq).toBe('1');
    expect(row(1).querySelector('.spinner')).toBeNull();
    // Again: a click on the same message jumps again.
    $('.feed-block.is-found')!.classList.remove('is-found');
    await act(async () => row(1).click());
    await tick(20);
    expect($('.feed-block.is-found')!.dataset.seq).toBe('1');
  });

  it('a click whose history does not load says so, and the next one asks again', async () => {
    const h = await open([own(1)], { history: LONG });
    await toggle();
    const page = h.api.eventsBefore.getMockImplementation()!;
    h.api.eventsBefore.mockImplementation(async () => Promise.reject(new Error('offline')));
    await act(async () => row(1).click());
    await tick(20);
    expect($('.notice')!.textContent).toBe('Older history did not load');
    expect(row(1).querySelector('.spinner')).toBeNull();
    h.api.eventsBefore.mockImplementation(page);
    await act(async () => row(1).click());
    for (let i = 0; i < 200 && !$('.feed-block.is-found'); i++) await tick(10);
    expect($('.feed-block.is-found')!.dataset.seq).toBe('1');
  });
});
