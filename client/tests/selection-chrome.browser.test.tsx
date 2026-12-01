// A message selected with the mouse gives its text and nothing drawn around it: not its time, not
// the head of a message from or to another session or of a room post, not the line between a reply
// and the send that went with it, not a side question's caption or a reasoning's "Thinking ·", not
// a usage line, not a file's kind, size and buttons, not why a message was not sent. A drag that
// starts a few pixels above a message's first line starts the selection at the message's start,
// before its time, which is first in the markup and only floated to the end of the line; a drag
// across messages runs over the heads and usage lines between them. Both the selection and what
// the clipboard gets are checked, with a real mouse and the real copy and paste keys, in Chromium
// and in WebKit (the macOS app is a WKWebView, the iPhone Safari), in both looks, at a computer's
// width and a phone's (`npm run test:browser`; happy-dom has no layout and no selection by the
// pointer).

import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { commands, page, server } from 'vitest/browser';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { noArtifactCache } from '../src/artifactcache';
import { formatSize } from '../src/artifacts';
import { parseEvent, type HqcEvent, type LookName } from '../src/proto';
import { applyLook, applyTheme } from '../src/theme';
import { formatTime, modelName } from '../src/ui/labels';
import { renderChat, setupChat } from './chat-harness';
import '../src/styles.css';

/** An event of s1 as the hub sends it, `seq` minutes after 10:00, so that each message has a
 *  time of its own. */
const at = (seq: number) => new Date(Date.parse('2026-11-28T10:00:00Z') + seq * 60_000).toISOString();
const id = (seq: number) => `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, '0')}`;
const event = (seq: number, type: string, payload: object, author: 'user' | 'agent' = 'agent', extra: object = {}) =>
  parseEvent({
    session_id: 's1',
    event_id: id(seq),
    seq,
    ts: at(seq),
    author: { kind: author, id: author === 'user' ? '0199f3a2-7c10-7000-8000-0000000000aa' : 's1' },
    type,
    payload,
    ...(author === 'user' || type === 'peer.message' ? { delivery: 'delivered', delivered_at: at(seq) } : {}),
    ...extra,
  });

// The texts: distinctive words, no digits, no "$", no "tokens", none of the words drawn around
// them, so that none of them is mistaken for what is drawn around it.
const OWNER = 'Fire the celadon tiles tonight and tell me how the glaze moved.';
const FILE = { id: '0199f3a2-7c10-7000-8000-0000000000f1', name: 'glaze-log.txt', size: 3277 };
const THINKING = 'The shino crazed while cooling.';
const AGENT = [
  'The celadon tiles came out glassy, with a soft green where the glaze pooled in the incised lines.',
  'The shino crawled on the north shelf, where the kiln runs cooler, so its pieces go to the middle shelf next time.',
];
const ASKER = '0199f3a2-7c10-7000-8000-0000000000c1';
const ASKER_ADDRESS = 'glaze/session-three';
const QUESTION = 'Which cone did the celadon reach on the top shelf?';
const WITH_REPLY = 'The witness cones are photographed on the kiln shelf as well.';
const REPLY = 'It reached cone six on the top shelf, and the witness cones bent evenly.';
const DELIVERED = '2026-11-28T11:30:00Z';
const SIDE_ASK = 'Which shelf runs coolest?';
const SIDE_ANSWER = 'The north shelf, by about a cone.';
const NOWHERE = 'glaze/session-four';
const SEND_ERROR = 'no session glaze/session-four';
const UNSENT = 'Ask the kiln room to keep the damper half closed.';
const UNSENT_ERROR = 'The hub is restarting';
const LEFT = 'Leave the shino tiles on the middle shelf for the bisque.';

// A turn's usage: its line reads "… tokens · $…".
const USAGE = { input_tokens: 9, output_tokens: 318, cache_read: 88000, cost_usd: 0.041 };
const send = (seq: number, session: string, text: string) =>
  event(seq, 'tool.call', { call_id: `toolu_${seq}`, tool: 'mcp__hqc__hqc_send', args_preview: JSON.stringify({ session, text }) });

/** A session with one message of each kind, in this order; the owner's message that was not
 *  sent comes after them (`open`). */
const SESSION: HqcEvent[] = [
  event(1, 'user.message', { text: OWNER, artifact_ids: [FILE.id], joined: true }, 'user'),
  event(2, 'agent.thinking', { text: THINKING }),
  event(3, 'agent.message', { text: AGENT.join('\n\n'), final: true }),
  event(4, 'usage', USAGE),
  event(5, 'peer.message', { from_session_id: ASKER, from: ASKER_ADDRESS, text: QUESTION, mode: 'ask', request_id: 'q1', artifact_ids: [] }),
  // A send to the asker made while answering goes with the reply (SPEC §7.1): its text stands
  // in the reply after a line of its own.
  send(6, ASKER_ADDRESS, WITH_REPLY),
  event(7, 'tool.result', {
    call_id: 'toolu_6',
    result_preview: JSON.stringify({ to: ASKER_ADDRESS, delivery: 'with_reply', message_seq: 12 }),
    error: false,
    artifact_ids: [],
  }),
  event(8, 'agent.message', { text: REPLY, final: true, in_reply_to: id(5) }, 'agent', { reply_delivered_at: DELIVERED }),
  event(9, 'usage', USAGE),
  event(10, 'side.question', { text: SIDE_ASK }, 'user'),
  event(11, 'side.answer', { question: id(10), text: SIDE_ANSWER }),
  // A send the hub refused: "Not sent" and why under its text.
  send(12, NOWHERE, LEFT),
  event(13, 'tool.result', { call_id: 'toolu_12', result_preview: '', error: true, error_text: SEND_ERROR, artifact_ids: [] }),
];

// A room: the owner's message and a post of each of its two agents.
const AGENTS = [
  { id: 'm1', name: 'Chemist of oxides', model: 'claude-sonnet-5-5' },
  { id: 'm2', name: 'Potter at the wheel', model: 'claude-opus-5-5' },
];
const ROOM_ASK = 'Argue over the matte glaze recipe.';
const POSTS = ['Raise the magnesia and the matte comes back without crawling.', 'Thin the coat instead, the recipe is fine as it is.'];
const ROOM: HqcEvent[] = [
  event(1, 'user.message', { text: ROOM_ASK, artifact_ids: [] }, 'user'),
  ...POSTS.map((text, i) =>
    event(2 + i, 'peer.message', { from_session_id: AGENTS[i].id, from: `glaze/agent-${i + 1}`, text, mode: 'send', artifact_ids: [] }, 'agent', {
      author: { kind: 'agent', id: AGENTS[i].id },
    }),
  ),
];

/** A message of the feed: where it is, the element whose first line a drag starts above (its
 *  first match in the message) and the one whose last line it ends at (its last match), the
 *  texts it must give and what is drawn around them, which it must not. */
interface Kind {
  name: string;
  room?: boolean;
  block: string;
  first: string;
  last: string;
  texts: string[];
  chrome: string[];
}

const usageLine = ['tokens', '$'];
const KINDS: Kind[] = [
  {
    name: "the owner's message with a file",
    block: '.msg-user:not(.msg-pending)',
    first: '.msg-text',
    // To the end of the file's buttons, past its kind and size.
    last: '.card-attachment .actions',
    texts: [OWNER, FILE.name],
    chrome: [formatTime(at(1)), `text · ${formatSize(FILE.size)}`, 'Open', 'Download'],
  },
  { name: 'a folded reasoning', block: 'details.thinking', first: '.thinking-peek', last: '.thinking-peek', texts: [THINKING], chrome: ['Thinking ·'] },
  { name: "the agent's message", block: 'article.msg-agent', first: '.text', last: '.text', texts: AGENT, chrome: [formatTime(at(3)), ...usageLine] },
  {
    name: 'a question from another session',
    block: '.relay-in',
    first: '.text',
    last: '.text',
    texts: [QUESTION],
    chrome: ['Question from', ASKER_ADDRESS, formatTime(at(5))],
  },
  {
    name: 'the reply to it with the send that went with it',
    block: '.relay-out[aria-label^="Reply to"]',
    first: '.text',
    last: '.text',
    texts: [REPLY, WITH_REPLY],
    chrome: ['Reply to', ASKER_ADDRESS, 'delivered', formatTime(DELIVERED), 'sent with hqc_send while answering', formatTime(at(8)), ...usageLine],
  },
  { name: 'a side question', block: '.side-question', first: '.side-ask', last: '.side-answer', texts: [SIDE_ASK, SIDE_ANSWER], chrome: ['Side question'] },
  {
    name: 'a send that failed',
    block: '.relay-out[aria-label^="Sent to"]',
    first: '.text',
    // To the end of the line that says why.
    last: '.relay-error',
    texts: [LEFT],
    chrome: ['Sent to', 'Not sent', SEND_ERROR],
  },
  {
    name: "the owner's message that was not sent",
    block: '.msg-pending',
    first: '.msg-text',
    // To the end of the alert under it, its Retry and Discard.
    last: '.send-alert',
    texts: [UNSENT],
    chrome: ['Not sent', UNSENT_ERROR, 'Retry', 'Discard'],
  },
  {
    name: 'a room post',
    room: true,
    block: '.room-post',
    first: '.text',
    last: '.text',
    texts: [POSTS[0]],
    chrome: [AGENTS[0].name, modelName(AGENTS[0].model), formatTime(at(2))],
  },
];

let layout: HTMLElement | undefined;
let main: HTMLElement | undefined;
let field: HTMLTextAreaElement | undefined;

beforeAll(async () => {
  applyTheme(document.documentElement, 'teal', 'warm');
  await Promise.all(
    ['400', '500', '600'].flatMap((w) => [
      document.fonts.load(`${w} 16px Inter`, 'Aя'),
      document.fonts.load(`${w} 12px "JetBrains Mono"`, 'Aя'),
    ]),
  );
});

afterEach(() => {
  getSelection()?.removeAllRanges();
  if (main) render(null, main);
  layout?.remove();
  field?.remove();
  layout = main = field = undefined;
  localStorage.clear();
});

// Tall enough for the whole of either chat in either look: one drag spans it without scrolling.
const HEIGHT = { 1280: 1800, 390: 3600 } as Record<number, number>;

const frames = () => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r, 50))));

/** The chat of the session or of the room at `width` in `look`, as App.tsx lays a session out,
 *  and the text field the clipboard is pasted into, in a corner away from the feed. */
async function open(room: boolean, width: number, look: LookName): Promise<HTMLElement> {
  await page.viewport(width, HEIGHT[width]);
  applyLook(document.documentElement, look, {});
  const phone = width < 900;
  layout = document.createElement('div');
  layout.id = 'app';
  layout.innerHTML = phone
    ? '<div class="layout layout-phone route-session"><main class="main"></main></div>'
    : '<div class="layout route-session"><nav class="rail"></nav><aside class="sidebar"></aside><main class="main"></main></div>';
  document.body.appendChild(layout);
  field = document.createElement('textarea');
  field.id = 'paste-check';
  field.style.cssText = 'position: fixed; right: 0; bottom: 0; width: 120px; height: 24px; z-index: 1000';
  document.body.appendChild(field);
  main = layout.querySelector<HTMLElement>('main')!;
  const { app, api } = setupChat('idle', room ? { history: ROOM, room_mode: 'conversation' } : { history: SESSION });
  // The file's record from the hub; the device keeps no copy of it: no user signs in to the fake
  // hub, and the device's copies wait for one.
  Object.assign(api, {
    artifact: vi.fn(async () => ({ id: FILE.id, kind: 'text', name: FILE.name, mime: 'text/plain', size: FILE.size, sha256: '', created_at: at(1) })),
    // The hub refuses the owner's next message.
    input: vi.fn(async () => {
      throw new Error(UNSENT_ERROR);
    }),
  });
  Object.assign(app, { artifactCache: noArtifactCache });
  const s1 = { ...app.sessions.get('s1')!, command_info: [] };
  app.sessions.set('s1', s1);
  if (room)
    for (const a of AGENTS)
      app.sessions.set(a.id, { ...s1, id: a.id, title: a.name, slug: a.id, model: a.model, room_mode: undefined, room_id: 's1' });
  await renderChat(app, main, { phone });
  if (!room) await act(async () => void app.chat('s1').send(UNSENT));
  await frames();
  const feed = main.querySelector<HTMLElement>('.timeline')!;
  expect(feed.scrollHeight, 'the whole chat fits its window').toBeLessThanOrEqual(feed.clientHeight + 1);
  return feed;
}

/** The text nodes of `el` with something in them, in order. */
function texts(el: Element): Text[] {
  const out: Text[] = [];
  const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
  for (let n = walk.nextNode(); n; n = walk.nextNode()) if (n.textContent!.trim()) out.push(n as Text);
  return out;
}

const rects = (n: Text) => {
  const range = document.createRange();
  range.selectNodeContents(n);
  return [...range.getClientRects()].filter((r) => r.width > 0);
};

/** The press 3 px above the first line of `first` at its left edge, a move into that line, the
 *  release at the end of the last line of `last`: as a hand selects a message from just above
 *  it. */
function gesture(first: Element, last: Element) {
  const top = rects(texts(first)[0])[0];
  const end = rects(texts(last).at(-1)!).at(-1)!;
  return [
    { x: top.left + 2, y: top.top - 3 },
    { x: top.left + 30, y: top.top + top.height / 2 },
    { x: end.right - 1, y: end.top + end.height / 2 },
  ];
}

const flat = (s: string) => s.replace(/\s+/g, ' ').trim().toLowerCase();

/** Drags along `points` over `scope`, copies and pastes; what the selection and the paste are
 *  missing of `want` and what they have of `not`. Each string of `not` is first checked to be
 *  drawn in `scope`: one that is not there would be missing from the selection anyway. */
async function select(scope: HTMLElement, feed: HTMLElement, points: { x: number; y: number }[], want: string[], not: string[]) {
  for (const c of not) expect(flat(scope.textContent!), `"${c}" is drawn`).toContain(flat(c));
  // The press lands in the feed, not on the header or the composer over it.
  expect(feed.contains(document.elementFromPoint(points[0].x, points[0].y)), 'the press is in the feed').toBe(true);
  await commands.drag(points);
  const selection = getSelection()!.toString();
  const pasted = await commands.copySelection('#paste-check');
  const problems: string[] = [];
  for (const [what, text] of [
    ['selection', selection],
    ['paste', pasted],
  ]) {
    for (const t of want) if (!flat(text).includes(flat(t))) problems.push(`${what} is missing "${t}"`);
    for (const c of not) if (flat(text).includes(flat(c))) problems.push(`${what} has "${c}"`);
  }
  return { problems, said: `\nselection: ${JSON.stringify(selection)}\npaste: ${JSON.stringify(pasted)}` };
}

const LOOKS: LookName[] = ['spacious', 'compact'];

for (const look of LOOKS)
  for (const width of [1280, 390])
    // The first case of an engine once took 26 s on a loaded host.
    describe(`${look} · ${width} px`, { timeout: 40_000 }, () => {
      const where = (name: string) => `${server.browser} · ${look} · ${width} px · ${name}`;

      for (const kind of KINDS)
        it(`${kind.name}, dragged from just above its first line to its end, gives its text and nothing around it`, async () => {
          const feed = await open(!!kind.room, width, look);
          const block = feed.querySelector<HTMLElement>(kind.block)!;
          expect(block, kind.block).not.toBeNull();
          const points = gesture(block.querySelector(kind.first)!, [...block.querySelectorAll(kind.last)].at(-1)!);
          const { problems, said } = await select(block, feed, points, kind.texts, kind.chrome);
          expect(problems, `${where(kind.name)}${said}`).toEqual([]);
        });

      for (const room of [false, true])
        it(`a drag from above the first message of a ${room ? 'room' : 'session'} to the end of its last gives the texts and nothing between them`, async () => {
          const feed = await open(room, width, look);
          const kinds = KINDS.filter((k) => !!k.room === room);
          // Either chat opens with the owner's message; the session ends with the message that
          // was not sent, the room with its second post.
          const first = feed.querySelector('.msg-user .msg-text')!;
          const end = kinds.at(-1)!;
          const last = room ? [...feed.querySelectorAll('.room-post .text')].at(-1)! : [...feed.querySelectorAll(`${end.block} ${end.last}`)].at(-1)!;
          const points = gesture(first, last);
          const want = room ? [ROOM_ASK, ...POSTS] : kinds.flatMap((k) => k.texts);
          const not = room
            ? [...AGENTS.flatMap((a) => [a.name, modelName(a.model)]), ...[1, 2, 3].map((s) => formatTime(at(s)))]
            : kinds.flatMap((k) => k.chrome);
          const { problems, said } = await select(feed, feed, points, want, not);
          expect(problems, `${where(`across the ${room ? 'room' : 'session'}`)}${said}`).toEqual([]);
        });
    });
