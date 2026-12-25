// The images of a run of calls as thumbnails on its line and on its calls' rows: whole ones are
// seen at any width, beside a head and tool names of any length, and they make no line taller.
// Measured in a real browser, Chromium and WebKit, with the real styles (`npm run test:browser`;
// happy-dom has no layout).

import { afterEach, beforeAll, describe, expect, it } from 'vitest';
import { page } from 'vitest/browser';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { parseEvent, type HqcEvent } from '../src/proto';
import { applyLook, applyTheme } from '../src/theme';
import { renderChat, setupChat } from './chat-harness';
import '../src/styles.css';

const event = (seq: number, type: string, payload: object) =>
  parseEvent({
    session_id: 's1',
    event_id: `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, '0')}`,
    seq,
    ts: new Date(Date.parse('2026-11-28T10:00:00Z') + seq * 1000).toISOString(),
    author: { kind: 'agent', id: 's1' },
    type,
    payload,
  });

let images = 0;
/** A run of calls, each a tool, its arguments and how many images its result has. */
function run(...calls: [tool: string, args: object, images: number][]): HqcEvent[] {
  return calls.flatMap(([tool, args, n], i) => [
    event(2 * i + 1, 'tool.call', { call_id: `toolu_${i}`, tool, args_preview: JSON.stringify(args) }),
    event(2 * i + 2, 'tool.result', {
      call_id: `toolu_${i}`,
      result_preview: n ? Array(n).fill('[image]').join('\n') : 'ok',
      error: false,
      duration_ms: 1234,
      artifact_ids: Array.from({ length: n }, () => `0199f3a2-7c10-7000-9000-${String(++images).padStart(12, '0')}`),
    }),
  ]);
}

let layout: HTMLElement | undefined;
let main: HTMLElement | undefined;

beforeAll(async () => {
  applyTheme(document.documentElement, 'teal', 'warm');
  await Promise.all(['400', '500', '600'].map((w) => document.fonts.load(`${w} 16px Inter`, 'Aя')));
  await document.fonts.load('12.5px "JetBrains Mono"', 'Aя→');
});

afterEach(() => {
  if (main) render(null, main);
  layout?.remove();
  layout = main = undefined;
  localStorage.clear();
});

const frames = () => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r, 50))));

/** The run of the chat of `history`, as App.tsx lays a session out. */
async function open(history: HqcEvent[], width: number, look: 'compact' | 'spacious'): Promise<HTMLElement> {
  await page.viewport(width, 800);
  applyLook(document.documentElement, look, {});
  const phone = width < 900;
  layout = document.createElement('div');
  layout.id = 'app';
  layout.innerHTML = phone
    ? '<div class="layout layout-phone route-session"><main class="main"></main></div>'
    : '<div class="layout route-session"><nav class="rail"></nav><aside class="sidebar"></aside><main class="main"></main></div>';
  document.body.appendChild(layout);
  main = layout.querySelector<HTMLElement>('main')!;
  const { app } = setupChat('idle', { history });
  app.sessions.set('s1', { ...app.sessions.get('s1')!, command_info: [] });
  await renderChat(app, main, { phone });
  await frames();
  return main.querySelector<HTMLElement>('.tool-group')!;
}

const rect = (el: Element) => el.getBoundingClientRect();
/** The thumbnails of a strip that are wholly inside it: what the reader sees of them. */
const whole = (strip: Element) => {
  const s = rect(strip);
  return [...strip.querySelectorAll('.image-thumb')]
    .map(rect)
    .filter((t) => t.left >= s.left && t.right <= s.right + 0.5 && t.top >= s.top - 0.5 && t.bottom <= s.bottom + 0.5);
};

it('the pointer over a thumbnail is over its button, not over the image', async () => {
  const group = await open(run(['Read', { file_path: '/tmp/a.png' }, 1]), 1280, 'compact');
  const button = group.querySelector('.image-thumb')!;
  // The test's hub has no image to load.
  button.appendChild(document.createElement('img'));
  const r = rect(button);
  expect(document.elementFromPoint((r.left + r.right) / 2, (r.top + r.bottom) / 2)).toBe(button);
});

for (const width of [1280, 390])
  for (const look of ['compact', 'spacious'] as const)
    describe(`${width} px, ${look}`, () => {
      it('the head keeps its text whole while there is room, and is no taller for the thumbnails', async () => {
        const plain = rect((await open(run(['Bash', { command: 'ls' }, 0], ['Read', { file_path: '/tmp/a.png' }, 0]), width, look)).querySelector('.tool-group-head')!).height;
        render(null, main!);
        layout!.remove();
        const group = await open(run(['Bash', { command: 'ls' }, 0], ['Read', { file_path: '/tmp/a.png' }, 1]), width, look);
        const kinds = group.querySelector<HTMLElement>('.tool-kinds')!;
        expect(kinds.textContent).toBe('(Bash, Read)');
        expect(kinds.scrollWidth).toBeLessThanOrEqual(kinds.clientWidth);
        expect(whole(group.querySelector(':scope > .image-thumbs')!)).toHaveLength(1);
        expect(rect(group).height).toBeCloseTo(plain, 1);
      });

      it('a head too long for the line leaves room for four', async () => {
        const group = await open(run(['mcp__plugin_chrome-devtools-mcp_chrome-devtools__take_screenshot', {}, 6], ['mcp__mobile-mcp__mobile_take_screenshot', {}, 6]), width, look);
        const strip = group.querySelector(':scope > .image-thumbs')!;
        expect(whole(strip).length).toBeGreaterThanOrEqual(4);
        expect(rect(strip).right).toBeLessThanOrEqual(rect(group).right + 0.5);
      });

      it("a call's row shows its image whole, clear of the call's time, beside a tool name of any length", async () => {
        const group = await open(
          run(
            ['Read', { file_path: '/tmp/a.png' }, 0],
            ['Read', { file_path: '/tmp/some/long/folder/of/the/project/with/pictures/board-top-side.png' }, 1],
            ['mcp__plugin_chrome-devtools-mcp_chrome-devtools__take_screenshot', {}, 1],
            ['mcp__mobile-mcp__mobile_take_screenshot', { device: '7F3A' }, 1],
          ),
          width,
          look,
        );
        await act(async () => group.querySelector<HTMLElement>('.tool-group-head')!.click());
        await frames();
        const rows = [...group.querySelectorAll('details.tool-row > summary')];
        const [plain, ...pictured] = rows;
        expect(pictured).toHaveLength(3);
        for (const row of pictured) {
          const name = row.querySelector('.tool-name')!.textContent!;
          const thumbs = whole(row.querySelector('.image-thumbs')!);
          expect(thumbs, name).toHaveLength(1);
          expect(thumbs[0].right, name).toBeLessThanOrEqual(rect(row.querySelector('.tool-time')!).left);
          // The arrow stands in the middle between what is before it and the image.
          const arrow = rect(row.querySelector('.tool-result')!);
          const line = row.querySelector('.tool-line')!;
          const before = line.textContent ? rect(line).right : rect(row.querySelector('.tool-name')!).right;
          expect(thumbs[0].left - arrow.right, name).toBeCloseTo(arrow.left - before, 1);
          expect(rect(row.querySelector('.mark')!).right, name).toBeLessThanOrEqual(rect(row).right + 0.5);
          expect(rect(row).height, name).toBeLessThanOrEqual(rect(plain).height + 0.1);
        }
      });
    });
