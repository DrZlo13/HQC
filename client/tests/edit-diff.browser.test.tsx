// An edit's diff in an opened call: the numbers' column stands left of the text, also of a line
// that wraps, a selection of the diff holds no number, and on a phone "+N −M" keeps its width
// while the path gives way.
// Measured in a real browser, Chromium and WebKit, with the real styles (`npm run test:browser`;
// happy-dom has no layout).

import { afterEach, beforeAll, expect, it } from 'vitest';
import { page } from 'vitest/browser';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { parseEvent } from '../src/proto';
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

const long = `+    let message = "${'a long line that has to wrap '.repeat(6)}";`;
const path = '/tmp/some/long/folder/of/the/project/with/many/more/folders/inside/of/it/main.rs';
const history = [
  event(1, 'tool.call', { call_id: 't', tool: 'Edit', args_preview: JSON.stringify({ file_path: path, old_string: 'a', new_string: 'b' }) }),
  event(2, 'tool.result', {
    call_id: 't',
    result_preview: 'ok',
    error: false,
    patch: {
      added: 1234,
      removed: 567,
      hunks: [
        { old_start: 98, new_start: 98, lines: [' fn main() {', '-    run();', long, ' }'] },
        { old_start: 1200, new_start: 1200, lines: [' // end', '+// more'] },
      ],
    },
  }),
];

let layout: HTMLElement | undefined;
let main: HTMLElement | undefined;

beforeAll(async () => {
  applyTheme(document.documentElement, 'teal', 'warm');
  await Promise.all(['400', '500', '600'].map((w) => document.fonts.load(`${w} 16px Inter`, 'Aя')));
  await document.fonts.load('12.5px "JetBrains Mono"', 'Aя−⋯');
});

afterEach(() => {
  if (main) render(null, main);
  layout?.remove();
  layout = main = undefined;
  localStorage.clear();
});

const frames = () => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r, 50))));

/** The run of the chat on a 390 px screen, opened: a run of one call opens straight into it. */
async function open(events = history): Promise<HTMLElement> {
  await page.viewport(390, 800);
  applyLook(document.documentElement, 'compact', {});
  layout = document.createElement('div');
  layout.id = 'app';
  layout.innerHTML = '<div class="layout layout-phone route-session"><main class="main"></main></div>';
  document.body.appendChild(layout);
  main = layout.querySelector<HTMLElement>('main')!;
  const { app } = setupChat('idle', { history: events });
  app.sessions.set('s1', { ...app.sessions.get('s1')!, command_info: [] });
  await renderChat(app, main, { phone: true });
  await frames();
  const group = main.querySelector<HTMLElement>('.tool-group')!;
  await act(async () => group.querySelector<HTMLElement>('.tool-group-head')!.click());
  await frames();
  return group;
}

const rect = (el: Element) => el.getBoundingClientRect();

it("the numbers' column does not overlap the text, also of a wrapped line", async () => {
  const pre = (await open()).querySelector<HTMLElement>('.md-code-numbered pre')!;
  const lines = [...pre.querySelectorAll<HTMLElement>('.diff-line')];
  expect(lines.map((l) => l.dataset.n)).toEqual(['98', '99', '99', '100', '1200', '1201']);
  for (const line of lines) {
    const column = getComputedStyle(line, '::before');
    expect(column.content).not.toBe('none');
    const edge = rect(line).left + parseFloat(column.width);
    const text = document.createRange();
    text.selectNodeContents(line);
    for (const r of text.getClientRects()) expect(r.left).toBeGreaterThan(edge);
  }
  // The long line wraps, and every line starts under the one before: no empty rows between.
  const height = rect(lines[0]).height;
  expect(rect(lines[2]).height).toBeGreaterThan(2 * height);
  for (const i of [1, 2, 3, 5]) expect(rect(lines[i]).top - rect(lines[i - 1]).bottom).toBeLessThan(height / 2);
  const gap = rect(pre.querySelector('.diff-gap')!);
  expect(gap.top).toBeGreaterThanOrEqual(rect(lines[3]).bottom - 1);
  expect(gap.bottom).toBeLessThanOrEqual(rect(lines[4]).top + 1);
  expect(rect(lines[4]).top - rect(lines[3]).bottom).toBeLessThan(2 * height);
});

it('a selection of the diff has no numbers', async () => {
  const pre = (await open()).querySelector<HTMLElement>('.md-code-numbered pre')!;
  const selection = getSelection()!;
  selection.selectAllChildren(pre);
  expect(selection.toString().trimEnd()).toBe([' fn main() {', '-    run();', long, ' }', ' // end', '+// more'].join('\n'));
  selection.removeAllRanges();
});

it('the counts keep their width and the path gives way, on a call\'s line and on its run\'s head', async () => {
  const check = (row: Element, file: string) => {
    const counts = row.querySelector<HTMLElement>('.tool-counts')!;
    expect(counts.textContent).toBe('+1234 −567');
    expect(counts.scrollWidth).toBeLessThanOrEqual(Math.ceil(rect(counts).width));
    expect(rect(counts).right).toBeLessThanOrEqual(rect(row).right + 0.5);
    const line = row.querySelector<HTMLElement>(file)!;
    expect(line.scrollWidth).toBeGreaterThan(line.clientWidth);
    expect(rect(line).right).toBeLessThanOrEqual(rect(counts).left);
  };
  check((await open()).querySelector('.tool-group-head')!, '.tool-peek');
  render(null, main!);
  layout!.remove();
  // A second call: the run no longer opens straight into the edit, whose line shows.
  const group = await open([
    ...history,
    event(3, 'tool.call', { call_id: 'b', tool: 'Bash', args_preview: '{"command":"ls"}' }),
    event(4, 'tool.result', { call_id: 'b', result_preview: 'ok', error: false }),
  ]);
  check(group.querySelector('.tool-row > summary')!, '.tool-line');
});
