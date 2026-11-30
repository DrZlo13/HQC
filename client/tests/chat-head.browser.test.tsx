// A chat's header keeps its height whatever the session does: the state, the buttons beside the
// title (Pause, Resume, Stop, Retry come and go), the items of the meta row, a room's agents and
// a rename. Measured in a real browser, Chromium and WebKit (the macOS app is a WKWebView, the
// iPhone Safari), with the real styles, at the desktop widths and a phone's, in both looks
// (`npm run test:browser`; happy-dom has no layout).

import { afterEach, beforeAll, describe, expect, it } from 'vitest';
import { page } from 'vitest/browser';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { parseEvent, type LookName, type Project, type SessionInfo } from '../src/proto';
import type { AppState } from '../src/app';
import { applyLook, applyTheme } from '../src/theme';
import type { SessionSubscriber } from '../src/ws';
import { renderChat, setupChat } from './chat-harness';
import '../src/styles.css';

/** An event of s1 as the hub sends it. */
const event = (seq: number, type: string, payload: object, author: 'user' | 'agent' = 'agent') =>
  parseEvent({
    session_id: 's1',
    event_id: `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, '0')}`,
    seq,
    ts: '2026-11-28T10:00:00Z',
    author: { kind: author, id: author === 'user' ? '0199f3a2-7c10-7000-8000-0000000000aa' : 's1' },
    type,
    payload,
    ...(author === 'user' ? { delivery: 'delivered', delivered_at: '2026-11-28T10:00:01Z' } : {}),
  });

// A turn's usage: the model, the cost, the tokens, the context and the cache in the meta row.
const USAGE = {
  input_tokens: 1200,
  output_tokens: 340,
  cost_usd: 390.12,
  session_tokens: 953_000_000,
  model: 'claude-opus-5-5',
  context_tokens: 396_000,
  context_limit: 967_000,
  cache_ttl_s: 3600,
};

// A turn with its usage and a request still open, so that "waiting" is the longer "Waiting for
// permission".
const HISTORY = [
  event(1, 'user.message', { text: 'Run the tests', artifact_ids: [] }, 'user'),
  event(2, 'agent.message', { text: 'All tests pass.', final: true }),
  event(3, 'usage', USAGE),
  event(4, 'approval.request', {
    request_id: 'req-1',
    tool: 'Bash',
    description: 'cargo test',
    options: [
      { id: 'allow', label: 'Allow once', canonical: 'once' },
      { id: 'deny', label: 'Deny', canonical: 'deny' },
    ],
  }),
];

const PAUSED_AT = '2026-11-28T10:05:00Z';

/** What the hub says of the session in each state, over the session as it was set up; "offline"
 *  is the socket's. */
const STATES: [string, Partial<SessionInfo>][] = [
  ['idle', { state: 'idle' }],
  ['queued', { state: 'queued' }],
  ['running', { state: 'running' }],
  ['waiting for permission', { state: 'waiting' }],
  // On a phone the longest line: the context gives way to an ellipsis.
  ['waiting for permission with subagents', { state: 'waiting', subagents: 2 }],
  ['paused', { state: 'paused', paused_at: PAUSED_AT }],
  ['pausing', { state: 'running', paused_at: PAUSED_AT }],
  ['error', { state: 'error' }],
  ['a background subagent after the turn', { state: 'idle', subagents: 1 }],
  ['held by VS Code', { state: 'locked_vscode', held_by: { entrypoint: 'claude-vscode', status: 'idle' } }],
  ['worker offline', { state: 'worker_offline' }],
  ['offline', { state: 'idle' }],
];

/** A room's agents, each in its states in turn: their names and states change its third line. */
const AGENTS = ['Optimist, who argues for every glaze recipe', 'Pessimist, who finds the crazing in each', 'Chemist of oxides'];
const AGENT_STATES: [string, Partial<SessionInfo>[]][] = [
  ['all idle', [{ state: 'idle' }, { state: 'idle' }, { state: 'idle' }]],
  ['one runs', [{ state: 'running' }, { state: 'idle' }, { state: 'idle' }]],
  ['one waits', [{ state: 'idle' }, { state: 'waiting' }, { state: 'idle' }]],
  ['subagent after the turn', [{ state: 'idle' }, { state: 'idle' }, { state: 'idle', subagents: 2 }]],
  ['all run', [{ state: 'running' }, { state: 'queued' }, { state: 'running' }]],
  ['one failed', [{ state: 'error' }, { state: 'idle' }, { state: 'worker_offline' }]],
];

const SHORT = 'test 12';
const LONG = 'TS1C: своя прошивка — нагрев, шаг 1 (сопротивление жала, обратный режим, выключатель по USB)';
const WIDTHS = [900, 1000, 1280, 1600, 390];
const LOOKS: LookName[] = ['spacious', 'compact'];

let layout: HTMLElement | undefined;
let main: HTMLElement | undefined;

beforeAll(async () => {
  applyTheme(document.documentElement, 'teal', 'warm');
  // The fonts load as text needs them: loaded up front, so the first measure is in them.
  await Promise.all(
    ['400', '500', '600'].flatMap((w) => [
      document.fonts.load(`${w} 16px Inter`, 'Aя'),
      document.fonts.load(`${w} 12px "JetBrains Mono"`, 'Aя'),
    ]),
  );
});

afterEach(() => {
  if (main) render(null, main);
  layout?.remove();
  layout = main = undefined;
  localStorage.clear();
});

/** The app's grid at `width` (App.tsx, hooks.ts): a phone under 900 px, the session column slid
 *  out from "Sessions" up to 1079 px, the column in the grid from 1080. */
async function open(app: AppState, width: number, look: LookName): Promise<HTMLElement> {
  await page.viewport(width, 800);
  applyLook(document.documentElement, look, {});
  const phone = width < 900;
  const narrow = !phone && width < 1080;
  layout = document.createElement('div');
  layout.id = 'app';
  layout.innerHTML = phone
    ? '<div class="layout layout-phone route-session"><main class="main"></main></div>'
    : `<div class="layout${narrow ? ' layout-narrow' : ''} route-session"><nav class="rail"></nav>${narrow ? '' : '<aside class="sidebar"></aside>'}<main class="main"></main></div>`;
  document.body.appendChild(layout);
  main = layout.querySelector<HTMLElement>('main')!;
  await renderChat(app, main, { phone, sessions: narrow ? { open: false, waiting: 0, toggle: () => {} } : undefined });
  return main.querySelector<HTMLElement>('.chat-head')!;
}

const changed = (app: AppState) => (app as unknown as { changed(): void }).changed();

/** Sets the sessions the hub reports and renders. */
async function report(app: AppState, sessions: SessionInfo[]) {
  await act(async () => {
    for (const s of sessions) app.sessions.set(s.id, s);
    changed(app);
  });
}

/** The height of the header and of its title, as the browser lays them out. */
const measure = (head: HTMLElement) => ({
  head: head.getBoundingClientRect().height,
  title: head.querySelector('.chat-title')!.getBoundingClientRect().height,
});

/** On a phone the cost item of the state's line, checked to show all its words: neither cut
 *  inside it nor by the end of the line. */
function phoneCost(head: HTMLElement, step: string) {
  const cost = head.querySelector<HTMLElement>('.chat-meta .chat-cost');
  expect(cost, `${step}: the cost is in the state's line`).not.toBeNull();
  expect(cost!.textContent).toBe('$390 · 953M');
  expect(cost!.scrollWidth, `${step}: the cost is cut`).toBeLessThanOrEqual(cost!.clientWidth);
  const row = head.querySelector('.chat-meta')!.getBoundingClientRect();
  expect(cost!.getBoundingClientRect().right, `${step}: the cost is past the line's end`).toBeLessThanOrEqual(row.right + 0.5);
}

/** A title as wide as the title's line at this width and look less a few pixels: the text fits,
 *  and on a computer the rename pencil after it (26 px) does not, nor the address's copy button
 *  after the pencil (on a phone the copy button alone). Measured in a session left idle, whose
 *  line has no Pause or Stop beside it. */
async function fillTitle(width: number, look: LookName, room: boolean): Promise<string> {
  const { app } = room ? roomSetup(LONG) : sessionSetup(LONG);
  const head = await open(app, width, look);
  const h1 = head.querySelector<HTMLElement>('.chat-title')!;
  const line = h1.clientWidth;
  const probe = h1.appendChild(document.createElement('span'));
  probe.style.cssText = 'position: absolute; visibility: hidden; white-space: nowrap';
  const words = `${LONG} ${LONG}`;
  const wide = (n: number) => {
    probe.textContent = words.slice(0, n).trimEnd();
    return probe.getBoundingClientRect().width;
  };
  let lo = 1;
  let hi = words.length;
  while (lo < hi) {
    const mid = Math.ceil((lo + hi) / 2);
    if (wide(mid) <= line - 6) lo = mid;
    else hi = mid - 1;
  }
  const title = words.slice(0, lo).trimEnd();
  const w = wide(lo);
  probe.remove();
  render(null, main!);
  layout!.remove();
  // Neither the pencil nor the text alone: the case is the one it is named.
  expect(w, `text ${w} px on a ${line} px line`).toBeGreaterThan(line - 26);
  expect(w).toBeLessThanOrEqual(line);
  return title;
}

/** The project of s1: with it the session has an address, copied by a button after the pencil. */
const PROJECT: Project = { id: 'p1', name: 'hqc', slug: 'hqc-dev', description: '', is_personal: false, color: 'teal', quick_messages: [], created_at: '2026-10-01T00:00:00Z' };

function sessionSetup(title: string) {
  const s = setupChat('idle', { history: HISTORY, effective_permission_mode: 'ask' });
  s.app.projects.set('p1', PROJECT);
  // Its folder comes with the project's workspaces, which the hub answers later.
  let answer: () => void = () => {};
  const workspaces = s.api.workspaces.getMockImplementation()!;
  s.api.workspaces.mockImplementation(() => new Promise((r) => (answer = () => r(workspaces()))));
  // With what the runtime says of its commands already in, an idle session is not fetched again
  // (the fake hub would answer it with its own title and state).
  s.app.sessions.set('s1', { ...s.app.sessions.get('s1')!, title, command_info: [] });
  const workspacesIn = () =>
    act(async () => {
      answer();
      await new Promise((r) => setTimeout(r, 20));
    });
  return { ...s, workspacesIn };
}

function roomSetup(title: string) {
  const s = setupChat('idle', { history: HISTORY.slice(0, 1), room_mode: 'conversation' });
  s.app.projects.set('p1', PROJECT);
  const room = { ...s.app.sessions.get('s1')!, title, command_info: [] };
  s.app.sessions.set('s1', room);
  AGENTS.forEach((name, i) =>
    s.app.sessions.set(`m${i + 1}`, { ...room, id: `m${i + 1}`, title: name, slug: `agent-${i + 1}`, room_mode: undefined, room_id: 's1' }),
  );
  return s;
}

const TITLES = ['short', 'long', 'filling its line'] as const;

/** The title named `name` at this width and look. */
const titled = (name: (typeof TITLES)[number], width: number, look: LookName, room: boolean) =>
  name === 'short' ? SHORT : name === 'long' ? LONG : fillTitle(width, look, room);

for (const look of LOOKS)
  for (const width of WIDTHS)
    describe(`${look} · ${width} px`, () => {
      const phone = width < 900;

      for (const name of TITLES)
        it(`a session with a ${name} title: the header is as tall in every state, before its folder is known, renamed and while renamed; the title is one line`, async () => {
          const title = await titled(name, width, look, false);
          const { app, workspacesIn } = sessionSetup(title);
          const head = await open(app, width, look);
          const base = app.sessions.get('s1')!;
          const heights: Record<string, number> = {};
          const titleLines: Record<string, number> = {};
          const take = (step: string) => {
            const m = measure(head);
            heights[step] = m.head;
            titleLines[step] = Math.round(m.title / parseFloat(getComputedStyle(head.querySelector('.chat-title')!).lineHeight));
          };
          // Each step is checked to reach the header: equal heights of steps that changed nothing
          // would prove nothing.
          if (!phone) expect(head.querySelector('.chat-path .btn-copy'), 'no folder yet').toBeNull();
          take('before the folder is known');
          await workspacesIn();
          if (!phone) expect(head.querySelector('.chat-path .btn-copy'), 'the folder came').not.toBeNull();
          for (const [state, patch] of STATES) {
            if (state === 'offline') {
              app.connTried = true;
              app.conn = 'closed';
            }
            await report(app, [{ ...base, ...patch }]);
            if (state === 'idle') expect(head.querySelector('.btn-stop'), 'idle has no Stop').toBeNull();
            if (state === 'running') {
              expect(head.querySelector('.btn-stop'), 'running has Stop').not.toBeNull();
              expect(head.querySelector('.btn-pause'), 'running has Pause').not.toBeNull();
            }
            if (state === 'paused') expect(head.querySelector('.btn-resume'), 'paused has Resume').not.toBeNull();
            take(state);
            if (phone) phoneCost(head, state);
            if (phone && state === 'waiting for permission with subagents') {
              // The context, last in the line, gives way inside it rather than past its end.
              const ctx = head.querySelector<HTMLElement>('.chat-meta .chat-context')!;
              expect(ctx.getBoundingClientRect().right, 'the context is past the line\'s end').toBeLessThanOrEqual(
                head.querySelector('.chat-meta')!.getBoundingClientRect().right + 0.5,
              );
              expect(ctx.scrollWidth, 'the context gave way').toBeGreaterThan(ctx.clientWidth);
            }
            if (state === 'offline') {
              app.conn = 'open';
              await report(app, [base]);
            }
          }
          for (const [step, to] of [
            ['renamed short', SHORT],
            ['renamed long', LONG],
            ['renamed back', title],
          ]) {
            await report(app, [{ ...base, title: to }]);
            expect(head.querySelector('.chat-title-text')!.textContent).toBe(to);
            take(step);
          }
          // The address copied: the button's check in its place. The browser's own clipboard
          // answers a click it did not see as the user's when it likes: a stand-in answers at once.
          const copy = () => head.querySelector<HTMLElement>('.chat-title .btn-copy')!;
          expect(copy().getAttribute('aria-label')).toBe('Copy the address hqc-dev/test-12');
          const written: string[] = [];
          Object.defineProperty(navigator, 'clipboard', { value: { writeText: async (t: string) => void written.push(t) }, configurable: true });
          try {
            await act(async () => {
              copy().click();
              await new Promise((r) => setTimeout(r, 20));
            });
          } finally {
            delete (navigator as { clipboard?: unknown }).clipboard;
          }
          expect(written).toEqual(['hqc-dev/test-12']);
          expect(copy().getAttribute('aria-label'), 'the copy is told').toBe('Copied');
          expect(head.querySelector('.chat-title-input'), 'a tap on it does not rename').toBeNull();
          take('the address copied');
          await act(async () => head.querySelector<HTMLElement>(phone ? '.chat-title' : '.btn-rename-title')!.click());
          expect(head.querySelector('.chat-title-input')).not.toBeNull();
          take('the rename field');
          await act(async () => {
            head.querySelector('.chat-title-input')!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
          });
          take('after the rename field');
          const first = heights['before the folder is known'];
          expect(heights).toEqual(Object.fromEntries(Object.keys(heights).map((k) => [k, first])));
          expect(titleLines).toEqual(Object.fromEntries(Object.keys(titleLines).map((k) => [k, 1])));
        });

      if (phone)
        it("a session's cost comes with its first turn's usage: the header is as tall before it and after", async () => {
          let sub: SessionSubscriber | undefined;
          const s = setupChat('idle', { history: HISTORY.filter((e) => e.type !== 'usage'), effective_permission_mode: 'ask' }, (x) => (sub = x));
          s.app.sessions.set('s1', { ...s.app.sessions.get('s1')!, title: LONG, command_info: [] });
          const head = await open(s.app, width, look);
          expect(head.querySelector('.chat-cost'), 'no cost before the usage').toBeNull();
          const before = measure(head).head;
          await act(async () => sub!.onEvent(event(5, 'usage', USAGE)));
          phoneCost(head, 'after the usage');
          expect(measure(head).head).toBe(before);
        });

      for (const name of TITLES)
        it(`a room with a ${name} title: the header is as tall whatever its agents' states, and renamed`, async () => {
          const title = await titled(name, width, look, true);
          const { app } = roomSetup(title);
          const head = await open(app, width, look);
          const members = [1, 2, 3].map((i) => app.sessions.get(`m${i}`)!);
          expect(head.querySelector(phone ? '.chat-title .chat-title-text + .btn-copy' : '.chat-title .btn-rename-title + .btn-copy'), "the room's address").not.toBeNull();
          const heights: Record<string, number> = {};
          const texts: Record<string, string> = {};
          for (const [step, states] of AGENT_STATES) {
            await report(app, members.map((m, i) => ({ ...m, ...states[i] })));
            heights[step] = measure(head).head;
            texts[step] = head.querySelector('.chat-room-agents')!.textContent!;
          }
          // The agents' states reach their line.
          expect(texts['one runs']).not.toEqual(texts['all idle']);
          for (const [step, to] of [
            ['renamed short', SHORT],
            ['renamed long', LONG],
          ]) {
            await report(app, [{ ...app.sessions.get('s1')!, title: to }]);
            heights[step] = measure(head).head;
          }
          expect(heights).toEqual(Object.fromEntries(Object.keys(heights).map((k) => [k, heights['all idle']])));
        });
    });
