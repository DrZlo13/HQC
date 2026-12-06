// A feed that follows its bottom keeps what is on screen in place while a thinking is written
// above it: a browser holds the scroll position in whole pixels (WebKit in CSS pixels, Chromium in
// the screen's), and with lines of a finer height (a phone's line is 19.6 px in the Compact look,
// 22.5 px in the Spacious one) the end of the feed stood a different fraction of a pixel above or
// under the window's end after every line, so the message under the thinking jumped up and down by
// it. Measured in a real browser, Chromium and WebKit (`npm run test:browser`; happy-dom has no
// layout).

import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { page } from 'vitest/browser';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { parseEvent, type HqcEvent } from '../src/proto';
import { applyLook, applyTheme } from '../src/theme';
import type { SessionSubscriber } from '../src/ws';
import { renderChat, setupChat } from './chat-harness';
import '../src/styles.css';

/** An event of s1 as the hub sends it, a second after the one before; `seq` 0: a live one. */
const event = (seq: number, type: string, payload: object, author: 'user' | 'agent' = 'agent') =>
  parseEvent({
    session_id: 's1',
    event_id: `0199f3a2-7c10-7000-8000-${String(seq || 999).padStart(12, '0')}`,
    ...(seq ? { seq } : {}),
    ts: new Date(Date.parse('2026-11-28T10:00:00Z') + (seq || 99) * 1000).toISOString(),
    author: { kind: author, id: author === 'user' ? '0199f3a2-7c10-7000-8000-0000000000aa' : 's1' },
    type,
    payload,
    ...(author === 'user' ? { delivery: 'delivered', delivered_at: '2026-11-28T10:00:01Z' } : {}),
  });

/** A history taller than the feed: twelve questions, each answered in two paragraphs, and the
 *  question of the turn the agent thinks in. */
function history(): HqcEvent[] {
  const out: HqcEvent[] = [];
  for (let i = 0; i < 12; i++) {
    out.push(event(out.length + 1, 'user.message', { text: `Step ${i + 1}?`, artifact_ids: [] }, 'user'));
    const answer = [1, 2]
      .map((p) => `Answer ${i + 1}, paragraph ${p}: the build broke on the power nets of the import, so each net is listed with its pins and fixed where it went to the wrong pad.`)
      .join('\n\n');
    out.push(event(out.length + 1, 'agent.message', { text: answer, final: true }));
  }
  out.push(event(out.length + 1, 'user.message', { text: 'And the tool changer?', artifact_ids: [] }, 'user'));
  return out;
}

let layout: HTMLElement | undefined;
let main: HTMLElement | undefined;

beforeAll(async () => {
  applyTheme(document.documentElement, 'teal', 'warm');
  await Promise.all(['400', '500', '600'].map((w) => document.fonts.load(`${w} 16px Inter`, 'Aя')));
});

afterEach(() => {
  if (main) render(null, main);
  layout?.remove();
  layout = main = undefined;
  localStorage.clear();
});

const frames = () => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r, 50))));

/** The chat of s1 on a phone in `look`; the subscription the hub's live events come through. */
async function openPhone(look: 'compact' | 'spacious', opts: Parameters<typeof setupChat>[1] = {}) {
  await page.viewport(390, 844);
  applyLook(document.documentElement, look, {});
  layout = document.createElement('div');
  layout.id = 'app';
  layout.innerHTML = '<div class="layout route-session"><main class="main"></main></div>';
  document.body.appendChild(layout);
  main = layout.querySelector<HTMLElement>('main')!;
  let sub: SessionSubscriber | undefined;
  const { api, app } = setupChat('running', { history: history(), ...opts }, (s) => (sub = s));
  await renderChat(app, main, { phone: true });
  await frames();
  return { api, root: main, sub: sub! };
}

for (const look of ['compact', 'spacious'] as const) {
  describe(`on a phone, ${look}`, () => {
    it('a thinking written above the bottom of the feed leaves the message under it in place', async () => {
      const { root, sub } = await openPhone(look);
      const feed = root.querySelector<HTMLElement>('.timeline')!;
      await act(async () => sub.onEvent(event(0, 'agent.delta', { text: 'The changer holds the heads on a rail.', thinking: true })));
      // A message written while the agent thinks stands under the thinking (SPEC 0.108).
      await act(async () =>
        sub.onEvent(event(26, 'user.message', { text: 'I want a simulator of the printer too.', artifact_ids: [], during_text: true }, 'user')),
      );
      // The user opened the thinking to read it as it is written.
      root.querySelector<HTMLDetailsElement>('details.thinking')!.open = true;
      await frames();
      const bubble = [...root.querySelectorAll<HTMLElement>('.msg-user')].at(-1)!;
      expect(bubble.textContent).toContain('simulator');
      const thinking = root.querySelector<HTMLElement>('details.thinking .thinking-text')!;
      // Where the message stands above the window's end.
      const place = () => feed.getBoundingClientRect().bottom - bubble.getBoundingClientRect().bottom;
      const at = place();
      const moved: string[] = [];
      for (let piece = 0; piece < 24; piece++) {
        const tall = thinking.getBoundingClientRect().height;
        // A line of its own at least: the thinking keeps its line breaks.
        const more = `\nPiece ${piece}: the head ${'turns '.repeat(3 + (piece % 5))}on its own wire.`;
        await act(async () => sub.onEvent(event(0, 'agent.delta', { text: more, thinking: true })));
        await frames();
        // Each piece grew the thinking: what is under it had something to move for.
        expect(thinking.getBoundingClientRect().height, `piece ${piece}`).toBeGreaterThan(tall);
        const now = place();
        if (Math.abs(now - at) > 0.01) moved.push(`piece ${piece}: ${at.toFixed(3)} → ${now.toFixed(3)}`);
      }
      expect(thinking.textContent).toContain('Piece 23');
      expect(moved).toEqual([]);
    }, 60_000);

    it("a subagent's history open over the composer keeps its last step at the bottom as steps come", async () => {
      const { api, root, sub } = await openPhone(look, { subagents: 1, background_tasks: 1 });
      // Each fetch of the history brings one more step, a message of a few lines.
      let steps = 6;
      api.subagentHistory.mockImplementation(async () => ({
        events: Array.from({ length: steps }, (_, i) =>
          event(0, 'agent.message', {
            text: `Step ${i + 1}: the head ${'turns '.repeat(8 + (i % 4))}and the nets of the import are listed with their pins.`,
            final: false,
          }),
        ).map((e, i) => ({ ...e, event_id: `0199f3a2-7c10-7000-8000-0000000004${String(i).padStart(2, '0')}` })),
        truncated: false,
      }));
      await act(async () =>
        sub.onEvent(event(0, 'subagents.live', { agents: [{ task_id: 'a52af2b436ded4cea', description: 'Fix the nets', duration_ms: 1000, call_id: 'toolu_ag' }] })),
      );
      await act(async () => root.querySelector<HTMLButtonElement>('button.live-agents-opens')!.click());
      const box = await vi.waitUntil(() => root.querySelector<HTMLElement>('.live-agents-history .msg-agent') && root.querySelector<HTMLElement>('.live-agents-history'));
      await frames();
      expect(box.scrollHeight, 'the history is taller than its box').toBeGreaterThan(box.clientHeight);
      const last = () => [...box.querySelectorAll<HTMLElement>('.msg-agent')].at(-1)!;
      // Where the last step ends above the box's end.
      const place = () => box.getBoundingClientRect().bottom - last().getBoundingClientRect().bottom;
      const at = place();
      const moved: string[] = [];
      for (let round = 0; round < 5; round++) {
        steps++;
        // The history is fetched again every 2 s.
        await vi.waitUntil(() => last().textContent!.includes(`Step ${steps}:`), { timeout: 5000, interval: 50 });
        await frames();
        const now = place();
        if (Math.abs(now - at) > 0.01) moved.push(`step ${steps}: ${at.toFixed(3)} → ${now.toFixed(3)}`);
      }
      expect(moved).toEqual([]);
    }, 60_000);
  });
}
