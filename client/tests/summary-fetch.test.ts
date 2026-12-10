// @vitest-environment happy-dom
// A summary of a session this page does not have (SPEC §6): a `session.summary` in a project the
// page knows fetches only that session; in another project, or in the `summary` of every session,
// the lists are fetched.

import { beforeEach, expect, it, vi } from 'vitest';
import type { Api } from '../src/api';
import { AppState } from '../src/app';
import type { Project, SessionInfo, SessionSummary } from '../src/proto';
import type { HubSocket } from '../src/ws';
import type { Me } from '../src/proto';

// A list that landed in one test is kept on the device and would be the next one's.
beforeEach(() => localStorage.clear());

const socket = { onState: () => {}, onRequests: () => {}, onCards: () => {}, onCardState: () => {}, onSummary: () => {}, start: () => {} } as unknown as HubSocket;
const project = { id: 'p1', name: 'boards', slug: 'boards', created_at: '2026-01-01T00:00:00Z' } as Project;
const info = (id: string, more: Partial<SessionInfo> = {}) =>
  ({ id, project_id: 'p1', title: 'from the hub', created_at: '2026-01-01T00:00:00Z', state: 'idle', queue_len: 0, unread: 0, last_seq: 1, last_read_seq: 1, archived: false, ...more }) as SessionInfo;
const summary = (id: string, more: Partial<SessionSummary> = {}): SessionSummary =>
  ({ session_id: id, project_id: 'p1', title: 'pushed', state: 'idle', queue_len: 0, unread: 0, last_seq: 1, last_read_seq: 1, ...more }) as SessionSummary;

function setup(session: (id: string) => Promise<SessionInfo>) {
  const api = {
    session: vi.fn(session),
    allSessions: vi.fn(async () => [] as SessionInfo[]),
    projects: vi.fn(async () => [project]),
    archivedProjects: vi.fn(async () => []),
  };
  const app = new AppState(api as unknown as Api, socket);
  app.me = { id: 'u', personal_project_id: 'p1' } as AppState['me'];
  app.projects.set('p1', project);
  return { app, api };
}

it('fetches only the session when its project is known', async () => {
  const { app, api } = setup(async (id) => info(id));
  app.mergeSummary([summary('s1')]);
  await vi.waitFor(() => expect(app.sessions.get('s1')?.title).toBe('from the hub'));
  expect(api.session).toHaveBeenCalledTimes(1);
  expect(api.session).toHaveBeenCalledWith('s1');
  expect(api.allSessions).not.toHaveBeenCalled();
});

it('fetches the lists for a summary of every session, whatever its projects', async () => {
  const { app, api } = setup(async (id) => info(id));
  app.mergeSummary([summary('s1'), summary('s2')], true);
  await vi.waitFor(() => expect(api.allSessions).toHaveBeenCalledTimes(1));
  expect(api.session).not.toHaveBeenCalled();
});

it('fetches the lists when the project is not known', async () => {
  const { app, api } = setup(async (id) => info(id));
  app.mergeSummary([summary('s1', { project_id: 'elsewhere' })]);
  await vi.waitFor(() => expect(api.allSessions).toHaveBeenCalledTimes(1));
  expect(api.session).not.toHaveBeenCalled();
});

it('fetches a session once at a time and merges the summary that came meanwhile after it', async () => {
  let land!: (s: SessionInfo) => void;
  const { app, api } = setup(() => new Promise<SessionInfo>((r) => (land = r)));
  app.mergeSummary([summary('s1', { title: 'first', state: 'running' })]);
  app.mergeSummary([summary('s1', { title: 'second', state: 'idle', last_seq: 5 })]);
  expect(api.session).toHaveBeenCalledTimes(1);
  land(info('s1', { title: 'older answer', state: 'running' }));
  await vi.waitFor(() => expect(app.sessions.get('s1')?.title).toBe('second'));
  expect(app.sessions.get('s1')?.last_seq).toBe(5);
  expect(api.session).toHaveBeenCalledTimes(1);
  expect(api.allSessions).not.toHaveBeenCalled();
});

it('does not roll back a session that came another way while its lone fetch was on its way', async () => {
  let fail!: (e: Error) => void;
  let listLand!: (l: SessionInfo[]) => void;
  const { app, api } = setup(() => new Promise<SessionInfo>((_, rej) => (fail = rej)));
  api.allSessions.mockImplementation(() => new Promise<SessionInfo[]>((r) => (listLand = r)));
  app.mergeSummary([summary('x', { state: 'running' })]);
  // Kept for after the fetch.
  app.mergeSummary([summary('x', { state: 'running', last_seq: 3 })]);
  // The socket reconnected: the whole summary names x, and the lists are fetched.
  app.mergeSummary([summary('x', { state: 'running', last_seq: 3 })], true);
  await vi.waitFor(() => expect(api.allSessions).toHaveBeenCalled());
  listLand([info('x', { state: 'idle', last_seq: 9 })]);
  await vi.waitFor(() => expect(app.sessions.get('x')?.state).toBe('idle'));
  // The fetch ends on the old connection.
  fail(new Error('offline'));
  await new Promise((r) => setTimeout(r, 20));
  expect(app.sessions.get('x')?.state).toBe('idle');
  expect(app.sessions.get('x')?.last_seq).toBe(9);
});

it('does not roll back a session this fetch did not add, when the fetch itself answers', async () => {
  let land!: (s: SessionInfo) => void;
  const { app } = setup(() => new Promise<SessionInfo>((r) => (land = r)));
  app.mergeSummary([summary('x', { title: 'first' })]);
  app.mergeSummary([summary('x', { title: 'old title', last_seq: 2 })]);
  // The reply to this client's own request put the session here, renamed.
  app.sessions.set('x', info('x', { title: 'renamed', last_seq: 4 }));
  land(info('x', { title: 'older answer' }));
  await new Promise((r) => setTimeout(r, 20));
  expect(app.sessions.get('x')?.title).toBe('renamed');
});

it('fetches the lists when the session it fetched has moved into a project the page does not know', async () => {
  const { app, api } = setup(async (id) => info(id, { project_id: 'elsewhere' }));
  app.mergeSummary([summary('s1')]);
  await vi.waitFor(() => expect(api.allSessions).toHaveBeenCalledTimes(1));
  expect(api.session).toHaveBeenCalledTimes(1);
});

/** An `AppState` that has taken its summaries from a socket's `onSummary`, as `init` wires it. */
async function wired() {
  const api = {
    me: vi.fn(async () => ({ id: 'u', email: 'u@example.com', personal_project_id: 'p1', theme: 'warm', look: 'spacious', thinking: 'separate', project_sort: 'custom', new_session_project_id: null, quick_messages: [], reactions: [], agent_reactions: [], agent_reactions_enabled: true, task_tools: false }) as Me),
    session: vi.fn(async (id: string) => info(id)),
    allSessions: vi.fn(async () => [] as SessionInfo[]),
    projects: vi.fn(async () => [project]),
    archivedProjects: vi.fn(async () => []),
  };
  let listener!: (list: SessionSummary[], whole: boolean) => void;
  const sock = { ...socket, onSummary: (fn: typeof listener) => (listener = fn) } as unknown as HubSocket;
  const app = new AppState(api as unknown as Api, sock);
  await app.init();
  api.allSessions.mockClear();
  return { app, api, deliver: listener };
}

it('through the socket, a summary of every session fetches the lists, a session.summary only the session', async () => {
  const { api, deliver } = await wired();
  deliver([summary('s1'), summary('s2')], true);
  await vi.waitFor(() => expect(api.allSessions).toHaveBeenCalledTimes(1));
  expect(api.session).not.toHaveBeenCalled();
  deliver([summary('s3')], false);
  await vi.waitFor(() => expect(api.session).toHaveBeenCalledWith('s3'));
  expect(api.allSessions).toHaveBeenCalledTimes(1);
});

/** Three projects: `pa` visited later than `pb`, `pc` with a session an agent started and the
 *  user never opened, newer than every visit; and the order Recent gives them. */
function recent(visit: (id: string) => Promise<string> = async () => '') {
  const { app, api } = setup(async (id) => info(id));
  const visitSession = vi.fn(visit);
  (api as Record<string, unknown>).visitSession = visitSession;
  app.projects.set('pa', { id: 'pa', name: 'a', slug: 'a', created_at: '2026-01-01T00:00:00Z' } as Project);
  app.projects.set('pb', { id: 'pb', name: 'b', slug: 'b', created_at: '2026-01-01T00:00:00Z' } as Project);
  app.sessions.set('sa', info('sa', { project_id: 'pa', updated_at: '2026-02-01T00:00:00Z', visited_at: '2026-02-02T00:00:00Z' }));
  app.sessions.set('sb', info('sb', { project_id: 'pb', updated_at: '2026-02-01T00:00:00Z', visited_at: '2026-02-01T00:00:00Z' }));
  app.projects.set('pc', { id: 'pc', name: 'c', slug: 'c', created_at: '2026-01-01T00:00:00Z' } as Project);
  app.sessions.set('sc', info('sc', { project_id: 'pc', created_at: '2026-03-01T00:00:00Z', updated_at: '2026-03-02T00:00:00Z' }));
  const order = () => app.sortedProjects('recent').filter((p) => p.id !== 'p1').map((p) => p.id);
  expect(order()).toEqual(['pa', 'pb', 'pc']);
  return { app, api, visitSession, order };
}

it('leaves Recent as it was when a summary brings a session a later updated_at', () => {
  const { app, order } = recent();
  app.mergeSummary([summary('sb', { project_id: 'pb', updated_at: '2026-02-09T00:00:00Z' })]);
  expect(order()).toEqual(['pa', 'pb', 'pc']);
  expect(app.sortedSessions('pb')[0].updated_at).toBe('2026-02-09T00:00:00Z');
});

it('puts a project on top of Recent when a summary brings its session a later visit, and not back for an older one', () => {
  const { app, order } = recent();
  app.mergeSummary([summary('sb', { project_id: 'pb', visited_at: '2026-02-03T00:00:00Z' })]);
  expect(order()).toEqual(['pb', 'pa', 'pc']);
  // Older than what is known, or none.
  app.mergeSummary([summary('sb', { project_id: 'pb', visited_at: '2026-02-01T00:00:00Z' })]);
  app.mergeSummary([summary('sb', { project_id: 'pb' })]);
  expect(order()).toEqual(['pb', 'pa', 'pc']);
  expect(app.sessions.get('sb')?.visited_at).toBe('2026-02-03T00:00:00Z');
});

it('compares visits as times, not as text: a later fraction of a second wins', () => {
  const { app, order } = recent();
  app.mergeSummary([summary('sa', { project_id: 'pa', visited_at: '2026-02-03T00:00:00Z' })]);
  expect(order()).toEqual(['pa', 'pb', 'pc']);
  app.mergeSummary([summary('sb', { project_id: 'pb', visited_at: '2026-02-03T00:00:00Z' })]);
  // As text 'Z' is after '.', so the known time would stay; as times 0.1 s later is later.
  app.mergeSummary([summary('sb', { project_id: 'pb', visited_at: '2026-02-03T00:00:00.1Z' })]);
  expect(app.sessions.get('sb')?.visited_at).toBe('2026-02-03T00:00:00.1Z');
  expect(order()).toEqual(['pb', 'pa', 'pc']);
});

it('leaves a session nobody opened out of Recent, however new it is', () => {
  const { app, order } = recent();
  app.mergeSummary([summary('sc', { project_id: 'pc', updated_at: '2026-04-01T00:00:00Z' })]);
  expect(order()).toEqual(['pa', 'pb', 'pc']);
  app.mergeSummary([summary('sc', { project_id: 'pc', visited_at: '2026-02-04T00:00:00Z' })]);
  expect(order()).toEqual(['pc', 'pa', 'pb']);
});

it('does not move a project back when a session read again answers with an older visit', async () => {
  const { app, api, order } = recent();
  (api as Record<string, unknown>).session = vi.fn(async () => info('sb', { project_id: 'pb', visited_at: '2026-02-01T00:00:00Z' }));
  app.mergeSummary([summary('sb', { project_id: 'pb', visited_at: '2026-02-03T00:00:00Z' })]);
  await app.refreshSession('sb');
  expect(order()).toEqual(['pb', 'pa', 'pc']);
});

it('puts a project on top of Recent when the visit the hub confirmed comes back', async () => {
  const { app, visitSession, order } = recent(async () => '2026-02-05T00:00:00Z');
  await app.visitSession('sb');
  expect(visitSession).toHaveBeenCalledWith('sb');
  expect(order()).toEqual(['pb', 'pa', 'pc']);
  expect(app.sessions.get('sb')?.visited_at).toBe('2026-02-05T00:00:00Z');
});

it('drops a visit the hub refused', async () => {
  const { app, order } = recent(async () => {
    throw new Error('offline');
  });
  await app.visitSession('sb');
  expect(order()).toEqual(['pa', 'pb', 'pc']);
});

it('lists the sessions of a project by their visit, then by when they were made, whatever their events', () => {
  const { app } = setup(async (id) => info(id));
  app.sessions.set('s1', info('s1', { created_at: '2026-02-01T00:00:00Z', updated_at: '2026-02-09T00:00:00Z' }));
  app.sessions.set('s2', info('s2', { created_at: '2026-02-02T00:00:00Z', updated_at: '2026-02-02T00:00:00Z' }));
  app.sessions.set('s3', info('s3', { created_at: '2026-01-01T00:00:00Z', visited_at: '2026-02-03T00:00:00Z' }));
  const ids = () => app.sortedSessions('p1').map((s) => s.id);
  expect(ids()).toEqual(['s3', 's2', 's1']);
  // Events move `updated_at` and leave the place.
  app.mergeSummary([summary('s1', { updated_at: '2026-02-20T00:00:00Z' })]);
  expect(ids()).toEqual(['s3', 's2', 's1']);
  // A visit moves the session up.
  app.mergeSummary([summary('s1', { visited_at: '2026-02-04T00:00:00Z' })]);
  expect(ids()).toEqual(['s1', 's3', 's2']);
});

it('keeps the session time when a summary names none', () => {
  const { app } = setup(async (id) => info(id));
  app.sessions.set('s1', info('s1', { updated_at: '2026-02-02T00:00:00Z' }));
  app.mergeSummary([summary('s1', { title: 'renamed' })]);
  expect(app.sessions.get('s1')?.title).toBe('renamed');
  expect(app.sessions.get('s1')?.updated_at).toBe('2026-02-02T00:00:00Z');
});

const moving = { to_worker_id: 'wk2', to_worker: 'Beta', path: '/w/b', step: 'copying' as const, bytes_done: 1, bytes_total: 4 };

it('keeps the move of a session from its summaries, and reads the session again when the move is gone', async () => {
  const { app, api } = setup(async (id) => info(id, { worker_id: 'wk2', title: 'on the new machine' }));
  app.sessions.set('s1', info('s1', { worker_id: 'wk1' }));
  app.mergeSummary([summary('s1', { move: moving })]);
  expect(app.sessions.get('s1')?.move).toEqual(moving);
  expect(api.session).not.toHaveBeenCalled();
  // A summary that still names it changes the progress only.
  app.mergeSummary([summary('s1', { move: { ...moving, step: 'starting' } })]);
  expect(app.sessions.get('s1')?.move?.step).toBe('starting');
  expect(api.session).not.toHaveBeenCalled();
  // The summary has no `worker_id`: its move over, the session says where it is now.
  app.mergeSummary([summary('s1')]);
  expect(app.sessions.get('s1')?.move).toBeUndefined();
  await vi.waitFor(() => expect(app.sessions.get('s1')?.worker_id).toBe('wk2'));
  expect(api.session).toHaveBeenCalledTimes(1);
});

it('reads the session again after the hub forgot its failed move', async () => {
  const { app, api } = setup(async (id) => info(id, { worker_id: 'wk2' }));
  (api as Record<string, unknown>).clearMove = vi.fn(async () => {});
  app.sessions.set('s1', info('s1', { worker_id: 'wk1', move: { ...moving, step: 'failed', failed_at: 'starting', error: 'no agent' } }));
  await app.clearMove('s1');
  expect((api as unknown as { clearMove: ReturnType<typeof vi.fn> }).clearMove).toHaveBeenCalledWith('s1');
  expect(app.sessions.get('s1')?.worker_id).toBe('wk2');
  expect(app.sessions.get('s1')?.move).toBeUndefined();
});
