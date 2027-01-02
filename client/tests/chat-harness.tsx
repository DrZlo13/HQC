// The chat screen over a fake hub, shared by chat.test.tsx (happy-dom) and
// chat-head.browser.test.tsx (a real browser): session s1 of project p1 on worker wk1, whose
// service session `sys` names the worker "drzlo-mac".

import { vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import type { Api, SessionPatch } from '../src/api';
import { AppState } from '../src/app';
import { noHistoryCache } from '../src/historycache';
import type {
  HeldBy,
  HqcEvent,
  PermissionMode,
  RoomMode,
  SessionInfo,
  SessionState,
  SlashCommand,
  SpawnedBy,
  SubagentHistory,
} from '../src/proto';
import type { HubSocket, SessionSubscriber } from '../src/ws';
import { Chat, type SessionsToggle } from '../src/ui/Chat';

export interface ChatSetupOptions {
  held_by?: HeldBy;
  /** The session's events the hub has; none by default. */
  history?: HqcEvent[];
  /** What the owner has read up to on any device; all of `history` by default. */
  last_read_seq?: number;
  commands?: string[];
  fetched?: string[];
  fetched_info?: SlashCommand[];
  spawned_by?: SpawnedBy;
  permission_mode?: PermissionMode;
  effective_permission_mode?: PermissionMode;
  /** SPEC 0.300: the session that answers this one's permission requests, and how many sessions
   *  give theirs to this one. */
  approver?: SessionInfo['approver'];
  approver_for?: number;
  subagents?: number;
  background_tasks?: number;
  foreground_calls?: string[];
  model?: string;
  paused_at?: string;
  room_mode?: RoomMode;
  provider?: SessionInfo['provider'];
  runtime?: string;
  acp_agent?: string;
  trigger?: SessionInfo['trigger'];
}

/** The app with session s1 in `state`; `onSubscribe` gets the open chat's subscription, what the
 *  hub sends it over the socket. */
export function setupChat(state: SessionState, opts: ChatSetupOptions = {}, onSubscribe?: (sub: SessionSubscriber) => void) {
  const history = opts.history ?? [];
  const last_seq = Math.max(7, ...history.map((e) => e.seq!));
  const api = {
    // GET /api/sessions/{id}: the session object with the commands the hub has by now, and
    // what the runtime says of each, which a list does not carry.
    session: vi.fn(async (): Promise<SessionInfo> => ({ ...info, commands: opts.fetched ?? opts.commands, command_info: opts.fetched_info })),
    events: vi.fn(async (_id: string, after: number) => {
      const events = history.filter((e) => e.seq! > after);
      return { events, invalid: [], maxSeq: Math.max(after, ...events.map((e) => e.seq!)), count: events.length };
    }),
    eventsBefore: vi.fn(async (_id: string, before = Number.MAX_SAFE_INTEGER, limit = 200) => {
      const found = history.filter((e) => e.seq! < before).slice(-limit);
      const seqs = found.map((e) => e.seq!);
      return { events: found, invalid: [], maxSeq: Math.max(0, ...seqs), minSeq: seqs[0], count: found.length };
    }),
    readCursor: vi.fn(async () => {}),
    // GET /api/schedules?session_id=
    schedules: vi.fn(async () => []),
    approve: vi.fn(async () => {}),
    takeover: vi.fn(async () => ({})),
    // PATCH /api/sessions/{id}: the hub stores the mode, the worker confirms it at once; the
    // model is stored as sent (`null`: the runtime's default).
    patchSession: vi.fn(async (_id: string, patch: SessionPatch) => ({
      ...info,
      permission_mode: patch.approver ? 'ask' : patch.permission_mode,
      effective_permission_mode: patch.approver ? 'ask' : patch.permission_mode,
      // SPEC 0.300: an approver is stored as given, found among the sessions; a mode clears it.
      approver: patch.approver
        ? { id: patch.approver, address: app.findSession(patch.approver)?.address ?? null, title: app.findSession(patch.approver)?.title ?? null }
        : null,
      model: patch.model === undefined ? info.model : (patch.model ?? undefined),
      // SPEC 0.144: the provider as the hub names it.
      provider:
        patch.provider_id === undefined
          ? info.provider
          : patch.provider_id
            ? { id: patch.provider_id, label: app.providers.find((p) => p.id === patch.provider_id)?.label ?? '' }
            : undefined,
      // SPEC 0.148: the browser as stored.
      browser: patch.browser === undefined ? info.browser : patch.browser || undefined,
    })),
    // POST /api/sessions/{id}/fork: the new session.
    forkSession: vi.fn(async () => ({ ...info, id: 's2', title: 'test 12 (fork)', last_seq: 4, last_read_seq: 4 })),
    // POST /api/sessions/{id}/background.
    background: vi.fn(async () => {}),
    // POST /api/sessions/{id}/tasks/{task_id}/stop.
    stopTask: vi.fn(async () => {}),
    mcpReconnect: vi.fn(async (_id: string, _server: string) => {}),
    // POST /api/sessions/{id}/tasks/{task_id}/long_run_notes.
    longRunNotes: vi.fn(async () => {}),
    // POST /api/sessions/{id}/trigger/url and DELETE /api/sessions/{id}/trigger.
    newTriggerUrl: vi.fn(async () => ({ hook_url: 'https://hub.example.net/worker/hook/hqct_new' })),
    disarmTrigger: vi.fn(async () => {}),
    // POST /api/sessions/{id}/inputs/{event_id}/withdraw and /now.
    withdrawInput: vi.fn(async () => {}),
    inputNow: vi.fn(async () => true),
    // POST /api/sessions/{id}/stop, /pause, /resume, /restart.
    stop: vi.fn(async () => {}),
    pauseSession: vi.fn(async () => {}),
    resumeSession: vi.fn(async () => {}),
    restartSession: vi.fn(async () => {}),
    // GET /api/sessions/{id}/subagents/{task_id}/history: nothing done yet unless a test says.
    subagentHistory: vi.fn(
      async (_id: string, _task: string, _after?: string): Promise<SubagentHistory> => ({ events: [], truncated: false }),
    ),
    sessions: vi.fn(async () => []),
    projects: vi.fn(async () => []),
    workspaces: vi.fn(async () => [
      {
        id: 'w1',
        project_id: 'p1',
        worker_id: 'wk1',
        path: '/Users/me/work/hqc',
        label: '',
        kind: 'dir',
        mirror_enabled: true,
        created_at: '2026-10-20T10:00:00Z',
      },
    ]),
  };
  const socket = {
    onState: () => () => {},
    subscribe: (_id: string, sub: SessionSubscriber) => {
      onSubscribe?.(sub);
      // The hub has no backfill to send: the events a test sends are live ones.
      sub.onSubscribed?.();
      return () => {};
    },
    // It answers at once: nothing was on its way.
    ping: (fn: () => void) => (fn(), true),
  } as unknown as HubSocket;
  // No user signs in to the fake hub: the device keeps no history, as under happy-dom, which has
  // no IndexedDB (a real browser's copy would wait for the user before the chat opens).
  const app = new AppState(api as unknown as Api, socket, noHistoryCache);
  app.conn = 'open';
  app.upToDate = true;
  const info: SessionInfo = {
    id: 's1',
    project_id: 'p1',
    workspace_id: 'w1',
    worker_id: 'wk1',
    cwd: '.',
    title: 'test 12',
    slug: 'test-12',
    state,
    queue_len: 0,
    unread: 0,
    last_seq,
    last_read_seq: opts.last_read_seq ?? last_seq,
    archived: false,
    created_at: '2026-10-24T19:47:00Z',
    updated_at: '2026-10-24T19:47:00Z',
    system: false,
    held_by: opts.held_by,
    provider: opts.provider,
    runtime: opts.runtime,
    acp_agent: opts.acp_agent,
    commands: opts.commands,
    spawned_by: opts.spawned_by,
    permission_mode: opts.permission_mode,
    effective_permission_mode: opts.effective_permission_mode,
    approver: opts.approver,
    approver_for: opts.approver_for,
    subagents: opts.subagents,
    background_tasks: opts.background_tasks,
    foreground_calls: opts.foreground_calls,
    model: opts.model,
    paused_at: opts.paused_at,
    room_mode: opts.room_mode,
    trigger: opts.trigger,
  };
  app.sessions.set('s1', info);
  app.sessions.set('sys', { ...info, id: 'sys', title: 'drzlo-mac', system: true, workspace_id: undefined, held_by: undefined, state: 'idle' });
  return { api, app };
}

/** Renders the chat of s1 into `root`, in the document already (a test's measures may read it
 *  while the chat opens), and waits for its first page. */
export async function renderChat(
  app: AppState,
  root: HTMLElement,
  { phone = false, sessions, focusSeq }: { phone?: boolean; sessions?: SessionsToggle; focusSeq?: number } = {},
) {
  // History over REST and the workspaces load inside act, so the effects of the renders
  // they cause run before the test looks.
  await act(async () => {
    render(<Chat app={app} sessionId="s1" phone={phone} focusSeq={focusSeq} sessions={sessions} />, root);
    await new Promise((r) => setTimeout(r, 50));
  });
  // On a loaded machine the effect that opens the chat now and then runs only as the act ends,
  // and the first page then lands after it: it is waited for here, and drawn (a page that never
  // comes, a little longer).
  if (!app.chat('s1').loaded)
    for (let i = 0; i < 20; i++) {
      await act(async () => void (await new Promise((r) => setTimeout(r, 10))));
      if (app.chat('s1').loaded) break;
    }
}
