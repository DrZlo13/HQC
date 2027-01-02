// A `mermaid` block's diagram in a real browser, Chromium and WebKit, with the real styles (`npm
// run test:browser`; happy-dom loads no image and has no layout): the image loads, its size, a
// selection across it, the viewer it opens in.

import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { page } from 'vitest/browser';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { parseEvent } from '../src/proto';
import { applyTheme } from '../src/theme';
import { selectedText } from '../src/ui/selection';
import { renderChat, setupChat } from './chat-harness';
import '../src/styles.css';

const fence = (source: string) => '```mermaid\n' + source + '\n```';
const WIDE = 'flowchart LR\n' + Array.from({ length: 8 }, (_, i) => `  N${i}[Step number ${i}] --> N${i + 1}[Step number ${i + 1}]`).join('\n');
const TALL = 'flowchart TD\n' + Array.from({ length: 12 }, (_, i) => `  N${i}[Step ${i}] --> N${i + 1}[Step ${i + 1}]`).join('\n');
const SMALL = 'flowchart LR\n  A[Start] --> B[End]';

let layout: HTMLElement | undefined;
let main: HTMLElement | undefined;

beforeAll(() => applyTheme(document.documentElement, 'teal', 'warm'));
afterEach(() => {
  if (main) act(() => render(null, main!));
  layout?.remove();
  layout = main = undefined;
  localStorage.clear();
});

/** The chat with one message of the agent, `text`, as App.tsx lays a session out. */
async function open(text: string, width: number): Promise<HTMLElement> {
  await page.viewport(width, 800);
  const message = parseEvent({
    session_id: 's1',
    event_id: '0199f3a2-7c10-7000-8000-000000000001',
    seq: 1,
    ts: '2026-11-28T10:00:00Z',
    author: { kind: 'agent', id: 's1' },
    type: 'agent.message',
    payload: { text, final: true },
  });
  const phone = width < 900;
  layout = document.createElement('div');
  layout.id = 'app';
  layout.innerHTML = phone
    ? '<div class="layout layout-phone route-session"><main class="main"></main></div>'
    : '<div class="layout route-session"><nav class="rail"></nav><aside class="sidebar"></aside><main class="main"></main></div>';
  document.body.appendChild(layout);
  main = layout.querySelector<HTMLElement>('main')!;
  const { app } = setupChat('idle', { history: [message] });
  await renderChat(app, main, { phone });
  return main;
}

const image = () => main!.querySelector<HTMLImageElement>('.md-diagram img');
/** The diagram's image, loaded. */
async function loaded(): Promise<HTMLImageElement> {
  // The first one waits for the renderer and the diagram's type to load.
  await vi.waitFor(() => expect(image()?.naturalWidth ?? 0).toBeGreaterThan(0), { timeout: 10_000 });
  return image()!;
}
const rect = (el: Element) => el.getBoundingClientRect();

describe.each([1280, 390])('a diagram in a window %i px wide', (width) => {
  it.each([
    ['small', SMALL],
    ['tall', TALL],
  ])('that is %s loads at its own size, centred in its block', async (_, source) => {
    await open(fence(source), width);
    const img = await loaded();
    const block = rect(img.closest('.md-code')!);
    const box = rect(img);
    expect(box.width).toBeCloseTo(Number(img.getAttribute('width')), 0);
    expect(box.height).toBeCloseTo(Number(img.getAttribute('height')), 0);
    expect(box.left - block.left).toBeCloseTo(block.right - box.right, -1);
  });
});

describe('a diagram', () => {
  it('much wider than its block is at 70% of its size and scrolls inside the block', async () => {
    await open(fence(WIDE), 1280);
    const img = await loaded();
    const own = Number(img.getAttribute('width'));
    const box = rect(img);
    expect(box.width).toBeCloseTo(own * 0.7, 0);
    expect(box.width / box.height).toBeCloseTo(img.naturalWidth / img.naturalHeight, 0);
    const scroller = img.closest('.md-diagram')!;
    expect(box.width).toBeGreaterThan(scroller.clientWidth);
    scroller.scrollLeft = scroller.scrollWidth;
    expect(rect(img).right).toBeLessThanOrEqual(rect(scroller).right);
    expect(main!.querySelector('.feed')!.scrollWidth).toBe(main!.querySelector('.feed')!.clientWidth);
  });

  it('a little wider than its block is shrunk to it', async () => {
    await open(fence(WIDE.split('\n').slice(0, 5).join('\n')), 1280);
    const img = await loaded();
    const scroller = img.closest('.md-diagram')!;
    expect(Number(img.getAttribute('width'))).toBeGreaterThan(scroller.clientWidth);
    expect(scroller.scrollWidth).toBe(scroller.clientWidth);
  });

  it('that is wide is laid out vertically on a phone', async () => {
    await open(fence(WIDE), 390);
    const img = await loaded();
    expect(img.naturalHeight).toBeGreaterThan(img.naturalWidth);
  });

  it('opens in the viewer at a press', async () => {
    await open(fence(SMALL), 1280);
    const img = await loaded();
    await page.getByRole('button', { name: 'Open the diagram' }).click();
    const shown = await vi.waitFor(() => {
      const el = main!.querySelector<HTMLImageElement>('.viewer-body img')!;
      expect(el.naturalWidth).toBeGreaterThan(0);
      return el;
    });
    expect(shown.getAttribute('src')).toBe(img.getAttribute('src'));
  });

  it('gives a selection across it the text around it', async () => {
    await open(`before the diagram\n\n${fence(SMALL)}\n\nafter it`, 1280);
    await loaded();
    const md = main!.querySelector('.msg-agent .md')!;
    const range = document.createRange();
    range.setStart(md, 0);
    range.setEnd(md, md.childNodes.length);
    getSelection()!.removeAllRanges();
    getSelection()!.addRange(range);
    const text = selectedText(main!)!;
    expect(text).toContain('before the diagram');
    expect(text).toContain('after it');
    expect(text).not.toContain('flowchart');
    expect(text).not.toContain('mermaid');
    getSelection()!.removeAllRanges();
  });
});
