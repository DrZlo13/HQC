// @vitest-environment happy-dom
// Agents' reactions (SPEC 0.311): `agent.reaction` is a chip on the owner's or another session's
// message, its meaning as the agent sent it in the tooltip, and a later one without an emoji
// takes it off; another session's reaction to a message this one sent is a line of its own; a
// message that joined the running turn has hqc's 👀; Settings → Reactions keeps the agents' list
// and "Let agents react", and warns of an emoji both lists give other meanings.

import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { Api } from '../src/api';
import { AppState } from '../src/app';
import { parseEvent, parseMe, type HqcEvent, type Me } from '../src/proto';
import { Timeline } from '../src/timeline';
import type { HubSocket } from '../src/ws';
import { ChatItems, type ChatActions } from '../src/ui/cards';
import { formatTime } from '../src/ui/labels';
import { Settings, type SettingsSection } from '../src/ui/Settings';

const WIRE = join(import.meta.dirname, '../../crates/hqc-proto/examples/wire');
const ev = (name: string, patch: (e: any) => void = () => {}): HqcEvent => {
  const e = JSON.parse(readFileSync(join(WIRE, `${name}.json`), 'utf8'));
  patch(e);
  return parseEvent(e);
};
const id = (seq: number) => `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, '0')}`;
const at = (seq: number) => new Date(Date.parse('2026-10-22T10:00:00Z') + seq * 60_000).toISOString();
const user = (seq: number, text: string, patch: (e: any) => void = () => {}) =>
  ev('event.user.message', (e) => {
    e.seq = seq;
    e.event_id = id(seq);
    e.ts = at(seq);
    e.payload = { text, artifact_ids: [] };
    patch(e);
  });
const peer = (seq: number, text: string, patch: (e: any) => void = () => {}) =>
  ev('event.peer.message', (e) => {
    e.seq = seq;
    e.event_id = id(seq);
    e.ts = at(seq);
    e.payload = { from_session_id: id(900), from: 'hqc/session-9', text, mode: 'send' };
    delete e.delivery;
    patch(e);
  });
const react = (seq: number, on: number, r: { at: number; len: number; quote?: string; emoji?: string; meaning?: string }) =>
  ev('event.agent.reaction', (e) => {
    e.seq = seq;
    e.event_id = id(seq);
    e.ts = at(seq);
    e.payload = { seq: on, from_session_id: id(1), from: 'hqc/session-1', ...r };
  });

let root: HTMLElement;
afterEach(() => {
  if (root) render(null, root);
  document.body.innerHTML = '';
});

function show(events: HqcEvent[]) {
  const timeline = new Timeline();
  for (const e of events) timeline.apply(e);
  const actions: ChatActions = {
    timeline,
    thinking: 'separate',
    approve: vi.fn(async () => {}),
    answer: vi.fn(async () => {}),
    resend: vi.fn(),
    discard: vi.fn(),
    openArtifact: vi.fn(),
  };
  if (root) render(null, root);
  root = document.createElement('div');
  document.body.appendChild(root);
  const draw = () => act(() => render(<ChatItems items={timeline.items()} actions={actions} />, root));
  draw();
  return { timeline, draw };
}

const chips = () => [...root.querySelectorAll('.rx-chip')].map((c) => [c.textContent, c.getAttribute('title')]);
const tints = () => [...root.querySelectorAll('.rx-tint')].map((t) => t.textContent);

describe('the wire', () => {
  it('reads agent.reaction, a peer reaction and the lists of /api/me; a hub before 0.311 lets agents react', () => {
    const r = ev('event.agent.reaction');
    expect(r.type === 'agent.reaction' && [r.payload.seq, r.payload.emoji, r.payload.meaning]).toEqual([46, '✅', 'Done']);
    const p = ev('event.peer.message.reaction');
    expect(p.type === 'peer.message' && [p.payload.mode, p.payload.reaction]).toEqual(['reaction', { emoji: '✅', meaning: 'Done', quote: 'run the migration twice' }]);
    const me = parseMe(JSON.parse(readFileSync(join(WIRE, 'api.me.json'), 'utf8')));
    expect(me.agent_reactions.map((o) => o.emoji)).toEqual(['✅', '👀', '❓', '⚠️', '👌']);
    expect(me.agent_reactions_enabled).toBe(true);
    // A hub before 0.311 / 0.329 sends neither field.
    const old = parseMe({ id: 'u', email: 'a', personal_project_id: 'p' });
    expect([old.agent_reactions, old.agent_reactions_enabled, old.task_tools]).toEqual([[], true, false]);
  });
});

describe('an agent reaction on a message', () => {
  it("is a chip after the piece of the owner's message, the meaning as sent in its tooltip; no item of its own", () => {
    show([user(1, 'Run the migration twice and then report'), react(2, 1, { at: 3, len: 20, quote: 'the migration twice', emoji: '✅', meaning: 'Done' })]);
    expect(root.querySelectorAll('.msg-user')).toHaveLength(1);
    expect(tints()).toEqual(['the migration twice']);
    expect(chips()).toEqual([['✅', `✅ Done — hqc/session-1, ${formatTime(at(2))}`]]);
    // Right after the piece, inside the message's text.
    expect(root.querySelector('.msg-text .rx-tint')!.nextElementSibling!.className).toBe('rx-chips');
  });

  it('tints a piece that cuts a link, the link still one', () => {
    const text = 'open https://a.example/page now';
    show([user(1, text), react(2, 1, { at: 0, len: 13, quote: 'open https://a.ex', emoji: '👀', meaning: 'Seen' })]);
    const msg = root.querySelector('.msg-user .msg-text')!;
    const link = msg.querySelector('a')!;
    // The chip stands where the piece ends, here inside the link.
    expect(link.textContent).toBe('https://a.ex👀ample/page');
    expect(link.getAttribute('href')).toBe('https://a.example/page');
    expect(tints()).toEqual(['open ', 'https://a.ex']);
    expect(link.querySelector('.rx-tint')!.textContent).toBe('https://a.ex');
  });

  it('on the whole message: a chip at the end, nothing tinted', () => {
    show([user(1, 'Please check the build'), react(2, 1, { at: 0, len: 19, emoji: '👀', meaning: 'Seen, working on it' })]);
    expect(tints()).toEqual([]);
    expect(chips().map((c) => c[0])).toEqual(['👀']);
  });

  it('the latest for a piece counts: another emoji replaces it, one without an emoji takes it off', () => {
    const { timeline, draw } = show([user(1, 'Deploy it'), react(2, 1, { at: 0, len: 8, emoji: '👀', meaning: 'Seen' })]);
    timeline.apply(react(3, 1, { at: 0, len: 8, emoji: '✅', meaning: 'Done' }));
    draw();
    expect(chips().map((c) => c[0])).toEqual(['✅']);
    timeline.apply(react(4, 1, { at: 0, len: 8 }));
    draw();
    expect(chips()).toEqual([]);
    expect(root.querySelector('.msg-user .msg-text')!.textContent).toBe('Deploy it');
  });

  it("keeps the meaning it was sent with, whatever the list says now", () => {
    show([user(1, 'Ship'), react(2, 1, { at: 0, len: 4, emoji: '✅', meaning: 'Merged and released' })]);
    expect(chips()[0][1]).toContain('✅ Merged and released');
  });

  it("on a message of another session: tinted in its text", () => {
    show([peer(1, 'Is the build green?'), react(2, 1, { at: 6, len: 10, quote: 'build green', emoji: '❓', meaning: 'Unclear, need details' })]);
    expect(tints()).toEqual(['build green']);
    expect(chips().map((c) => c[0])).toEqual(['❓']);
  });
});

describe("another session's reaction", () => {
  it('is a line: from whom, the emoji with its meaning, the piece; not a message block', () => {
    show([
      peer(1, '> the build is green\n\n✅ — Done', (e) => {
        e.payload.mode = 'reaction';
        e.payload.reaction = { emoji: '✅', meaning: 'Done', quote: 'the build is green' };
      }),
    ]);
    expect(root.querySelector('.relay')).toBeNull();
    const line = root.querySelector('.rx-line-peer')!;
    expect(line.textContent).toContain('hqc/session-9');
    expect(line.querySelector('.rx-chip')!.getAttribute('title')).toBe('Done');
    expect(line.querySelector('.rx-frag')!.textContent).toBe('«the build is green»');
  });

  it('taken back says so', () => {
    show([
      peer(1, '> x\n\ntook back ✅ — Done', (e) => {
        e.payload.mode = 'reaction';
        e.payload.reaction = { quote: 'x' };
      }),
    ]);
    expect(root.querySelector('.rx-line-peer .rx-chip')).toBeNull();
    expect(root.querySelector('.rx-line-peer')!.textContent).toContain('took back a reaction');
  });
});

describe("hqc's 👀 on a message that joined the running turn", () => {
  it("stands on the owner's and another session's message, as a state mark and no chip", () => {
    show([user(1, 'and keep it fast', (e) => (e.payload.joined = true)), peer(2, 'also this', (e) => (e.payload.joined = true)), user(3, 'later')]);
    const seen = [...root.querySelectorAll('.msg-seen')];
    expect(seen).toHaveLength(2);
    expect(root.querySelectorAll('.msg-user')[0].querySelector('[title="Seen: joined the running turn"]')).not.toBeNull();
    expect(root.querySelector('.relay [title="Seen: joined the running turn"]')).not.toBeNull();
    expect(root.querySelectorAll('.msg-user')[1].querySelector('.msg-seen')).toBeNull();
    expect(chips()).toEqual([]);
  });
});

describe('Settings', () => {
  const ME: Me = {
    id: 'u',
    email: 'me@example.com',
    personal_project_id: 'p',
    theme: 'warm',
    look: 'spacious',
    thinking: 'separate',
    project_sort: 'custom',
    new_session_project_id: null,
    quick_messages: [],
    reactions: [{ emoji: '👌', meaning: 'Noted', quiet: true }],
    agent_reactions: [
      { emoji: '✅', meaning: 'Done' },
      { emoji: '👌', meaning: 'Accepted' },
    ],
    agent_reactions_enabled: true,
    task_tools: false,
    notify_requests: true,
    notify_questions: true,
    notify_finished: true,
    dictation_stop_phrase: '',
    models: [],
  };
  const socket = { onState: () => {}, onRequests: () => {}, onSummary: () => {}, start: () => {} } as unknown as HubSocket;

  // The page as the app draws it again on every change of `app` (here: on every wait).
  let redraw: () => unknown = () => {};
  async function until(what: string, fn: () => boolean): Promise<void> {
    for (let i = 0; i < 100 && !fn(); i++) {
      await act(() => new Promise((r) => setTimeout(r, 10)));
      await redraw();
    }
    expect(fn(), what).toBe(true);
  }

  function open(me: Me, section: SettingsSection = 'reactions') {
    const sent: { method?: string; body: any }[] = [];
    let hub = me;
    const fetchHub: typeof fetch = async (_input, init) => {
      const body = JSON.parse(String(init?.body ?? 'null'));
      if (init?.method === 'PATCH') {
        sent.push({ method: init.method, body });
        hub = { ...hub, ...body };
      }
      return new Response(JSON.stringify(hub), { status: 200, headers: { 'content-type': 'application/json' } });
    };
    const api = Object.assign(new Api('', fetchHub), { workers: async () => [], mcpServers: async () => ({ servers: [], local: [] }), skills: async () => [] });
    const app = new AppState(api, socket);
    app.me = me;
    root = document.createElement('div');
    document.body.appendChild(root);
    const draw = () => act(() => render(<Settings app={app} section={section} />, root));
    redraw = draw;
    return { app, sent, draw };
  }
  const $ = <T extends Element = HTMLElement>(sel: string) => root.querySelector<T>(sel);
  const rows = () => [...root.querySelectorAll('.agent-reaction-row')].map((r) => [r.querySelector('.reaction-emoji')!.textContent, r.querySelector('.reaction-text')!.textContent]);
  /** Opens the agent reaction of this emoji: its form and Delete are there. */
  const openRow = (emoji: string) =>
    act(() => {
      const row = [...root.querySelectorAll('.agent-reaction-row')].find((r) => r.querySelector('.reaction-emoji')!.textContent === emoji)!;
      row.querySelector<HTMLButtonElement>('.lrow-chevron')!.click();
    });
  const type = async (name: string, value: string) => {
    const input = $<HTMLInputElement>(`input[name=${name}]`)!;
    input.value = value;
    await act(() => {
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
  };

  it('a list of its own under the owner\'s: no "No turn", add, edit, delete with Undo, each saved whole', async () => {
    const { sent, draw } = open(ME);
    await draw();
    expect([...root.querySelectorAll('.list-title')].map((h) => h.textContent)).toEqual(['Yours', 'Agent reactions']);
    await until('the rows', () => rows().length === 2);
    expect(rows()).toEqual([
      ['✅', 'Done'],
      ['👌', 'Accepted'],
    ]);
    expect(root.querySelectorAll('.settings-agent-reactions .reaction-quiet')).toHaveLength(0);
    // The owner's list keeps its own rows.
    expect(root.querySelectorAll('.reaction-row')).toHaveLength(1);

    $<HTMLButtonElement>('.btn-agent-reaction-add')!.click();
    await until('the form', () => !!$('.agent-reaction-form'));
    expect($<HTMLInputElement>('input[name=agent-reaction-meaning]')!.maxLength).toBe(80);
    expect($('.agent-reaction-form input[type=checkbox]')).toBeNull();
    await type('agent-reaction-emoji', ' 🚧 ');
    await type('agent-reaction-meaning', 'Blocked, see my message');
    $<HTMLButtonElement>('.btn-agent-reaction-save')!.click();
    await until('saved', () => rows().length === 3);
    expect(sent.at(-1)!.body).toEqual({
      agent_reactions: [
        { emoji: '✅', meaning: 'Done' },
        { emoji: '👌', meaning: 'Accepted' },
        { emoji: '🚧', meaning: 'Blocked, see my message' },
      ],
    });

    await openRow('✅');
    await until('the edit form', () => !!$('.agent-reaction-form'));
    await type('agent-reaction-meaning', 'Done, merged');
    $<HTMLButtonElement>('.btn-agent-reaction-save')!.click();
    await until('edited', () => rows()[0]?.[1] === 'Done, merged');
    expect($('.agent-reaction-form')).toBeNull();

    // Delete goes to the hub at once and leaves Undo in the row's place; Undo puts it back there.
    const before = sent.length;
    await openRow('👌');
    await act(() => $<HTMLButtonElement>('.btn-agent-reaction-delete')!.click());
    expect(rows()).toHaveLength(2);
    expect($('.agent-reaction-list .lrow-undo')!.textContent).toBe('Deleted «👌 Accepted»Undo');
    await until('deleted', () => sent.length === before + 1);
    expect(sent.at(-1)!.body).toEqual({
      agent_reactions: [
        { emoji: '✅', meaning: 'Done, merged' },
        { emoji: '🚧', meaning: 'Blocked, see my message' },
      ],
    });
    await act(() => $<HTMLButtonElement>('.agent-reaction-list .btn-undo')!.click());
    await until('restored', () => sent.length === before + 2);
    expect(sent.at(-1)!.body).toEqual({
      agent_reactions: [
        { emoji: '✅', meaning: 'Done, merged' },
        { emoji: '👌', meaning: 'Accepted' },
        { emoji: '🚧', meaning: 'Blocked, see my message' },
      ],
    });
    await until('back', () => rows().map((r) => r[0]).join() === '✅,👌,🚧');
  });

  it('Add is off at 8', async () => {
    const eight = Array.from({ length: 8 }, (_, i) => ({ emoji: String(i), meaning: `m${i}` }));
    const { draw } = open({ ...ME, agent_reactions: eight });
    await draw();
    await until('the rows', () => rows().length === 8);
    expect($<HTMLButtonElement>('.btn-agent-reaction-add')!.disabled).toBe(true);
    expect($<HTMLButtonElement>('.btn-agent-reaction-add')!.title).toBe('At most 8');
  });

  it('"Let agents react" goes to the hub', async () => {
    const { app, sent, draw } = open(ME);
    await draw();
    const box = $<HTMLInputElement>('input[name=agent-reactions-enabled]')!;
    expect(box.checked).toBe(true);
    await act(() => box.click());
    await until('sent', () => sent.some((s) => s.body?.agent_reactions_enabled === false));
    await until('stored', () => app.me?.agent_reactions_enabled === false);
  });

  it('"Task list" in Sessions goes to the hub, off until it is turned on, with its line under it', async () => {
    const { app, sent, draw } = open(ME, 'sessions');
    await draw();
    const box = $<HTMLInputElement>('input[name=task-tools]')!;
    expect(box.checked).toBe(false);
    const setting = box.closest('.setting')!;
    expect(setting.querySelector('.setting-label')!.textContent).toBe('Task list');
    expect($('.settings-task-tools')!.textContent).toBe('Agents keep one, shown above the input');
    expect(setting.querySelector('.setting-hint')!.textContent).toBe('takes effect when an agent starts or restarts');
    await act(() => box.click());
    await until('sent', () => sent.some((s) => s.body?.task_tools === true));
    await until('stored', () => app.me?.task_tools === true);
  });

  it('"Phrase that ends dictation" in Messages is there only with voice input, and goes to the hub on Enter or blur, trimmed', async () => {
    const without = open(ME, 'messages');
    await without.draw();
    expect($('input[name=dictation-stop-phrase]')).toBeNull();

    const { app, sent, draw } = open({ ...ME, voice_input: { sample_rate: 16000 } }, 'messages');
    await draw();
    const field = $<HTMLInputElement>('input[name=dictation-stop-phrase]')!;
    expect(field.value).toBe('');
    expect(field.maxLength).toBe(100);
    expect(field.closest('.setting')!.querySelector('.setting-label')!.textContent).toBe('Dictation');
    expect(field.closest('.setting')!.querySelector('.setting-hint')!.textContent).toBe(
      'say it to stop dictating and send what came before it; with no phrase, nothing you say stops it',
    );
    // Typing sends nothing; Enter does.
    await type('dictation-stop-phrase', ' говорить закончил ');
    expect(sent).toEqual([]);
    await act(() => void field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
    await until('sent', () => sent.some((s) => s.body?.dictation_stop_phrase !== undefined));
    expect(sent.at(-1)!.body).toEqual({ dictation_stop_phrase: 'говорить закончил' });
    await until('stored', () => app.me?.dictation_stop_phrase === 'говорить закончил');
    // Blur with nothing changed sends nothing.
    const n = sent.length;
    await act(() => void field.dispatchEvent(new FocusEvent('blur')));
    expect(sent).toHaveLength(n);
    // Blur saves what was typed; empty turns it off.
    await type('dictation-stop-phrase', '');
    await act(() => void field.dispatchEvent(new FocusEvent('blur')));
    await until('cleared', () => app.me?.dictation_stop_phrase === '');
    expect(sent.at(-1)!.body).toEqual({ dictation_stop_phrase: '' });
  });

  it('"Models" lists the user\'s model names: Add opens a form, Enter adds the name trimmed, a row opens to rename it, Delete goes at once with an Undo that puts it back; each change sends the whole list', async () => {
    const { app, sent, draw } = open({ ...ME, models: ['neon'] }, 'models');
    await draw();
    const names = () => [...root.querySelectorAll('.model-name-row .model-name')].map((r) => r.textContent);
    expect([...root.querySelectorAll('.list-title')].map((h) => h.textContent)).toEqual(['Model names', 'Providers']);
    expect(names()).toEqual(['neon']);
    // Typing sends nothing; Enter in the field adds, trimmed, and closes the form.
    $<HTMLButtonElement>('.btn-model-name-add')!.click();
    await until('the form', () => !!$('.lrow-new input[name=model-name]'));
    await type('model-name', ' carbon ');
    expect(sent).toEqual([]);
    await act(() => $<HTMLFormElement>('.lrow-new .model-name-form')!.requestSubmit());
    await until('added', () => names().length === 2);
    expect(sent.at(-1)!.body).toEqual({ models: ['neon', 'carbon'] });
    expect($('.lrow-new')).toBeNull();
    // A blank name cannot be saved.
    $<HTMLButtonElement>('.btn-model-name-add')!.click();
    await until('the form', () => !!$('.lrow-new input[name=model-name]'));
    await type('model-name', '   ');
    expect($<HTMLButtonElement>('.lrow-new .btn-model-name-save')!.disabled).toBe(true);
    $<HTMLButtonElement>('.lrow-new .btn-model-name-cancel')!.click();
    // A row opens to rename it in place.
    await until('closed', () => !$('.lrow-new'));
    await act(() => root.querySelectorAll<HTMLElement>('.model-name-row')[1].querySelector<HTMLButtonElement>('.lrow-chevron')!.click());
    await type('model-name', 'gpt');
    $<HTMLButtonElement>('.model-name-row.is-open .btn-model-name-save')!.click();
    await until('renamed', () => names().join() === 'neon,gpt');
    expect(sent.at(-1)!.body).toEqual({ models: ['neon', 'gpt'] });
    // Delete goes at once and leaves "Deleted «…» · Undo"; Undo sends the name back to its place.
    const n = sent.length;
    await act(() => root.querySelectorAll<HTMLElement>('.model-name-row')[0].querySelector<HTMLButtonElement>('.lrow-chevron')!.click());
    $<HTMLButtonElement>('.model-name-row.is-open .btn-model-name-delete')!.click();
    await until('sent', () => sent.length === n + 1);
    expect(sent.at(-1)!.body).toEqual({ models: ['gpt'] });
    await until('the Undo row', () => !!$('.model-name-list .lrow-undo'));
    expect($('.model-name-list .lrow-undo')!.textContent).toBe('Deleted «neon»Undo');
    expect(names()).toEqual(['gpt']);
    $<HTMLButtonElement>('.model-name-list .btn-undo')!.click();
    await until('back', () => names().join() === 'neon,gpt');
    expect(sent.at(-1)!.body).toEqual({ models: ['neon', 'gpt'] });
    expect(app.me?.models).toEqual(['neon', 'gpt']);
  });

  it('"Models" works on the hub\'s list, not the page\'s: a name another device added stays, and neither a delete of a name already gone nor an Undo of one put back sends anything', async () => {
    const { app, sent, draw } = open({ ...ME, models: ['neon', 'gone'] }, 'models');
    const hub = vi.spyOn(app.api, 'me').mockResolvedValue({ ...ME, models: ['neon', 'gone', 'other-device'] });
    await draw();
    const names = () => [...root.querySelectorAll('.model-name-row .model-name')].map((r) => r.textContent);
    await until("the hub's list", () => names().length === 3);
    expect(sent).toEqual([]);
    // The page lists three; the hub has lost 'gone' and gained 'late' since.
    hub.mockResolvedValue({ ...ME, models: ['neon', 'other-device', 'late'] });
    $<HTMLButtonElement>('.btn-model-name-add')!.click();
    await until('the form', () => !!$('.lrow-new input[name=model-name]'));
    await type('model-name', 'carbon');
    $<HTMLButtonElement>('.lrow-new .btn-model-name-save')!.click();
    await until('sent', () => sent.length === 1);
    expect(sent[0].body).toEqual({ models: ['neon', 'other-device', 'late', 'carbon'] });
    // 'late' is gone from the hub's list: its delete sends nothing, and offers no Undo.
    hub.mockResolvedValue({ ...ME, models: ['neon', 'other-device', 'carbon'] });
    const remove = async (name: string) => {
      const row = [...root.querySelectorAll<HTMLElement>('.model-name-row')].find((r) => r.querySelector('.model-name')!.textContent === name)!;
      await act(() => row.querySelector<HTMLButtonElement>('.lrow-chevron')!.click());
      $<HTMLButtonElement>('.model-name-row.is-open .btn-model-name-delete')!.click();
    };
    await remove('late');
    await until('late gone', () => names().join() === 'neon,other-device,carbon' && !$('.model-name-list .lrow-undo'));
    await act(() => new Promise((r) => setTimeout(r, 50)));
    expect(sent).toHaveLength(1);
    // 'neon' goes from the hub's list; another device puts it back before Undo: Undo sends nothing.
    await remove('neon');
    await until('deleted', () => sent.length === 2);
    expect(sent[1].body).toEqual({ models: ['other-device', 'carbon'] });
    hub.mockResolvedValue({ ...ME, models: ['other-device', 'carbon', 'neon'] });
    await until('the Undo row', () => !!$('.model-name-list .lrow-undo'));
    $<HTMLButtonElement>('.model-name-list .btn-undo')!.click();
    await until('neon there', () => names().join() === 'other-device,carbon,neon');
    await act(() => new Promise((r) => setTimeout(r, 50)));
    expect(sent).toHaveLength(2);
  });

  it('"Models" shows the hub\'s refusal of a name under the list and keeps what is typed', async () => {
    const { app, draw } = open({ ...ME, models: ['neon'] }, 'models');
    vi.spyOn(app.api, 'setUserModels').mockRejectedValue(new Error('model neon is listed twice'));
    await draw();
    $<HTMLButtonElement>('.btn-model-name-add')!.click();
    await until('the form', () => !!$('.lrow-new input[name=model-name]'));
    await type('model-name', 'neon');
    $<HTMLButtonElement>('.lrow-new .btn-model-name-save')!.click();
    await until('refused', () => !!$('.model-name-list + .error-text'));
    expect($('.model-name-list + .error-text')!.textContent).toBe('model neon is listed twice');
    expect($<HTMLInputElement>('.lrow-new input[name=model-name]')!.value).toBe('neon');
    expect(app.me?.models).toEqual(['neon']);
  });

  it('warns, without refusing, of an emoji both lists give other meanings, under the agents\' one', async () => {
    const { draw } = open({ ...ME, reactions: [...ME.reactions, { emoji: '✅', meaning: 'Done', quiet: false }] });
    await draw();
    await until('the rows', () => rows().length === 2);
    const warn = [...root.querySelectorAll('.agent-reaction-row')].map((r) => r.querySelector('.reaction-clash')?.textContent ?? null);
    // The same meaning is no clash.
    expect(warn).toEqual([null, 'In your reactions 👌 means “Noted”']);
    expect(root.querySelectorAll('.reaction-row .reaction-clash')).toHaveLength(0);
    expect($<HTMLButtonElement>('.btn-agent-reaction-add')!.disabled).toBe(false);
  });
});
