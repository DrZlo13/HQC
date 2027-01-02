// @vitest-environment happy-dom
// The thinking look (SPEC §3 User): `separate` or `folded`, kept on the user like the look and the
// same on every device. A copy on this device paints the first frame of a reload before
// `/api/me` answers; the hub's value wins when it does. Settings switches it, and the open
// chat's feed is drawn again with it.

import { afterEach, expect, it } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { Api } from '../src/api';
import { AppState } from '../src/app';
import { parseEvent, type FeedThinking, type HqcEvent, type Me } from '../src/proto';
import { rememberThinking } from '../src/theme';
import type { HubSocket } from '../src/ws';
import { Settings } from '../src/ui/Settings';
import { renderChat, setupChat } from './chat-harness';

let root: HTMLElement;
afterEach(() => {
  if (root) render(null, root);
  document.body.innerHTML = '';
  localStorage.clear();
});

const ME: Me = { id: 'u', email: 'me@example.com', personal_project_id: 'p', theme: 'warm', look: 'spacious', thinking: 'separate', project_sort: 'custom', new_session_project_id: null, quick_messages: [], reactions: [], agent_reactions: [], agent_reactions_enabled: true, task_tools: false, notify_requests: true, notify_questions: true, notify_finished: true, dictation_stop_phrase: '', models: [] };
const socket = { onState: () => {}, onRequests: () => {}, onCards: () => {}, onCardState: () => {}, onSummary: () => {}, start: () => {} } as unknown as HubSocket;
const hubApi = (me: Me) =>
  ({
    me: async () => me,
    projects: async () => [],
    archivedProjects: async () => [],
    allSessions: async () => [],
  }) as unknown as Api;

/** Waits for `fn`, up to a second: the hub's answer takes a few turns of the event loop. */
async function until(what: string, fn: () => boolean): Promise<void> {
  for (let i = 0; i < 100 && !fn(); i++) await act(() => new Promise((r) => setTimeout(r, 10)));
  expect(fn(), what).toBe(true);
}

it("the hub's value wins over the copy on this device, which then follows it", async () => {
  // The last thinking look applied here was Folded; the user picked Separate on another device.
  rememberThinking('folded');
  const app = new AppState(hubApi(ME), socket);
  // Before `/api/me` answers, the first paint is the copy's.
  expect(app.thinkingName()).toBe('folded');
  await app.init();
  expect(app.error).toBeNull();
  expect(app.thinkingName()).toBe('separate');
  // Broken storage is Separate.
  localStorage.setItem('hqc.thinking', 'open');
  expect(new AppState(hubApi(ME), socket).thinkingName()).toBe('separate');
});

it('Settings has a Thinking switch after the Look; a pick goes to the hub as `PATCH /api/me {thinking}`', async () => {
  const sent: { method?: string; url: string; body: unknown }[] = [];
  let me = ME;
  const fetchHub: typeof fetch = async (input, init) => {
    const body = JSON.parse(String(init?.body ?? 'null'));
    sent.push({ method: init?.method, url: String(input), body });
    me = { ...me, ...body };
    return new Response(JSON.stringify(me), { status: 200, headers: { 'content-type': 'application/json' } });
  };
  const app = new AppState(Object.assign(new Api('', fetchHub), { workers: async () => [], mcpServers: async () => ({ servers: [], local: [] }), skills: async () => [], me: async () => app.me! }), socket);
  app.me = ME;
  root = document.createElement('div');
  document.body.appendChild(root);
  await act(async () => render(<Settings app={app} section="appearance" />, root));
  const heads = [...root.querySelectorAll('.setting-label')].map((h) => h.textContent);
  expect(heads.slice(0, 3)).toEqual(['Theme', 'Look', 'Thinking']);
  const group = root.querySelector('[role=group][aria-label=Thinking]')!;
  const pick = (label: string) => [...group.querySelectorAll('button')].find((b) => b.textContent === label)!;
  expect([...group.querySelectorAll('button')].map((b) => [b.textContent, b.getAttribute('aria-pressed')])).toEqual([
    ['Separate', 'true'],
    ['Folded', 'false'],
    ['Hidden', 'false'],
  ]);
  await act(async () => pick('Folded').click());
  await until('the hub answered', () => app.thinkingName() === 'folded');
  expect(sent).toEqual([{ method: 'PATCH', url: '/api/me', body: { thinking: 'folded' } }]);
  // The one already on is not sent again.
  await act(async () => render(<Settings app={app} section="appearance" />, root));
  expect(pick('Folded').getAttribute('aria-pressed')).toBe('true');
  await act(async () => pick('Folded').click());
  expect(sent).toHaveLength(1);
  // A refusal is told under the switch, and the look stays.
  Object.assign(app.api, { setThinking: async () => Promise.reject(new Error('refused')) });
  await act(async () => pick('Separate').click());
  await until('the refusal', () => root.textContent!.includes('refused'));
  expect(app.thinkingName()).toBe('folded');
});

const WIRE = join(import.meta.dirname, '../../crates/hqc-proto/examples/wire');
const ev = (name: string, seq: number, patch: (e: any) => void = () => {}): HqcEvent => {
  const e = JSON.parse(readFileSync(join(WIRE, `${name}.json`), 'utf8'));
  e.seq = seq;
  e.session_id = 's1';
  e.ts = new Date(Date.parse('2026-10-22T10:00:00Z') + seq * 1000).toISOString();
  patch(e);
  return parseEvent(e);
};

it("the open chat's feed is drawn again when the thinking look changes", async () => {
  const history = [
    ev('event.agent.thinking', 1, (e) => (e.payload = { text: 'Planning.' })),
    ev('event.tool.call', 2, (e) => (e.payload = { call_id: 'c1', tool: 'Bash', args_preview: '{"command":"ls"}' })),
    ev('event.tool.result', 3, (e) => (e.payload = { ...e.payload, call_id: 'c1', error: false, result_preview: 'out' })),
    ev('event.agent.thinking', 4, (e) => (e.payload = { text: 'Checking.' })),
    ev('event.tool.call', 5, (e) => (e.payload = { call_id: 'c2', tool: 'Bash', args_preview: '{"command":"pwd"}' })),
    ev('event.tool.result', 6, (e) => (e.payload = { ...e.payload, call_id: 'c2', error: false, result_preview: 'out' })),
  ];
  const { app, api } = setupChat('idle', { history });
  Object.assign(api, { setThinking: async (thinking: FeedThinking) => ({ ...ME, thinking }) });
  app.me = ME;
  root = document.createElement('div');
  document.body.appendChild(root);
  await renderChat(app, root);
  const blocks = () => [...root.querySelectorAll('.feed-block')].map((b) => (b.querySelector('.tool-group') ? 'run' : b.querySelector('details.thinking') ? 'thinking' : '?'));
  expect(blocks()).toEqual(['thinking', 'run', 'thinking', 'run']);
  await act(async () => void (await app.setThinkingName('folded')));
  expect(blocks()).toEqual(['run']);
  await act(async () => void (await app.setThinkingName('separate')));
  expect(blocks()).toEqual(['thinking', 'run', 'thinking', 'run']);
  // Hidden (SPEC 0.392): no thinking at all, the calls around it one run.
  await act(async () => void (await app.setThinkingName('hidden')));
  expect(blocks()).toEqual(['run']);
  expect(root.querySelector('details.thinking, .thinking')).toBeNull();
  expect(root.textContent).not.toContain('Planning.');
});
