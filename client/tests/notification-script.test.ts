// The page script of the macOS app's notifications (macos/Sources/HQC/NotificationScript.swift)
// run against a fake page: which events it posts as cards and which it leaves out. SPEC 0.300: a
// session whose permission requests go to an approver is quiet about them, the owner gets the
// request when it is handed to him and a note when an approver stopped the session. A session the
// user muted posts only what asks for something and is not in the Dock badge; one marked unread
// again (its unread count up, its last seq the same) posts nothing.

import { afterEach, describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import vm from 'node:vm';

const SWIFT = readFileSync(join(import.meta.dirname, '../../macos/Sources/HQC/NotificationScript.swift'), 'utf8');
/** The script as the page gets it: the Swift string without its escapes. */
const SOURCE = SWIFT.slice(SWIFT.indexOf('static let source = """') + 'static let source = """'.length).split('\n        """')[0].replace(/\\\\/g, '\\');

const S1 = '0199f3a2-7c10-7000-8000-000000000001';
const ROOM = '0199f3a2-7c10-7000-8000-000000000009';
const REVIEWER = { session_id: '0199f3a2-7c10-7000-8000-000000000002', address: 'ops/approver' };
const OPTIONS = [
  { id: 'allow', label: 'Allow once', canonical: 'once' },
  { id: 'deny', label: 'Deny', canonical: 'deny' },
];

type Posted = Record<string, unknown>;
type Ev = Record<string, unknown>;

/** The script on a fake page: `events` are what `GET /api/sessions/<id>/events` gives. */
/** `inRoom`: the session is an agent of a room, whose mute the owner sets, not the agent's.
 *  `me`: what `GET /api/me` answers; or it fails, with an error status or no answer at all. */
function page(events: Ev[], room = false, muted = false, inRoom?: { muted: boolean }, me: Ev | 'refused' | 'offline' = {}) {
  const posted: Posted[] = [];
  const badges: number[] = [];
  const handler = { postMessage: (m: Posted) => posted.push(m) };
  const listeners: ((m: { data: unknown }) => void)[] = [];
  class Native {
    addEventListener(type: string, fn: (m: { data: unknown }) => void) {
      if (type === 'message') listeners.push(fn);
    }
  }
  const json = (v: unknown) => ({ ok: true, json: async () => v });
  const sandbox: Record<string, unknown> = {
    location: { hash: '', href: 'http://hqc.test/' },
    URL,
    TextEncoder,
    Request: class {},
    console,
    fetch: async (url: string) => {
      if (url === '/api/me') {
        if (me === 'offline') throw new TypeError('offline');
        return me === 'refused' ? { ok: false, json: async () => ({ error: 'unavailable' }) } : json(me);
      }
      if (url.startsWith('/api/sessions/')) return json({ events });
      if (url.startsWith('/api/sessions') && inRoom) return json({ sessions: [{ id: S1, room_id: ROOM }, { id: ROOM, room_mode: 'council' }] });
      if (url.startsWith('/api/sessions')) return json({ sessions: [{ id: S1, ...(room ? { room_mode: 'council' } : {}) }] });
      return json({ projects: [{ id: 'p1', name: 'Ops', color: 'blue', is_personal: false }] });
    },
    addEventListener: () => {},
    WebSocket: Native,
    webkit: { messageHandlers: { hqcNotify: handler, hqcChrome: { postMessage: (m: Posted) => 'badge' in m && badges.push(m.badge as number) } } },
  };
  sandbox.window = sandbox;
  vm.runInNewContext(SOURCE, sandbox);
  const socket = new (sandbox.WebSocket as new (url: string) => object)('wss://hqc.test/api/ws');
  void socket;
  const send = (f: unknown) => listeners.forEach((l) => l({ data: JSON.stringify(f) }));
  const summary = (unread: number, last_seq: number) => ({
    session_id: S1,
    project_id: 'p1',
    title: 'Deploy notes',
    state: 'idle',
    queue_len: 0,
    unread,
    last_seq,
    last_read_seq: 0,
    ...(muted ? { muted_at: '2026-12-09T08:00:00Z' } : {}),
  });
  const roomSummary = () => ({
    session_id: ROOM,
    project_id: 'p1',
    title: 'Council',
    state: 'idle',
    queue_len: 0,
    unread: 0,
    last_seq: 1,
    last_read_seq: 1,
    ...(inRoom?.muted ? { muted_at: '2026-12-09T08:00:00Z' } : {}),
  });
  return {
    badges,
    // The baseline, then the session's unread count and last seq change (by default both grow):
    // the script reads the events.
    async run(next: [number, number] = [1, 9]) {
      send({ type: 'summary', sessions: [summary(0, 3), ...(inRoom ? [roomSummary()] : [])] });
      await tick();
      send({ type: 'session.summary', session: summary(...next) });
      await tick();
      return posted.filter((m) => 'session_id' in m);
    },
  };
}
const tick = () => new Promise((r) => setTimeout(r, 30));
const event = (seq: number, type: string, payload: Ev, extra: Ev = {}): Ev => ({
  session_id: S1,
  event_id: `e${seq}`,
  seq,
  ts: '2026-11-30T10:00:00Z',
  author: { kind: 'agent', id: S1 },
  type,
  payload,
  ...extra,
});
const request = (seq: number, extra: Ev = {}) =>
  event(seq, 'approval.request', { request_id: 'req-2', tool: 'Bash', description: 'rm -rf /tmp/build', args_preview: '{"command":"rm -rf /tmp/build"}', options: OPTIONS, ...extra });

afterEach(() => void 0);

describe('the notification script of the macOS app', () => {
  it('posts the card of an ordinary permission request, with Allow and Deny', async () => {
    const posted = await page([request(5)]).run();
    expect(posted).toHaveLength(1);
    expect(posted[0]).toMatchObject({ type: 'approval.request', tool: 'Bash', request_id: 'req-2', allow_option: 'allow', deny_option: 'deny', tag: `${S1}:req-2` });
  });

  it('posts nothing for a request an approver has', async () => {
    expect(await page([request(5, { approver: REVIEWER })]).run()).toEqual([]);
  });

  it('posts nothing for the request the hub gives an approver as a message, nor for its reply', async () => {
    const posted = await page([
      event(5, 'peer.message', { from_session_id: S1, text: 'Decide this', mode: 'send', approval: { session_id: S1, request_id: 'req-2' } }),
      event(6, 'agent.message', { text: 'Allowed it', final: true, approval_turn: true }),
    ]).run();
    expect(posted).toEqual([]);
  });

  it('a room\'s post is posted, the request to an approver in a room is not', async () => {
    const post = (extra: Ev) => event(5, 'peer.message', { from_session_id: S1, text: 'Decide this', mode: 'send', ...extra });
    expect(await page([post({})], true).run()).toHaveLength(1);
    expect(await page([post({ approval: { session_id: S1, request_id: 'req-2' } })], true).run()).toEqual([]);
  });

  it('still posts the final reply of an ordinary turn', async () => {
    const posted = await page([event(6, 'agent.message', { text: 'Done', final: true })]).run();
    expect(posted).toHaveLength(1);
    expect(posted[0]).toMatchObject({ type: 'agent.message', body: 'Done' });
  });

  it('posts the card of a request handed to the owner, built from the event\'s own request', async () => {
    const posted = await page([
      request(5, { approver: REVIEWER }),
      event(
        6,
        'approval.handover',
        { request_id: 'req-2', why: 'declined', note: 'Your call.', approver: REVIEWER, request: { tool: 'Bash', description: 'rm -rf /tmp/build', args_preview: '{"command":"rm -rf /tmp/build"}', options: OPTIONS } },
        { author: { kind: 'system' } },
      ),
    ]).run();
    expect(posted).toHaveLength(1);
    expect(posted[0]).toMatchObject({
      type: 'approval.request',
      tool: 'Bash',
      body: 'rm -rf /tmp/build',
      request_id: 'req-2',
      allow_option: 'allow',
      deny_option: 'deny',
      tag: `${S1}:req-2`,
    });
  });

  it('posts a note when an approver stopped the session, naming the call', async () => {
    const posted = await page([
      request(5, { approver: REVIEWER }),
      event(6, 'approval.response', { request_id: 'req-2', option_id: 'deny', by: 'approver', approver: REVIEWER, stopped: true }, { author: { kind: 'system' } }),
    ]).run();
    expect(posted).toHaveLength(1);
    expect(posted[0]).toMatchObject({ type: 'approval.response', body: 'ops/approver stopped Deploy notes: Bash rm -rf /tmp/build' });
  });

  it('says a subagent\'s request was denied, not that the session stopped', async () => {
    const posted = await page([
      request(5, { approver: REVIEWER, subagent: { task_id: 'a1', description: 'Fix power nets' } }),
      event(6, 'approval.response', { request_id: 'req-2', option_id: 'deny', by: 'approver', approver: REVIEWER, stopped: true }, { author: { kind: 'system' } }),
    ]).run();
    expect(posted[0]).toMatchObject({ body: 'ops/approver denied Bash of subagent "Fix power nets" in Deploy notes' });
  });

  it('posts nothing for an approver\'s allow or its denial with text', async () => {
    const posted = await page([
      request(5, { approver: REVIEWER }),
      event(6, 'approval.response', { request_id: 'req-2', option_id: 'allow', by: 'approver', approver: REVIEWER }, { author: { kind: 'system' } }),
      event(7, 'approval.response', { request_id: 'req-3', option_id: 'deny', by: 'approver', approver: REVIEWER, message: 'No' }, { author: { kind: 'system' } }),
    ]).run();
    expect(posted).toEqual([]);
  });

  it('posts a muted session\'s request, not its reply, its room post or its system line', async () => {
    expect(await page([request(5)], false, true).run()).toHaveLength(1);
    expect(await page([event(6, 'agent.message', { text: 'Done', final: true })], false, true).run()).toEqual([]);
    const post = event(5, 'peer.message', { from_session_id: S1, text: 'Hello', mode: 'send' });
    expect(await page([post], true, true).run()).toEqual([]);
    expect(await page([event(7, 'system', { code: 'input_rejected', text: 'Not sent' })], false, true).run()).toEqual([]);
    const handed = await page(
      [event(6, 'approval.handover', { request_id: 'req-2', why: 'declined', approver: REVIEWER, request: { tool: 'Bash', description: 'ls', options: OPTIONS } }, { author: { kind: 'system' } })],
      false,
      true,
    ).run();
    expect(handed).toHaveLength(1);
    const stopped = await page(
      [event(6, 'approval.response', { request_id: 'req-2', option_id: 'deny', by: 'approver', approver: REVIEWER, stopped: true }, { author: { kind: 'system' } })],
      false,
      true,
    ).run();
    expect(stopped).toHaveLength(1);
  });

  it('leaves a muted session out of the Dock badge', async () => {
    const open = page([event(6, 'agent.message', { text: 'Done', final: true })]);
    await open.run();
    expect(open.badges.at(-1)).toBe(1);
    const muted = page([event(6, 'agent.message', { text: 'Done', final: true })], false, true);
    await muted.run();
    expect(muted.badges.length).toBeGreaterThan(0);
    expect(Math.max(...muted.badges)).toBe(0);
  });

  it('posts nothing for a session marked unread again: the unread count up, the last seq the same', async () => {
    const open = page([event(3, 'agent.message', { text: 'Done', final: true })]);
    expect(await open.run([1, 3])).toEqual([]);
    expect(open.badges.at(-1)).toBe(1);
  });

  it('a room agent\'s system line follows the mute of its room: not posted muted, posted otherwise', async () => {
    const rejected = [event(7, 'system', { code: 'input_rejected', text: 'Not sent' })];
    expect(await page(rejected, false, false, { muted: true }).run()).toEqual([]);
    expect(await page(rejected, false, false, { muted: false }).run()).toHaveLength(1);
  });

  it('leaves out the kind of notices the user turned off, and shows all when /api/me fails', async () => {
    const events = [
      request(5),
      event(6, 'approval.handover', { request_id: 'req-3', why: 'declined', approver: REVIEWER, request: { tool: 'Bash', description: 'ls', options: OPTIONS } }, { author: { kind: 'system' } }),
      event(7, 'approval.response', { request_id: 'req-2', option_id: 'deny', by: 'approver', approver: REVIEWER, stopped: true }, { author: { kind: 'system' } }),
      event(8, 'clarify.request', { request_id: 'req-4', questions: [{ id: 'q', text: 'Which port?' }] }),
      event(9, 'agent.message', { text: 'Done', final: true }),
      event(10, 'peer.message', { from_session_id: S1, text: 'Hello', mode: 'send' }),
      event(11, 'system', { code: 'input_rejected', text: 'Not sent' }),
    ];
    // A handover is posted as the request it hands over.
    const requests = ['approval.request', 'approval.request', 'approval.response'];
    const questions = ['clarify.request'];
    const finished = ['agent.message', 'peer.message'];
    const posted = async (me: Ev | 'refused' | 'offline') => (await page(events, true, false, undefined, me).run()).map((m) => String(m.type)).sort();
    const on = { notify_requests: true, notify_questions: true, notify_finished: true };
    const all = [...requests, ...questions, ...finished, 'system'].sort();
    expect(await posted(on)).toEqual(all);
    expect(await posted({ ...on, notify_requests: false })).toEqual([...questions, ...finished, 'system'].sort());
    expect(await posted({ ...on, notify_questions: false })).toEqual([...requests, ...finished, 'system'].sort());
    expect(await posted({ ...on, notify_finished: false })).toEqual([...requests, ...questions, 'system'].sort());
    expect(await posted('refused')).toEqual(all);
    expect(await posted('offline')).toEqual(all);
  });
});
