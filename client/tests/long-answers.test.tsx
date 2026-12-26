// @vitest-environment happy-dom
// Long answers folded (SPEC 0.392): on this device (Settings → Appearance → Long answers), an
// answer far longer than the folded height shows its first lines; a tap or "Show more" opens it,
// the newest answer stays open, and so does one shown whole as the newest when a newer one comes.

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

it('folds the long answers but the newest when the device says so; a tap or "Show more" opens one', async () => {
  const { app } = setupChat('idle', { history: [answer(1, long('alpha')), answer(2, 'Short one.'), answer(3, long('beta')), answer(4, long('gamma'))] });
  app.setDevice({ foldAnswers: true });
  await renderChat(app, root);
  expect(states()).toEqual(['folded', 'whole', 'folded', 'whole']);
  expect(more(0)!.textContent).toBe('Show more');
  expect(more(0)!.getAttribute('aria-expanded')).toBe('false');
  expect(root.querySelector('.msg-agent .text-fold')).toBeTruthy();

  // A tap on the folded text opens it; "Show more" too, and "Show less" folds it again.
  await act(async () => root.querySelectorAll<HTMLElement>('.msg-agent')[0].querySelector<HTMLElement>('.text p')!.click());
  expect(states()).toEqual(['opened', 'whole', 'folded', 'whole']);
  expect(more(0)!.textContent).toBe('Show less');
  await act(async () => more(2)!.click());
  expect(states()).toEqual(['opened', 'whole', 'opened', 'whole']);
  await act(async () => more(0)!.click());
  expect(states()).toEqual(['folded', 'whole', 'opened', 'whole']);
  // No per-chat items in "More".
  await act(async () => root.querySelector<HTMLElement>('.btn-more')!.click());
  expect([...root.querySelectorAll('.menu-item')].map((b) => b.textContent)).not.toContain('Collapse long answers');
});

it('an answer shown whole as the newest stays whole when a newer one comes', async () => {
  const { app } = setupChat('idle', { history: [answer(1, long('alpha')), answer(2, long('beta'))] });
  app.setDevice({ foldAnswers: true });
  await renderChat(app, root);
  expect(states()).toEqual(['folded', 'whole']);
  await act(async () => {
    app.chat('s1').timeline.apply(answer(3, long('gamma')));
    await new Promise((r) => setTimeout(r, 20));
  });
  expect(states()).toEqual(['folded', 'whole', 'whole']);
});

it('shows every answer whole by default', async () => {
  const { app } = setupChat('idle', { history: [answer(1, long('alpha')), answer(2, long('beta'))] });
  await renderChat(app, root);
  expect(states()).toEqual(['whole', 'whole']);
});
