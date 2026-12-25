// @vitest-environment happy-dom
// Long answers folded (SPEC 0.391): on this device (Settings → Appearance → Long answers) or in
// one chat ("More" → Collapse long answers), an answer far longer than the folded height shows
// its first lines; a tap or "Show more" opens it, "Collapse all answers" folds every one again,
// the newest answer stays open, and a quote jump opens the answer it is in.

import { afterEach, beforeEach, expect, it } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { parseEvent, type HqcEvent } from '../src/proto';
import { renderChat, setupChat } from './chat-harness';

const WIRE = join(import.meta.dirname, '../../crates/hqc-proto/examples/wire');
const answer = (seq: number, text: string): HqcEvent => {
  const e = JSON.parse(readFileSync(join(WIRE, 'event.agent.message.json'), 'utf8'));
  e.seq = seq;
  e.session_id = 's1';
  e.event_id = `e${seq}`;
  e.ts = new Date(Date.parse('2026-10-22T10:00:00Z') + seq * 1000).toISOString();
  e.payload = { text, final: true };
  return parseEvent(e);
};

let root: HTMLElement;
let height: PropertyDescriptor | undefined;
beforeEach(() => {
  // happy-dom lays nothing out: a text is as tall as it has lines, 24 px each.
  height = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'scrollHeight');
  Object.defineProperty(HTMLElement.prototype, 'scrollHeight', {
    configurable: true,
    get(this: HTMLElement) {
      return this.classList.contains('text') ? (this.textContent ?? '').split('·').length * 24 : 0;
    },
  });
  root = document.createElement('div');
  document.body.appendChild(root);
});
afterEach(() => {
  render(null, root);
  document.body.innerHTML = '';
  localStorage.clear();
  if (height) Object.defineProperty(HTMLElement.prototype, 'scrollHeight', height);
});

const long = (word: string) => Array.from({ length: 30 }, () => word).join(' · ');
const states = () =>
  [...root.querySelectorAll('.msg-agent')].map((m) => (m.classList.contains('is-folded') ? 'folded' : m.querySelector('.msg-more') ? 'opened' : 'whole'));
const more = (i: number) => root.querySelectorAll<HTMLElement>('.msg-agent')[i].querySelector<HTMLElement>('.msg-more');
const menu = async (label: string) => {
  await act(async () => root.querySelector<HTMLElement>('.btn-more')!.click());
  const item = [...root.querySelectorAll<HTMLElement>('.menu-item')].find((b) => b.textContent === label);
  expect(item, label).toBeTruthy();
  await act(async () => item!.click());
};

it('folds the long answers but the newest when the device says so; a tap opens one, Collapse all folds it again', async () => {
  const { app } = setupChat('idle', { history: [answer(1, long('alpha')), answer(2, 'Short one.'), answer(3, long('beta')), answer(4, long('gamma'))] });
  app.setDevice({ foldAnswers: true });
  await renderChat(app, root);
  expect(states()).toEqual(['folded', 'whole', 'folded', 'whole']);
  expect(more(0)!.textContent).toBe('Show more');
  expect(more(0)!.getAttribute('aria-expanded')).toBe('false');
  expect(root.querySelector('.msg-agent .text-fold')).toBeTruthy();

  // A tap on the folded text opens it.
  await act(async () => root.querySelectorAll<HTMLElement>('.msg-agent')[0].querySelector<HTMLElement>('.text p')!.click());
  expect(states()).toEqual(['opened', 'whole', 'folded', 'whole']);
  expect(more(0)!.textContent).toBe('Show less');
  await act(async () => more(2)!.click());
  expect(states()).toEqual(['opened', 'whole', 'opened', 'whole']);

  // "Collapse all answers" folds both again; "Expand long answers" shows them whole in this chat.
  await menu('Collapse all answers');
  expect(states()).toEqual(['folded', 'whole', 'folded', 'whole']);
  await menu('Expand long answers');
  expect(states()).toEqual(['whole', 'whole', 'whole', 'whole']);
  await menu('Collapse long answers');
  expect(states()).toEqual(['folded', 'whole', 'folded', 'whole']);
});

it('shows every answer whole by default; the chat may fold them for itself', async () => {
  const { app } = setupChat('idle', { history: [answer(1, long('alpha')), answer(2, long('beta'))] });
  await renderChat(app, root);
  expect(states()).toEqual(['whole', 'whole']);
  await menu('Collapse long answers');
  expect(states()).toEqual(['folded', 'whole']);
  expect(app.device.foldAnswers).toBeUndefined();
});
