import { describe, expect, it } from 'vitest';
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import {
  isKnownType,
  parseApiError,
  parseArtifact,
  parseArtifactUrl,
  parseCandidateList,
  parseDirList,
  parseEnrollConfirmed,
  parseEnrollInfo,
  parseEvent,
  parseEventPage,
  parseOwnMessages,
  parseFavorite,
  parseMarkedUnread,
  parseMuted,
  parseFrame,
  parseInputResponse,
  parseMe,
  parseProject,
  parseProjectList,
  parseRequestList,
  parseSchedule,
  parseScheduleList,
  parsePushMessage,
  parseSearchPage,
  parseFilePage,
  parseServerFrame,
  parseSessionInfo,
  parseMoveSize,
  parseSessionOrder,
  parseSubagentHistory,
  parseUsageReport,
  parseSummary,
  parseVapidKey,
  parseWorkspace,
  parseWorkspaceConflict,
  parseWorkspaceInspection,
  parseWorkspaceList,
  parseWorkspacePermissions,
  parseWorkspaceRuleList,
  ProtoError,
  type ClientFrame,
} from '../src/proto';

const WIRE = join(import.meta.dirname, '../../crates/hqc-proto/examples/wire');
const files = readdirSync(WIRE).filter((f) => f.endsWith('.json'));
const load = (f: string): unknown => JSON.parse(readFileSync(join(WIRE, f), 'utf8'));

describe('examples/wire', () => {
  it('parses the context and cache fields of a usage', () => {
    const ev = parseEvent(load('event.usage.json'));
    expect(ev.type === 'usage' && [ev.payload.context_tokens, ev.payload.context_limit, ev.payload.cache_ttl_s]).toEqual([329000, 967000, 3600]);
  });

  it('reads the move of a session to another machine, the field of a summary too', () => {
    const going = parseSessionInfo(load('api.session.move.json'));
    expect(going.move).toMatchObject({ to_worker: expect.any(String), step: expect.stringMatching(/^(waiting|copying|starting)$/) });
    const failed = parseSessionInfo(load('api.session.move.failed.json'));
    expect(failed.move).toMatchObject({ step: 'failed', failed_at: 'copying', error: expect.stringContaining('already at') });
    expect(parseSessionInfo(load('api.session.json')).move).toBeUndefined();
    // A step this build does not know is no move; a null field is none.
    const base = load('api.session.json') as object;
    expect(parseSessionInfo({ ...base, move: { ...failed.move, step: 'unpacking' } }).move).toBeUndefined();
    expect(parseSessionInfo({ ...base, move: null }).move).toBeUndefined();
    expect(() => parseSessionInfo({ ...base, move: { ...failed.move, path: 5 } })).toThrow();
    const sum = load('client.session.summary.json') as { session: object };
    expect(parseServerFrame({ ...sum, session: { ...sum.session, move: failed.move } })).toMatchObject({ session: { move: { step: 'failed', failed_at: 'copying' } } });
  });

  it('reads the size of a move', () => {
    expect(parseMoveSize({ transcript_bytes: 690, folder_bytes: 67 })).toEqual({ transcript_bytes: 690, folder_bytes: 67 });
    expect(() => parseMoveSize({ transcript_bytes: 690 })).toThrow();
  });

  it('has the files the client depends on', () => {
    expect(files).toContain('event.approval.request.json');
    expect(files).toContain('event.unknown.json');
    expect(files.length).toBeGreaterThan(20);
  });

  for (const f of files.filter((f) => f.startsWith('event.'))) {
    it(`parses ${f}`, () => {
      const raw = load(f) as { type: string };
      const ev = parseEvent(raw);
      if (f === 'event.unknown.json') {
        expect(ev.type).toBe('unknown');
        expect(ev.type === 'unknown' && ev.wire_type).toBe(raw.type);
      } else {
        expect(isKnownType(raw.type)).toBe(true);
        expect(ev.type).toBe(raw.type);
        // `event.<type>.json`, or a variant `event.<type>.<variant>.json`.
        expect(f.startsWith(`event.${ev.type}.`)).toBe(true);
        expect(f.slice(`event.${ev.type}.`.length)).toMatch(/^([a-z_]+\.)?json$/);
      }
    });
  }

  it('reads session.model, null for the default and never left out', () => {
    expect(parseFrame(load('hub.session.model.default.json')).payload.model).toBeNull();
    expect(() => parseFrame({ id: 'x', type: 'session.model', payload: { session_id: 's' } })).toThrow();
  });

  it('reads a reply an interrupt cut off (SPEC 0.161)', () => {
    const ev = parseEvent(load('event.agent.message.interrupted.json'));
    expect(ev.type === 'agent.message' && ev.payload.interrupted).toBe(true);
    const plain = parseEvent(load('event.agent.message.json'));
    expect(plain.type === 'agent.message' && plain.payload.interrupted).toBeUndefined();
  });

  it('reads the timers of subagents.live and schedules.live (SPEC 0.169)', () => {
    const live = parseEvent(load('event.subagents.live.json'));
    if (live.type !== 'subagents.live') throw new Error('type');
    expect(live.payload.agents.map((a) => [a.kind, a.due_in_ms])).toEqual([
      ['agent', undefined],
      ['agent', undefined],
      ['monitor', undefined],
      ['wakeup', 270000],
      ['cron', 41000],
    ]);
    const sch = parseEvent(load('event.schedules.live.json'));
    if (sch.type !== 'schedules.live') throw new Error('type');
    expect(sch.payload.schedules).toEqual([
      expect.objectContaining({ due_in_ms: 754000, at: '2026-10-22T10:12:34Z', cron: undefined, timezone: 'Europe/Moscow' }),
      expect.objectContaining({ due_in_ms: 82800000, cron: '0 9 * * *', at: undefined }),
    ]);
  });

  it('reads the images of tool.result (SPEC 0.180), none when absent', () => {
    const r = parseEvent(load('event.tool.result.images.json'));
    expect(r.type === 'tool.result' && r.payload.artifact_ids).toEqual(['0199f3a2-7c10-7000-8000-0000000000f3']);
    const plain = parseEvent(load('event.tool.result.json'));
    expect(plain.type === 'tool.result' && plain.payload.artifact_ids).toEqual([]);
  });

  it('reads the patch of tool.result, none when absent', () => {
    const r = parseEvent(load('event.tool.result.patch.json'));
    expect(r.type === 'tool.result' && r.payload.patch).toEqual({
      added: 2,
      removed: 1,
      cut: true,
      hunks: [{ old_start: 12, new_start: 12, lines: [' fn main() {', '-    run();', '+    let config = load();', '+    run(config);', ' }'] }],
    });
    const plain = parseEvent(load('event.tool.result.json'));
    expect(plain.type === 'tool.result' && plain.payload.patch).toBeUndefined();
  });

  it('reads side questions and their answers, the stored question and the request (SPEC 0.232)', () => {
    const q = parseEvent(load('event.side.question.json'));
    expect(q.type === 'side.question' && q.payload.text).toBe('Which file are you editing right now?');
    const a = parseEvent(load('event.side.answer.json'));
    expect(a.type === 'side.answer' && [a.payload.question, a.payload.text, a.payload.error]).toEqual([
      q.event_id,
      'It is editing `src/main.rs`.',
      undefined,
    ]);
    const e = parseEvent(load('event.side.answer.error.json'));
    expect(e.type === 'side.answer' && [e.payload.text, e.payload.error]).toEqual([undefined, 'Side question cancelled']);
    expect(parseInputResponse(load('api.side_question.json')).event_id).toBe(q.event_id);
    expect((load('api.side_question.request.json') as { text: string }).text).toBe(q.type === 'side.question' ? q.payload.text : '');
    expect(parseFrame(load('hub.session.side_question.history.json')).type).toBe('session.side_question');
  });

  it('reads the text answer of approval.response (T26)', () => {
    const ev = parseEvent(load('event.approval.response.message.json'));
    expect(ev.type === 'approval.response' && ev.payload.message).toBe('Leave the root alone, look only at ~/work/hqc');
    const plain = parseEvent(load('event.approval.response.json'));
    expect(plain.type === 'approval.response' && plain.payload.message).toBeUndefined();
  });

  for (const f of files.filter((f) => f.startsWith('hub.') || f.startsWith('worker.'))) {
    it(`parses frame ${f}`, () => {
      const raw = load(f) as { type: string };
      expect(parseFrame(raw).type).toBe(raw.type);
    });
  }

  // /api/ws frames (hqc_proto::client_frame): what the client sends must be exactly the
  // example, what the hub sends must parse into the matching frame.
  const CLIENT_TO_HUB: Record<string, ClientFrame> = {
    'client.subscribe.json': {
      type: 'subscribe',
      session_id: '0199f3a2-7c10-7000-8000-000000000001',
      after_seq: 41,
    },
    'client.unsubscribe.json': { type: 'unsubscribe', session_id: '0199f3a2-7c10-7000-8000-000000000001' },
    'client.subscribe_summary.json': { type: 'subscribe_summary' },
    'client.prepare_session.json': {
      type: 'prepare_session',
      project_id: '0199f3a2-7c10-7000-8000-000000000002',
      session: { workspace_id: '0199f3a2-7c10-7000-8000-000000000003', cwd: 'net', model: 'opus', auto_approve: false },
    },
    'client.unprepare_session.json': { type: 'unprepare_session' },
    'client.ping.json': { type: 'ping' },
  };
  for (const [f, frame] of Object.entries(CLIENT_TO_HUB)) {
    it(`sends ${f}`, () => expect(frame).toEqual(load(f)));
  }

  for (const f of files.filter((f) => f.startsWith('client.') && !(f in CLIENT_TO_HUB))) {
    it(`parses hub frame ${f}`, () => {
      const raw = load(f) as { type: string };
      const frame = parseServerFrame(raw);
      expect(frame.type).toBe(raw.type);
    });
  }

  it('reads summary, session.summary and delivery as the hub sends them', () => {
    const s = parseServerFrame(load('client.summary.json'));
    expect(s.type === 'summary' && s.sessions[0]).toMatchObject({ state: 'waiting', unread: 2, last_read_seq: 40 });
    const one = parseServerFrame(load('client.session.summary.json'));
    expect(one.type === 'session.summary' && one.session.title).toBe('hqc: run the tests');
    const d = parseServerFrame(load('client.delivery.json'));
    expect(d).toMatchObject({ type: 'delivery', seq: 42, delivery: 'delivered' });
    expect(d.type === 'delivery' && d.joined).toBeFalsy();
    // Into the turn already running (SPEC §17.2): the frame says so, and so does the message.
    const j = parseServerFrame(load('client.delivery.joined.json'));
    expect(j).toMatchObject({ type: 'delivery', seq: 44, delivery: 'delivered', joined: true, joined_after: 46 });
    // The owner took the message back (SPEC 0.219).
    const w = parseServerFrame(load('client.delivery.withdrawn.json'));
    expect(w).toMatchObject({ type: 'delivery', seq: 50, delivery: 'withdrawn' });
    const m = parseEvent(load('event.user.message.joined.json'));
    expect(m.type === 'user.message' && m.payload.joined).toBe(true);
    const plain = parseEvent(load('event.user.message.json'));
    expect(plain.type === 'user.message' && plain.payload.joined).toBeFalsy();
  });

  // REST bodies (hqc_proto::api).
  it('reads the list order (T50)', () => {
    const o = parseSessionOrder(load('api.session_order.json'));
    expect(o).toEqual(load('api.session_order.request.json'));
    expect(parseSessionOrder({ mode: 'alphabetical', session_ids: [] }).mode).toBe('state');
    expect(() => parseSessionOrder({ mode: 'custom', session_ids: [1] })).toThrow();
    // Sections (SPEC 0.280): none in an older reply; a bad one is an error.
    expect(parseSessionOrder({ mode: 'state', session_ids: [] }).sections).toEqual([]);
    expect(() => parseSessionOrder({ mode: 'state', session_ids: [], sections: [{ id: 'a', name: 'x', session_ids: [2] }] })).toThrow();
  });

  it('reads the session object', () => {
    const s = parseSessionInfo(load('api.session.json'));
    expect(s).toMatchObject({ title: 'hqc: run the tests', state: 'running', unread: 1, archived: false });
    expect(s.system).toBe(false);
    // The worker's service session (T17, SPEC §10.2).
    const sys = parseSessionInfo(load('api.session.system.json'));
    expect(sys).toMatchObject({ system: true, title: 'home-mac', state: 'waiting' });
    expect(sys.workspace_id).toBeUndefined();
    // T27: the runtime's slash commands; absent until a process reported them.
    expect(s.commands).toEqual(['compact', 'context', 'review', 'code-review']);
    expect(sys.commands).toBeUndefined();
    // T34: the session that started it with hqc_spawn.
    expect(s.spawned_by).toEqual({ session_id: '0199f3a2-7c10-7000-8000-000000000002', address: 'hqc/planner' });
    expect(sys.spawned_by).toBeUndefined();
    expect(() => parseSessionInfo({ ...(load('api.session.json') as object), commands: [1] })).toThrow();
    // SPEC 0.162: the same commands with what the runtime says of each.
    expect(s.command_info?.[0]).toEqual({
      name: 'compact',
      description: 'Clear conversation history but keep a summary in context. Optional: /compact [instructions for summarization]',
      argument_hint: '<optional custom summarization instructions>',
    });
    expect(s.command_info?.[3]).toEqual({ name: 'code-review', description: undefined, argument_hint: undefined });
    expect(sys.command_info).toBeUndefined();
    expect(() => parseSessionInfo({ ...(load('api.session.json') as object), command_info: [{ description: 'x' }] })).toThrow();
    // T50: when it was archived; absent for a live one.
    expect(parseSessionInfo(load('api.session.archived.json'))).toMatchObject({ archived: true, archived_at: '2026-11-01T22:45:00Z' });
    expect(s.archived_at).toBeUndefined();
    const one = parseServerFrame(load('client.session.summary.json'));
    const usage = parseEvent(load('event.usage.json'));
    expect(usage.type === 'usage' && [usage.payload.cost_usd, usage.payload.session_cost_usd]).toEqual([0.0123, 0.4567]);
    // SPEC 0.68: the subagents the agent runs now, in the session and its summary; absent is 0.
    expect(s.subagents).toBe(2);
    expect(sys.subagents).toBeUndefined();
    expect(one.type === 'session.summary' && one.session.subagents).toBe(2);
    // SPEC 0.104: the background tasks the runtime lists, in the session and its summary.
    expect(s.background_tasks).toBe(1);
    expect(sys.background_tasks).toBeUndefined();
    expect(one.type === 'session.summary' && one.session.background_tasks).toBe(1);
    // SPEC 0.374: every subagent and task has its long-run notes off, in the session and its summary.
    expect(s.background_quiet).toBe(true);
    expect(sys.background_quiet).toBeUndefined();
    expect(one.type === 'session.summary' && one.session.background_quiet).toBe(true);
    // SPEC 0.125: the calls the agent runs in the foreground, in the session and its summary.
    expect(s.foreground_calls).toEqual(['toolu_01FoCFY4DmUbVxXAembc44PX']);
    expect(sys.foreground_calls).toBeUndefined();
    expect(one.type === 'session.summary' && one.session.foreground_calls).toEqual(['toolu_01FoCFY4DmUbVxXAembc44PX']);
    // SPEC 0.179: what the agent waits on, in the session and its summary; an unknown kind is none.
    const retrying = { kind: 'retrying', attempt: 3, max_retries: 10, retry_delay_ms: 8000, error_status: 529 };
    expect(s.activity).toEqual(retrying);
    expect(sys.activity).toBeUndefined();
    expect(one.type === 'session.summary' && one.session.activity).toEqual(retrying);
    expect(parseSessionInfo({ ...(load('api.session.json') as object), activity: { kind: 'dreaming' } }).activity).toBeUndefined();
    expect(parseSessionInfo({ ...(load('api.session.json') as object), activity: { kind: 'thinking', estimated_tokens: 40 } }).activity).toEqual({
      kind: 'thinking',
      estimated_tokens: 40,
    });
    const writing = { kind: 'writing', tool: 'Bash', estimated_tokens: 40 };
    expect(parseSessionInfo({ ...(load('api.session.json') as object), activity: writing }).activity).toEqual(writing);
    const retry = parseEvent(load('event.subagents.live.retry.json'));
    expect(retry.type === 'subagents.live' && retry.payload.agents[0].retry).toEqual({ attempt: 2, max_retries: 10, retry_delay_ms: 4000 });
    const kept = parseEvent(load('event.system.model_not_switched.json'));
    expect(kept.type === 'system' && kept.payload.model).toBe('claude-opus-5-5');
    // SPEC 0.218: the goal of a `/goal`, with what its end says it took.
    const goal = parseEvent(load('event.system.goal.json'));
    expect(goal.type === 'system' && goal.payload.goal).toEqual({
      condition: 'all tests in packages/api pass',
      state: 'met',
      reason: 'The last run of npm test in packages/api passed all 214 tests.',
      checks: 3,
      duration_ms: 54786,
      tokens: 918,
    });
    const odd = load('event.system.goal.json') as any;
    odd.payload.goal = { condition: 'c', state: 'paused' };
    expect(parseEvent(odd).type === 'system' && (parseEvent(odd) as any).payload.goal).toEqual({
      condition: 'c',
      state: 'unknown',
    });
    // SPEC 0.346: a secret the agent shared, named and with its purpose, never its value.
    const shared = parseEvent(load('event.system.secret_shared.json'));
    expect(shared.type === 'system' && shared.payload.shared_secret).toEqual({
      secret_id: '0199f3a2-7c10-7000-8000-000000000134',
      name: 'db_pass',
      purpose: 'the password of the new database user',
    });
    const retraction = parseEvent(load('event.retraction.json'));
    expect(retraction.type === 'retraction' && retraction.payload.event_ids).toEqual([
      '0199f3a2-7c10-7000-8000-000000000113',
      '0199f3a2-7c10-7000-8000-000000000114',
    ]);
    const compacted = parseEvent(load('event.system.context_compacted.json'));
    expect(compacted.type === 'system' && [compacted.payload.trigger, compacted.payload.pre_tokens, compacted.payload.post_tokens]).toEqual([
      'auto',
      165000,
      12400,
    ]);
    // Favorites: the user's, in the session and its summary; absent is not a favorite.
    expect(s.favorite_at).toBe('2026-10-22T09:30:00Z');
    expect(sys.favorite_at).toBeUndefined();
    // Mutes: the user's, in the session object and its summary; the replies of the two PUTs.
    expect(s.muted_at).toBe('2026-10-23T18:05:00Z');
    expect(sys.muted_at).toBeUndefined();
    expect(one.type === 'session.summary' && one.session.muted_at).toBe('2026-10-23T18:05:00Z');
    expect(parseMuted({ muted_at: '2026-12-09T08:00:00Z' })).toBe('2026-12-09T08:00:00Z');
    expect(() => parseMuted({})).toThrow();
    expect(parseMarkedUnread({ last_read_seq: 6, unread: 1 })).toEqual({ last_read_seq: 6, unread: 1 });
    expect(() => parseMarkedUnread({ last_read_seq: 6 })).toThrow();
    expect(one.type === 'session.summary' && one.session.favorite_at).toBe('2026-10-22T09:30:00Z');
    // SPEC 0.160: paused while its turn runs, in the session and its summary; absent: not paused.
    expect(s.paused_at).toBe('2026-10-22T10:00:01Z');
    expect(sys.paused_at).toBeUndefined();
    expect(one.type === 'session.summary' && one.session.paused_at).toBe('2026-10-22T10:00:01Z');
    // The session's time in its summary, so the orders by it follow an open page.
    expect(one.type === 'session.summary' && one.session.updated_at).toBe('2026-10-22T10:00:02Z');
    // The model of `agent`; absent: the runtime's default.
    expect(s.model).toBe('sonnet');
    expect(sys.model).toBeUndefined();
    const sum =(load('client.session.summary.json') as { session: Record<string, unknown> }).session;
    for (const k of ['project_id', 'title', 'state', 'queue_len', 'unread', 'last_seq', 'last_read_seq']) {
      expect((s as unknown as Record<string, unknown>)[k], k).toEqual(sum[k]);
    }
  });

  it('reads a room and the room of its member session', () => {
    const room = parseSessionInfo(load('api.session.room.json'));
    expect(room).toMatchObject({ room_mode: 'council', room_id: undefined, worker_id: undefined, workspace_id: undefined });
    const member = parseSessionInfo(load('api.session.room.member.json'));
    expect(member).toMatchObject({ room_id: room.id, room_mode: undefined, title: 'opus', model: 'opus' });
    expect(parseSessionInfo({ ...(load('api.session.room.json') as object), room_mode: 'conversation' }).room_mode).toBe('conversation');
    // A mode this build does not know is none; an ordinary session has neither.
    expect(parseSessionInfo({ ...(load('api.session.room.json') as object), room_mode: 'debate' }).room_mode).toBeUndefined();
    const s = parseSessionInfo(load('api.session.json'));
    expect([s.room_mode, s.room_id]).toEqual([undefined, undefined]);
  });

  it('reads the other REST bodies', () => {
    expect(parseEventPage(load('api.events.json')).last_seq).toBe(43);
    expect(parseOwnMessages(load('api.own_messages.json')).map((m) => [m.seq, m.cut])).toEqual([[2, undefined], [31, true]]);
    const h = parseSubagentHistory(load('api.subagent_history.json'));
    expect(h.events.map((e) => [e.type, e.seq])).toEqual([
      ['tool.call', undefined],
      ['tool.result', undefined],
    ]);
    expect(h.truncated).toBe(false);
    expect(h.continues).toBe(true);
    // A page that continues carries no task; a whole page does (worker.result.subagent_history).
    expect(h.task).toBeUndefined();
    const task = 'Check the power nets of the import.';
    expect(parseSubagentHistory({ ...(load('api.subagent_history.json') as object), task }).task).toBe(task);
    const sp = parseSearchPage(load('api.search.json'));
    expect(sp.results.map((h) => [h.address, h.seq, h.archived])).toEqual([
      ['hqc/hqc-run-the-tests', 42, false],
      ['personal/migration-plan', undefined, true],
    ]);
    expect(sp.next_cursor).toBeTruthy();
    expect(sp.results.map((h) => h.session_hits)).toEqual([3, 1]);
    expect(sp.also).toEqual(['migrations', 'migrate']);
    expect(sp.counts!.all).toEqual({ hits: 24, sessions: 2 });
    expect(sp.counts!.command.hits).toBe(4);
    // A later page has neither.
    expect(parseSearchPage({ results: [] })).toEqual({ results: [], next_cursor: undefined, also: [], counts: undefined });
    const input = parseInputResponse(load('api.input.json'));
    expect(input.client_op_id).toBe((load('api.input.request.json') as { client_op_id: string }).client_op_id);
    expect(parseApiError(load('api.error.json')).error).toBe('request_closed');
    expect(parseVapidKey(load('api.vapid.json'))).toMatch(/^B/);
    expect(parseVapidKey({ public_key: null })).toBeNull();
    const push = parsePushMessage(load('api.push.json'));
    expect(push.payload?.type).toBe(push.type);
    expect(push.payload?.session_id).toBe(push.session_id);
    const sub = load('api.push.subscribe.json') as { endpoint: string; keys: Record<string, string> };
    expect(Object.keys(sub.keys).sort()).toEqual(['auth', 'p256dh']);
  });

  it('reads projects, workspaces, folders and the conflict body (T14)', () => {
    const p = parseProject(load('api.project.json'));
    expect(p).toMatchObject({ name: 'hqc', is_personal: false, color: 'plum' });
    expect(p.icon).toEqual({ kind: 'image', url: `/api/projects/${p.id}/icon?v=9f86d081884c7d65` });
    const list = parseProjectList(load('api.projects.json'));
    expect(list.map((x) => x.is_personal)).toEqual([true, false]);
    expect(list[0].default_workspace_id).toBeUndefined();
    // T49: no icon, the letters; an unknown color or icon kind does not break the list.
    expect(list[0]).toMatchObject({ color: 'slate', icon: undefined });
    // Favorites: the user's; the reply of PUT .../favorite.
    expect([p.favorite_at, list[0].favorite_at]).toEqual(['2026-10-24T08:00:00Z', undefined]);
    expect(parseFavorite({ favorite_at: '2026-10-24T08:00:00Z' })).toBe('2026-10-24T08:00:00Z');
    expect(() => parseFavorite({})).toThrow();
    // An archived project: only in the list of `?archived=1`, with since when.
    expect(list.map((x) => x.archived_at)).toEqual([undefined, undefined]);
    expect(parseProjectList(load('api.projects.archived.json'))[0]).toMatchObject({ name: '99bot_ng', archived_at: '2026-11-09T18:20:00Z' });
    const odd = parseProject({ ...(load('api.project.json') as object), color: 'mauve', icon: { kind: 'svg', value: 'x' } });
    expect(odd).toMatchObject({ color: 'teal', icon: undefined });
    expect(parseMe(load('api.me.json')).theme).toBe('contrast');
    expect(parseMe({ ...(load('api.me.json') as object), theme: undefined }).theme).toBe('warm');
    // The look: Spacious from a hub before it and for a value this build does not know.
    expect(parseMe(load('api.me.json')).look).toBe('compact');
    expect(parseMe({ ...(load('api.me.json') as object), look: undefined }).look).toBe('spacious');
    expect(parseMe({ ...(load('api.me.json') as object), look: 'dense' }).look).toBe('spacious');
    // The thinking look: Separate from a hub before it and for a value this build does not know.
    expect(parseMe(load('api.me.json')).thinking).toBe('folded');
    expect(parseMe({ ...(load('api.me.json') as object), thinking: undefined }).thinking).toBe('separate');
    expect(parseMe({ ...(load('api.me.json') as object), thinking: 'open' }).thinking).toBe('separate');
    // The limit bar's threshold: the hub's; none from a hub before it (the chat takes 70).
    expect(parseMe(load('api.me.json')).limit_notice_percent).toBe(90);
    expect(parseMe({ ...(load('api.me.json') as object), limit_notice_percent: undefined }).limit_notice_percent).toBeUndefined();
    // The project bar's order: Custom from a hub before it and for a value this build does not
    // know.
    expect(parseMe(load('api.me.json')).project_sort).toBe('recent');
    expect(parseMe({ ...(load('api.me.json') as object), project_sort: undefined }).project_sort).toBe('custom');
    expect(parseMe({ ...(load('api.me.json') as object), project_sort: 'Name' }).project_sort).toBe('custom');
    // The project a new session is quick-started in: null before one is picked and from a hub
    // before it.
    expect(parseMe(load('api.me.json')).new_session_project_id).toBe('0199f3a2-7c10-7000-8000-0000000000d1');
    expect(parseMe({ ...(load('api.me.json') as object), new_session_project_id: undefined }).new_session_project_id).toBeNull();
    expect(parseMe({ ...(load('api.me.json') as object), new_session_project_id: null }).new_session_project_id).toBeNull();
    // The user's own quick messages: none from a hub before them.
    expect(parseMe(load('api.me.json')).quick_messages).toEqual(['What is going on?', 'Merge']);
    expect(parseMe({ ...(load('api.me.json') as object), quick_messages: undefined }).quick_messages).toEqual([]);
    const w = parseWorkspace(load('api.workspace.json'));
    expect(p.default_workspace_id).toBe(w.id);
    expect(w).toMatchObject({ project_id: p.id, kind: 'dir', label: 'home-mac', repository: 'https://github.com/DrZlo13/hqc' });
    expect(parseWorkspaceList(load('api.workspaces.json'))).toEqual([w]);
    // T45: a clone's state and error; a hub before T45 sends no state.
    expect(w).toMatchObject({ state: 'ready', created_by_hqc: false });
    expect(parseWorkspace(load('api.workspace.clone.json'))).toMatchObject({
      kind: 'clone',
      created_by_hqc: true,
      state: 'failed',
      error: 'git clone failed: fatal: Could not read from remote repository.',
    });
    // T46: a worktree names its origin and branch.
    const clone = parseWorkspace(load('api.workspace.clone.json'));
    expect(parseWorkspace(load('api.workspace.worktree.json'))).toMatchObject({
      kind: 'worktree',
      origin_workspace_id: clone.id,
      branch: 'hqc/fix-backlight',
      state: 'creating',
    });
    expect(w.origin_workspace_id).toBeUndefined();
    // T47: the worktree of a spawned session, marked once its sessions are archived.
    expect(parseWorkspace(load('api.workspace.ephemeral.json'))).toMatchObject({
      kind: 'worktree',
      origin_workspace_id: clone.id,
      branch: 'hqc/session-7',
      ephemeral: true,
      marked_for_deletion: true,
    });
    expect(w).toMatchObject({ ephemeral: false, marked_for_deletion: false, missing: false });
    // SPEC 0.282: a folder gone from its worker.
    expect(parseWorkspace(load('api.workspace.missing.json'))).toMatchObject({ kind: 'worktree', created_by_hqc: true, missing: true });
    const { state: _, ...old } = load('api.workspace.json') as Record<string, unknown>;
    expect(parseWorkspace(old).state).toBe('ready');
    expect(parseWorkspace({ ...old, state: 'moving' }).state).toBe('unknown');
    expect(parseWorkspaceInspection(load('api.workspace.inspect.json'))).toEqual({
      git: true,
      dirty: ['src/panel.rs', 'notes.txt'],
      dirty_count: 2,
      unpushed: [{ branch: 'hqc/fix-backlight', commits: 3 }],
    });
    expect(parseDirList(load('api.dirs.json')).map((d) => d.name)).toEqual(['cad', 'hqc']);
    expect(parseWorkspaceConflict(load('api.workspace.conflict.json'))).toEqual({
      existing_workspace_id: w.id,
      existing_project_id: p.id,
      existing_path: w.path,
    });
    expect(parseWorkspaceConflict(load('api.error.json'))).toBeNull();
    expect(parseArtifact(load('api.artifact.json'))).toMatchObject({ kind: 'image', name: 'screen.png', size: 48213 });
    expect(parseArtifact(load('api.artifact.json')).public_url).toBeUndefined();
    // SPEC 0.209: a published `site` and its public link.
    expect(parseArtifact(load('api.artifact.site.json'))).toMatchObject({
      kind: 'site',
      public_url: 'https://view.example.net/5f1c8e0a9b2d4c6e8f0a1b3c5d7e9f21/',
    });
    expect(parseArtifactUrl(load('api.artifact.url.json')).url).toMatch(/^https:\/\/artifacts\./);
    // T15: candidates for the import from Claude Code; a mirrored workspace.
    expect(parseCandidateList(load('api.candidates.json')).map((c) => c.sessions_count)).toEqual([3, 41]);
    expect(w.mirror_enabled).toBe(false);
    expect(parseWorkspace({ ...(load('api.workspace.json') as object), mirror_enabled: true }).mirror_enabled).toBe(true);
    const s = parseSessionInfo(load('api.session.json'));
    expect(s).toMatchObject({ workspace_id: w.id, cwd: '.' });
    const req = load('api.session.request.json') as { workspace_id: string };
    expect(req.workspace_id).toBe(w.id);
    // T19: enrollment that replaces a worker.
    expect(parseEnrollInfo(load('api.enroll.info.json')).replaceable).toEqual([]);
    const info = parseEnrollInfo(load('api.enroll.info.replace.json'));
    expect(info.replaceable.map((r) => [r.name, r.status, r.sessions_count])).toEqual([
      ['home-mac-old', 'offline', 7],
      ['llm-server', 'revoked', 0],
    ]);
    expect(parseEnrollConfirmed(load('api.enroll.confirm.json')).replaced).toBeUndefined();
    const c = parseEnrollConfirmed(load('api.enroll.confirm.replace.json'));
    expect(c.replaced).toBe('home-mac-old');
    expect((load('api.enroll.confirm.replace.request.json') as { replace_worker_id: string }).replace_worker_id).toBe(
      c.worker_id,
    );
  });

  it('parses every example file', () => {
    const unhandled = files.filter(
      (f) => !['event.', 'hub.', 'worker.', 'client.', 'api.'].some((p) => f.startsWith(p)),
    );
    expect(unhandled).toEqual([]);
  });
});

describe('tolerance (SPEC §4)', () => {
  const approval = load('event.approval.request.json') as any;

  it('reads unknown enum values as unknown', () => {
    const e = structuredClone(approval);
    e.payload.options[0].canonical = 'allow_forever';
    const ev = parseEvent(e);
    expect(ev.type === 'approval.request' && ev.payload.options[0].canonical).toBe('unknown');

    const h = structuredClone(approval);
    h.payload.policy_hint = 'audit';
    const hev = parseEvent(h);
    expect(hev.type === 'approval.request' && hev.payload.policy_hint).toBe('unknown');
    h.payload.policy_hint = null;
    const nev = parseEvent(h);
    expect(nev.type === 'approval.request' && nev.payload.policy_hint).toBeUndefined();

    const s = structuredClone(load('event.status.json')) as any;
    s.payload.state = 'hibernating';
    const st = parseEvent(s);
    expect(st.type === 'status' && st.payload.state).toBe('unknown');
  });

  it('ignores unknown payload fields and accepts null for optional ones', () => {
    const e = structuredClone(approval);
    e.payload.extra = { anything: 1 };
    e.payload.expires_at = null;
    const ev = parseEvent(e);
    expect(ev.type === 'approval.request' && ev.payload.expires_at).toBeUndefined();
  });

  it('reads the header and option descriptions of a question, absent ones too', () => {
    const e = structuredClone(load('event.clarify.request.json')) as any;
    e.payload.questions[0].header = 'Focus';
    e.payload.questions[0].option_descriptions = ['axum + Postgres hub work', ''];
    delete e.payload.questions[1].header;
    delete e.payload.questions[1].option_descriptions;
    const ev = parseEvent(e);
    if (ev.type !== 'clarify.request') throw new Error('not a clarify.request');
    expect(ev.payload.questions[0]).toMatchObject({
      header: 'Focus',
      option_descriptions: ['axum + Postgres hub work', ''],
    });
    expect(ev.payload.questions[1].header).toBeUndefined();
    expect(ev.payload.questions[1].option_descriptions).toBeUndefined();
  });

  it('rejects a known type with a wrong payload', () => {
    const e = structuredClone(approval);
    delete e.payload.options;
    expect(() => parseEvent(e)).toThrow(ProtoError);
  });

  it('turns a bad event on the client socket into event.invalid, not an exception', () => {
    const e = structuredClone(approval);
    e.payload.tool = 5;
    const f = parseServerFrame({ type: 'event', event: e });
    expect(f.type).toBe('event.invalid');
  });

  it('ignores unknown server frames', () => {
    expect(parseServerFrame({ type: 'presence' }).type).toBe('other');
  });

  it('rejects unknown worker frames (frames are strict)', () => {
    expect(() => parseFrame({ id: 'x', type: 'session.dance', payload: {} })).toThrow(ProtoError);
  });
});

// Every REST example (`api.*.json`, SPEC §6) is read here by the client's parser, or named as a
// body the client only sends, one api.ts checks inline, or one of the worker's (enrollment). A new
// example fails until it is listed.
type ApiUse = ((v: unknown) => unknown) | 'sent' | 'inline' | 'worker';
const API_EXAMPLES: Record<string, ApiUse> = {
  'api.artifact.json': parseArtifact,
  'api.artifact.site.json': parseArtifact,
  'api.artifact.url.json': parseArtifactUrl,
  'api.candidates.json': parseCandidateList,
  'api.card.press.request.json': 'sent',
  'api.dirs.json': parseDirList,
  'api.enroll.confirm.json': parseEnrollConfirmed,
  'api.enroll.confirm.replace.json': parseEnrollConfirmed,
  'api.enroll.confirm.replace.request.json': 'sent',
  'api.enroll.confirm.request.json': 'sent',
  'api.enroll.info.json': parseEnrollInfo,
  'api.enroll.info.replace.json': parseEnrollInfo,
  'api.enroll.json': 'worker',
  'api.enroll.poll.json': 'worker',
  'api.enroll.poll.replace.json': 'worker',
  'api.enroll.poll.request.json': 'worker',
  'api.enroll.request.json': 'worker',
  'api.enroll.request.machine.json': 'worker',
  'api.error.json': parseApiError,
  'api.events.json': parseEventPage,
  'api.input.json': parseInputResponse,
  'api.input.request.json': 'sent',
  'api.input.request.reaction.json': 'sent',
  'api.me.json': parseMe,
  'api.me.patch.request.json': 'sent',
  'api.own_messages.json': parseOwnMessages,
  'api.project.json': parseProject,
  'api.project.patch.request.json': 'sent',
  'api.project.request.json': 'sent',
  'api.project_order.request.json': 'sent',
  'api.projects.archived.json': parseProjectList,
  'api.projects.json': parseProjectList,
  'api.push.json': parsePushMessage,
  'api.push.subscribe.json': 'sent',
  'api.requests.json': parseRequestList,
  'api.room.request.json': 'sent',
  'api.schedule.json': parseSchedule,
  'api.schedule.patch.request.json': 'sent',
  'api.schedule.request.json': 'sent',
  'api.schedules.json': parseScheduleList,
  'api.search.json': parseSearchPage,
  'api.files.json': parseFilePage,
  'api.mcp_reconnect.request.json': 'sent',
  'api.secret.json': 'inline',
  'api.secret.request.json': 'sent',
  'api.secret.request.key.json': 'sent',
  'api.secret.value.json': 'inline',
  'api.session.archived.json': parseSessionInfo,
  'api.session.json': parseSessionInfo,
  'api.session.move.failed.json': parseSessionInfo,
  'api.session.move.json': parseSessionInfo,
  'api.session.request.json': 'sent',
  'api.session.room.json': parseSessionInfo,
  'api.session.room.member.json': parseSessionInfo,
  'api.session.system.json': parseSessionInfo,
  'api.session.trigger.json': parseSessionInfo,
  'api.session.vscode.json': parseSessionInfo,
  'api.session.worktree.request.json': 'sent',
  'api.session_order.json': parseSessionOrder,
  'api.session_order.request.json': 'sent',
  'api.side_question.json': parseInputResponse,
  'api.side_question.request.json': 'sent',
  'api.subagent_history.json': parseSubagentHistory,
  'api.usage.json': parseUsageReport,
  'api.vapid.json': parseVapidKey,
  'api.vault.json': 'inline',
  'api.workspace.clone.json': parseWorkspace,
  'api.workspace.clone.request.json': 'sent',
  'api.workspace.conflict.json': (v) => parseWorkspaceConflict(v) ?? fail('not a workspace_conflict'),
  'api.workspace.ephemeral.json': parseWorkspace,
  'api.workspace.import.request.json': 'sent',
  'api.workspace.inspect.json': parseWorkspaceInspection,
  'api.workspace.json': parseWorkspace,
  'api.workspace.keys.json': 'inline',
  'api.workspace.missing.json': parseWorkspace,
  'api.workspace.patch.mirror.request.json': 'sent',
  'api.workspace.patch.request.json': 'sent',
  'api.workspace.permissions.json': parseWorkspacePermissions,
  'api.workspace.request.json': 'sent',
  'api.workspace.rules.json': parseWorkspaceRuleList,
  'api.workspace.rules.request.json': 'sent',
  'api.workspace.worktree.json': parseWorkspace,
  'api.workspace.worktree.request.json': 'sent',
  'api.workspaces.json': parseWorkspaceList,
};

function fail(why: string): never {
  throw new Error(why);
}

describe('examples/wire api', () => {
  it('lists every REST example', () => {
    expect(Object.keys(API_EXAMPLES).sort()).toEqual(files.filter((f) => f.startsWith('api.')).sort());
  });

  for (const [f, use] of Object.entries(API_EXAMPLES)) {
    if (typeof use === 'function') it(`parses ${f}`, () => expect(use(load(f))).toBeTruthy());
  }

  it('reads the trigger of a session and of its summary; a kind this build does not know is a hook (SPEC 0.354)', () => {
    const s = parseSessionInfo(load('api.session.trigger.json'));
    expect(s.trigger).toEqual({ kind: 'hook', cron: '0 9 * * 1-5', timezone: 'Europe/Berlin', next_run: '2026-12-14T08:00:00Z', running: false });
    expect(parseSessionInfo(load('api.session.json')).trigger).toBeUndefined();
    const wire = (load('api.session.trigger.json') as { trigger: Record<string, unknown> }).trigger;
    const sum = parseSummary({ session_id: 's', project_id: 'p', title: 't', state: 'idle', queue_len: 0, unread: 0, last_seq: 0, last_read_seq: 0, trigger: { ...wire, kind: 'mail', running: true } });
    expect(sum.trigger).toEqual({ kind: 'hook', cron: '0 9 * * 1-5', timezone: 'Europe/Berlin', next_run: '2026-12-14T08:00:00Z', running: true });
  });

  it('reads the marks the hub writes into a stored input and a log line\'s level', () => {
    const m = parseEvent(load('event.user.message.joined.json'));
    expect(m.type === 'user.message' && [m.payload.joined, m.payload.joined_after, m.payload.human]).toEqual([true, 46, undefined]);
    const h = parseEvent(load('event.user.message.human.json'));
    expect(h.type === 'user.message' && h.payload.human).toBe(true);
    // SPEC 0.303: a reaction to a piece of an agent's text is read as it came; a field of another
    // shape is none, the message an ordinary one.
    const r = parseEvent(load('event.user.message.reaction.json'));
    expect(r.type === 'user.message' && r.payload.reaction).toEqual({ emoji: '👌', meaning: 'Noted: do not remind me of it again, I remember', quiet: true, seq: 42, quote: 'the migration is idempotent', at: 120, len: 24 });
    for (const bad of [
      { emoji: '', seq: 42, quote: 'q', at: 1, len: 1 },
      { emoji: '👍', seq: -1, quote: 'q', at: 1, len: 1 },
      { emoji: '👍', seq: 42, quote: 7, at: 1, len: 1 },
      { emoji: '👍', seq: 42, quote: 'q', len: 1 },
      { emoji: '👍', seq: 42, quote: 'q', at: 1 },
      { emoji: '👍', seq: 42, quote: 'q', at: 1, len: -2 },
      'x',
    ]) {
      const e = load('event.user.message.reaction.json') as { payload: Record<string, unknown> };
      e.payload.reaction = bad;
      const m = parseEvent(e);
      expect(m.type === 'user.message' && [m.payload.reaction, m.payload.text]).toEqual([undefined, '> the migration is idempotent\n\n👌 — Noted: do not remind me of it again, I remember']);
    }
    // SPEC 0.306: any emoji of the owner's list reads; one stored before the lists has no meaning.
    const custom = load('event.user.message.reaction.json') as { payload: Record<string, unknown> };
    custom.payload.reaction = { emoji: '🤡', meaning: 'Clownish', quiet: false, seq: 42, quote: 'q', at: 1, len: 1 };
    const c = parseEvent(custom);
    expect(c.type === 'user.message' && c.payload.reaction).toEqual({ emoji: '🤡', meaning: 'Clownish', quiet: false, seq: 42, quote: 'q', at: 1, len: 1 });
    custom.payload.reaction = { emoji: '🤡', seq: 42, quote: 'q', at: 1, len: 1 };
    const old = parseEvent(custom);
    expect(old.type === 'user.message' && old.payload.reaction).toEqual({ emoji: '🤡', meaning: '', quiet: false, seq: 42, quote: 'q', at: 1, len: 1 });
    // SPEC 0.354: a run of the session's trigger.
    const t = parseEvent(load('event.user.message.trigger.json'));
    expect(t.type === 'user.message' && [t.payload.trigger_id, t.payload.schedule_id]).toEqual(['019b1c2e-5b00-7000-8000-00000000d001', undefined]);
    const p = parseEvent(load('event.peer.message.joined.json'));
    expect(p.type === 'peer.message' && [p.payload.joined, p.payload.joined_after]).toEqual([true, 49]);
    const l = parseEvent(load('event.system.worker_log.json'));
    expect(l.type === 'system' && [l.payload.code, l.payload.level]).toEqual(['worker_log', 'warn']);
  });
});
