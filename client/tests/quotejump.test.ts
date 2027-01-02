import { describe, expect, it, vi } from 'vitest';
import { eventPageOf } from '../src/api';
import { eventText, findQuote, findQuoteSource, quoteKey, stripMarkdown } from '../src/ui/quotejump';
import { messageQuote } from '../src/ui/Chat';

const ev = (seq: number, type: string, payload: object) =>
  eventPageOf(
    [{ session_id: 's', event_id: `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, '0')}`, seq, ts: '2026-10-24T18:00:00Z', author: { kind: type === 'user.message' ? 'user' : 'agent', id: 's' }, type, payload }],
    0,
  ).events[0];
const none = { callFor: () => undefined };

describe('the key a quote is found by', () => {
  it('keeps letters and digits only, in lower case', () => {
    expect(quoteKey('Hello,\n\tWORLD — 42!')).toBe('helloworld42');
    expect(quoteKey('Привет, **Мир**: ёж')).toBe('приветмирёж');
  });

  it('is the same for the Markdown source and its rendering', () => {
    const raw = 'A **bold** and `code` and [link text](https://x.test/a_b) here\n\n1. first\n2) second\n\n```ts\nlet x = 1;\n```\n~~~\nplain\n~~~';
    const shown = 'A bold and code and link text here first second let x = 1; plain';
    expect(quoteKey(stripMarkdown(raw))).toBe(quoteKey(shown));
  });

  it('a link target is cut at the first `)` after `](`, and a `](` with none is left as it is', () => {
    expect(stripMarkdown('[a](https://b.c) and [d](https://e.f/g_h) end')).toBe('[a] and [d] end');
    expect(stripMarkdown('see [a](https://b.c and more')).toBe('see [a](https://b.c and more');
    expect(stripMarkdown('[a](x) then [b](y')).toBe('[a] then [b](y');
    // Linear: a long text of `](` with no `)` after them is no slower than a short one.
    const long = '](x'.repeat(50000);
    const at = performance.now();
    expect(stripMarkdown(long)).toBe(long);
    expect(performance.now() - at).toBeLessThan(500);
  });

  it('a line start scan does not run across the blank lines after it', () => {
    const long = `${' \n'.repeat(30000)}- a`;
    const at = performance.now();
    stripMarkdown(long);
    expect(performance.now() - at).toBeLessThan(500);
  });

  it('a fence line\'s info string and a link target do not count', () => {
    expect(quoteKey(stripMarkdown('```rust\nfn\n```'))).toBe('fn');
    expect(quoteKey(stripMarkdown('[a](https://b.c/d9)'))).toBe('a');
  });
});

describe('the source of a quote', () => {
  it('an own message counts without its quote lines', () => {
    const e = ev(1, 'user.message', { text: '> quoted words\n\nand mine', artifact_ids: [] });
    expect(quoteKey(eventText(e, none).text)).toBe('andmine');
  });

  it("a result is the text its opened call shows: without the [image] line of each thumbnail", () => {
    const shot = ev(1, 'tool.result', {
      call_id: 'c',
      result_preview: 'Camera main, 640x480 px.\n[image]\n[Image: source: /tmp/cam/a.png]',
      error: false,
      artifact_ids: ['img'],
    });
    expect(eventText(shot, none).text).toBe('Camera main, 640x480 px.\n[Image: source: /tmp/cam/a.png]');
    // A quote taken across both parts of what the feed shows is found.
    expect(findQuoteSource([shot], none, quoteKey('640x480 px.\n[Image: source'))).toBe(1);
    // Without a thumbnail the line is shown, and it is in the text.
    const lost = ev(2, 'tool.result', { call_id: 'c', result_preview: 'A\n[image]\nB', error: false, artifact_ids: [] });
    expect(eventText(lost, none).text).toBe('A\n[image]\nB');
  });

  it("an edit's result has the lines of its diff, those around the change too", () => {
    const e = ev(1, 'tool.result', {
      call_id: 'c',
      result_preview: 'The file has been updated.',
      error: false,
      patch: { added: 1, removed: 1, hunks: [{ old_start: 7, new_start: 7, lines: [' fn main() {', '-    run();', '+    walk();'] }] },
    });
    expect(findQuoteSource([e], none, quoteKey(' fn main() {\n-    run();'))).toBe(1);
  });

  it('a call is its string values, not its raw JSON', () => {
    const e = ev(1, 'tool.call', { call_id: 'c', tool: 'Bash', args_preview: '{"command":"echo a\\nb","timeout":5}' });
    expect(eventText(e, none).text).toBe('echo a\nb');
  });

  it('is the newest event before the quoting message, and the first paragraph is the second try', async () => {
    const events = [
      ev(1, 'agent.message', { text: 'Some words here.', final: true }),
      ev(2, 'agent.message', { text: 'Some words here. More.', final: true }),
      ev(3, 'agent.message', { text: 'Some words here.', final: true }),
    ];
    const key = quoteKey('Some words here');
    expect(findQuoteSource(events, none, key, 3)).toBe(2);
    expect(findQuoteSource(events, none, key)).toBe(3);
    expect(findQuoteSource(events, none, 'nothing')).toBeUndefined();
    const keys = { full: quoteKey('Some words here. Gone.'), first: quoteKey('Some words here.') };
    expect(await findQuote(events, none, keys, undefined as never, 3)).toEqual({ seq: 2 });
  });
});

describe('what the feed shows of an event, and how', () => {
  const find = (events: ReturnType<typeof ev>[], quote: string) => findQuoteSource(events, none, quoteKey(quote));

  it('a thinking is text: its list numbers are in the quote; a message is Markdown: they are not', () => {
    const thinking = ev(1, 'agent.thinking', { text: '1. Read the file\n2. Edit it' });
    const message = ev(2, 'agent.message', { text: '1. Read the file\n2. Edit it', final: true });
    expect(find([thinking], '1. Read the file')).toBe(1);
    expect(find([thinking], 'Read the file')).toBe(1);
    expect(find([message], 'Read the file')).toBe(2);
    // The number does not stand in the rendered message.
    expect(find([message], '1. Read the file')).toBeUndefined();
  });

  it('the report of a subagent on its card, a request\'s command and a question\'s option are found', () => {
    const report = ev(1, 'system', { code: 'task_notification', text: 'The **report** body of the subagent' });
    const approval = ev(2, 'approval.request', { request_id: 'r', tool: 'Bash', description: 'Run a script', reason: 'An ask rule requires approval', args_preview: '{"command":"echo hello world"}', options: [] });
    const clarify = ev(3, 'clarify.request', {
      request_id: 'q',
      message: 'The server wants a choice',
      questions: [{ id: 'a', text: 'Which flavour?', header: 'Flavour', options: ['vanilla bean', 'dark chocolate'], option_descriptions: ['plain', 'the bitter one'], option_previews: ['', 'a dark mockup'] }],
    });
    const answer = ev(4, 'approval.response', { request_id: 'r', option_id: 'deny', by: 'u', message: '> echo hello world\nnot this way, use the make target' });
    const side = ev(5, 'side.question', { text: '> echo hello world\nwhat does the stub flash first' });
    const all = [report, approval, clarify, answer, side];
    expect(find(all, 'report body of the subagent')).toBe(1);
    // The text answer's own quote of the command is not its source.
    expect(find(all, 'echo hello world')).toBe(2);
    expect(find(all, 'use the make target')).toBe(4);
    expect(find(all, 'stub flash first')).toBe(5);
    expect(find(all, 'Run a script')).toBe(2);
    expect(find(all, 'dark chocolate')).toBe(3);
    expect(find(all, 'the bitter one')).toBe(3);
    expect(find(all, 'Which flavour')).toBe(3);
    expect(find(all, 'Flavour')).toBe(3);
    expect(find(all, 'ask rule requires approval')).toBe(2);
    expect(find(all, 'server wants a choice')).toBe(3);
    expect(find(all, 'a dark mockup')).toBe(3);
  });

  it('a worker log line is text, not Markdown', () => {
    expect(eventText(ev(1, 'system', { code: 'worker_log', text: '1. a' }), none)).toEqual({ text: '1. a', markdown: false });
    expect(eventText(ev(1, 'system', { code: 'context_compacted', text: '1. a' }), none).markdown).toBe(true);
  });

  it('only what `Quote` writes is a quote line of the owner: `> text` and a bare `>`', () => {
    const e = ev(1, 'user.message', { text: '> quoted\n>\n>>> x\n  > y\nmine', artifact_ids: [] });
    expect(eventText(e, none).text).toBe('>>> x\n  > y\nmine');
  });

  it('a swipe leaves out the same quote lines: a `>>>` line the bubble shows as text stays, and is found', () => {
    const text = 'Look:\n>>> import foo\nThe error is here. More. And more.';
    const e = ev(1, 'user.message', { text, artifact_ids: [] });
    const swiped = messageQuote(e);
    expect(swiped).toContain('>>> import foo');
    expect(findQuoteSource([e], none, quoteKey(swiped))).toBe(1);
  });
});

describe('the file a quote comes from', () => {
  const FILES: Record<string, { name: string; text?: string }> = {
    old: { name: 'old.md', text: 'Fire it **twice**.' },
    notes: { name: 'notes.txt', text: 'Fire it twice.' },
    gone: { name: 'gone.md' },
    plan: { name: 'plan.md', text: 'Glaze first.\n\nThen fire.' },
    reply: { name: 'reply.md', text: 'The answer of the other one.' },
    later: { name: 'later.md', text: 'Fire it twice.' },
  };
  const store = () => ({
    meta: vi.fn(async (id: string) => ({ id, kind: 'file', name: FILES[id].name, mime: '', size: 10 })),
    text: vi.fn(async (id: string) => {
      const text = FILES[id].text;
      if (text === undefined) throw new Error('HTTP 500');
      return text;
    }),
  });
  const events = [
    ev(1, 'user.message', { text: 'Files', artifact_ids: ['old', 'notes'] }),
    ev(2, 'attachment', { artifact_id: 'gone', kind: 'file', name: 'gone.md' }),
    ev(3, 'attachment', { artifact_id: 'plan', kind: 'file', name: 'plan.md' }),
    ev(4, 'tool.result', {
      call_id: 'k',
      result_preview: JSON.stringify({ reply: 'ok', files: [{ name: 'reply.md', artifact_id: 'reply' }] }),
      error: false,
    }),
    ev(8, 'attachment', { artifact_id: 'later', kind: 'file', name: 'later.md' }),
  ];
  const callFor = (tool: string) => ({ callFor: () => ev(3, 'tool.call', { call_id: 'k', tool, args_preview: '{}' }) as never });
  const find = (list: ReturnType<typeof ev>[], quote: string, s = store(), first?: string, tool = 'mcp__hqc__hqc_ask') =>
    findQuote(list, callFor(tool), { full: quoteKey(quote), first: first && quoteKey(first) }, s as never, 7);

  const told = (seq: number) => ev(seq, 'agent.message', { text: 'Then fire.', final: true });

  it('is the newest Markdown file before the quote, compared without its marks', async () => {
    // Not the text file, nor the file that does not load, nor the one after the quote.
    expect(await find(events, 'Fire it twice.')).toEqual({ seq: 1, file: 'old' });
    // The files older than the one that has it are not read.
    const s = store();
    await find(events, 'Then fire.', s);
    expect(s.text.mock.calls.map(([id]) => id)).toEqual(['reply', 'plan']);
    expect(await find(events, 'answer of the other one')).toEqual({ seq: 4, file: 'reply' });
    expect(await find(events, 'Glaze first.')).toEqual({ seq: 3, file: 'plan' });
    expect(await find(events, 'nowhere')).toBeUndefined();
  });

  it('is the file, not the call that wrote it or read it', async () => {
    const wrote = ev(2, 'tool.call', { call_id: 'w', tool: 'Write', args_preview: JSON.stringify({ file_path: '/w/plan.md', content: FILES.plan.text }) });
    const read = ev(5, 'tool.result', { call_id: 'r', result_preview: FILES.plan.text, error: false, artifact_ids: [] });
    const asked = ev(6, 'approval.request', { request_id: 'q', tool: 'Write', description: 'Write a file', args_preview: JSON.stringify({ content: FILES.plan.text }), options: [] });
    expect(await find([wrote, events[2], read, asked], 'Then fire.', store(), undefined, 'Read')).toEqual({ seq: 3, file: 'plan' });
    // With no file that has it, it is the call.
    expect(await find([wrote], 'Then fire.')).toEqual({ seq: 2 });
  });

  it('is a message that has it at once, the files unread', async () => {
    const s = store();
    expect(await find([told(2), events[2]], 'Then fire.', s)).toEqual({ seq: 2 });
    expect(await find([events[2], told(5)], 'Then fire.', s)).toEqual({ seq: 5 });
    expect(s.meta).not.toHaveBeenCalled();
  });

  it('with a call newer than a message that has it, is a file newer than the message, not an older one', async () => {
    const edit = (seq: number) => ev(seq, 'tool.call', { call_id: 'w', tool: 'Edit', args_preview: JSON.stringify({ old_string: 'Then fire.' }) });
    expect(await find([told(1), edit(2), events[2]], 'Then fire.')).toEqual({ seq: 3, file: 'plan' });
    const s = store();
    expect(await find([events[2], told(5), edit(6)], 'Then fire.', s)).toEqual({ seq: 6 });
    expect(s.meta).not.toHaveBeenCalled();
  });

  it('is by the first paragraph only when no text and no file has the whole quote', async () => {
    const heading = ev(5, 'agent.message', { text: 'Glaze first, I said.', final: true });
    expect(await find([events[2], heading], 'Glaze first. Then fire.', store(), 'Glaze first.')).toEqual({ seq: 3, file: 'plan' });
    expect(await find([events[2], heading], 'Glaze first. Gone.', store(), 'Glaze first.')).toEqual({ seq: 5 });
    expect(await find([events[2]], 'Glaze first. Gone.', store(), 'Glaze first.')).toEqual({ seq: 3, file: 'plan' });
    // By it too, the file goes before the call that read it.
    const read = ev(5, 'tool.result', { call_id: 'r', result_preview: FILES.plan.text, error: false, artifact_ids: [] });
    expect(await find([events[2], read], 'Glaze first. Gone.', store(), 'Glaze first.', 'Read')).toEqual({ seq: 3, file: 'plan' });
  });
});
