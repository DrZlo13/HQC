// @vitest-environment happy-dom
// Settings as sections (SPEC §6): a section's route shows that section alone; a phone or a narrow
// window lists the sections on a screen of their own; a deleted quick message goes to the hub at
// once and its Undo puts it back in the hub's list as it is then; an opened reaction shows it as
// the hub has it now; the keys are not offered on a phone. The
// column of sections beside a section on a computer: appearance.test.tsx; the back gesture
// through Settings: sessionlist.test.tsx.

import { afterEach, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { Api } from '../src/api';
import { AppState, UNDO_MS } from '../src/app';
import type { Me } from '../src/proto';
import type { HubSocket } from '../src/ws';
import { useSubscription } from '../src/ui/hooks';
import { Settings, type SettingsSection } from '../src/ui/Settings';

let root: HTMLElement;
afterEach(() => {
  if (root) render(null, root);
  document.body.innerHTML = '';
  vi.useRealTimers();
});

const ME: Me = {
  id: 'u',
  email: 'me@example.com',
  personal_project_id: 'p0',
  theme: 'warm',
  look: 'spacious',
  thinking: 'separate',
  project_sort: 'custom',
  new_session_project_id: null,
  quick_messages: ['Continue', 'Merge it'],
  reactions: [],
  agent_reactions: [],
  agent_reactions_enabled: true,
  task_tools: false,
  notify_requests: true,
  notify_questions: true,
  notify_finished: true,
  dictation_stop_phrase: '',
  models: [],
};
const socket = { onState: () => {}, onRequests: () => {}, onSummary: () => {}, start: () => {} } as unknown as HubSocket;

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });

/** A promise and the function that settles it. */
function gate() {
  let open!: () => void;
  const shut = new Promise<void>((r) => (open = r));
  return { shut, open };
}

/** An app on a hub that keeps `me` (`ME` with `me` over it); `sent` has every PATCH's body as it
 *  comes. `hub.set` changes the hub's `me` as another device does; after `hub.hold()` the PATCHes
 *  wait until the function it returns is called; after `hub.refuse(message)` the hub refuses
 *  them. */
function hubApp(me: Partial<Me> = {}) {
  let hub: Me = { ...ME, ...me };
  let held: Promise<void> | null = null;
  let refusal: string | null = null;
  const sent: unknown[] = [];
  const fetchHub: typeof fetch = async (_input, init) => {
    if (init?.method === 'PATCH') {
      const body = JSON.parse(String(init.body));
      sent.push(body);
      if (held) await held;
      if (refusal) return json({ error: 'unavailable', message: refusal }, 503);
      hub = { ...hub, ...body };
    }
    return json(hub);
  };
  const api = Object.assign(new Api('', fetchHub), { workers: async () => [], mcpServers: async () => ({ servers: [], local: [] }), skills: async () => [] });
  const app = new AppState(api, socket);
  app.me = hub;
  return {
    app,
    sent,
    hub: {
      set: (patch: Partial<Me>) => void (hub = { ...hub, ...patch }),
      hold: () => {
        const g = gate();
        held = g.shut;
        return () => {
          held = null;
          g.open();
        };
      },
      refuse: (message: string) => void (refusal = message),
    },
  };
}

/** Settings as the app draws them: again on every change of `app`. */
function Live({ app, section, phone }: { app: AppState; section?: SettingsSection; phone?: boolean }) {
  useSubscription((fn) => app.onChange(fn), [app]);
  return <Settings app={app} section={section} phone={phone} back="#/p/p0" />;
}

async function mount(app: AppState, section?: SettingsSection, phone?: boolean) {
  root = document.createElement('div');
  document.body.appendChild(root);
  await act(async () => render(<Live app={app} section={section} phone={phone} />, root));
  await act(async () => {});
}

const $ = <T extends Element = HTMLElement>(sel: string) => root.querySelector<T>(sel);
/** Lets the hub's answers (a read, then the write) come in. */
const settle = async () => {
  for (let i = 0; i < 10; i++) await act(async () => {});
};
const typeInto = (el: HTMLInputElement | HTMLTextAreaElement, value: string) =>
  act(() => {
    el.value = value;
    el.dispatchEvent(new Event('input', { bubbles: true }));
  });
/** The row of the quick message `text` (the first of equal ones). */
const quickRow = (text: string) => [...root.querySelectorAll('.quick-row')].find((r) => r.querySelector('.quick-text')!.textContent === text)!;
/** Opens a quick message's row and presses its Delete. */
async function remove(row: Element) {
  await act(async () => row.querySelector<HTMLButtonElement>('.lrow-chevron')!.click());
  await act(async () => row.querySelector<HTMLButtonElement>('.btn-quick-delete')!.click());
}
/** The rows of the quick messages as they stand: each one's text, "Undo" for a deleted one's. */
const shown = () => [...root.querySelectorAll('.quick-list > .lrow')].map((r) => (r.classList.contains('lrow-undo') ? 'Undo' : r.querySelector('.quick-text')!.textContent));
const undo = () => act(async () => $<HTMLButtonElement>('.quick-list .btn-undo')!.click());

/** What only each section has. */
const OWN: Record<SettingsSection, string> = {
  appearance: '.theme-group',
  sessions: '.settings-new-session',
  messages: '.settings-quick',
  reactions: '.settings-reactions',
  workers: '.worker-rows',
  mcp: '.btn-add-mcp',
  skills: '.btn-upload-skill-folder',
  agents: '.btn-upload-agent',
  models: '.btn-add-provider',
  device: '.btn-forget-device',
};
const TITLES: Record<SettingsSection, string> = {
  appearance: 'Appearance',
  sessions: 'Sessions',
  messages: 'Messages',
  reactions: 'Reactions',
  workers: 'Workers',
  mcp: 'MCP servers',
  skills: 'Skills',
  agents: 'Agents',
  models: 'Models',
  device: 'This device',
};
const IDS = Object.keys(OWN) as SettingsSection[];

it("a section's route shows that section alone, under its name, with the arrow up to the sections", async () => {
  const { app } = hubApp();
  for (const id of IDS) {
    await mount(app, id);
    expect($('.settings-page .bar h1')!.textContent).toBe(TITLES[id]);
    expect(IDS.filter((other) => $(OWN[other]))).toEqual([id]);
    const up = $<HTMLAnchorElement>('.settings-page .bar a.back')!;
    expect([up.getAttribute('href'), up.getAttribute('aria-label')]).toEqual(['#/settings', 'Back to Settings']);
    render(null, root);
  }
});

it('without a section, a phone or a narrow window lists the sections, with what each holds and where it leads', async () => {
  const { app } = hubApp();
  await mount(app, undefined, true);
  const rows = [...root.querySelectorAll<HTMLAnchorElement>('.settings-list-row')];
  expect(rows.map((r) => [r.querySelector('.settings-name')!.textContent, r.getAttribute('href')])).toEqual(IDS.map((id) => [TITLES[id], `#/settings/${id}`]));
  expect(rows[2].querySelector('.settings-summary')!.textContent).toBe('2 quick messages');
  expect(IDS.filter((id) => $(OWN[id]))).toEqual([]);
  // The arrow closes Settings, back to where they were opened.
  const back = $<HTMLAnchorElement>('.settings-list-screen .bar a.back')!;
  expect([back.getAttribute('href'), back.getAttribute('aria-label')]).toEqual(['#/p/p0', 'Back to sessions']);
  expect($('.settings-foot')!.textContent).toContain('me@example.com');
});

it('a delete goes to the hub at once and leaves its Undo in the row\'s place for the time of an Undo', async () => {
  vi.useFakeTimers();
  const { app, sent } = hubApp();
  await mount(app, 'messages');
  await remove(quickRow('Merge it'));
  await settle();
  expect(sent).toEqual([{ quick_messages: ['Continue'] }]);
  expect(shown()).toEqual(['Continue', 'Undo']);
  expect($('.quick-list .lrow-undo')!.textContent).toBe('Deleted «Merge it»Undo');
  await act(async () => void vi.advanceTimersByTime(UNDO_MS - 1));
  expect(shown()).toEqual(['Continue', 'Undo']);
  await act(async () => void vi.advanceTimersByTime(1));
  expect(shown()).toEqual(['Continue']);
  expect(sent).toHaveLength(1);
});

it('Undo sends the list again with the item back at its place', async () => {
  const { app, sent } = hubApp({ quick_messages: ['Continue', 'Merge it', 'Later'] });
  await mount(app, 'messages');
  await remove(quickRow('Merge it'));
  await settle();
  expect(sent).toEqual([{ quick_messages: ['Continue', 'Later'] }]);
  expect(shown()).toEqual(['Continue', 'Undo', 'Later']);
  await undo();
  await settle();
  expect(sent.slice(1)).toEqual([{ quick_messages: ['Continue', 'Merge it', 'Later'] }]);
  expect(shown()).toEqual(['Continue', 'Merge it', 'Later']);
});

it('Undo puts the item back into the hub\'s list as it is then: what another device added meanwhile stays', async () => {
  const { app, sent, hub } = hubApp({ quick_messages: ['Continue', 'Merge it', 'Later'] });
  await mount(app, 'messages');
  await remove(quickRow('Later'));
  await settle();
  expect(sent).toEqual([{ quick_messages: ['Continue', 'Merge it'] }]);
  hub.set({ quick_messages: ['Continue', 'Merge it', 'From the phone'] });
  await undo();
  await settle();
  expect(sent.slice(1)).toEqual([{ quick_messages: ['Continue', 'Merge it', 'Later', 'From the phone'] }]);
  // The hub's list got shorter than the place: at its end.
  await remove(quickRow('From the phone'));
  await settle();
  hub.set({ quick_messages: ['Continue'] });
  await undo();
  await settle();
  expect(sent.slice(3)).toEqual([{ quick_messages: ['Continue', 'From the phone'] }]);
});

it('Undo pressed while its delete is under way goes before the same message deleted again', async () => {
  const { app, sent, hub } = hubApp({ quick_messages: ['Continue', 'Merge it', 'Later'] });
  await mount(app, 'messages');
  const release = hub.hold();
  await remove(quickRow('Merge it'));
  await settle();
  await undo();
  await settle();
  // The hub has not answered: the row is on show again, and it is deleted again.
  const row = quickRow('Merge it');
  if (!row.classList.contains('is-open')) await act(async () => row.querySelector<HTMLButtonElement>('.lrow-chevron')!.click());
  await act(async () => row.querySelector<HTMLButtonElement>('.btn-quick-delete')!.click());
  release();
  // Three writes, one after another.
  for (let i = 0; i < 3; i++) await settle();
  expect(sent).toEqual([{ quick_messages: ['Continue', 'Later'] }, { quick_messages: ['Continue', 'Merge it', 'Later'] }, { quick_messages: ['Continue', 'Later'] }]);
});

it('of equal quick messages, the one deleted goes and comes back at its own place', async () => {
  const { app, sent } = hubApp({ quick_messages: ['Continue', 'Merge it', 'Continue'] });
  await mount(app, 'messages');
  await remove(root.querySelectorAll('.quick-row')[2]);
  await settle();
  expect(sent).toEqual([{ quick_messages: ['Continue', 'Merge it'] }]);
  expect(shown()).toEqual(['Continue', 'Merge it', 'Undo']);
  await undo();
  await settle();
  expect(sent.slice(1)).toEqual([{ quick_messages: ['Continue', 'Merge it', 'Continue'] }]);

  await remove(root.querySelectorAll('.quick-row')[0]);
  await settle();
  expect(sent.slice(2)).toEqual([{ quick_messages: ['Merge it', 'Continue'] }]);
  expect(shown()).toEqual(['Undo', 'Merge it', 'Continue']);
  await undo();
  await settle();
  expect(sent.slice(3)).toEqual([{ quick_messages: ['Continue', 'Merge it', 'Continue'] }]);
  expect(shown()).toEqual(['Continue', 'Merge it', 'Continue']);
});

it('a restore the hub refuses says so under the list', async () => {
  const { app, sent, hub } = hubApp();
  await mount(app, 'messages');
  await remove(quickRow('Merge it'));
  await settle();
  hub.refuse('The hub is down');
  await undo();
  await settle();
  expect(sent).toEqual([{ quick_messages: ['Continue'] }, { quick_messages: ['Continue', 'Merge it'] }]);
  expect($('.settings-quick .error-text')!.textContent).toBe('Not restored «Merge it»: The hub is down');
  expect(shown()).toEqual(['Continue']);
});

it('a delete the hub refuses says so under the list, or in the app\'s notice once the list is off the page', async () => {
  const { app, hub } = hubApp();
  await mount(app, 'messages');
  hub.refuse('The hub is down');
  await remove(quickRow('Merge it'));
  await settle();
  expect($('.settings-quick .error-text')!.textContent).toBe('Not deleted «Merge it»: The hub is down');
  expect(shown()).toEqual(['Continue', 'Merge it']);
  expect(app.listNotice).toBeNull();
  // Another section while the hub has not answered: the refusal has no list to stand under.
  const answer = hub.hold();
  await remove(quickRow('Continue'));
  await act(async () => render(null, root));
  await act(async () => answer());
  await settle();
  expect(app.listNotice).toBe('Not deleted «Continue»: The hub is down');
});

it('an opened reaction shows it as the hub has it now, unless something typed in it waits', async () => {
  const lists = [
    { block: '.settings-reactions .reaction-row', field: 'reactions', refresh: (app: AppState) => app.refreshUserReactions() },
    { block: '.settings-agent-reactions .agent-reaction-row', field: 'agent_reactions', refresh: (app: AppState) => app.refreshAgentReactions() },
  ] as const;
  for (const { block, field, refresh } of lists) {
    const one = (meaning: string) => ({ [field]: [{ emoji: '👍', meaning, ...(field === 'reactions' ? { quiet: false } : {}) }] }) as Partial<Me>;
    const { app, hub } = hubApp(one('Go on'));
    await mount(app, 'reactions');
    const toggle = () => act(async () => $(`${block} .lrow-chevron`)!.click());
    const meaning = () => $<HTMLInputElement>(`${block} .reaction-meaning-input`)!;
    await toggle();
    expect(meaning().value).toBe('Go on');
    await toggle();
    // Changed on another device; the list comes again from the hub.
    hub.set(one('Stop'));
    await act(async () => void (await refresh(app)));
    await toggle();
    expect(meaning().value).toBe('Stop');
    // Typed in, closed, changed elsewhere again: what is typed stays.
    await typeInto(meaning(), 'Wait');
    await toggle();
    hub.set(one('Later'));
    await act(async () => void (await refresh(app)));
    await toggle();
    expect(meaning().value).toBe('Wait');
    render(null, root);
  }
});

it('This device has no keys on a phone', async () => {
  const { app } = hubApp();
  await mount(app, 'device');
  expect($('.settings-keys')).not.toBeNull();
  render(null, root);
  await mount(app, 'device', true);
  expect($('.settings-keys')).toBeNull();
  expect($('.btn-forget-device')).not.toBeNull();
});

it('the Notifications boxes of Sessions show the choice of `me`, and each change goes to the hub alone', async () => {
  const { app, sent } = hubApp({ notify_questions: false });
  await mount(app, 'sessions');
  const boxes = () => [...root.querySelectorAll<HTMLInputElement>('.settings-notices input')];
  const setting = boxes()[0].closest('.setting')!;
  expect(setting.querySelector('.setting-label')!.textContent).toBe('Notifications');
  expect(setting.querySelector('.setting-hint')!.textContent).toBe('on every device where they are on');
  expect(boxes().map((b) => b.closest('label')!.textContent)).toEqual(['Permission requests', 'Questions', 'Agent finished']);
  expect(boxes().map((b) => b.checked)).toEqual([true, false, true]);
  for (let i = 0; i < 3; i++) {
    await act(() => boxes()[i].click());
    await settle();
  }
  expect(sent).toEqual([{ notify_requests: false }, { notify_questions: true }, { notify_finished: false }]);
  expect(boxes().map((b) => b.checked)).toEqual([false, true, false]);
  expect([app.me!.notify_requests, app.me!.notify_questions, app.me!.notify_finished]).toEqual([false, true, false]);
});
