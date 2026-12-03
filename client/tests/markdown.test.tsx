// @vitest-environment happy-dom
// Markdown of message texts (T11): parser, rendering of every supported element, HTML and
// unsafe links shown as text, copying the source, the delta stream.

import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { parseEvent, type HqcEvent } from '../src/proto';
import { Timeline } from '../src/timeline';
import { ChatItems, StreamingMessage, type ChatActions } from '../src/ui/cards';
import { Markdown, PathHome, decodeEntities, markdownLine, markdownText, parseMarkdown, safeHref } from '../src/ui/Markdown';
import { fileUrlPath, homeOf, localPath, vscodeFileHref, vscodeHref } from '../src/ui/vscode';
import { copyText } from '../src/clipboard';

const WIRE = join(import.meta.dirname, '../../crates/hqc-proto/examples/wire');
const ev = (name: string, patch: (e: any) => void = () => {}): HqcEvent => {
  const e = JSON.parse(readFileSync(join(WIRE, `${name}.json`), 'utf8'));
  patch(e);
  return parseEvent(e);
};

let root: HTMLElement | undefined;
afterEach(() => {
  if (root) render(null, root);
  root = undefined;
  document.body.innerHTML = '';
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function md(text: string): HTMLElement {
  root = document.createElement('div');
  document.body.appendChild(root);
  act(() => render(<Markdown text={text} />, root!));
  return root.querySelector('.md')!;
}

function chat(events: HqcEvent[]): HTMLElement {
  const t = new Timeline();
  events.forEach((e, i) => t.apply({ ...e, seq: i + 1 } as HqcEvent));
  const actions: ChatActions = {
    timeline: t,
    thinking: 'separate',
    approve: async () => {},
    answer: async () => {},
    resend: () => {},
    discard: () => {},
    openArtifact: () => {},
  };
  root = document.createElement('div');
  document.body.appendChild(root);
  act(() => render(<ChatItems items={t.items()} actions={actions} />, root!));
  return root;
}

const tags = (el: Element) => [...el.querySelectorAll('*')].map((e) => e.tagName.toLowerCase());

describe('parser', () => {
  it('gives GFM tokens with single newlines as breaks', () => {
    const types = parseMarkdown('# T\n\na\nb\n\n| x |\n|---|\n| 1 |\n\n- [ ] t').map((t) => t.type);
    expect(types.filter((t) => t !== 'space')).toEqual(['heading', 'paragraph', 'table', 'list']);
    const p = parseMarkdown('a\nb')[0] as { tokens: { type: string }[] };
    expect(p.tokens.map((t) => t.type)).toEqual(['text', 'br', 'text']);
  });

  it('puts a text on one line without its marks, for a peek', () => {
    const cases: [string, string][] = [
      ['### Summary\n**Asked:** fix `redraw()`.\n\n- one\n- two', 'Summary Asked: fix redraw(). one two'],
      ['- [x] done\n- [ ] todo', 'done todo'],
      ['| a | b |\n|---|---|\n| 1 | **2** |', 'a b 1 2'],
      ['> quoted\n> more\n\nafter', 'quoted more after'],
      ['intro:\n```js\nconst x = 1;\nfoo();\n```\nend', 'intro: const x = 1; foo(); end'],
      ['[text](https://x.y) and <https://auto.link>', 'text and https://auto.link'],
      ['\\*not bold\\* \\<tag\\> \\&', '*not bold* <tag> &'],
      ['a &amp; b &lt;c&gt;', 'a & b <c>'],
      ['a <b>bold</b> c', 'a <b>bold</b> c'],
      ['$x^2$ and \\(y\\)', '$x^2$ and \\(y\\)'],
      ['**bold**text', 'boldtext'],
      ['', ''],
    ];
    for (const [src, line] of cases) expect(markdownLine(src), src).toBe(line);
  });

  it('gives a text without its marks, its blocks a blank line apart and its lines kept', () => {
    expect(markdownText('# Done\nThe **tests** pass. See [the log](https://x.y/log).\n\n- one\n- two')).toBe(
      'Done\n\nThe tests pass. See the log.\n\none\ntwo',
    );
    expect(markdownText('a\nb\n\n| x | y |\n|---|---|\n| 1 | 2 |')).toBe('a\nb\n\nx y\n1 2');
    expect(markdownText('**bold**')).toBe('bold');
    expect(markdownText('')).toBe('');
  });

  it('accepts only absolute http, https and mailto URLs', () => {
    expect(safeHref('https://example.com/a?b=1')).toBe('https://example.com/a?b=1');
    expect(safeHref('http://example.com')).toBe('http://example.com/');
    expect(safeHref('mailto:a@example.com')).toBe('mailto:a@example.com');
    for (const bad of ['javascript:alert(1)', 'JaVaScRiPt:alert(1)', ' javascript:alert(1)', 'java\tscript:x',
      'data:text/html,<b>', 'vbscript:x', 'file:///etc/passwd', '/relative', '#top', '//example.com']) {
      expect(safeHref(bad), bad).toBeNull();
    }
  });

  it('decodes character references', () => {
    expect(decodeEntities('a &amp; b &lt;c&gt; &#65;&#x42; &bogus; &#0;')).toBe('a & b <c> AB &bogus; �');
  });
});

describe('elements', () => {
  it('headings', () => {
    const el = md('# One\n## Two\n### Three\n#### Four\n##### Five\n###### Six');
    expect(tags(el)).toEqual(['h1', 'h2', 'h3', 'h4', 'h5', 'h6']);
    expect(el.querySelector('h2')!.textContent).toBe('Two');
  });

  it('paragraphs, and line breaks inside a paragraph as <br>', () => {
    const el = md('first line\nsecond line\n\nnext paragraph');
    const ps = el.querySelectorAll('p');
    expect(ps.length).toBe(2);
    expect(ps[0].querySelectorAll('br').length).toBe(1);
    expect(ps[0].textContent).toBe('first linesecond line');
    expect(ps[1].textContent).toBe('next paragraph');
  });

  it('lists: unordered, ordered with start, nested', () => {
    const el = md('- a\n- b\n  - b1\n  - b2\n    1. deep\n\n3. three\n4. four');
    const ul = el.querySelector(':scope > ul')!;
    expect(ul.children.length).toBe(2);
    expect(ul.querySelector('li > ul')!.children.length).toBe(2);
    expect(ul.querySelector('li > ul li > ol')!.textContent).toBe('deep');
    const ol = el.querySelector(':scope > ol')!;
    expect(ol.getAttribute('start')).toBe('3');
    expect([...ol.children].map((li) => li.textContent)).toEqual(['three', 'four']);
  });

  it('task lists with checkboxes, also nested', () => {
    const el = md('- [x] done\n- [ ] todo\n  - [x] sub');
    const boxes = [...el.querySelectorAll<HTMLInputElement>('input[type=checkbox]')];
    expect(boxes.map((b) => b.checked)).toEqual([true, false, true]);
    expect(boxes.every((b) => b.disabled)).toBe(true);
    expect(el.querySelectorAll('li.md-task').length).toBe(3);
    expect(el.querySelector('li')!.textContent).toBe('done');
  });

  it('bold, italic, strikethrough and inline code', () => {
    const el = md('**bold** and *it* and _it2_ and ***both*** ~~gone~~ `a <b> & c`');
    expect(el.querySelector('strong')!.textContent).toBe('bold');
    expect([...el.querySelectorAll('em')].map((e) => e.textContent)).toContain('it2');
    expect(el.querySelector('del')!.textContent).toBe('gone');
    const code = el.querySelector('code')!;
    expect(code.textContent).toBe('a <b> & c');
    expect(code.children.length).toBe(0);
  });

  it('code blocks with the language and their own copy button', () => {
    const el = md('```rust title="x"\nfn main() {\n    println!("<hi>");\n}\n```\n\n```\nplain\n```');
    const blocks = el.querySelectorAll('.md-code');
    expect(blocks.length).toBe(2);
    expect(blocks[0].querySelector('.md-code-lang')!.textContent).toBe('rust');
    expect(blocks[0].querySelector('pre code')!.textContent).toBe('fn main() {\n    println!("<hi>");\n}');
    expect(blocks[0].querySelector('button.btn-copy')).not.toBeNull();
    expect(blocks[1].querySelector('.md-code-lang')!.textContent).toBe('');
  });

  it('links: http, https and mailto open in a new tab without opener', () => {
    const el = md('[site](https://example.com "T") <http://example.org> mail [me](mailto:a@example.com) www.example.net');
    const links = [...el.querySelectorAll('a')];
    expect(links.map((a) => a.getAttribute('href'))).toEqual([
      'https://example.com/',
      'http://example.org/',
      'mailto:a@example.com',
      'http://www.example.net/',
    ]);
    for (const a of links) {
      expect(a.getAttribute('target')).toBe('_blank');
      expect(a.getAttribute('rel')).toBe('noopener noreferrer');
    }
    expect(links[0].getAttribute('title')).toBe('T');
    expect(links[0].textContent).toBe('site');
  });

  it('javascript:, data: and relative links render as text', () => {
    const el = md('[click](javascript:alert(1)) [d](data:text/html,x) [r](/api/me) [JS](JAVASCRIPT:alert(2)) [v](vbscript:x)');
    expect(el.querySelector('a')).toBeNull();
    expect(el.querySelector('[href]')).toBeNull();
    // SPEC 0.281: a link of another scheme is its text, without the brackets or the URL.
    expect(el.textContent).toBe('click d [r](/api/me) JS v');
  });

  it('blockquotes, also nested and with markdown inside', () => {
    const el = md('> quoted **text**\n>\n> > inner');
    const q = el.querySelector(':scope > blockquote')!;
    expect(q.querySelector('strong')!.textContent).toBe('text');
    expect(q.querySelector('blockquote')!.textContent).toBe('inner');
  });

  it('tables with alignment', () => {
    const el = md('| name | n | c |\n|:-----|--:|:-:|\n| a | 1 | x |\n| `b` | 22 | y |');
    const table = el.querySelector('.md-table > table')!;
    expect([...table.querySelectorAll('th')].map((th) => th.textContent)).toEqual(['name', 'n', 'c']);
    expect(table.querySelectorAll('tbody tr').length).toBe(2);
    expect(table.querySelector('tbody tr:nth-child(2) td code')!.textContent).toBe('b');
    expect([...table.querySelectorAll('th')].map((th) => th.className)).toEqual([
      'align-left',
      'align-right',
      'align-center',
    ]);
  });

  it('horizontal rules', () => {
    const el = md('above\n\n---\n\nbelow\n\n***');
    expect(el.querySelectorAll('hr').length).toBe(2);
  });

  it('images are not loaded: alt text and a link', () => {
    const el = md('![a diagram](https://example.com/d.png) ![](javascript:alert(1))');
    expect(el.querySelector('img')).toBeNull();
    const imgs = el.querySelectorAll('.md-image');
    expect(imgs[0].querySelector('.md-image-alt')!.textContent).toBe('a diagram');
    expect(imgs[0].querySelector('a')!.getAttribute('href')).toBe('https://example.com/d.png');
    expect(imgs[1].querySelector('a')).toBeNull();
    expect(imgs[1].textContent).toContain('javascript:alert(1)');
  });

  it('backslash escapes and character references', () => {
    const el = md('\\*not em\\* &amp; &lt;b&gt;');
    expect(el.querySelector('em')).toBeNull();
    expect(el.textContent).toBe('*not em* & <b>');
  });
});

describe('a tail (the buttons at the end of a message)', () => {
  const T = <b class="tail">T</b>;
  function withTail(text: string): HTMLElement {
    root = document.createElement('div');
    document.body.appendChild(root);
    act(() => render(<Markdown text={text} tail={T} />, root!));
    return root.querySelector('.md')!;
  }
  /** Where the tail stands: the tag of its parent. */
  const parent = (el: HTMLElement) => {
    expect(el.querySelectorAll('.tail')).toHaveLength(1);
    return el.querySelector('.tail')!.parentElement!;
  };

  it('ends the last paragraph or heading', () => {
    const p = parent(withTail('first\n\nlast line'));
    expect(p.tagName).toBe('P');
    expect(p.textContent).toBe('last lineT');
    expect(p.lastElementChild!.className).toBe('tail');
    expect(parent(withTail('para\n\n## Head')).tagName).toBe('H2');
  });

  it("ends the last item of a list, a nested list's last item, a tight item's text and a loose item's paragraph", () => {
    const tight = parent(withTail('- one\n- two'));
    expect(tight.tagName).toBe('SPAN');
    expect(tight.closest('li')!.textContent).toBe('twoT');
    expect(parent(withTail('1. one\n2. two\n   - inner\n   - last')).closest('li')!.textContent).toBe('lastT');
    const loose = parent(withTail('- one\n\n- two\n\n  more'));
    expect(loose.tagName).toBe('P');
    expect(loose.textContent).toBe('moreT');
  });

  it('stands on a line of its own after a block that holds no line of text', () => {
    for (const src of ['text\n\n```sh\nls\n```', 'text\n\n| a | b |\n|---|---|\n| 1 | 2 |', 'text\n\n---', 'text\n\n> quote', 'text\n\n$$x^2$$']) {
      const el = withTail(src);
      const line = parent(el);
      expect(line.className, src).toBe('msg-tail-line');
      expect(line, src).toBe(el.lastElementChild);
      expect(el.querySelector('p')!.textContent, src).toBe('text');
    }
    // A list that ends in a code block: in the item, after it.
    const item = parent(withTail('- step\n\n  ```sh\n  ls\n  ```'));
    expect(item.className).toBe('msg-tail-line');
    expect(item.parentElement!.tagName).toBe('LI');
  });

  it('is after the last block that shows something, not after a link definition, and alone in an empty text', () => {
    expect(parent(withTail('last\n\n[a]: https://example.com')).tagName).toBe('P');
    expect(parent(withTail('')).className).toBe('msg-tail-line');
  });
});

describe('HTML is text', () => {
  it('inline HTML creates no elements', () => {
    const el = md('before <img src=x onerror=alert(1)> and <script>alert(1)</script> after <b>bold</b>');
    expect(el.querySelector('img, script, b')).toBeNull();
    expect(tags(el)).toEqual(['p']);
    expect(el.textContent).toBe('before <img src=x onerror=alert(1)> and <script>alert(1)</script> after <b>bold</b>');
  });

  it('block HTML creates no elements', () => {
    const src = '<script>alert(1)</script>\n\n<img src=x onerror=alert(1)>\n\n<div onclick="x()">\n*hi*\n</div>';
    const el = md(src);
    expect(el.querySelector('img, script, div[onclick]')).toBeNull();
    expect(el.textContent).toContain('<script>alert(1)</script>');
    expect(el.textContent).toContain('<img src=x onerror=alert(1)>');
    expect(el.textContent).toContain('<div onclick="x()">');
    for (const e of el.querySelectorAll('*')) {
      expect([...e.attributes].map((a) => a.name).filter((n) => n.startsWith('on'))).toEqual([]);
    }
  });

  it('a line of tags does not turn the Markdown under it into text', () => {
    // The head of a compaction summary: the tags run into the summary with no blank line.
    const el = md(
      '<system-reminder>\n<tools-used-before-summary>Agent, Bash</tools-used-before-summary>\n</system-reminder>\n' +
        'Summary:\n1. Primary Request and Intent:\n   - **Overall project:** the `model.py` bench',
    );
    expect(el.textContent).toContain('<system-reminder>');
    expect(el.textContent).toContain('<tools-used-before-summary>Agent, Bash</tools-used-before-summary>');
    expect(el.querySelector('system-reminder, tools-used-before-summary')).toBeNull();
    expect(el.querySelector('ol > li')!.firstChild!.textContent).toBe('Primary Request and Intent:');
    expect(el.querySelector('ol ul li strong')!.textContent).toBe('Overall project:');
    expect(el.querySelector('ol ul li code')!.textContent).toBe('model.py');
  });

  it('HTML inside link text, table cells and code stays text', () => {
    const el = md('[<img src=x onerror=alert(1)>](https://e.com)\n\n| <script>x</script> |\n|---|\n| <b>c</b> |');
    expect(el.querySelector('img, script, b')).toBeNull();
    expect(el.querySelector('a')!.textContent).toBe('<img src=x onerror=alert(1)>');
  });
});

describe('messages', () => {
  const SRC = '## Plan\n\n- **one**\n- `two`\n\n```sh\nls -la\n```';

  it("agent, peer and system texts are markdown, the user's own text is as typed", () => {
    const root = chat([
      ev('event.user.message', (e) => (e.payload.text = 'please **run**')),
      ev('event.agent.message', (e) => ((e.payload.text = SRC), (e.payload.final = false))),
      ev('event.agent.message', (e) => (e.payload.text = SRC)),
      ev('event.peer.message', (e) => (e.payload.text = '_from_ a peer')),
      // `session_created` is the divider "Session started …"; other codes show their text.
      ev('event.system', (e) => (e.payload = { text: 'worker `home-mac` is **offline**', code: 'agent_exited' })),
    ]);
    expect(root.querySelector('.msg-user .msg-text')!.textContent).toBe('please **run**');
    expect(root.querySelector('.msg-user strong')).toBeNull();
    expect(root.querySelector('.msg-interim h2')!.textContent).toBe('Plan');
    expect(root.querySelector('.msg-final .md-code code')!.textContent).toBe('ls -la');
    expect(root.querySelector('.relay em')!.textContent).toBe('from');
    expect(root.querySelector('.line-system code')!.textContent).toBe('home-mac');
  });

  it("a peer message shows the sender's address (T32), else the end of its id", () => {
    const root = chat([
      ev('event.peer.message', (e) => (e.payload.text = 'a question')),
      ev('event.peer.message', (e) => {
        e.seq = 43;
        e.event_id = '0199f3a2-7c10-7000-8000-00000000010f';
        delete e.payload.from;
        e.payload.mode = 'send';
        e.payload.text = 'a note';
      }),
    ]);
    const titles = [...root.querySelectorAll('.relay-head')].map((h) =>
      [h.querySelector('.relay-label')!.textContent, h.querySelector('.relay-peer')!.textContent].join(' '),
    );
    expect(titles).toEqual(['Question from hqc/build-bot', 'Message from session 00000002']);
  });

  it('every message has a copy button that copies the source text', async () => {
    const writeText = vi.fn(async (_: string) => {});
    vi.stubGlobal('isSecureContext', true);
    Object.defineProperty(window.navigator, 'clipboard', { value: { writeText }, configurable: true });
    const root = chat([
      ev('event.user.message', (e) => (e.payload.text = 'user *md*')),
      ev('event.agent.message', (e) => (e.payload.text = SRC)),
      ev('event.peer.message', (e) => (e.payload.text = 'peer **md**')),
    ]);
    // Each message's own, at the bottom right of it.
    const copy = (sel: string) => root.querySelector<HTMLButtonElement>(`${sel} .btn-copy`)!;
    for (const [sel, text] of [
      ['.msg-user .msg-buttons', 'user *md*'],
      ['.msg-agent .msg-buttons', SRC],
      ['.relay .msg-buttons', 'peer **md**'],
    ]) {
      await act(async () => copy(sel).click());
      expect(writeText).toHaveBeenLastCalledWith(text);
    }
    // The result is the button's icon and label.
    await act(() => new Promise((r) => setTimeout(r, 0)));
    expect(copy('.msg-agent .msg-buttons').getAttribute('aria-label')).toBe('Copied');
    expect(copy('.relay .msg-buttons').getAttribute('aria-label')).toBe('Copied');
    // The code block's button copies only the block.
    await act(async () => root.querySelector<HTMLButtonElement>('.msg-agent .md-code .btn-copy')!.click());
    expect(writeText).toHaveBeenLastCalledWith('ls -la');
  });

  it('copy falls back to a hidden textarea without the Clipboard API', async () => {
    Object.defineProperty(window.navigator, 'clipboard', { value: undefined, configurable: true });
    let copied: string | null = null;
    const exec = vi.fn((cmd: string) => {
      const area = document.activeElement as HTMLTextAreaElement | null;
      copied = cmd === 'copy' ? (document.querySelector<HTMLTextAreaElement>('textarea.copy-buffer') ?? area)!.value : null;
      return true;
    });
    Object.defineProperty(document, 'execCommand', { value: exec, configurable: true });
    await copyText('# raw *source*', document);
    expect(exec).toHaveBeenCalledWith('copy');
    expect(copied).toBe('# raw *source*');
    expect(document.querySelector('textarea')).toBeNull();
  });

  it('copy also falls back when the Clipboard API refuses', async () => {
    Object.defineProperty(window.navigator, 'clipboard', {
      value: { writeText: async () => Promise.reject(new Error('NotAllowedError')) },
      configurable: true,
    });
    const exec = vi.fn(() => true);
    Object.defineProperty(document, 'execCommand', { value: exec, configurable: true });
    await copyText('x', document);
    expect(exec).toHaveBeenCalledWith('copy');
  });

  it('copy reports a failure when nothing works', async () => {
    Object.defineProperty(window.navigator, 'clipboard', { value: undefined, configurable: true });
    Object.defineProperty(document, 'execCommand', { value: () => false, configurable: true });
    await expect(copyText('x', document)).rejects.toThrow();
  });

  it('renders a long message from examples/wire', () => {
    const section = (i: number) =>
      `## Section ${i}\n\nText with **bold**, *em*, \`code\` and a [link](https://example.com/${i}).\n` +
      `Second line.\n\n- item\n  - nested [ ]\n- [x] task\n\n| a | b |\n|---|---|\n| ${i} | <b>${i}</b> |\n\n` +
      '```ts\nconst x = 1;\n```\n\n> quote\n\n---\n\n';
    const text = Array.from({ length: 500 }, (_, i) => section(i)).join('');
    expect(text.length).toBeGreaterThan(100_000);
    const root = chat([ev('event.agent.message'), ev('event.agent.message', (e) => (e.payload.text = text))]);
    const bubbles = root.querySelectorAll('.msg-agent');
    expect(bubbles[0].querySelector('.md')!.textContent).toBe('All tests pass.');
    const long = bubbles[1];
    expect(long.querySelectorAll('h2').length).toBe(500);
    expect(long.querySelectorAll('table').length).toBe(500);
    expect(long.querySelectorAll('.md-code').length).toBe(500);
    expect(long.querySelector('b')).toBeNull();
  });
});

describe('delta stream', () => {
  function stream(chunks: string[]) {
    const t = new Timeline();
    root = document.createElement('div');
    document.body.appendChild(root);
    const draw = () => act(() => render(t.streaming ? <StreamingMessage text={t.streaming} /> : null, root!));
    for (const c of chunks) {
      t.apply(ev('event.agent.delta', (e) => (e.payload.text = c)));
      draw();
    }
    return { t, root: root!, draw };
  }

  it('re-renders markdown as deltas arrive', () => {
    const { root } = stream(['# Ti', 'tle\n\n- one', '\n- two\n\n| a |\n|---|\n| 1 |']);
    expect(root.querySelector('h1')!.textContent).toBe('Title');
    expect(root.querySelectorAll('li').length).toBe(2);
    expect(root.querySelector('td')!.textContent).toBe('1');
  });

  it('an unclosed code block or emphasis at the end does not break', () => {
    const { root } = stream(['Text **bold', ' still\n\n```py\nprint(1)\n', 'x = [', '']);
    const md = root.querySelector('.msg-streaming .md')!;
    expect(md.querySelector('.md-code code')!.textContent).toBe('print(1)\nx = [');
    expect(md.querySelector('.md-code-lang')!.textContent).toBe('py');
    expect(md.querySelector('p')!.textContent).toBe('Text **bold still');
  });

  it('survives every prefix of a document', () => {
    const doc =
      '# H\n\n**b** _e_ `c` [l](https://e.com) ![i](https://e.com/i.png)\n\n> q\n\n1. a\n   - [x] b\n\n' +
      '| a | b |\n|:-|-:|\n| 1 | 2 |\n\n```js\nlet a = "<script>";\n```\n\n<div>html</div>\n\n---\n';
    for (let i = 1; i <= doc.length; i++) {
      expect(() => parseMarkdown(doc.slice(0, i))).not.toThrow();
    }
    const { root } = stream([...doc]);
    expect(root.querySelector('script, div:not([class])')).toBeNull();
    expect(root.querySelector('.md-code code')!.textContent).toBe('let a = "<script>";');
  });
});

describe('formulas', () => {
  // happy-dom has no `compatMode`, and Temml refuses to render in quirks mode; its MathML
  // elements have no `style`, which Temml sets on a display formula.
  Object.defineProperty(document, 'compatMode', { value: 'CSS1Compat', configurable: true });
  if (!('style' in document.createElementNS('http://www.w3.org/1998/Math/MathML', 'math'))) {
    Object.defineProperty(Element.prototype, 'style', {
      get(this: Element & { _style?: object }) {
        return (this._style ??= {});
      },
      configurable: true,
    });
  }
  const math = (text: string) =>
    parseMarkdown(text)
      .flatMap((t: any) => [t, ...(t.tokens ?? [])])
      .filter((t: any) => t.type === 'math');

  it('finds display and inline TeX and keeps its backslashes', () => {
    const tokens = parseMarkdown('Hence:\n\n$$V = 0.8 \\cdot \\frac{R}{8.2\\,k}$$\n\nand $a_1 + b$ or \\(x^2\\).');
    expect(tokens.map((t) => t.type)).toEqual(['paragraph', 'space', 'math', 'paragraph']);
    expect(tokens[2]).toMatchObject({ tex: 'V = 0.8 \\cdot \\frac{R}{8.2\\,k}', display: true });
    expect(math('and $a_1 + b$ or \\(x^2\\).').map((t: any) => [t.tex, t.display])).toEqual([
      ['a_1 + b', false],
      ['x^2', false],
    ]);
    expect(math('\\[x\\]')[0]).toMatchObject({ tex: 'x', display: true });
  });

  it('leaves dollars that are not formulas as text', () => {
    for (const s of ['costs $5 and $10', '$5-$10', 'echo $PATH/$HOME', '$ x $', 'a \\$x$ b', '`$x$`', '$a\nb$']) {
      expect(math(s), s).toEqual([]);
    }
  });

  it('renders MathML once Temml is loaded, the source until then', async () => {
    const el = md('Hence:\n\n$$\\frac{R}{8.2\\,k}$$\n\nand $x^2$.');
    expect(el.querySelector('.md-math-display .md-math-src')!.textContent).toBe('$$\\frac{R}{8.2\\,k}$$');
    await vi.waitFor(() => expect(el.querySelectorAll('math').length).toBe(2));
    expect(el.querySelector('.md-math-display math')!.getAttribute('display')).toBe('block');
    expect(el.querySelector('.md-math-display mfrac')).not.toBeNull();
    expect(el.querySelector('p .md-math msup')).not.toBeNull();
    expect(el.querySelector('.md-math-src')).toBeNull();
  });

  it('shows the source of a formula Temml rejects, and no link from \\href', async () => {
    const el = md('$\\frac{a$ and $\\href{https://e.com}{x}$');
    await import('temml');
    await new Promise((r) => setTimeout(r, 0));
    expect([...el.querySelectorAll('.md-math-src')].map((e) => e.textContent)).toEqual([
      '$\\frac{a$',
      '$\\href{https://e.com}{x}$',
    ]);
    expect(el.querySelector('math, a')).toBeNull();
  });
});

// SPEC 0.281: files the agent names, as `file://` links or as absolute paths in inline code: a
// click copies the path, ⌘/Ctrl-click opens it in VS Code.
describe('paths of the worker', () => {
  function mountIn(text: string, home?: string): HTMLElement {
    root = document.createElement('div');
    document.body.appendChild(root);
    act(() =>
      render(
        <PathHome.Provider value={home}>
          <Markdown text={text} />
        </PathHome.Provider>,
        root!,
      ),
    );
    return root.querySelector('.md')!;
  }

  function clipboard() {
    const writeText = vi.fn(async (_: string) => {});
    vi.stubGlobal('isSecureContext', true);
    Object.defineProperty(window.navigator, 'clipboard', { value: { writeText }, configurable: true });
    return writeText;
  }

  it('reads file URLs and makes VS Code links', () => {
    expect(fileUrlPath('file:///Users/me/a%20b/x.rs')).toBe('/Users/me/a b/x.rs');
    expect(fileUrlPath('file://localhost/etc/hosts')).toBe('/etc/hosts');
    expect(fileUrlPath('file:///a/b.rs#L42')).toBe('/a/b.rs:42');
    for (const bad of ['file://host/a', 'https://x.y/a', 'javascript:x', '/a/b']) expect(fileUrlPath(bad), bad).toBeNull();
    expect(vscodeFileHref('/a/b c.rs')).toBe('vscode://file/a/b%20c.rs');
    expect(vscodeFileHref('/a/b.rs:42')).toBe('vscode://file/a/b.rs:42');
    expect(vscodeFileHref('/a/b.rs:42:7')).toBe('vscode://file/a/b.rs:42:7');
    expect(vscodeFileHref('/a/b.rs#L9')).toBe('vscode://file/a/b.rs:9');
    expect(vscodeFileHref('~/x/y.ts', '/Users/me')).toBe('vscode://file/Users/me/x/y.ts');
    expect(vscodeFileHref('~/x/y.ts')).toBeNull();
    expect(vscodeFileHref('src/a.rs')).toBeNull();
    expect(vscodeFileHref('//host/a')).toBeNull();
    expect(vscodeHref('/a/b/')).toBe('vscode://file/a/b/');
    expect(homeOf('/Users/me/work/x')).toBe('/Users/me');
    expect(homeOf('/home/me')).toBe('/home/me');
    expect(homeOf('/srv/x')).toBeUndefined();
  });

  it('localPath is the absolute path without its line, null where there is no VS Code link', () => {
    expect(localPath('/a/b.rs')).toBe('/a/b.rs');
    expect(localPath('/a/b.rs:42:7')).toBe('/a/b.rs');
    expect(localPath('/a/b.rs#L9-L12')).toBe('/a/b.rs');
    expect(localPath('~/x/y.ts', '/Users/me')).toBe('/Users/me/x/y.ts');
    for (const bad of ['~/x/y.ts', 'src/a.rs', '//host/a']) expect(localPath(bad), bad).toBeNull();
  });

  it('a file:// link is its text; a click copies the path, ⌘-click opens it in VS Code', async () => {
    const writeText = clipboard();
    const el = mountIn('See [main.rs](file:///Users/me/p/src/main.rs#L3) now.');
    expect(el.querySelector('a')).toBeNull();
    expect(el.textContent).toBe('See main.rs now.');
    const b = el.querySelector<HTMLButtonElement>('.md-path')!;
    expect(b.getAttribute('title')).toMatch(/^\/Users\/me\/p\/src\/main\.rs:3 · click to copy, (⌘|Ctrl)-click to open in VS Code$/);
    expect(b.dataset.open).toBe('vscode://file/Users/me/p/src/main.rs:3');
    await act(async () => b.click());
    await act(async () => {});
    expect(writeText).toHaveBeenLastCalledWith('/Users/me/p/src/main.rs:3');
    expect(b.querySelector('.md-path-note')!.textContent).toBe('Copied');
    // ⌘-click: a vscode: link is followed, nothing is copied.
    const followed: string[] = [];
    vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
      followed.push(this.href);
    } as () => void);
    await act(async () => {
      b.dispatchEvent(new MouseEvent('click', { bubbles: true, metaKey: true }));
    });
    await act(async () => {
      b.dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true }));
    });
    expect(followed).toEqual(['vscode://file/Users/me/p/src/main.rs:3', 'vscode://file/Users/me/p/src/main.rs:3']);
    expect(writeText).toHaveBeenCalledTimes(1);
  });

  it('inline code that is a path stays code; ~/ opens only with the home known', async () => {
    const writeText = clipboard();
    const text = 'Edit `/Users/me/p/a.rs:42:7`, `~/notes.md`, `src/b.rs` and `cargo test`; also /Users/me/plain.rs.\n\n```\n/Users/me/block.rs\n```';
    let el = mountIn(text);
    let paths = [...el.querySelectorAll<HTMLButtonElement>('.md-path')];
    expect(paths.map((p) => p.textContent)).toEqual(['/Users/me/p/a.rs:42:7', '~/notes.md', 'src/b.rs']);
    expect(paths.every((p) => p.classList.contains('md-path-code') && p.firstElementChild?.tagName === 'CODE')).toBe(true);
    expect(paths.map((p) => p.dataset.open)).toEqual(['vscode://file/Users/me/p/a.rs:42:7', undefined, undefined]);
    expect(paths[1].getAttribute('title')).toBe('~/notes.md · click to copy');
    await act(async () => paths[0].click());
    expect(writeText).toHaveBeenLastCalledWith('/Users/me/p/a.rs:42:7');
    act(() => render(null, root!));
    el = mountIn(text, '/Users/me');
    paths = [...el.querySelectorAll<HTMLButtonElement>('.md-path')];
    expect(paths[1].dataset.open).toBe('vscode://file/Users/me/notes.md');
    // Not prose, not a code block.
    expect(el.querySelector('pre .md-path')).toBeNull();
    expect(el.querySelectorAll('.md-path')).toHaveLength(3);
  });

  describe('in HQC.app', () => {
    function app(reply: (path: string) => Promise<unknown>) {
      const postMessage = vi.fn(reply);
      (window as unknown as { webkit?: unknown }).webkit = { messageHandlers: { hqcOpen: { postMessage } } };
      return postMessage;
    }
    afterEach(() => {
      delete (window as unknown as { webkit?: unknown }).webkit;
    });

    it('a click opens the path without its line and copies nothing', async () => {
      const writeText = clipboard();
      const post = app(async () => 'opened');
      const el = mountIn('See [main.rs](file:///Users/me/p/src/main.rs#L3) and `~/notes.md`.', '/Users/me');
      const [a, b] = [...el.querySelectorAll<HTMLButtonElement>('.md-path')];
      expect(a.getAttribute('title')).toMatch(/^\/Users\/me\/p\/src\/main\.rs:3 · click to open, right-click to copy, (⌘|Ctrl)-click to open in VS Code$/);
      await act(async () => a.click());
      await act(async () => b.click());
      expect(post.mock.calls).toEqual([['/Users/me/p/src/main.rs'], ['/Users/me/notes.md']]);
      expect(writeText).not.toHaveBeenCalled();
      expect(a.querySelector('.md-path-note')).toBeNull();
    });

    it.each([
      ['missing', 'Not found on this Mac'],
      ['revealed', 'Shown in Finder'],
      ['failed', 'Open failed'],
      ['what', 'Open failed'],
    ])('the reply %s says %s', async (reply, note) => {
      app(async () => reply);
      const b = mountIn('Open `/Users/me/a.rs`.').querySelector<HTMLButtonElement>('.md-path')!;
      await act(async () => b.click());
      await act(async () => {});
      expect(b.querySelector('.md-path-note')!.textContent).toBe(note);
    });

    it('a rejected open says it failed', async () => {
      app(async () => {
        throw new Error('no');
      });
      const b = mountIn('Open `/Users/me/a.rs`.').querySelector<HTMLButtonElement>('.md-path')!;
      await act(async () => b.click());
      await act(async () => {});
      expect(b.querySelector('.md-path-note')!.textContent).toBe('Open failed');
    });

    it('a right click copies and is not left to the browser; a selection through it is', async () => {
      const writeText = clipboard();
      const post = app(async () => 'opened');
      const el = mountIn('Open `/Users/me/a.rs`.');
      const b = el.querySelector<HTMLButtonElement>('.md-path')!;
      // A right click as the browser sends it: the press, then the menu event.
      const rightClick = async () => {
        const menu = new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 });
        await act(async () => {
          b.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true, button: 2 }));
          // WebKit refuses the clipboard from the menu event: the copy is made before it.
          expect(writeText).toHaveBeenCalled();
          b.dispatchEvent(menu);
        });
        return menu;
      };
      const first = await rightClick();
      await act(async () => {});
      expect(first.defaultPrevented).toBe(true);
      expect(writeText).toHaveBeenLastCalledWith('/Users/me/a.rs');
      expect(b.querySelector('.md-path-note')!.textContent).toBe('Copied');
      expect(post).not.toHaveBeenCalled();
      const range = document.createRange();
      range.selectNodeContents(el);
      window.getSelection()!.removeAllRanges();
      window.getSelection()!.addRange(range);
      const second = new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 });
      await act(async () => {
        b.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true, button: 2 }));
        b.dispatchEvent(second);
      });
      expect(second.defaultPrevented).toBe(false);
      expect(writeText).toHaveBeenCalledTimes(1);
      window.getSelection()!.removeAllRanges();
      // A menu with no right press before it (the keyboard's menu key) is the browser's.
      const keyMenu = new MouseEvent('contextmenu', { bubbles: true, cancelable: true });
      await act(async () => {
        b.dispatchEvent(keyMenu);
      });
      expect(keyMenu.defaultPrevented).toBe(false);
      expect(writeText).toHaveBeenCalledTimes(1);
    });

    it('a Control-click on a Mac, the same menu click there, copies too; off a Mac it does not', async () => {
      const writeText = clipboard();
      app(async () => 'opened');
      const platform = vi.spyOn(navigator, 'platform', 'get').mockReturnValue('MacIntel');
      try {
        const b = mountIn('Open `/Users/me/a.rs`.').querySelector<HTMLButtonElement>('.md-path')!;
        // WebKit on a Mac: a press of the left button with Control, then the menu, no click.
        const menu = new MouseEvent('contextmenu', { bubbles: true, cancelable: true, ctrlKey: true });
        await act(async () => {
          b.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true, button: 0, ctrlKey: true }));
          b.dispatchEvent(menu);
        });
        await act(async () => {});
        expect(menu.defaultPrevented).toBe(true);
        expect(writeText).toHaveBeenLastCalledWith('/Users/me/a.rs');
        platform.mockReturnValue('Linux x86_64');
        const other = new MouseEvent('contextmenu', { bubbles: true, cancelable: true, ctrlKey: true });
        await act(async () => {
          b.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true, button: 0, ctrlKey: true }));
          b.dispatchEvent(other);
        });
        expect(other.defaultPrevented).toBe(false);
        expect(writeText).toHaveBeenCalledTimes(1);
      } finally {
        platform.mockRestore();
      }
    });

    it('⌘-click still opens VS Code, and a relative path is copied', async () => {
      const writeText = clipboard();
      const post = app(async () => 'opened');
      const el = mountIn('See `/Users/me/a.rs:4` and `src/b.rs`.');
      const [a, rel] = [...el.querySelectorAll<HTMLButtonElement>('.md-path')];
      const followed: string[] = [];
      vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
        followed.push(this.href);
      } as () => void);
      await act(async () => {
        a.dispatchEvent(new MouseEvent('click', { bubbles: true, metaKey: true }));
      });
      expect(followed).toEqual(['vscode://file/Users/me/a.rs:4']);
      expect(rel.getAttribute('title')).toBe('src/b.rs · click to copy');
      await act(async () => rel.click());
      await act(async () => {});
      expect(writeText).toHaveBeenLastCalledWith('src/b.rs');
      expect(post).not.toHaveBeenCalled();
    });
  });
});
