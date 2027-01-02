// A block opened in a feed that follows its bottom keeps its head on screen: where following the
// bottom would take the head above the window, the feed stops with the head at the top and lets go
// of the bottom; a block that opens a line or two leaves the feed at its bottom. Measured in a real
// browser, Chromium and WebKit (the macOS app is a WKWebView, the iPhone Safari), with the real
// styles, at a computer's width and a phone's (`npm run test:browser`; happy-dom has no layout).

import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { page } from 'vitest/browser';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { memoryArtifactCache } from '../src/artifactcache';
import { parseEvent, type HqcEvent } from '../src/proto';
import { applyLook, applyTheme } from '../src/theme';
import { Markdown } from '../src/ui/Markdown';
import type { SessionSubscriber } from '../src/ws';
import { renderChat, setupChat } from './chat-harness';
import '../src/styles.css';

/** An event of s1 as the hub sends it, a second after the one before. */
const event = (seq: number, type: string, payload: object, author: 'user' | 'agent' = 'agent') =>
  parseEvent({
    session_id: 's1',
    event_id: `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, '0')}`,
    seq,
    ts: new Date(Date.parse('2026-11-28T10:00:00Z') + seq * 1000).toISOString(),
    author: { kind: author, id: author === 'user' ? '0199f3a2-7c10-7000-8000-0000000000aa' : 's1' },
    type,
    payload,
    ...(author === 'user' ? { delivery: 'delivered', delivered_at: '2026-11-28T10:00:01Z' } : {}),
  });

/** A text of `n` paragraphs, each a few lines at any width. */
const paragraphs = (n: number, of: string) =>
  Array.from({ length: n }, (_, i) => `${of}, paragraph ${i + 1}: the build broke on the power nets of the import, so each net is listed with its pins, checked against the schematic and fixed where it went to the wrong pad.`).join('\n\n');

/** A feed taller than its window: exchanges above the block under test. */
function earlier(): HqcEvent[] {
  const out: HqcEvent[] = [];
  for (let i = 0; i < 12; i++) {
    out.push(event(out.length + 1, 'user.message', { text: `Step ${i + 1}?`, artifact_ids: [] }, 'user'));
    out.push(event(out.length + 1, 'agent.message', { text: paragraphs(2, `Answer ${i + 1}`), final: true }));
  }
  return out;
}

const agentCall = (long: boolean) => [
  'tool.call',
  {
    call_id: 'toolu_agent',
    tool: 'Agent',
    args_preview: JSON.stringify({
      description: 'Fix the power nets',
      run_in_background: true,
      subagent_type: 'general-purpose',
      prompt: long ? paragraphs(14, 'The prompt') : 'Fix the nets.',
    }),
  },
];
const agentLaunched = ['tool.result', { call_id: 'toolu_agent', result_preview: 'Async agent launched successfully.', error: false, duration_ms: 40 }];

/** The block under test after the earlier exchanges, a short answer after it, and the element
 *  whose press opens it. `long`: what opens is several windows tall, else a line or two. */
const BLOCKS: { name: string; head: string; events: (seq: number, long: boolean) => (string | object)[][] }[] = [
  {
    name: 'a thinking',
    head: 'details.thinking > summary',
    events: (_, long) => [['agent.thinking', { text: long ? paragraphs(14, 'Thinking') : 'Check the nets.' }]],
  },
  {
    name: 'a group of calls',
    head: '.tool-group-head',
    events: (_, long) =>
      // Two calls, not one: a group of one call opens straight into the call's arguments and result.
      Array.from({ length: long ? 40 : 2 }, (_, i) => [
        ['tool.call', { call_id: `toolu_${i}`, tool: 'Bash', args_preview: JSON.stringify({ command: `make net-${i}` }) }],
        ['tool.result', { call_id: `toolu_${i}`, result_preview: 'ok', error: false, duration_ms: 1200 }],
      ]).flat() as object[][],
  },
  {
    name: "a compaction's summary",
    head: 'details.line-system-context_compacted > summary',
    events: (_, long) => [
      ['system', { code: 'context_compacted', text: long ? paragraphs(14, 'Summary') : 'Summary: the nets.', trigger: 'auto', pre_tokens: 165000, post_tokens: 12400 }],
    ],
  },
  {
    name: "a background task's line",
    head: 'details.line-system-task_notification > summary',
    events: (_, long) => [
      ['system', { code: 'task_notification', text: long ? paragraphs(14, 'Background command "make" completed') : 'Background command "make" completed\nexit code 0', task_id: 'b1', status: 'completed' }],
    ],
  },
  {
    name: "a subagent's start card",
    head: '.subagent:not(.subagent-end) .subagent-head',
    events: (_, long) => [agentCall(long), agentLaunched],
  },
  {
    name: "a subagent's end card",
    head: '.subagent-end .subagent-head',
    events: (_, long) => [
      agentCall(false),
      agentLaunched,
      ['system', { code: 'task_notification', text: long ? paragraphs(14, 'Report') : 'Done.', call_id: 'toolu_agent', status: 'completed', task_id: 'a1' }],
    ],
  },
  {
    name: "a Markdown file's card",
    head: '.attachment-head',
    events: (_, long) => [['attachment', { artifact_id: long ? 'long' : 'short', kind: 'file', name: 'report.md' }]],
  },
  {
    name: "a diagram's source",
    head: '.md-diagram-switch',
    events: (_, long) => [['agent.message', { text: `\`\`\`mermaid\nflowchart LR\n  A --> B\n${long ? '  %% a note on the nets\n'.repeat(200) : ''}\`\`\``, final: false }]],
  },
];

/** The files' texts, by id. They come well after the frame that lays out the card opened by a
 *  press. */
const FILES: Record<string, string> = { long: paragraphs(14, 'Report'), short: 'Done.' };
const FILE_MS = 200;

let layout: HTMLElement | undefined;
let main: HTMLElement | undefined;

beforeAll(async () => {
  applyTheme(document.documentElement, 'teal', 'warm');
  await Promise.all(['400', '500', '600'].map((w) => document.fonts.load(`${w} 16px Inter`, 'Aя')));
  // The renderer of diagrams is loaded, as after the first one.
  const first = document.body.appendChild(document.createElement('div'));
  render(<Markdown text={'```mermaid\nflowchart LR\n  A --> B\n```'} />, first);
  await vi.waitFor(() => expect(first.querySelector('.md-diagram')).not.toBeNull(), { timeout: 10_000 });
  render(null, first);
  first.remove();
});

afterEach(() => {
  if (main) render(null, main);
  layout?.remove();
  layout = main = undefined;
  localStorage.clear();
  vi.unstubAllGlobals();
});

const frame = () => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r, 50))));
/** Until what changed is laid out, the text of an opened file too. */
const frames = async () => {
  do await frame();
  while (main?.querySelector('[data-file][aria-busy]'));
  await frame();
};

/** The chat of `history` at `width`, as App.tsx lays a session out; its feed's scroller. */
let subscriber: SessionSubscriber | undefined;

async function open(history: HqcEvent[], width: number): Promise<HTMLElement> {
  await page.viewport(width, 800);
  applyLook(document.documentElement, 'spacious', {});
  const phone = width < 900;
  layout = document.createElement('div');
  layout.id = 'app';
  layout.innerHTML = phone
    ? '<div class="layout layout-phone route-session"><main class="main"></main></div>'
    : '<div class="layout route-session"><nav class="rail"></nav><aside class="sidebar"></aside><main class="main"></main></div>';
  document.body.appendChild(layout);
  main = layout.querySelector<HTMLElement>('main')!;
  const { app, api } = setupChat('idle', { history }, (sub) => (subscriber = sub));
  Object.assign(app, { artifactCache: memoryArtifactCache() });
  Object.assign(api, {
    artifact: async (id: string) => ({ id, kind: 'file', name: 'report.md', mime: '', size: FILES[id].length, sha256: '', created_at: '' }),
    artifactLink: async (id: string) => ({ url: `https://files.test/${id}`, expires_at: new Date(Date.now() + 600_000).toISOString() }),
  });
  vi.stubGlobal('fetch', async (url: string) => {
    await new Promise((r) => setTimeout(r, FILE_MS));
    return new Response(FILES[url.split('/').pop()!]);
  });
  app.sessions.set('s1', { ...app.sessions.get('s1')!, command_info: [] });
  await renderChat(app, main, { phone });
  await frames();
  return main.querySelector<HTMLElement>('.timeline')!;
}

const below = (el: HTMLElement) => el.scrollHeight - el.scrollTop - el.clientHeight;

for (const width of [1280, 390])
  describe(`${width} px`, () => {
    for (const block of BLOCKS) {
      const history = (long: boolean) => {
        const h = earlier();
        h.push(event(h.length + 1, 'user.message', { text: 'Fix the nets', artifact_ids: [] }, 'user'));
        for (const [type, payload] of block.events(h.length + 1, long)) h.push(event(h.length + 1, type as string, payload as object));
        h.push(event(h.length + 1, 'agent.message', { text: 'Fixed.', final: true }));
        return h;
      };

      it(`${block.name} opened at the bottom stops with its head at the top`, async () => {
        const feed = await open(history(true), width);
        expect(below(feed), 'the chat opens at its bottom').toBeLessThan(2);
        const head = feed.querySelector<HTMLElement>(block.head)!;
        expect(head, block.head).not.toBeNull();
        const box = feed.getBoundingClientRect();
        const top = head.getBoundingClientRect().top;
        expect(top, 'the head is on screen').toBeLessThan(box.bottom);
        await act(async () => head.click());
        await frames();
        // 8 px below the window's top: as much of what opened as fits is on screen under it.
        expect(Math.abs(head.getBoundingClientRect().top - box.top - 8), 'its head 8 px below the top').toBeLessThan(1.5);
        expect(top - head.getBoundingClientRect().top, 'it went up').toBeGreaterThan(80);
        // What opened goes on past the window: the feed let go of its bottom (80 px is the margin
        // that counts as at it).
        expect(below(feed)).toBeGreaterThan(80);
        // An answer that comes after does not pull it down.
        const scrolled = feed.scrollTop;
        const n = history(true).length + 1;
        await act(async () => subscriber!.onEvent(event(n, 'agent.message', { text: paragraphs(3, 'More'), final: true })));
        await frames();
        expect(feed.querySelector('.feed')!.textContent).toContain('More, paragraph 3');
        expect(feed.scrollTop).toBe(scrolled);
      });

      it(`${block.name} that opens a line or two at the bottom leaves the feed at its bottom`, async () => {
        const feed = await open(history(false), width);
        const head = feed.querySelector<HTMLElement>(block.head)!;
        const top = head.getBoundingClientRect().top;
        await act(async () => head.click());
        await frames();
        expect(below(feed)).toBeLessThan(2);
        expect(top - head.getBoundingClientRect().top).toBeLessThan(80);
      });

      it(`${block.name} that opens a line or two as an answer comes leaves the feed at the answer's end`, async () => {
        const feed = await open(history(false), width);
        const head = feed.querySelector<HTMLElement>(block.head)!;
        const n = history(false).length + 1;
        // The answer is laid out in the same frame as the opened block.
        await act(async () => {
          head.click();
          subscriber!.onEvent(event(n, 'agent.message', { text: paragraphs(2, 'Meanwhile'), final: true }));
        });
        await frames();
        expect(feed.querySelector('.feed')!.textContent).toContain('Meanwhile, paragraph 2');
        expect(below(feed)).toBeLessThan(2);
      });
    }

    it('a tall diagram shown again in place of its source at the bottom stops with its head at the top', async () => {
      const history = earlier();
      const chain = Array.from({ length: 30 }, (_, i) => `N${i}`).join(' --> ');
      history.push(event(history.length + 1, 'agent.message', { text: `\`\`\`mermaid\nflowchart TD\n  ${chain}\n\`\`\``, final: true }));
      const feed = await open(history, width);
      const head = feed.querySelector<HTMLElement>('.md-diagram-switch')!;
      // Above the window: the owner scrolls up to it.
      feed.scrollTop += head.getBoundingClientRect().top - feed.getBoundingClientRect().top - 200;
      await frames();
      await act(async () => head.click());
      await frames();
      expect(below(feed), 'the source is at the bottom').toBeLessThan(2);
      await act(async () => head.click());
      await frames();
      expect(feed.querySelector('.md-diagram'), 'the diagram').not.toBeNull();
      expect(Math.abs(head.getBoundingClientRect().top - feed.getBoundingClientRect().top - 8), 'its head 8 px below the top').toBeLessThan(1.5);
      expect(below(feed)).toBeGreaterThan(80);
    });
  });
