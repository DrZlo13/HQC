// The map of the owner's messages (SPEC §6, 0.388) in a real browser, with the real styles: the
// column at the right with a scroll of its own, the marks of where the feed is, the whole text
// beside it under a real pointer, a click that takes the feed to the message.

import { afterEach, beforeAll, describe, expect, it } from 'vitest';
import { page, userEvent } from 'vitest/browser';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { parseEvent, type OwnMessage } from '../src/proto';
import { applyLook, applyTheme } from '../src/theme';
import { renderChat, setupChat } from './chat-harness';
import '../src/styles.css';

/** 300 turns of the owner's message and a long answer: `seq` 1, 3, 5… are the owner's. */
const TURNS = 300;
const LONG_AT = 599;
const LONG_TEXT = Array.from({ length: 200 }, (_, i) => `line ${i + 1} of a long log`).join('\n');
const textOf = (seq: number) => (seq === LONG_AT ? LONG_TEXT : `Message ${seq}: look at the vent and say why it opens so early in the morning, then change the schedule of the beds, tomatoes first, and tell me what else reads the setpoint`);
const event = (seq: number) =>
  parseEvent({
    session_id: 's1',
    event_id: `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, '0')}`,
    seq,
    ts: '2026-12-01T10:00:00Z',
    ...(seq % 2
      ? { author: { kind: 'user', id: 'u' }, type: 'user.message', payload: { text: textOf(seq), artifact_ids: [], human: true }, delivery: 'delivered' }
      : { author: { kind: 'agent', id: 's1' }, type: 'agent.message', payload: { text: Array(8).fill(`Answer ${seq}.`).join('\n\n'), final: true } }),
  });
const HISTORY = Array.from({ length: TURNS * 2 }, (_, i) => event(i + 1));
const OWN: OwnMessage[] = HISTORY.filter((e) => e.seq! % 2).map((e) => {
  const text = textOf(e.seq!);
  return { seq: e.seq!, ts: e.ts, text: text.slice(0, 600), cut: text.length > 600 };
});

const wait = (ms: number) => act(async () => void (await new Promise((r) => setTimeout(r, ms))));
async function until(cond: () => boolean, what: string) {
  for (let i = 0; i < 200 && !cond(); i++) await wait(20);
  expect(cond(), what).toBe(true);
}

let layout: HTMLElement | undefined;
let main: HTMLElement;
const $ = (sel: string) => main.querySelector<HTMLElement>(sel)!;
const row = (seq: number) => $(`.own-map-row[data-seq="${seq}"]`);
const here = () => [...main.querySelectorAll<HTMLElement>('.own-map-row.is-here')].map((r) => Number(r.dataset.seq));
const box = (el: Element) => el.getBoundingClientRect();

beforeAll(async () => {
  applyTheme(document.documentElement, 'teal', 'warm');
  await document.fonts.load('400 16px Inter', 'A');
});
afterEach(() => {
  render(null, main);
  layout?.remove();
  localStorage.clear();
});

async function open(width: number) {
  await page.viewport(width, 800);
  applyLook(document.documentElement, 'spacious', {});
  layout = document.createElement('div');
  layout.id = 'app';
  layout.innerHTML = '<div class="layout route-session"><nav class="rail"></nav><aside class="sidebar"></aside><main class="main"></main></div>';
  document.body.appendChild(layout);
  main = layout.querySelector<HTMLElement>('main')!;
  const { app, api } = setupChat('idle', { history: HISTORY });
  Object.assign(api, { ownMessages: async (_id: string, after: number) => OWN.filter((m) => m.seq > after) });
  app.sessions.set('s1', { ...app.sessions.get('s1')!, command_info: [] });
  await renderChat(app, main);
  await userEvent.click($('.btn-own-map'));
  await until(() => here().includes(LONG_AT), 'the last message is marked');
  // Off the column: it follows the feed only without the pointer over it.
  await userEvent.hover($('.chat-title'));
}

for (const width of [1080, 1440])
  describe(`${width} px`, () => {
    it('stands at the right with its own scroll, small texts of three lines at most, at the feed’s place', async () => {
      await open(width);
      const map = box($('.own-map'));
      expect(map.right).toBeCloseTo(box(main).right, 0);
      expect(box($('.timeline')).right).toBeLessThanOrEqual(map.left);
      expect(box($('.composer-wrap')).right).toBeLessThanOrEqual(map.left);
      const list = $('.own-map-list');
      expect(list.scrollHeight).toBeGreaterThan(list.clientHeight * 2);
      const text = $('.own-map-text');
      expect(parseFloat(getComputedStyle(text).fontSize)).toBeLessThanOrEqual(9);
      expect(box(text).height).toBeLessThanOrEqual(3 * 8.5 * 1.3 + 1);
      // The mark follows the feed, and the column goes with it.
      await until(() => box(row(LONG_AT)).bottom <= box(list).bottom + 1, 'the column is at its last message');
      $('.timeline').scrollTop -= 7000;
      await until(() => here().length > 0 && !here().includes(LONG_AT), 'an earlier message is marked');
      const [first] = here();
      expect(box(row(first)).top).toBeGreaterThanOrEqual(box(list).top);
      expect(box(row(first)).bottom).toBeLessThanOrEqual(box(list).bottom);
    });

    it('a hover shows the text whole beside the column, and the pointer goes into it to scroll', async () => {
      await open(width);
      await userEvent.hover(row(LONG_AT));
      await until(() => !!$('.own-map-body')?.textContent?.endsWith('line 200 of a long log'), 'the whole text');
      const whole = $('.own-map-whole');
      expect(box(whole).right).toBeLessThanOrEqual(box($('.own-map')).left + 1);
      expect(box(whole).top).toBeGreaterThanOrEqual(box($('.own-map')).top - 1);
      expect(box(whole).bottom).toBeLessThanOrEqual(box($('.own-map')).bottom + 1);
      expect(whole.scrollHeight).toBeGreaterThan(whole.clientHeight);
      await userEvent.hover(whole);
      await wait(200);
      expect($('.own-map-whole')).toBe(whole);
      await userEvent.hover($('.chat-title'));
      await until(() => !$('.own-map-whole'), 'the text goes with the pointer');
    });

    it('a click takes the feed to a message far back, and the map marks it', async () => {
      await open(width);
      $('.own-map-list').scrollTop = 0;
      await userEvent.click(row(5));
      await until(() => !!$('.feed-block.is-found'), 'the block is marked');
      const block = $('.feed-block.is-found');
      expect(block.dataset.seq).toBe('5');
      expect(box(block).top).toBeGreaterThanOrEqual(box($('.timeline')).top);
      expect(box(block).bottom).toBeLessThanOrEqual(box($('.timeline')).bottom);
      await until(() => here().includes(5), 'the message is marked');
      expect(here()).not.toContain(LONG_AT);
    });
  });
