// A turn's usage line wraps as one text on a phone: on a line of its own its parts follow each
// other instead of each wrapping beside the other, and in the bottom line of "Reply to" the usage
// goes on after the time instead of dropping under it. Measured in a real browser, Chromium and
// WebKit, with the real styles (`npm run test:browser`; happy-dom has no layout).

import { afterEach, beforeAll, describe, expect, it } from 'vitest';
import { page } from 'vitest/browser';
import { render } from 'preact';
import { parseEvent, type HqcEvent } from '../src/proto';
import { applyLook, applyTheme } from '../src/theme';
import { renderChat, setupChat } from './chat-harness';
import exchange from './fixtures/t51-exchange.json';
import '../src/styles.css';

/** A turn after the cache expired: `863k (459k cached) → 941 tokens · $3.340 (94% - uncached)`. */
const expired = { input_tokens: 4, output_tokens: 941, cache_read: 459016, cache_write: 403708, cost_usd: 3.3403032, cache_ttl_s: 3600 };

const event = (seq: number, type: string, payload: object, author: 'user' | 'agent' = 'agent') =>
  parseEvent({
    session_id: 's1',
    event_id: `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, '0')}`,
    seq,
    ts: new Date(Date.parse('2026-11-30T10:00:00Z') + seq * 1000).toISOString(),
    author: { kind: author, id: author === 'user' ? '0199f3a2-7c10-7000-8000-0000000000aa' : 's1' },
    type,
    payload,
    ...(author === 'user' ? { delivery: 'delivered', delivered_at: '2026-11-30T10:00:01Z' } : {}),
  });

/** A usage after an answer that is not the final one: a line of its own. */
const ownLine = (): HqcEvent[] => [
  event(1, 'user.message', { text: 'Flash the base', artifact_ids: [] }, 'user'),
  event(2, 'agent.message', { text: 'Flashing it now.', final: false }),
  event(3, 'usage', expired),
];

/** A reply to another session's question, its usage in the reply's bottom line. */
const replyTo = (): HqcEvent[] =>
  exchange.helper.map((e) => parseEvent({ ...e, session_id: 's1', ...(e.type === 'usage' ? { payload: expired } : {}) }));

const frames = () => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r, 50))));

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

async function open(history: HqcEvent[], width: number, look: 'spacious' | 'compact'): Promise<HTMLElement> {
  await page.viewport(width, 800);
  applyLook(document.documentElement, look, {});
  layout = document.createElement('div');
  layout.id = 'app';
  layout.innerHTML = '<div class="layout layout-phone route-session"><main class="main"></main></div>';
  document.body.appendChild(layout);
  main = layout.querySelector<HTMLElement>('main')!;
  const { app } = setupChat('idle', { history });
  app.sessions.set('s1', { ...app.sessions.get('s1')!, command_info: [] });
  await renderChat(app, main, { phone: true });
  await frames();
  return main.querySelector<HTMLElement>('.feed')!;
}

const rects = (n: Node) => {
  const range = document.createRange();
  range.selectNodeContents(n);
  return [...range.getClientRects()].filter((r) => r.width > 0);
};

for (const look of ['spacious', 'compact'] as const)
  for (const width of [375, 390])
    describe(`${look}, ${width} px`, () => {
      it('a usage line of its own reads in order: the cost after the tokens', async () => {
        const feed = await open(ownLine(), width, look);
        const parts = [...feed.querySelectorAll('.line-usage .usage-part')];
        expect(parts.map((p) => p.textContent)).toEqual(['863k (459k cached) → 941 tokens', ' · $3.340 (94% - uncached)']);
        const tokens = rects(parts[0]).at(-1)!;
        const cost = rects(parts[1])[0];
        // The cost starts where the tokens end: on their last line after them, or on a line below.
        const after = cost.top > tokens.top + 1 || (Math.abs(cost.top - tokens.top) < 1 && cost.left >= tokens.right - 1);
        expect(after, `tokens end at ${tokens.right},${tokens.top}, the cost starts at ${cost.left},${cost.top}`).toBe(true);
      });

      it('the bottom line of "Reply to" goes on after the time', async () => {
        const feed = await open(replyTo(), width, look);
        // The reply's bottom line: its head is a .meta too.
        const meta = [...feed.querySelectorAll<HTMLElement>('.relay-out .meta')].at(-1)!;
        expect(meta.textContent).toContain('863k (459k cached) → 941 tokens · $3.340 (94% - uncached)');
        const time = rects(document.createTreeWalker(meta, NodeFilter.SHOW_TEXT).nextNode()!)[0];
        const usage = rects(meta.querySelector('.usage-part')!)[0];
        expect(Math.abs(usage.top - time.top), 'the usage starts on the time\'s line').toBeLessThan(2);
      });
    });
