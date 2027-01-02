// @vitest-environment happy-dom
// A `mermaid` code block as its diagram: source while it loads and while it is written, the
// switch, errors, what the SVG holds, the theme, reactions after it, the viewer it opens in.
// happy-dom has no canvas: pele measures by its own table.

import { afterEach, describe, expect, it, vi } from 'vitest';
import { render, type ComponentChild } from 'preact';
import { useLayoutEffect, useRef } from 'preact/hooks';
import { act } from 'preact/test-utils';
import { ArtifactStore } from '../src/artifacts';
import { parseEvent } from '../src/proto';
import { applyTheme } from '../src/theme';
import { ArtifactViewer } from '../src/ui/attachments';
import { StreamingMessage } from '../src/ui/cards';
import { Markdown, markdownKey, type TextMark } from '../src/ui/Markdown';
import { OpenDiagram } from '../src/ui/Mermaid';
import { showQuote } from '../src/ui/quotejump';
import { KEY_LEFT_OUT, keysBefore } from '../src/ui/reactions';
import { selectedText } from '../src/ui/selection';
import { copyText } from '../src/clipboard';
import { saveLink } from '../src/download';
import { renderChat, setupChat } from './chat-harness';

vi.mock('../src/clipboard', () => ({ copyText: vi.fn(async () => {}) }));
vi.mock('../src/download', async (original) => ({ ...(await original<object>()), saveLink: vi.fn() }));

let root: HTMLElement | undefined;
afterEach(() => {
  if (root) act(() => render(null, root!));
  root = undefined;
  document.body.innerHTML = '';
  document.documentElement.removeAttribute('style');
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

function show(node: ComponentChild): HTMLElement {
  root ??= document.body.appendChild(document.createElement('div'));
  act(() => render(node, root!));
  return root;
}

const fence = (source: string) => '```mermaid\n' + source + '\n```';
const FLOW = 'flowchart LR\n  A[Start] --> B[End]';

const img = () => root!.querySelector<HTMLImageElement>('.md-diagram img');
// The first diagram of a type waits for its chunk to load.
const drawn = () => vi.waitFor(() => expect(img()).not.toBeNull(), { timeout: 10_000 });
const svgOf = (image: Element) => decodeURIComponent(image.getAttribute('src')!.replace('data:image/svg+xml,', ''));
const pre = () => root!.querySelector('pre')!;
const button = (label: string) => [...root!.querySelectorAll('button')].find((b) => b.textContent === label);

describe('a mermaid block', () => {
  // The first test of the file: nothing is loaded yet.
  it('is its source while the renderer loads, then the diagram, with the source hidden', async () => {
    show(<Markdown text={fence(FLOW)} />);
    expect(img()).toBeNull();
    expect(pre().hidden).toBe(false);
    await drawn();
    expect(pre().hidden).toBe(true);
    expect(pre().textContent).toBe(FLOW);
    expect(root!.querySelector('.md-code-lang')!.textContent).toBe('mermaid');
    expect(svgOf(img()!)).toContain('Start');
    // Readable with nothing behind it.
    expect(svgOf(img()!)).toContain('background:var(--pele-bg);');
    expect(Number(img()!.getAttribute('width'))).toBeGreaterThan(0);
    expect(Number(img()!.getAttribute('height'))).toBeGreaterThan(0);
    // Without a viewer the diagram is an image alone.
    expect(root!.querySelector('.md-diagram-open')).toBeNull();
  });

  it('of a type already loaded is there when the feed around it is measured', () => {
    let measured: boolean | undefined;
    function Feed() {
      const feed = useRef<HTMLDivElement>(null);
      useLayoutEffect(() => {
        measured = !!feed.current!.querySelector('.md-diagram img');
      }, []);
      return (
        <div ref={feed}>
          <Markdown text={fence('flowchart TD\n  X --> Y')} />
        </div>
      );
    }
    show(<Feed />);
    expect(measured).toBe(true);
  });

  it('switches between the diagram and the source, and copies the source', async () => {
    show(<Markdown text={fence(FLOW)} />);
    await drawn();
    act(() => button('Code')!.click());
    expect(img()).toBeNull();
    expect(pre().hidden).toBe(false);
    act(() => button('Diagram')!.click());
    expect(img()).not.toBeNull();
    expect(pre().hidden).toBe(true);
    await act(async () => root!.querySelector<HTMLButtonElement>('[aria-label="Copy"]')!.click());
    expect(copyText).toHaveBeenCalledWith(FLOW, document);
  });

  it('stays source while the message is written', async () => {
    show(<StreamingMessage text={fence(FLOW)} />);
    await new Promise((r) => setTimeout(r, 50));
    expect(img()).toBeNull();
    expect(pre().hidden).toBe(false);
    expect(button('Code')).toBeUndefined();
  });

  it('that cannot be drawn is its source with the error under it, as text', async () => {
    const bad = 'flowchart LR\n  A[<img src=x>] --> ';
    show(<Markdown text={fence(bad)} />);
    await vi.waitFor(() => expect(root!.querySelector('.md-diagram-error')).not.toBeNull());
    expect(root!.querySelector('.md-diagram-error')!.textContent).not.toBe('');
    expect(root!.querySelector('img')).toBeNull();
    expect(pre().hidden).toBe(false);
    expect(pre().textContent).toBe(bad);
    expect(button('Code')).toBeUndefined();
  });

  it('that names no diagram is its source with the error', async () => {
    show(<Markdown text={fence('not a diagram')} />);
    await vi.waitFor(() => expect(root!.querySelector('.md-diagram-error')).not.toBeNull());
    expect(img()).toBeNull();
  });

  it.each([
    ['holds many blank lines, in runs between directives', `flowchart LR\n  A --> B\n${('\n'.repeat(300) + '%%{a}%%\n').repeat(2)}  B --> C`, 'too long'],
    ['is over 50 000 characters', `flowchart LR\n  A --> B\n${'%% a note\n'.repeat(5001)}`, 'too long'],
    ['asks for a huge drawing in a line', 'packet-beta\n0-1000000000: "1"', 'longer than the limit'],
  ])('that %s is its source with the error', async (_, source, error) => {
    show(<Markdown text={fence(source)} />);
    await vi.waitFor(() => expect(root!.querySelector('.md-diagram-error')).not.toBeNull());
    expect(root!.querySelector('.md-diagram-error')!.textContent).toContain(error);
    expect(img()).toBeNull();
  });

  it('with a broken header is its source with the error', async () => {
    show(<Markdown text={fence('---\ntitle: [\n---\nflowchart LR\n  A --> B')} />);
    await vi.waitFor(() => expect(root!.querySelector('.md-diagram-error')).not.toBeNull());
    expect(img()).toBeNull();
  });

  it('whose renderer did not load is its source alone, and is drawn when shown again', async () => {
    const load = vi.fn().mockRejectedValueOnce(new Error('Failed to fetch dynamically imported module'));
    vi.doMock('pele/lazy', async (original) => {
      const real = await original<typeof import('pele/lazy')>();
      return { ...real, load: load.mockImplementation(real.load) };
    });
    vi.resetModules();
    try {
      const fresh = await import('../src/ui/Markdown');
      const text = fence('pie title Pets\n  "Dogs" : 3\n  "Cats" : 2');
      show(<fresh.Markdown text={text} />);
      await vi.waitFor(() => expect(load).toHaveBeenCalledTimes(1));
      await new Promise((r) => setTimeout(r, 20));
      expect(img()).toBeNull();
      expect(root!.querySelector('.md-diagram-error')).toBeNull();
      expect(pre().hidden).toBe(false);
      show(null);
      show(<fresh.Markdown text={text} />);
      await drawn();
    } finally {
      vi.doUnmock('pele/lazy');
      vi.resetModules();
    }
  });

  it('has no link and no image in its SVG', async () => {
    show(<Markdown text={fence('flowchart LR\n  A[Go] --> B@{ img: "https://example.com/a.png", label: "Pic" }\n  click A "https://example.com/"')} />);
    await drawn();
    const svg = svgOf(img()!);
    expect(svg).toContain('Pic');
    expect(svg).not.toMatch(/\bhref=/);
    expect(svg).not.toContain('<image');
  });

  it('is drawn again in the colors of another theme or project', async () => {
    applyTheme(document.documentElement, 'teal', 'warm');
    show(<Markdown text={fence(FLOW)} />);
    await drawn();
    expect(svgOf(img()!)).toContain('--pele-bg:#141210;');
    expect(svgOf(img()!)).toContain('--pele-accent:#3FB8A8;');
    applyTheme(document.documentElement, 'plum', 'warm_light');
    await vi.waitFor(() => expect(svgOf(img()!)).toContain('--pele-bg:#F0EBE3;'));
    expect(svgOf(img()!)).toContain('--pele-accent:#B57BD6;');
  });

  it('leaves the reactions after it in their places, drawn or not', async () => {
    const text = `${fence(FLOW)}\n\nafter the diagram`;
    const mark: TextMark = { at: markdownKey(text).lastIndexOf('diagram'), len: 7, key: 'diagram', emoji: '👍', title: '' };
    show(<Markdown text={text} marks={[mark]} />);
    const tinted = () => root!.querySelector('p .rx-tint')?.textContent;
    expect(tinted()).toBe('diagram');
    await drawn();
    expect(tinted()).toBe('diagram');
    // The count of the DOM is the count of the text.
    const md = root!.querySelector('.md')!;
    const p = md.querySelector('p')!;
    expect(keysBefore(md, p, 0)).toBe(markdownKey(fence(FLOW)).length);
  });

  it('that failed adds nothing to the count of the text', async () => {
    show(<Markdown text={`${fence('flowchart LR\n  A -->')}\n\nafter`} />);
    await vi.waitFor(() => expect(root!.querySelector('.md-diagram-error')).not.toBeNull());
    const md = root!.querySelector('.md')!;
    expect(md.querySelector('.md-diagram-error')!.matches(KEY_LEFT_OUT)).toBe(true);
    expect(keysBefore(md, md.querySelector('p')!, 0)).toBe(markdownKey('```\nflowchart LR\n  A -->\n```').length);
  });

  it('is not in the quote of a selection that runs across it', async () => {
    const node = show(
      <div class="feed">
        <article class="msg-agent">
          <Markdown text={`before\n\n${fence(FLOW)}\n\nbetween`} />
        </article>
        <article class="msg-agent">
          <Markdown text="next" />
        </article>
      </div>,
    );
    await drawn();
    const range = document.createRange();
    range.setStart(node, 0);
    range.setEnd(node, node.childNodes.length);
    const text = selectedText(node, range)!;
    expect(text).toContain('before');
    expect(text).toContain('between');
    expect(text).toContain('next');
    expect(text).not.toContain('flowchart');
  });

  it('opens its image in the viewer where there is one', async () => {
    const open = vi.fn();
    show(
      <OpenDiagram.Provider value={open}>
        <Markdown text={fence(FLOW)} />
      </OpenDiagram.Provider>,
    );
    await drawn();
    const press = root!.querySelector<HTMLButtonElement>('button[aria-label="Open the diagram"]')!;
    act(() => press.click());
    expect(open).toHaveBeenCalledWith(img()!.getAttribute('src'));
  });

  it('opens in the chat viewer, which saves it as diagram.svg', async () => {
    const message = parseEvent({
      session_id: 's1',
      event_id: '0199f3a2-7c10-7000-8000-000000000001',
      seq: 1,
      ts: '2026-11-28T10:00:00Z',
      author: { kind: 'agent', id: 's1' },
      type: 'agent.message',
      payload: { text: fence(FLOW), final: true },
    });
    const { app } = setupChat('idle', { history: [message] });
    root = document.body.appendChild(document.createElement('div'));
    await renderChat(app, root);
    await drawn();
    act(() => root!.querySelector<HTMLButtonElement>('button[aria-label="Open the diagram"]')!.click());
    const viewer = root!.querySelector<HTMLElement>('.viewer')!;
    expect(viewer.getAttribute('aria-label')).toBe('Diagram');
    const src = img()!.getAttribute('src');
    expect(viewer.querySelector('.viewer-body img')!.getAttribute('src')).toBe(src);
    expect(viewer.querySelector('.viewer-turn')).toBeNull();
    act(() => [...viewer.querySelectorAll('button')].find((b) => b.textContent === 'Download')!.click());
    expect(saveLink).toHaveBeenCalledWith(src, 'diagram.svg');
  });

  it('in a Markdown file the viewer shows is an image alone', async () => {
    const source = {
      artifact: async (id: string) => ({ id, kind: 'file', name: 'report.md', mime: 'text/markdown', size: 60, sha256: '', created_at: '' }),
      artifactLink: async () => ({ url: '/artifacts/a', expires_at: new Date(Date.now() + 600_000).toISOString() }),
    };
    const store = new ArtifactStore(source as never, (async () => new Response(fence(FLOW))) as never);
    show(
      <OpenDiagram.Provider value={vi.fn()}>
        <ArtifactViewer id="a" name="report.md" kind="markdown" store={store} onClose={vi.fn()} onDownload={vi.fn()} />
      </OpenDiagram.Provider>,
    );
    await drawn();
    expect(root!.querySelector('.md-diagram-open')).toBeNull();
  });

  it('holds a hidden source that a jump to a quote or a reaction does not mark', async () => {
    const marked: Record<string, Range[]> = {};
    vi.stubGlobal('CSS', { highlights: { set: (name: string, h: { ranges: Range[] }) => (marked[name] = h.ranges), delete: () => {} } });
    vi.stubGlobal('Highlight', class { constructor(...r: Range[]) { this.ranges = r; } ranges: Range[]; });
    const text = `${fence(FLOW)}\n\nthe End of it`;
    const feed = show(
      <div data-rx-text="1">
        <Markdown text={text} />
      </div>,
    );
    await drawn();
    // The word of the source that stands first, and the same one of the text after it.
    const key = markdownKey(text);
    const piece = (at: number) => ({ full: 'end', piece: { at, len: 3 } });
    expect(showQuote(feed, feed, piece(key.indexOf('end')), 1)).toBe(false);
    expect(showQuote(feed, feed, { full: 'flowchartlr' })).toBe(false);
    for (const keys of [{ full: 'end' }, piece(key.lastIndexOf('end'))]) {
      expect(showQuote(feed, feed, keys, 1)).toBe(true);
      expect(marked['quote-jump'][0].startContainer.parentElement!.tagName).toBe('P');
    }
  });
});
