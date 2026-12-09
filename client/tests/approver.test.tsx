// @vitest-environment happy-dom
// SPEC 0.300: a session whose permission requests go to another session of the owner (the
// approver). The wire shapes; a request at the approver as no card and a line saying the agent
// waits for it; the card a handed-over request becomes, with why above its buttons; the result
// line of an approver's answer; the Requests page, which lists only the owner's requests; the
// header's pill and "Approver for N sessions"; and the picker behind "Approver…".

import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { Api } from '../src/api';
import { parseEvent, parseRequestList, parseSessionInfo, type HqcEvent } from '../src/proto';
import { Timeline } from '../src/timeline';
import { ForeignRequest } from '../src/ui/requests';
import type { SessionSubscriber } from '../src/ws';
import { renderChat, setupChat, type ChatSetupOptions } from './chat-harness';

const WIRE = join(import.meta.dirname, '../../crates/hqc-proto/examples/wire');
const load = (name: string): any => JSON.parse(readFileSync(join(WIRE, `${name}.json`), 'utf8'));
const ev = (name: string, seq: number, patch: (e: any) => void = () => {}): HqcEvent => {
  const e = load(name);
  e.seq = seq;
  e.session_id = 's1';
  patch(e);
  return parseEvent(e);
};

const APPROVER = '0199f3a2-7c10-7000-8000-000000000002';
const REVIEWER = { session_id: APPROVER, address: 'ops/approver' };

/** The request the hub gave to the approver: no handover yet. */
const atApprover = (seq: number, patch: (e: any) => void = () => {}) =>
  ev('event.approval.request.approver', seq, (e) => {
    delete e.payload.handover;
    e.ts = new Date(Date.now() - 5_000).toISOString();
    patch(e);
  });
const handover = (seq: number, patch: (e: any) => void = () => {}) =>
  ev('event.approval.handover', seq, (e) => ((e.payload.request_id = 'req-2'), patch(e)));
const answered = (seq: number, patch: (e: any) => void = () => {}) =>
  ev('event.approval.response.approver', seq, (e) => ((e.payload.stopped = undefined), (e.payload.option_id = 'allow'), patch(e)));
const call = (seq: number) => ev('event.tool.call', seq, (e) => (e.payload.tool = 'Bash'));

let root: HTMLElement;
let subscriber: SessionSubscriber | undefined;
afterEach(() => {
  if (root) render(null, root);
  document.body.innerHTML = '';
  localStorage.clear();
  vi.unstubAllGlobals();
});

function setup(state: Parameters<typeof setupChat>[0], opts: ChatSetupOptions = {}) {
  const made = setupChat(state, opts, (sub) => (subscriber = sub));
  // The approver is a session of the owner, in a project of its own.
  made.app.projects.set('p1', { id: 'p1', name: 'Ops', slug: 'ops', description: '', is_personal: false, color: 'blue', quick_messages: [], created_at: '2026-10-20T10:00:00Z' });
  const s1 = made.app.sessions.get('s1')!;
  made.app.sessions.set(APPROVER, { ...s1, id: APPROVER, title: 'Reviewer', slug: 'approver', state: 'idle' });
  made.app.sessions.set('s3', { ...s1, id: 's3', title: 'Deploy notes', slug: 'deploy-notes', state: 'idle' });
  made.app.sessions.set('s4', { ...s1, id: 's4', title: 'Old chat', slug: 'old-chat', state: 'archived', archived: true });
  return made;
}

async function mount(app: ReturnType<typeof setup>['app']) {
  root = document.createElement('div');
  document.body.appendChild(root);
  await renderChat(app, root);
}

const $ = <T extends HTMLElement = HTMLElement>(sel: string) => root.querySelector<T>(sel);
const $$ = (sel: string) => [...root.querySelectorAll<HTMLElement>(sel)];
const text = (sel: string) => $(sel)?.textContent;

describe('the wire', () => {
  it('reads the approver of a request, a handover, an answer of the approver and the marks of an approval turn', () => {
    const req = ev('event.approval.request.approver', 1);
    expect(req.type === 'approval.request' && req.payload.approver).toEqual(REVIEWER);
    expect(req.type === 'approval.request' && req.payload.handover).toEqual({ why: 'timeout', approver: REVIEWER });
    const h = handover(2);
    expect(h.type === 'approval.handover' && h.payload).toMatchObject({
      request_id: 'req-2',
      why: 'declined',
      note: 'Writes outside the repository; your call.',
      approver: REVIEWER,
      // The card's fields; its `request_id` is the event's.
      request: { request_id: 'req-2', tool: 'Bash', description: 'rm -rf /tmp/build' },
    });
    const a = ev('event.approval.response.approver', 3);
    expect(a.type === 'approval.response' && a.payload).toMatchObject({ by: 'approver', stopped: true, approver: REVIEWER });
    const m = ev('event.agent.message', 4, (e) => (e.payload.approval_turn = true));
    expect(m.type === 'agent.message' && m.payload.approval_turn).toBe(true);
    const p = ev('event.peer.message', 5, (e) => (e.payload.approval = { session_id: 's1', request_id: 'req-2' }));
    expect(p.type === 'peer.message' && p.payload.approval).toEqual({ session_id: 's1', request_id: 'req-2' });
  });

  it('a why this client does not know reads as unknown, a handover without its approver is invalid', () => {
    const h = handover(2, (e) => (e.payload.why = 'new_reason'));
    expect(h.type === 'approval.handover' && h.payload.why).toBe('unknown');
    expect(() => handover(2, (e) => delete e.payload.approver)).toThrow();
  });

  it('reads the approver of a session object, deleted and absent too', () => {
    const base = load('api.session');
    expect(parseSessionInfo({ ...base, approver: { id: APPROVER, address: 'ops/approver', title: 'Reviewer' }, approver_for: 2 })).toMatchObject({
      approver: { id: APPROVER, address: 'ops/approver', title: 'Reviewer' },
      approver_for: 2,
    });
    expect(parseSessionInfo({ ...base, approver: { id: APPROVER, address: null, title: null } }).approver).toEqual({ id: APPROVER, address: null, title: null });
    expect(parseSessionInfo({ ...base, approver: null }).approver).toBeNull();
    expect(parseSessionInfo(base).approver).toBeUndefined();
  });
});

describe('the timeline', () => {
  it('a request at the approver is not the owner\'s until it is handed over', () => {
    const t = new Timeline();
    t.apply(atApprover(1));
    expect(t.openRequests()).toEqual([]);
    expect(t.requestsAtApprover().map((r) => r.payload.request_id)).toEqual(['req-2']);
    t.apply(handover(2));
    expect(t.openRequests().map((r) => r.payload.request_id)).toEqual(['req-2']);
    expect(t.requestsAtApprover()).toEqual([]);
    expect(t.handoverFor('req-2')).toMatchObject({ why: 'declined', note: 'Writes outside the repository; your call.' });
  });

  it('one the approver answered is closed and nobody\'s', () => {
    const t = new Timeline();
    t.apply(atApprover(1));
    t.apply(answered(2));
    expect(t.openRequests()).toEqual([]);
    expect(t.requestsAtApprover()).toEqual([]);
  });

  it('a request carrying its own handover is the owner\'s at once', () => {
    const t = new Timeline();
    t.apply(ev('event.approval.request.approver', 1, (e) => (e.payload.request_id = 'req-2')));
    expect(t.openRequests()).toHaveLength(1);
    expect(t.handoverFor('req-2')?.why).toBe('timeout');
  });

  it('a handover whose request is on a page not loaded is the request', () => {
    const t = new Timeline();
    t.apply(handover(5));
    expect(t.openRequests().map((r) => [r.payload.request_id, r.type === 'approval.request' && r.payload.tool])).toEqual([['req-2', 'Bash']]);
  });
});

describe('a request at the approver', () => {
  const waiting = (opts: ChatSetupOptions = {}) => setup('running', { history: [call(1), atApprover(2)], ...opts });

  it('has no card, and the agent\'s row says whom it waits for', async () => {
    const { app } = waiting();
    await mount(app);
    expect($$('.perm')).toHaveLength(0);
    expect(text('.live-agents-row[role="status"]')).toBe('Main agent: Waiting for Reviewer');
    // The phone's bottom sheet takes none either: the input stays.
    expect($('.composer-input')).not.toBeNull();
  });

  it('names the approver by its address when it is not one of the sessions the client knows', async () => {
    const { app } = waiting();
    app.sessions.delete(APPROVER);
    await mount(app);
    expect(text('.live-agents-row[role="status"]')).toBe('Main agent: Waiting for ops/approver');
  });

  it('a subagent\'s request is on its row', async () => {
    const sub = ev('event.approval.request.subagent', 3, (e) => {
      e.payload.approver = REVIEWER;
    });
    const live = ev('event.subagents.live', 0, (e) => {
      delete e.seq;
      e.payload.agents = e.payload.agents.slice(0, 1);
    });
    const { app } = setup('waiting', { subagents: 1, history: [call(1), sub] });
    await mount(app);
    await act(async () => subscriber!.onEvent(live));
    expect($$('.live-agents-row:not([role="status"]) .live-agents-what').map((r) => r.textContent)).toEqual([
      'Subagent: Fix schematic power nets in import: waiting for Reviewer',
    ]);
    // The main agent's row does not claim it.
    expect($$('.perm')).toHaveLength(0);
  });

  it('shows the card the moment it is handed over', async () => {
    const { app } = waiting();
    await mount(app);
    expect($$('.perm')).toHaveLength(0);
    await act(async () => subscriber!.onEvent(handover(3)));
    expect($$('.perm-card')).toHaveLength(1);
    // The hub has the session `waiting` from now on; until its summary comes the row is the
    // running call's, no longer the approver's.
    expect(text('.live-agents-row[role="status"]')).not.toContain('Reviewer');
  });
});

describe('a request handed to the owner', () => {
  const handed = (patch: (e: any) => void = () => {}) => setup('waiting', { history: [call(1), atApprover(2), handover(3, patch)] });

  it('is one card, where the handover stands, and the call it is for is in it', async () => {
    const { app } = handed();
    await mount(app);
    expect($$('.perm')).toHaveLength(1);
    expect($$('.tool-group, .tool-row')).toHaveLength(0);
    expect(text('.perm-card .perm-what')).toBe('$ rm -rf /tmp/build');
    expect($('.perm-card .btn-allow')).not.toBeNull();
    // The agent's request, though the hub wrote the handover: not a worker's own.
    expect(text('.perm-card')).not.toContain('The worker asks');
  });

  it('says above its buttons what the approver passed on, with its note', async () => {
    const { app } = handed();
    await mount(app);
    expect(text('.perm-handover')).toBe('ops/approver passed it to you: Writes outside the repository; your call.');
    expect($<HTMLAnchorElement>('.perm-handover a')!.getAttribute('href')).toBe(`#/s/${APPROVER}`);
    // Above the buttons.
    expect($('.perm-handover')!.compareDocumentPosition($('.perm-actions')!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it.each([
    ['timeout', 'ops/approver did not answer in 5 minutes'],
    ['unavailable', 'ops/approver is unavailable'],
  ])('%s', async (why, line) => {
    const { app } = handed((e) => ((e.payload.why = why), delete e.payload.note));
    await mount(app);
    expect(text('.perm-handover')).toBe(line);
  });

  it('a declined request without a note says only that it was passed on', async () => {
    const { app } = handed((e) => delete e.payload.note);
    await mount(app);
    expect(text('.perm-handover')).toBe('ops/approver passed it to you');
  });

  it('the owner taking it over by changing the mode has no line', async () => {
    const { app } = handed((e) => (e.payload.why = 'mode_changed'));
    await mount(app);
    expect($$('.perm-card')).toHaveLength(1);
    expect($('.perm-handover')).toBeNull();
  });

  it('a request the approver could not be asked is a card with the line of its own handover', async () => {
    const own = ev('event.approval.request.approver', 2, (e) => (e.payload.handover.why = 'unavailable'));
    const { app } = setup('waiting', { history: [call(1), own] });
    await mount(app);
    expect($$('.perm-card')).toHaveLength(1);
    expect(text('.perm-handover')).toBe('ops/approver is unavailable');
  });

  it('answered by the owner, it is the row of the answer, once', async () => {
    const { app } = handed();
    await mount(app);
    await act(async () =>
      subscriber!.onEvent(ev('event.approval.response', 4, (e) => ((e.payload.request_id = 'req-2'), (e.payload.option_id = 'allow')))),
    );
    expect($$('.perm-done')).toHaveLength(1);
    expect(text('.perm-done-outcome')).toBe('· allowed');
    expect(text('.perm-done-what')).toBe('$ rm -rf /tmp/build');
  });
});

describe('what the approver decided', () => {
  const outcome = async (patch: (e: any) => void, request: (e: any) => void = () => {}, extra: HqcEvent[] = []) => {
    const { app } = setup('running', { history: [call(1), atApprover(2, request), answered(3, patch), ...extra] });
    await mount(app);
    return { done: $$('.perm-done'), line: text('.perm-done-outcome') };
  };

  it('allowed by the approver, whose address links to its chat', async () => {
    const { done, line } = await outcome(() => {});
    expect(done).toHaveLength(1);
    expect(line).toBe('· allowed by ops/approver');
    expect($<HTMLAnchorElement>('.perm-done-outcome a')!.getAttribute('href')).toBe(`#/s/${APPROVER}`);
  });

  it('denied by the approver, with its text, which is not a message of the owner', async () => {
    const { line } = await outcome((e) => ((e.payload.option_id = 'deny'), (e.payload.message = 'Use the tmp dir instead')));
    expect(line).toBe('· denied by ops/approver: Use the tmp dir instead');
    expect($$('.msg-user, .msg-answer')).toHaveLength(0);
  });

  it('stopped by the approver, when it denied without text', async () => {
    const { line } = await outcome((e) => ((e.payload.option_id = 'deny'), (e.payload.stopped = true)));
    expect(line).toBe('· stopped by ops/approver');
  });

  it('only denied for a subagent\'s request, which a denial does not stop', async () => {
    const { line } = await outcome(
      (e) => ((e.payload.request_id = 'req-3'), (e.payload.option_id = 'deny'), (e.payload.stopped = true)),
      (e) => ((e.payload.request_id = 'req-3'), (e.payload.subagent = { task_id: 'a1', description: 'Fix power nets' })),
    );
    expect(line).toBe('· denied by ops/approver');
  });

  it('the owner\'s own denial text is still a message of his', async () => {
    const { app } = setup('running', {
      history: [call(1), ev('event.approval.request', 2), ev('event.approval.response.message', 3)],
    });
    await mount(app);
    expect($$('.msg-answer')).toHaveLength(1);
  });
});

describe('the Requests page', () => {
  it('draws a card for a request that names an approver: it lists the owner\'s only', async () => {
    const { app } = setup('idle');
    const [r] = parseRequestList(load('api.requests'));
    if (r.event.type !== 'approval.request') throw new Error('fixture');
    r.event.payload.expires_at = '2099-01-01T00:00:00Z';
    r.event.payload.approver = REVIEWER;
    root = document.createElement('div');
    document.body.appendChild(root);
    await act(async () => render(<ForeignRequest app={app} r={r} />, root));
    expect($$('.perm-card')).toHaveLength(1);
    expect($('.perm-card .btn-allow')).not.toBeNull();
  });
});

describe('the header', () => {
  it('says Approver: <title> on the mode pill, and no mode of the three is pressed in its menu', async () => {
    const { app } = setup('idle', { permission_mode: 'ask', effective_permission_mode: 'ask', approver: { id: APPROVER, address: 'ops/approver', title: 'Reviewer' } });
    await mount(app);
    expect(text('.btn-mode-pill')).toBe('Approver: Reviewer');
    expect($('.perm-ask')).toBeNull();
    await act(async () => $('.btn-mode-pill')!.click());
    expect($$('.ctx-menu .mode-switch [aria-pressed="true"]').map((b) => b.textContent)).toEqual(['Approver…']);
  });

  it('says it was deleted when the session is gone', async () => {
    const { app } = setup('idle', { permission_mode: 'ask', approver: { id: APPROVER, address: null, title: null } });
    await mount(app);
    expect(text('.btn-mode-pill')).toBe('Approver: deleted session');
  });

  it('names the sessions that give their requests to this one', async () => {
    const one = setup('idle', { approver_for: 1 });
    await mount(one.app);
    expect(text('.chat-approver-for')).toBe('Approver for 1 session');
    render(null, root);
    const two = setup('idle', { approver_for: 2 });
    await mount(two.app);
    expect(text('.chat-approver-for')).toBe('Approver for 2 sessions');
    render(null, root);
    const none = setup('idle', { approver_for: 0 });
    await mount(none.app);
    expect($('.chat-approver-for')).toBeNull();
  });
});

describe('Approver… in the mode menu', () => {
  const open = async () => {
    await act(async () => $('.btn-mode-pill')!.click());
    await act(async () => $<HTMLButtonElement>('.mode-switch .btn-mode-approver')!.click());
  };
  const listed = () => $$('.ctx-menu .btn-approver-session .menu-label').map((l) => l.textContent);

  it('lists the owner\'s sessions but this one, an archived one and a worker\'s own, with a search', async () => {
    const { app } = setup('idle', { effective_permission_mode: 'ask' });
    await mount(app);
    await open();
    expect(listed()).toEqual(['Deploy notes', 'Reviewer']);
    const search = $<HTMLInputElement>('.ctx-menu input[name=approver-search]')!;
    await act(async () => {
      search.value = 'review';
      search.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(listed()).toEqual(['Reviewer']);
    // By address too.
    await act(async () => {
      search.value = 'deploy-notes';
      search.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(listed()).toEqual(['Deploy notes']);
  });

  it('is not offered to a Codex or ACP session: their denials do not stop a turn as Claude Code\'s do', async () => {
    for (const runtime of ['codex', 'acp']) {
      const { app } = setup('idle', { effective_permission_mode: 'ask', runtime });
      await mount(app);
      await act(async () => $('.btn-mode-pill')!.click());
      expect($('.mode-switch .btn-mode-ask')).not.toBeNull();
      expect($('.mode-switch .btn-mode-approver')).toBeNull();
      render(null, root);
    }
  });

  it('asks one line, and gives the requests to the picked session', async () => {
    const confirm = vi.fn(() => true);
    vi.stubGlobal('confirm', confirm);
    const { app, api } = setup('idle', { effective_permission_mode: 'ask' });
    await mount(app);
    await open();
    await act(async () => $$('.ctx-menu .btn-approver-session').find((b) => b.textContent!.includes('Reviewer'))!.click());
    expect(confirm).toHaveBeenCalledWith("Reviewer answers this session's permission requests instead of you; what it does not decide in 5 minutes comes to you. While it is an approver, its agent restarts with only the tools to decide: hqc_read and hqc_decide");
    expect(api.patchSession).toHaveBeenCalledWith('s1', { approver: APPROVER });
    expect(text('.btn-mode-pill')).toBe('Approver: Reviewer');
  });

  it('a pick the owner declines changes nothing', async () => {
    vi.stubGlobal('confirm', () => false);
    const { app, api } = setup('idle', { effective_permission_mode: 'ask' });
    await mount(app);
    await open();
    await act(async () => $('.ctx-menu .btn-approver-session')!.click());
    expect(api.patchSession).not.toHaveBeenCalled();
  });

  it('Ask in the same menu takes the requests back, as a mode', async () => {
    const { app, api } = setup('idle', { permission_mode: 'ask', effective_permission_mode: 'ask', approver: { id: APPROVER, address: 'ops/approver', title: 'Reviewer' } });
    await mount(app);
    await act(async () => $('.btn-mode-pill')!.click());
    await act(async () => $<HTMLButtonElement>('.mode-switch .btn-mode-ask')!.click());
    expect(api.patchSession).toHaveBeenCalledWith('s1', { permission_mode: 'ask' });
    expect(text('.btn-mode-pill')).toBe('Ask');
  });

  it('shows the hub\'s refusal with its reason', async () => {
    vi.stubGlobal('confirm', () => true);
    const { app, api } = setup('idle', { effective_permission_mode: 'ask' });
    await mount(app);
    const { ApiError } = await import('../src/api');
    api.patchSession.mockRejectedValueOnce(new ApiError(422, 'The worker of this session does not take an approver', 'invalid_approver'));
    await open();
    await act(async () => $('.ctx-menu .btn-approver-session')!.click());
    await act(async () => void (await new Promise((r) => setTimeout(r, 10))));
    expect(root.textContent).toContain('Not switched: The worker of this session does not take an approver');
    expect(text('.btn-mode-pill')).not.toContain('Approver');
  });
});

describe('the requests to the hub', () => {
  const fetchOf = () => {
    const calls: { method: string; path: string; body: any }[] = [];
    const fetchImpl = vi.fn(async (url: string, init: RequestInit) => {
      calls.push({ method: init.method!, path: url, body: init.body ? JSON.parse(init.body as string) : undefined });
      return new Response(JSON.stringify(load('api.session')), { status: 200, headers: { 'content-type': 'application/json' } });
    });
    return { calls, api: new Api('http://hub', fetchImpl as unknown as typeof fetch) };
  };

  it('a new session takes the approver instead of the mode', async () => {
    const { api, calls } = fetchOf();
    await api.createSession('p1', undefined, { approver: 's9', permission_mode: 'auto' });
    expect(calls[0].body).toEqual({ approver: 's9' });
  });

  it("a folder typed with a Windows worker's backslashes goes with slashes", async () => {
    const { api, calls } = fetchOf();
    for (const cwd of ['\\hello', 'a\\b', '\\', 'a/b', '/abs']) await api.createSession('p1', undefined, { cwd });
    expect(calls.map((c) => c.body.cwd)).toEqual(['hello', 'a/b', undefined, 'a/b', '/abs']);
  });

  it('patches the approver, and null takes it back', async () => {
    const { api, calls } = fetchOf();
    await api.patchSession('s1', { approver: 's9' });
    await api.patchSession('s1', { approver: null });
    expect(calls.map((c) => [c.method, c.body])).toEqual([
      ['PATCH', { approver: 's9' }],
      ['PATCH', { approver: null }],
    ]);
  });
});
